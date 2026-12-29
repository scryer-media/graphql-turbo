// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the client is told of the parts of a request that come later, and when.
//!
//! Work is done in groups of fields and in streams, each as soon as there is room for it.
//! What it comes to is sent in the order that the fragments are in each other:
//!
//! - The client is told of a fragment or a stream once it has all that is around it.
//! - A group that several fragments ask for is held until one of them has all of its
//!   groups. So the client never has a part of a fragment, and has each group once.
//! - A fragment of which nothing is left to resolve is never told of.
//!
//! All of it is worked out in [`Outbox::take`], after a poll of the request.

use std::{
    collections::VecDeque,
    future::{Future, poll_fn},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    task::Poll,
};

use crate::{
    PathSegment, QueryPathNode, QueryPathSegment, Response, ServerError, Value,
    budget::{Held, Requested, Reserved, length_of},
    context::QueryEnv,
    delivery::{CompletedPart, DeliveredPart, Delivery, PartContent, PartId, PendingPart},
    hash::HashMap,
    parser::__private::plan::{Group as PlannedGroup, Later as PlannedLater, Origin},
    resolver_utils::{
        deferred::key_of,
        stage::{Early, Text},
    },
};

/// What a request has to send after its first response.
#[derive(Default)]
pub(crate) struct Outbox(Mutex<Box<State>>);

/// A group of fields of one object, which is to be [done](Self::finish).
#[must_use]
pub(super) struct DueGroup<'a> {
    outbox: &'a Outbox,
    env: &'a QueryEnv,
    number: u32,
}

/// About what an entry of a table takes. One that grows has room for twice as many as there
/// are in it.
const fn entry<K, V>() -> usize {
    2 * size_of::<(K, V)>()
}

/// What a path takes, without its names.
const fn segments_of(depth: usize) -> usize {
    size_of::<PathSegment>()
        * if depth < 4 {
            4
        } else {
            depth.next_power_of_two()
        }
}

/// About what the entries for so many groups and fragments of an object take, with paths of
/// so many bytes. Each group knows its fragments, and each fragment its groups, so there are
/// `links` twice.
const fn memory_of(groups: usize, fragments: usize, links: usize, path: usize) -> usize {
    // One of the two lists grows.
    let links = links * 3 * size_of::<u32>();
    groups * (entry::<u32, Group>() + path + size_of::<DueGroup<'_>>())
        + fragments * (entry::<u32, Fragment>() + entry::<Place, u32>() + 2 * path)
        + links
}

/// The same before the path is known.
pub(super) const fn memory_at_least(later: &PlannedLater) -> usize {
    let (groups, fragments) = (later.groups.len(), later.labels.len());
    memory_of(groups, fragments, later.links, segments_of(1))
}

/// A list that is sent bit by bit, which is to be [completed](Self::complete).
#[must_use]
pub(super) struct DueStream<'a> {
    outbox: &'a Outbox,
    env: &'a QueryEnv,
    number: u32,
}

/// What became of some items of a stream.
#[must_use]
pub(super) enum Settled<'a> {
    Sent(DueStream<'a>),
    /// The client is to have nothing more of it: they were more than the limits of the schema
    /// allow, or something around the list failed.
    Refused,
}

/// The text of what stays, for whoever polls it. It is there from the end of a poll until
/// that one looks at it, so there is never more than one.
#[derive(Default)]
struct Slot(Option<Early>);

impl Slot {
    fn leave(&mut self, text: Early) {
        debug_assert!(self.0.is_none(), "a text was not taken");
        self.0 = Some(text);
    }

    const fn take(&mut self) -> Option<Early> {
        self.0.take()
    }
}

#[cfg(debug_assertions)]
impl Drop for Slot {
    fn drop(&mut self) {
        let is_empty = self.0.is_none() || std::thread::panicking();
        debug_assert!(is_empty, "a text was not taken");
    }
}

#[derive(Default)]
struct State {
    early: Slot,
    /// What is looked at for more to come.
    within: Within,
    next_id: u32,
    /// How many the client was told of that are not completed.
    open: u32,
    /// What it is to be told next.
    notes: Delivery,
    /// The next number of any of these.
    next: u32,
    fragments: HashMap<u32, Fragment>,
    /// The fragments by what tells them from others, and where they are.
    places: HashMap<Place, u32>,
    groups: HashMap<u32, Group>,
    streams: HashMap<u32, Stream>,
    /// What the client may be told of now.
    fresh: VecDeque<Child>,
    /// What was held and is not any more, to be given back.
    released: Vec<Held>,
}

/// What is told of now is in one of these, and is not to be told of before that is sent.
#[derive(Default)]
enum Within {
    /// The first response, or something that was sent.
    #[default]
    Nothing,
    Group(u32),
    /// The same group of many objects, by their paths, which are so long.
    Groups(HashMap<Vec<PathSegment>, u32>, usize),
    Stream(u32),
}

/// The same for one of the objects.
#[derive(Clone, Copy)]
enum Around {
    Nothing,
    Group(u32),
    Stream(u32),
}

#[derive(Clone, Copy)]
enum Child {
    Fragment(u32),
    Stream(u32),
}

type Place = (usize, Vec<PathSegment>);

/// What the client knows of a fragment or a stream.
enum Standing {
    /// Nothing, as something around it is not sent.
    Waits,
    Told(PartId),
    /// That it failed, or that something around it did.
    Gone,
}

/// A fragment with `@defer`, of one object.
struct Fragment {
    place: Place,
    label: Option<Arc<str>>,
    standing: Standing,
    /// Why it cannot be completed, until the client is told so.
    failed: Option<Vec<ServerError>>,
    /// How many of its groups are not done.
    left: u32,
    groups: Vec<u32>,
    children: Vec<Child>,
}

struct Group {
    path: Vec<PathSegment>,
    fragments: Vec<u32>,
    /// How many of these may still be sent.
    wanted: u32,
    result: Option<Finished>,
    /// Whether that was looked at.
    is_seen: bool,
    children: Vec<Child>,
}

/// What a group came to. It is held until it is sent.
struct Finished {
    result: Result<Value, ()>,
    errors: Vec<ServerError>,
    held: Held,
    /// Orders the groups that are sent together.
    at: u32,
}

struct Stream {
    path: Vec<PathSegment>,
    label: Option<Arc<str>>,
    standing: Standing,
    /// What there is to say of it once the client was told of it.
    items: Vec<(Value, Vec<ServerError>, Held)>,
    completed: Option<(Vec<ServerError>, Held)>,
    children: Vec<Child>,
}

impl Outbox {
    fn lock(&self) -> MutexGuard<'_, Box<State>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Only for [`stage`](super::stage), as is the next one.
    pub(super) fn leave_early(&self, text: impl Text) {
        self.lock().early.leave(text.into_early());
    }

    #[cold]
    #[inline(never)]
    pub(super) fn take_early<T: Text>(&self) -> Option<T> {
        self.lock().early.take().and_then(T::from_early)
    }

    /// What to say next, if there is anything. `goes_on` is whether more may come.
    pub(crate) fn take(&self, env: &QueryEnv, goes_on: bool) -> Option<(Delivery, bool)> {
        self.next(env.requested(), goes_on)
    }

    fn next(&self, requested: &Requested, goes_on: bool) -> Option<(Delivery, bool)> {
        let mut state = self.lock();
        state.settle();
        state.let_go(requested);
        if state.notes.is_empty() {
            return None;
        }
        let has_next = goes_on && state.open > 0;
        Some((std::mem::take(&mut state.notes), has_next))
    }

    fn finish(&self, number: u32, requested: &Requested, response: Response) {
        let Response { data, errors, .. } = response;
        let result = if data == Value::Null {
            Err(())
        } else {
            Ok(data)
        };
        let text = result.as_ref().map_or(0, Value::json_len);
        let mut state = self.lock();
        let at = state.number();
        let Some(group) = state.groups.get_mut(&number) else {
            return;
        };
        // What the object counts for its groups ends with it, and this may wait for others.
        let fragments = group.fragments.len();
        let entries = memory_of(1, fragments, fragments, size_of_path(&group.path));
        let held = requested.hold(text + size_of_errors(&errors) + entries);
        group.result = Some(Finished {
            result,
            errors,
            held,
            at,
        });
        state.look_at(number);
        state.let_go(requested);
    }

    /// Runs what adds more that is in something else.
    fn within<T>(&self, within: Within, run: impl FnOnce() -> T) -> T {
        let before = std::mem::replace(&mut self.lock().within, within);
        let value = run();
        self.lock().within = before;
        value
    }
}

/// Adds the groups of an object, which [`note_told`] is to have noted. There are none if the
/// request has nothing that comes later.
pub(super) fn add_groups<'a>(
    env: &'a QueryEnv,
    path: Option<&QueryPathNode<'_>>,
    groups: &[PlannedGroup],
) -> Vec<DueGroup<'a>> {
    let Some(outbox) = env.later.as_deref() else {
        return Vec::new();
    };
    let path = segments(path);
    let mut state = outbox.lock();
    let around = state.around(&path);
    let numbers = groups.iter().map(|group| {
        let number = state.add_group(&path, &group.fragments, around);
        DueGroup {
            outbox,
            env,
            number,
        }
    });
    numbers.collect()
}

/// The same for a stream.
pub(super) fn add_stream<'a>(
    env: &'a QueryEnv,
    path: Option<&QueryPathNode<'_>>,
    label: Option<Arc<str>>,
) -> Option<DueStream<'a>> {
    let outbox = env.later.as_deref()?;
    let path = segments(path);
    let mut state = outbox.lock();
    let around = state.around(&path);
    let number = state.number();
    let stream = Stream {
        path,
        label,
        standing: Standing::Waits,
        items: Vec::new(),
        completed: None,
        children: Vec::new(),
    };
    state.streams.insert(number, stream);
    state.put(Child::Stream(number), around);
    Some(DueStream {
        outbox,
        env,
        number,
    })
}

/// Runs what adds more that is in these groups, each of another object.
pub(super) fn within_groups<T>(groups: &[DueGroup<'_>], run: impl FnOnce() -> T) -> T {
    let Some(DueGroup { outbox, number, .. }) = groups.first() else {
        return run();
    };
    let within = if groups.len() == 1 {
        Within::Group(*number)
    } else {
        let state = outbox.lock();
        let path = |due: &DueGroup<'_>| {
            let group = state.groups.get(&due.number)?;
            Some((group.path.clone(), due.number))
        };
        let places: HashMap<_, _> = groups.iter().filter_map(path).collect();
        let depth = places.keys().next().map_or(0, Vec::len);
        Within::Groups(places, depth)
    };
    outbox.within(within, run)
}

impl DueGroup<'_> {
    /// If any fragment that asks for it can still come to the client.
    pub(super) fn is_wanted(&self) -> bool {
        let state = self.outbox.lock();
        let group = state.groups.get(&self.number);
        group.is_some_and(|group| group.wanted > 0)
    }

    /// Notes what the group came to: its fields, or that there are none for its `errors`.
    /// What is in it [was added](within_groups) before.
    pub(super) fn finish(self, response: Response) {
        let requested = self.env.requested();
        self.outbox.finish(self.number, requested, response);
    }
}

/// Does the work for some groups for as long as the client may have one of them. `None` if
/// all of the fragments that ask for them failed: the work is over then, wherever it is.
pub(super) async fn while_wanted<F: Future>(groups: &[DueGroup<'_>], work: F) -> Option<F::Output> {
    let mut work = std::pin::pin!(work);
    // One that is not wanted never is again, so each is passed once.
    let mut left = groups;
    poll_fn(|cx| {
        while let [first, others @ ..] = left {
            if first.is_wanted() {
                return work.as_mut().poll(cx).map(Some);
            }
            left = others;
        }
        Poll::Ready(None)
    })
    .await
}

impl<'a> DueStream<'a> {
    /// Runs what adds more that is in the items.
    pub(super) fn within<T>(&self, run: impl FnOnce() -> T) -> T {
        self.outbox.within(Within::Stream(self.number), run)
    }

    /// Sends some items. This is the only way to do that.
    pub(super) fn settle(self, response: Response) -> Settled<'a> {
        let Response { data, errors, .. } = response;
        if data == Value::Null {
            self.complete(errors);
            return Settled::Refused;
        }
        let mut state = self.outbox.lock();
        let state = &mut **state;
        let Some(stream) = state.streams.get_mut(&self.number) else {
            return Settled::Refused;
        };
        match stream.standing {
            Standing::Waits => {
                let size = data.json_len() + size_of_errors(&errors);
                let held = self.env.requested().hold(size);
                stream.items.push((data, errors, held));
            }
            Standing::Told(id) => state.notes.items(id, data, errors),
            Standing::Gone => {
                state.remove_stream(self.number);
                return Settled::Refused;
            }
        }
        Settled::Sent(self)
    }

    pub(super) fn complete(self, errors: Vec<ServerError>) {
        let mut state = self.outbox.lock();
        let state = &mut **state;
        let Some(stream) = state.streams.get_mut(&self.number) else {
            return;
        };
        match stream.standing {
            Standing::Waits => {
                // As for a group.
                let entry = entry::<u32, Stream>() + size_of_path(&stream.path);
                let held = self.env.requested().hold(entry + size_of_errors(&errors));
                stream.completed = Some((errors, held));
                return;
            }
            Standing::Told(id) => {
                state.open -= 1;
                state.notes.completed.push(CompletedPart { id, errors });
            }
            Standing::Gone => {}
        }
        state.remove_stream(self.number);
        state.let_go(self.env.requested());
    }
}

/// The most that the end of a part or a stream is as JSON, if it ends because of a limit. A
/// part has no other errors then, see [`Answer::finish`](crate::budget::Answer::finish).
pub(super) const MOST_AT_END: usize = 256;

/// Notes what the client is to be told of what is at `path`: of the fragments or the stream
/// with these labels, and of the data of the groups. That is done before its text is there,
/// as a response with too much in it is refused before the client is told of anything.
///
/// All that are open when a limit is reached end with the error, so there is room for that
/// from now on: `at_end` is to be there until all the work for them is over. What they end
/// with is known then, whether or not the client was told.
///
/// Gives how much memory the entries for all of it take.
pub(super) fn note_told<'l>(
    env: &QueryEnv,
    at_end: &mut Reserved<'_>,
    path: Option<&QueryPathNode<'_>>,
    labels: impl Iterator<Item = Option<&'l str>>,
    groups: &[PlannedGroup],
) -> usize {
    const AROUND: usize = r#"{"id":"1000000","path":[]},"#.len() + r#"{"id":"1000000"},"#.len();
    const DATA: usize = r#"{"id":"1000000","data":},"#.len();
    const BELOW: usize = r#""subPath":[],"#.len();
    const LABEL: usize = r#","label":"""#.len();
    let (mut each, mut names, mut depth) = (0, 0, 0);
    if let Some(path) = path {
        path.for_each(|segment| {
            depth += 1;
            each += match segment {
                QueryPathSegment::Name(name) => {
                    names += name.len();
                    name.len() + 3
                }
                QueryPathSegment::Index(_) => 2,
            }
        });
    }
    let mut count = 0;
    let labels = labels.inspect(|_| count += 1);
    let labels = labels.map(|label| AROUND + each + label.map_or(0, |label| LABEL + label.len()));
    let told: usize = labels.sum();
    let pieces = groups.iter().map(|group| {
        // Only what is further down than its fragment is has a path of its own.
        let is_below = group.fragments.iter().any(|origin| origin.up > 0);
        DATA + if is_below { BELOW + each } else { 0 }
    });
    env.meter().add_bytes(told + pieces.sum::<usize>());
    at_end.add(count * MOST_AT_END);
    let path = segments_of(depth) + names;
    if groups.is_empty() {
        return entry::<u32, Stream>() + path;
    }
    let links = groups.iter().map(|group| group.fragments.len());
    memory_of(groups.len(), count, links.sum(), path)
}

impl Delivery {
    fn items(&mut self, id: PartId, items: Value, errors: Vec<ServerError>) {
        self.incremental.push(DeliveredPart {
            id,
            sub_path: Vec::new(),
            content: PartContent::items(items),
            errors,
        });
    }
}

fn size_of_errors(errors: &[ServerError]) -> usize {
    errors.iter().map(length_of).sum()
}

fn size_of_path(path: &[PathSegment]) -> usize {
    let names = path.iter().map(|segment| match segment {
        PathSegment::Field(name) => name.len(),
        PathSegment::Index(_) => 0,
    });
    segments_of(path.len()) + names.sum::<usize>()
}

fn segments(path: Option<&QueryPathNode<'_>>) -> Vec<PathSegment> {
    let mut segments = Vec::new();
    if let Some(path) = path {
        path.for_each(|segment| {
            segments.push(match segment {
                QueryPathSegment::Name(name) => PathSegment::Field((*name).to_owned()),
                QueryPathSegment::Index(index) => PathSegment::Index(*index),
            });
        });
    }
    segments
}

/// The path of the object that has the one at `path` in it, so many fields `up`.
fn path_above(path: &[PathSegment], up: u32) -> &[PathSegment] {
    let mut fields = path.iter().enumerate().rev();
    let mut fields = fields
        .by_ref()
        .filter(|(_, segment)| matches!(segment, PathSegment::Field(_)));
    let end = match up {
        0 => None,
        _ => fields.nth(up as usize - 1),
    };
    end.map_or(path, |(at, _)| &path[..at])
}

impl State {
    fn number(&mut self) -> u32 {
        self.next = self.next.wrapping_add(1);
        self.next
    }

    /// What an object at a path is in.
    fn around(&self, path: &[PathSegment]) -> Around {
        match &self.within {
            Within::Nothing => Around::Nothing,
            Within::Group(number) => Around::Group(*number),
            Within::Stream(number) => Around::Stream(*number),
            Within::Groups(places, depth) => path
                .get(..*depth)
                .and_then(|place| places.get(place))
                .map_or(Around::Nothing, |number| Around::Group(*number)),
        }
    }

    /// Lets something wait for what is around it.
    fn put(&mut self, child: Child, around: Around) {
        let children = match around {
            Around::Nothing => return self.fresh.push_back(child),
            Around::Group(number) => match self.groups.get_mut(&number) {
                Some(group) if group.wanted > 0 => &mut group.children,
                _ => return self.drop_one(child),
            },
            Around::Stream(number) => match self.streams.get_mut(&number) {
                Some(stream) => match stream.standing {
                    Standing::Waits => &mut stream.children,
                    Standing::Told(_) => return self.fresh.push_back(child),
                    Standing::Gone => return self.drop_one(child),
                },
                None => return self.fresh.push_back(child),
            },
        };
        children.push(child);
    }

    fn add_group(&mut self, path: &[PathSegment], origins: &[Origin], around: Around) -> u32 {
        let number = self.number();
        let fragments = origins.iter();
        let fragments = fragments.map(|origin| self.fragment(path, origin, around));
        let fragments: Vec<_> = fragments.collect();
        let mut wanted = 0;
        for fragment in &fragments {
            if let Some(fragment) = self.fragments.get_mut(fragment) {
                fragment.left += 1;
                fragment.groups.push(number);
                wanted += u32::from(fragment.is_wanted());
            }
        }
        let group = Group {
            path: path.to_vec(),
            fragments,
            wanted,
            result: None,
            is_seen: false,
            children: Vec::new(),
        };
        self.groups.insert(number, group);
        number
    }

    /// The fragment that an object at a path has some of, with those around it if this is
    /// the first of it.
    fn fragment(&mut self, path: &[PathSegment], origin: &Origin, around: Around) -> u32 {
        let mut new = Vec::new();
        let mut next = Some(origin.clone());
        let mut found = None;
        while let Some(origin) = next {
            let place = (key_of(&origin).0, path_above(path, origin.up).to_vec());
            found = self.places.get(&place).copied();
            if found.is_some() {
                break;
            }
            let parent = origin.fragment.parent.as_ref();
            next = parent.map(|parent| parent.down(origin.up));
            new.push((place, origin.fragment.label.clone()));
        }
        while let Some((place, label)) = new.pop() {
            let number = self.number();
            self.places.insert(place.clone(), number);
            let fragment = Fragment {
                place,
                label,
                standing: Standing::Waits,
                failed: None,
                left: 0,
                groups: Vec::new(),
                children: Vec::new(),
            };
            self.fragments.insert(number, fragment);
            let child = Child::Fragment(number);
            match found.and_then(|around| self.fragments.get_mut(&around)) {
                None => self.put(child, around),
                Some(around) if around.is_wanted() => around.children.push(child),
                // It is kept until its own groups are done.
                Some(_) => {
                    if let Some(fragment) = self.fragments.get_mut(&number) {
                        fragment.standing = Standing::Gone;
                    }
                }
            }
            found = Some(number);
        }
        found.unwrap_or_default()
    }

    /// Tells the client of what it may be told of now.
    fn settle(&mut self) {
        while let Some(child) = self.fresh.pop_front() {
            match child {
                Child::Fragment(number) => self.tell_of_fragment(number),
                Child::Stream(number) => self.tell_of_stream(number),
            }
        }
    }

    /// Lets go of what counted for something that is over.
    fn let_go(&mut self, requested: &Requested) {
        for mut held in self.released.drain(..) {
            requested.let_go(&mut held);
        }
    }

    fn tell(&mut self, path: Vec<PathSegment>, label: Option<Arc<str>>) -> PartId {
        let id = PartId::new(self.next_id);
        self.next_id += 1;
        self.open += 1;
        self.notes.pending.push(PendingPart { id, path, label });
        id
    }

    fn tell_of_fragment(&mut self, number: u32) {
        let Some(fragment) = self.fragments.get_mut(&number) else {
            return;
        };
        if !matches!(fragment.standing, Standing::Waits) {
            return;
        }
        if fragment.groups.is_empty() {
            // All of it is there, but there may be others in it.
            let children = std::mem::take(&mut fragment.children);
            for child in children.into_iter().rev() {
                self.fresh.push_front(child);
            }
            self.remove(number);
            return;
        }
        let (path, label) = (fragment.place.1.clone(), fragment.label.take());
        let (left, failed) = (fragment.left, fragment.failed.take());
        let id = self.tell(path, label);
        if let Some(fragment) = self.fragments.get_mut(&number) {
            fragment.standing = Standing::Told(id);
        }
        if let Some(errors) = failed {
            self.end(number, id, errors);
            if left == 0 {
                self.remove(number);
            }
        } else if left == 0 {
            self.complete(number);
        }
    }

    fn tell_of_stream(&mut self, number: u32) {
        let Some(stream) = self.streams.get_mut(&number) else {
            return;
        };
        if !matches!(stream.standing, Standing::Waits) {
            return;
        }
        let (path, label) = (std::mem::take(&mut stream.path), stream.label.take());
        let (items, completed) = (std::mem::take(&mut stream.items), stream.completed.take());
        self.fresh.extend(stream.children.drain(..));
        let id = self.tell(path, label);
        for (items, errors, held) in items {
            self.released.push(held);
            self.notes.items(id, items, errors);
        }
        if let Some((errors, held)) = completed {
            self.released.push(held);
            self.open -= 1;
            self.notes.completed.push(CompletedPart { id, errors });
            self.remove_stream(number);
        } else if let Some(stream) = self.streams.get_mut(&number) {
            stream.standing = Standing::Told(id);
        }
    }

    /// Goes on with the fragments of a group that is done.
    fn look_at(&mut self, number: u32) {
        let Some(group) = self.groups.get_mut(&number) else {
            return;
        };
        group.is_seen = true;
        let fragments = group.fragments.clone();
        let failed = match &mut group.result {
            Some(finished) if finished.result.is_err() => {
                Some(std::mem::take(&mut finished.errors))
            }
            _ => None,
        };
        for fragment in &fragments {
            if let Some(fragment) = self.fragments.get_mut(fragment) {
                fragment.left -= 1;
            }
        }
        if let Some(mut errors) = failed {
            for fragment in &fragments {
                // One error says of the others that they failed. All of them for each could
                // be many times what the request may have.
                let first = errors.first().cloned();
                self.fail(*fragment, std::mem::take(&mut errors));
                errors.extend(first);
            }
        }
        if self.groups.get(&number).is_some_and(|it| it.wanted == 0) {
            self.drop_groups(vec![number]);
        }
        for number in fragments {
            let Some(fragment) = self.fragments.get(&number).filter(|it| it.left == 0) else {
                continue;
            };
            match fragment.standing {
                Standing::Waits => {}
                Standing::Told(_) => self.complete(number),
                Standing::Gone => {
                    self.remove(number);
                }
            }
        }
    }

    fn remove(&mut self, number: u32) -> Option<Fragment> {
        let fragment = self.fragments.remove(&number)?;
        self.places.remove(&fragment.place);
        Some(fragment)
    }

    fn remove_stream(&mut self, number: u32) {
        self.streams.remove(&number);
    }

    /// Sends what is left of a fragment that has all of its groups.
    fn complete(&mut self, number: u32) {
        let Some(fragment) = self.remove(number) else {
            return;
        };
        let Standing::Told(id) = fragment.standing else {
            return;
        };
        // Some may be sent, as another fragment has them too.
        let groups = fragment.groups.iter();
        let groups = groups.filter_map(|group| self.groups.remove(group));
        let groups = groups.filter_map(|group| Some((group.result?, group.path, group.children)));
        let mut groups: Vec<_> = groups.collect();
        groups.sort_unstable_by_key(|(finished, ..)| finished.at);
        for (finished, mut path, children) in groups {
            self.released.push(finished.held);
            self.fresh.extend(children);
            if let Ok(value) = finished.result {
                self.notes.incremental.push(DeliveredPart {
                    id,
                    sub_path: path.split_off(fragment.place.1.len()),
                    content: PartContent::data(value),
                    errors: finished.errors,
                });
            }
        }
        self.fresh.extend(fragment.children);
        self.open -= 1;
        let errors = Vec::new();
        self.notes.completed.push(CompletedPart { id, errors });
    }

    /// Ends a fragment that cannot be completed. The client is told why as soon as it knows
    /// of it.
    fn fail(&mut self, number: u32, errors: Vec<ServerError>) {
        let Some(fragment) = self.fragments.get_mut(&number) else {
            return;
        };
        if !fragment.is_wanted() {
            return;
        }
        let children = std::mem::take(&mut fragment.children);
        let mut unwanted = self.let_go_of(number);
        self.drop_all(children, &mut unwanted);
        self.drop_groups(unwanted);
        match self.fragments.get_mut(&number) {
            Some(fragment) => match fragment.standing {
                Standing::Told(id) => self.end(number, id, errors),
                Standing::Waits | Standing::Gone => fragment.failed = Some(errors),
            },
            None => {}
        }
    }

    /// Tells the client that a fragment failed.
    fn end(&mut self, number: u32, id: PartId, errors: Vec<ServerError>) {
        if let Some(fragment) = self.fragments.get_mut(&number) {
            fragment.standing = Standing::Gone;
        }
        self.open -= 1;
        self.notes.completed.push(CompletedPart { id, errors });
    }

    /// Notes that a fragment does not ask for its groups any more, and gives those that
    /// nothing asks for now.
    fn let_go_of(&mut self, number: u32) -> Vec<u32> {
        let mut unwanted = Vec::new();
        let Some(fragment) = self.fragments.get(&number) else {
            return unwanted;
        };
        for number in &fragment.groups {
            if let Some(group) = self.groups.get_mut(number) {
                group.wanted -= 1;
                // Any other is dropped when it is looked at, as its fragments count it.
                if group.wanted == 0 && group.is_seen {
                    unwanted.push(*number);
                }
            }
        }
        unwanted
    }

    fn drop_groups(&mut self, mut groups: Vec<u32>) {
        while let Some(number) = groups.pop() {
            if let Some(group) = self.groups.remove(&number) {
                self.released.extend(group.result.map(|it| it.held));
                self.drop_all(group.children, &mut groups);
            }
        }
    }

    /// Lets go of something that is in what the client will not have.
    fn drop_one(&mut self, child: Child) {
        let mut unwanted = Vec::new();
        self.drop_all(vec![child], &mut unwanted);
        self.drop_groups(unwanted);
    }

    /// Ends what is in something that the client will not have. Each is there until the work
    /// for it is over.
    fn drop_all(&mut self, mut children: Vec<Child>, unwanted: &mut Vec<u32>) {
        while let Some(child) = children.pop() {
            match child {
                Child::Fragment(number) => {
                    let Some(fragment) = self.fragments.get_mut(&number) else {
                        continue;
                    };
                    let (is_wanted, left) = (fragment.is_wanted(), fragment.left);
                    fragment.standing = Standing::Gone;
                    children.append(&mut fragment.children);
                    if is_wanted {
                        unwanted.extend(self.let_go_of(number));
                    }
                    if left == 0 {
                        self.remove(number);
                    }
                }
                Child::Stream(number) => {
                    if let Some(stream) = self.streams.get_mut(&number) {
                        stream.standing = Standing::Gone;
                        children.append(&mut stream.children);
                        let items = stream.items.drain(..);
                        self.released.extend(items.map(|(_, _, held)| held));
                        if let Some((_, held)) = stream.completed.take() {
                            self.released.push(held);
                            self.remove_stream(number);
                        }
                    }
                }
            }
        }
    }
}

impl Fragment {
    fn is_wanted(&self) -> bool {
        self.failed.is_none() && !matches!(self.standing, Standing::Gone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ErrorCode,
        budget::{Counters, Meter, Selected},
        parser::__private::plan::Deferred as PlannedFragment,
        validation::Limits,
    };

    fn fragment() -> Origin {
        let (label, parent) = (None, None);
        Origin {
            fragment: Arc::new(PlannedFragment { label, parent }),
            up: 0,
        }
    }

    /// What is held is given back once it is sent, and once it is not wanted any more.
    #[test]
    fn what_is_held_counts() {
        let limits = Limits {
            held: 1024,
            ..Limits::default()
        };
        let text = || Response::new(Value::String("x".repeat(2000)));
        for fails in [false, true] {
            let requested = Requested::default();
            let outbox = Outbox::default();
            let take = || outbox.next(&requested, true);
            let (one, other) = (fragment(), fragment());
            let groups = [vec![one.clone()], vec![one, other]];
            let add = |group: Vec<_>| outbox.lock().add_group(&[], &group, Around::Nothing);
            let numbers = groups.map(add);
            assert_eq!(take().unwrap().0.pending.len(), 2);
            let finish = |number, response| outbox.finish(number, &requested, response);
            finish(numbers[0], text());
            assert!(take().is_none());
            assert!(requested.holds_enough(&limits));
            let last = if fails {
                Response::from_errors(Vec::new())
            } else {
                text()
            };
            finish(numbers[1], last);
            let (last, has_next) = take().unwrap();
            assert_eq!(last.incremental.len(), if fails { 0 } else { 2 });
            assert_eq!(last.completed.len(), 2);
            assert!(!has_next && !requested.holds_enough(&limits));
            let state = outbox.lock();
            assert!(state.groups.is_empty() && state.fragments.is_empty());
            assert!(state.places.is_empty());
        }
    }

    /// Whatever the limits are, and whichever was reached.
    #[test]
    fn there_is_room_for_the_end_of_a_part() {
        let limits = Limits {
            response_bytes: Limits::MOST_BYTES - 1,
            execution_errors: 0,
            looked_at: 0,
            selections: u32::MAX as usize - 1,
            ..Limits::default()
        };
        let mut codes = Vec::new();
        let ways: [fn(Meter<'_>, &Limits); 4] = [
            |meter, _| meter.add_bytes(Limits::MOST_BYTES),
            |meter, limits| {
                meter.add_bytes(Limits::MOST_BYTES - 1);
                meter.counters.add_looked_at(1, limits);
            },
            |meter, _| {
                meter.counters.note_error(&ServerError::new("no", None));
            },
            |meter, limits| {
                let _ = meter.plan(Selected::Fields, usize::MAX, limits);
            },
        ];
        for refuse in ways {
            let (counters, requested) = (Counters::default(), Requested::default());
            refuse(Meter::new(&counters, &requested), &limits);
            let err = counters.check(&limits).unwrap_err();
            codes.extend(err.code);
            let mut delivery = Delivery::default();
            delivery.completed.push(CompletedPart {
                id: PartId::new(u32::MAX),
                errors: vec![err],
            });
            let text = serde_json::to_string(&Response::from_delivery(delivery, false)).unwrap();
            assert!(text.len() <= MOST_AT_END, "{text}");
        }
        let expected = [
            ErrorCode::ResponseTooLarge,
            ErrorCode::TooManyLookaheadSelections,
            ErrorCode::TooManyExecutionErrors,
            ErrorCode::TooManySelections,
        ];
        assert_eq!(codes, expected);
    }
}
