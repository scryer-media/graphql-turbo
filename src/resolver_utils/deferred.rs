// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Which fragments with `@defer` ask for which fields of an object.
//!
//! A field that is asked for outside of all of them is there at once. Any other is in the
//! group of the fragments that ask for it, so that it is resolved once whatever their
//! number. A fragment does not count next to one that it is in: that is sent first.

use std::sync::Arc;

use graphql_turbo_value::Value as Literal;

use crate::{
    Positioned,
    hash::{HashMap, HashSet},
    parser::{
        __private::plan::{Deferred, LaterDirective, Origin, Origins},
        types::Directive,
    },
    validation::UniqueNames,
};

/// The number of the fragment that something is from in [`Known`]. Without one it is from
/// what the object is resolved for.
pub(super) type From = Option<u32>;

/// The directive of a kind. One whose condition is false is not there any more.
pub(super) fn applied(
    directives: &[Positioned<Directive>],
    kind: LaterDirective,
) -> Option<&Directive> {
    let mut all = directives.iter().map(|directive| &directive.node);
    all.find(|directive| LaterDirective::named(&directive.name.node) == Some(kind))
}

pub(super) fn label_of(directive: &Directive) -> Option<&str> {
    match &directive.get_argument("label")?.node {
        Literal::String(label) => Some(label),
        _ => None,
    }
}

/// The fragments with `@defer` that there are for one object. One comes after the one that
/// it is in.
#[derive(Default)]
pub(super) struct Known<'s> {
    all: Vec<(Origin, From)>,
    numbers: HashMap<(usize, u32), u32>,
    /// The fragments without the directive that these spread. What was spread outside of all
    /// of them is not in here.
    spread: HashSet<(&'s str, u32)>,
    /// Whether none of them is left for later: then there is none in here.
    at_once: bool,
}

/// Tells an origin from others.
pub(super) fn key_of(origin: &Origin) -> (usize, u32) {
    (
        std::ptr::from_ref::<Deferred>(&origin.fragment) as usize,
        origin.up,
    )
}

impl<'s> Known<'s> {
    /// For an object of which nothing is left for later.
    pub(super) fn at_once() -> Self {
        Self {
            at_once: true,
            ..Self::default()
        }
    }

    /// The directive that leaves a fragment for later, if one does.
    pub(super) fn deferred<'d>(
        &self,
        directives: &'d [Positioned<Directive>],
    ) -> Option<&'d Directive> {
        if self.at_once {
            return None;
        }
        applied(directives, LaterDirective::Defer)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// About how much the plans keep of it.
    pub(super) fn size(&self) -> usize {
        let labels = self.own().filter_map(|label| label.as_deref());
        let text: usize = labels.map(str::len).sum();
        text + self.all.len() * (size_of::<Deferred>() + size_of::<Origin>())
    }

    /// The labels of those that the object itself has.
    fn own(&self) -> impl Iterator<Item = &Option<Arc<str>>> {
        let own = self.all.iter().filter(|(origin, _)| origin.up == 0);
        own.map(|(origin, _)| &origin.fragment.label)
    }

    pub(super) fn labels(&self) -> Vec<Option<Arc<str>>> {
        self.own().cloned().collect()
    }

    pub(super) fn origin(&self, number: u32) -> &Origin {
        &self.all[number as usize].0
    }

    fn around(&self, number: u32) -> From {
        self.all[number as usize].1
    }

    fn add(&mut self, origin: Origin, around: From) -> u32 {
        // Each is counted, and there is a limit for that.
        let number = self.all.len() as u32;
        self.numbers.insert(key_of(&origin), number);
        self.all.push((origin, around));
        number
    }

    /// The number of a fragment around the object, which has one after this.
    pub(super) fn number_of(&mut self, origin: &Origin) -> u32 {
        let mut new = Vec::new();
        let mut next = Some(origin.clone());
        let mut around = None;
        while let Some(origin) = next {
            around = self.numbers.get(&key_of(&origin)).copied();
            if around.is_some() {
                break;
            }
            let parent = origin.fragment.parent.as_ref();
            next = parent.map(|parent| parent.down(origin.up));
            new.push(origin);
        }
        while let Some(origin) = new.pop() {
            around = Some(self.add(origin, around));
        }
        around.unwrap_or_default()
    }

    /// Adds a fragment with the directive. The same one may be there for another one around
    /// it: each has all that is in it, also if the other one fails.
    pub(super) fn defer(&mut self, directive: &Directive, from: From) -> u32 {
        let fragment = Deferred {
            label: label_of(directive).map(Arc::from),
            parent: from.map(|number| self.origin(number).clone()),
        };
        let fragment = fragment.into();
        self.add(Origin { fragment, up: 0 }, from)
    }

    /// Whether a fragment without the directive is spread there for the first time, and
    /// was not spread outside of all that have it.
    pub(super) fn spread<'n>(
        &mut self,
        name: &'n str,
        from: From,
        at_once: &mut UniqueNames<'n>,
    ) -> bool
    where
        'n: 's,
    {
        match from {
            None => at_once.insert(name),
            Some(number) => !at_once.contains(name) && self.spread.insert((name, number)),
        }
    }
}

/// What asks for a field, in the order of its selections: up to where these go, and what
/// they are from. There is nothing for one that is asked for at once and no more.
#[derive(Default)]
pub(super) struct Asked(Vec<(usize, From)>);

impl Asked {
    pub(super) fn new(from: From, selections: usize) -> Self {
        Self(match from {
            None => Vec::new(),
            Some(_) => vec![(selections, from)],
        })
    }

    /// For a field that has so many selections so far.
    pub(super) fn once_more(&mut self, from: From, selections: usize) {
        if self.0.is_empty() {
            if from.is_none() {
                return;
            }
            self.0.push((selections, None));
        }
        if self.0.last().is_some_and(|(_, last)| *last != from) {
            self.0.push((selections, from));
        }
    }

    /// For the selections that came with that.
    pub(super) fn grow(&mut self, selections: usize) {
        if let Some((end, _)) = self.0.last_mut() {
            *end += selections;
        }
    }

    /// Puts other fragments in the place of these, by their numbers.
    pub(super) fn replace(&mut self, instead: &[u32]) {
        for (_, from) in &mut self.0 {
            *from = from.map(|number| instead[number as usize]);
        }
    }

    /// About how much the plans keep of it.
    pub(super) fn size(&self) -> usize {
        2 * size_of_val(&*self.0)
    }

    /// Whether the first that asked for it was no fragment with the directive.
    pub(super) fn is_at_once(&self) -> bool {
        self.0.first().is_none_or(|(_, from)| from.is_none())
    }

    /// Which fragments its selections are from, if that is not what it is resolved for:
    /// the fragments in `set`, or the object itself.
    pub(super) fn origins(&self, set: &[u32], known: &Known<'_>) -> Option<Origins> {
        let only = match set {
            [] => Some(None),
            [only] => Some(Some(*only)),
            _ => None,
        };
        let (selections, _) = self.0.last()?;
        if *selections == 0 || self.0.iter().all(|(_, from)| Some(*from) == only) {
            return None;
        }
        let down = |number: &u32| known.origin(*number).down(1);
        let pieces = self.0.iter();
        Some(Origins::Known {
            here: set.iter().map(down).collect(),
            pieces: pieces
                .map(|(end, from)| (*end, from.as_ref().map(down)))
                .collect(),
        })
    }
}

/// The fragments whose groups would be deeper in each other than `room`, each with the one
/// around it that has the last group with room. What it asks for is from that then, as if it
/// did not have the directive. `None` if there is none.
///
/// This goes over the fields once more, and only for an object with more fragments than that.
pub(super) fn too_deep<'f>(
    fields: impl Iterator<Item = &'f Asked>,
    here: &[u32],
    known: &Known<'_>,
    room: usize,
) -> Option<Vec<u32>> {
    if known.all.len() <= room {
        return None;
    }
    let mut covers = Covers::new(known);
    let mut has_group = vec![false; known.all.len()];
    for asked in fields {
        let set = covers.set_of(asked, known).filter(|set| *set != here);
        if let Some([only]) = set.as_deref() {
            has_group[*only as usize] = true;
        }
    }
    // For each fragment, how deep the nearest group is that it has or is in, and whose it is.
    let mut nearest = Vec::<(usize, u32)>::with_capacity(known.all.len());
    let mut instead: Vec<u32> = (0..).take(known.all.len()).collect();
    let mut is_any = false;
    for (number, (_, around)) in (0..).zip(&known.all) {
        let around = around.map_or((0, number), |around| nearest[around as usize]);
        nearest.push(match (has_group[number as usize], around) {
            (false, around) => around,
            (true, (depth, last)) if depth >= room => {
                instead[number as usize] = last;
                is_any = true;
                around
            }
            (true, (depth, _)) => (depth + 1, number),
        });
    }
    is_any.then_some(instead)
}

/// The groups of an object.
pub(super) struct Sets<T> {
    /// The fragments that the object is resolved for.
    pub(super) here: Vec<u32>,
    /// The fragments of each, and its fields.
    pub(super) groups: Vec<(Vec<u32>, Vec<T>)>,
    /// Each with the one that is to have it. That one comes later.
    pub(super) order: Vec<(usize, Option<usize>)>,
}

/// Parts the fields that are there at once from those in groups. The object is resolved for
/// the fragments in `here`, if not for more. They are in order.
pub(super) fn split<T>(
    fields: Vec<T>,
    here: Vec<u32>,
    known: &Known<'_>,
    asked: impl Fn(&T) -> &Asked,
) -> (Vec<T>, Sets<T>) {
    let mut covers = Covers::new(known);
    let mut at_once = Vec::with_capacity(fields.len());
    let mut groups = Vec::<(Vec<u32>, Vec<T>)>::new();
    let mut places = HashMap::<Vec<u32>, usize>::default();
    for field in fields {
        match covers.set_of(asked(&field), known) {
            Some(set) if set != here => {
                let place = *places.entry(set).or_insert_with_key(|set| {
                    groups.push((set.clone(), Vec::new()));
                    groups.len() - 1
                });
                groups[place].1.push(field);
            }
            _ => at_once.push(field),
        }
    }

    // A group of one fragment is in that of the next one around it that has such a group.
    // There is no use in it before that is sent.
    let mut own: Vec<Option<usize>> = vec![None; known.all.len()];
    let mut order = Vec::with_capacity(groups.len());
    for (place, (set, _)) in groups.iter().enumerate() {
        match **set {
            [only] => own[only as usize] = Some(place),
            _ => order.push((place, None)),
        }
    }
    let mut nearest: Vec<Option<usize>> = Vec::with_capacity(own.len());
    let mut nested = Vec::new();
    for (own, (_, around)) in own.into_iter().zip(&known.all) {
        let around = around.and_then(|around| nearest[around as usize]);
        nested.extend(own.map(|place| (place, around)));
        nearest.push(own.or(around));
    }
    order.extend(nested.into_iter().rev());
    let sets = Sets {
        here,
        groups,
        order,
    };
    (at_once, sets)
}

/// Finds which fragments are in others. Each is looked at once for a field.
struct Covers {
    round: u32,
    /// The round in which a fragment was in the set, or in one of that.
    covered: Vec<u32>,
    /// The round in which it was not, and neither was one around it.
    passed: Vec<u32>,
}

impl Covers {
    fn new(known: &Known<'_>) -> Self {
        Self {
            round: 0,
            covered: vec![0; known.all.len()],
            passed: vec![0; known.all.len()],
        }
    }

    /// The fragments that a field is for, `None` if it is asked for at once.
    fn set_of(&mut self, asked: &Asked, known: &Known<'_>) -> Option<Vec<u32>> {
        if asked.0.is_empty() {
            return None;
        }
        self.round += 1;
        let mut set = Vec::new();
        for (_, from) in &asked.0 {
            let number = (*from)?;
            if self.covered[number as usize] != self.round {
                self.covered[number as usize] = self.round;
                set.push(number);
            }
        }
        if set.len() > 1 {
            set.retain(|number| !self.is_covered(*number, known));
            set.sort_unstable();
        }
        Some(set)
    }

    /// Whether one around the fragment is in the set.
    fn is_covered(&mut self, number: u32, known: &Known<'_>) -> bool {
        let mut next = known.around(number);
        while let Some(around) = next {
            if self.covered[around as usize] == self.round {
                break;
            }
            if std::mem::replace(&mut self.passed[around as usize], self.round) == self.round {
                return false;
            }
            next = known.around(around);
        }
        let Some(end) = next else {
            return false;
        };
        // So are those between them.
        let mut next = known.around(number);
        while let Some(around) = next.filter(|around| *around != end) {
            self.covered[around as usize] = self.round;
            next = known.around(around);
        }
        true
    }
}
