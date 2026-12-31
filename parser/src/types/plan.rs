// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the executor worked out about a selection set, kept with it so that a
//! query run again does not have to be worked out again.

use std::{
    borrow::Cow,
    fmt,
    ops::Deref,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
};

use graphql_turbo_value::__private::Key;

use super::Field;
use crate::Positioned;

/// The plans of one selection set: one per type of object it was run on.
///
/// They are not part of the query, so a copy starts without any.
#[derive(Default)]
pub struct Plans {
    first: OnceLock<Box<Node>>,
}

struct Node {
    /// [`Plan::table`], to pass by the others without a look at them.
    table: usize,
    counted: Counted,
    entry: Entry,
    next: OnceLock<Box<Node>>,
}

// Each field and each fragment of a query has one of these, with a plan or without.
const _: () = assert!(size_of::<Plans>() == size_of::<OnceLock<Box<Node>>>());

/// What a plan was counted as by the request that made it, for the others that run it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counted {
    /// The fields that are planned.
    pub fields: u32,
    /// The selections that were copied to make one selection set of several.
    pub merged: u32,
}

enum Entry {
    Plan(Made),
    /// Which fragments the selections are from, if not all are from one. This is before the
    /// plans, as few selections have it and each field of a query has a place for plans. It
    /// is a part of what is asked for, so a copy has it too.
    #[cfg(feature = "incremental-delivery")]
    Origins(Arc<Origins>),
}

impl Node {
    fn new(table: usize, counted: Counted, entry: Entry) -> Box<Self> {
        Box::new(Self {
            table,
            counted,
            entry,
            next: OnceLock::new(),
        })
    }

    #[inline]
    fn plan(&self) -> Option<&Made> {
        match &self.entry {
            Entry::Plan(plan) => Some(plan),
            #[cfg(feature = "incremental-delivery")]
            Entry::Origins(_) => None,
        }
    }

    #[cfg(feature = "incremental-delivery")]
    fn of_origins(origins: Arc<Origins>) -> Box<Self> {
        // No table is there.
        Self::new(0, Counted::default(), Entry::Origins(origins))
    }
}

/// A plan, and who has it.
pub enum Made {
    /// The one selection set.
    Here(Plan),
    /// All places that only spread the same fragment.
    Shared(Arc<Plan>),
}

impl Deref for Made {
    type Target = Plan;

    fn deref(&self) -> &Plan {
        match self {
            Self::Here(plan) => plan,
            Self::Shared(plan) => plan,
        }
    }
}

/// How a selection set runs on objects of one type: its fields in order, with
/// fragments taken apart and fields that were selected twice made one.
pub struct Plan {
    /// The object's type.
    pub type_name: Cow<'static, str>,
    /// Stands for the table of the object's fields, which every slot counts in.
    pub table: usize,
    /// What to write, in order.
    pub fields: Vec<PlannedField>,
    /// [`IMMEDIATE`] or another one of these if every field may be written without
    /// waiting, and without calling a resolver. Turns to [`NOT_IMMEDIATE`] for good
    /// when one could not be, since the next object is likely the same.
    pub immediate: AtomicU8,
    /// Whether the length of the response is looked at after each field.
    pub is_checked: bool,
    /// How many bytes the keys of the fields take.
    pub keys: usize,
    /// How many bytes to make room for: about what the last objects took.
    pub size: AtomicUsize,
    /// The same for the futures of its resolvers, if more than one had to wait.
    pub futures: AtomicUsize,
    /// The same for the text of the fields that are there before one that waits.
    pub beside: AtomicUsize,
    /// How many fields need more than writing what the object holds.
    pub slots: usize,
    /// How many fields are [plain](PlannedField::is_plain).
    pub plain: usize,
    /// Whether one of the fields is a [`Source::Batch`].
    pub batches: bool,
    /// Whether one of the fields is a [`Source::Quick`] or a [`Source::Ready`].
    pub calls: bool,
    /// See [`Plan::settled`].
    pub settled: Settled,
    /// Whether an object inside one of these had to wait. Turns true for good
    /// when one had to, since the next one is likely the same.
    pub nested_waits: AtomicBool,
    /// How many of these had to wait at once after there was a text for the others. Goes
    /// up for good, like the one before.
    pub waits: AtomicU32,
    /// See [`Plan::groups`]. Most have none, and then it is no more than a pointer.
    #[cfg(feature = "incremental-delivery")]
    pub later: Option<Box<Later>>,
}

// Each object of a request has one at hand, so nothing is added to it unawares.
#[cfg(all(
    target_pointer_width = "64",
    not(feature = "incremental-delivery"),
    not(feature = "grow-stack")
))]
const _: () = assert!(size_of::<Plan>() == 128);

/// The directives that leave what they are on for later.
#[cfg(feature = "incremental-delivery")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaterDirective {
    /// For a fragment.
    Defer,
    /// For the items of a list.
    Stream,
}

#[cfg(feature = "incremental-delivery")]
impl LaterDirective {
    /// The one of a name, if it is one of these.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "defer" => Some(Self::Defer),
            "stream" => Some(Self::Stream),
            _ => None,
        }
    }

    /// The name it has in a query.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Defer => "defer",
            Self::Stream => "stream",
        }
    }
}

/// What is resolved once the text of an object is there.
#[cfg(feature = "incremental-delivery")]
pub struct Later {
    /// The labels of the fragments with `@defer` that the object itself has. The client may
    /// be told of each, also if only an object further down has something of it.
    pub labels: Vec<Option<Arc<str>>>,
    /// Those of the object, in the order of the query.
    pub groups: Vec<Group>,
    /// How many fragments the groups have, all of them together.
    pub links: usize,
    /// How many of the groups are in each other at most.
    pub depth: usize,
    /// See [`Later::with_room`]: for no room, and for each that is less than all.
    with_less: OnceLock<Box<Places>>,
}

/// A plan for each room that is less than all, with what it was counted as.
#[cfg(feature = "incremental-delivery")]
type Places = [OnceLock<Box<(Plan, Counted)>>; Later::MOST_IN_EACH_OTHER];

#[cfg(feature = "incremental-delivery")]
impl Later {
    /// How many parts of an answer are in each other at most: groups of fields and streams.
    /// Each is polled by the one that it is in, so they are on the stack together, with the
    /// fields between them. `limit_nested_selections` lets a query have many more of them. A
    /// client has to be ready for fields that come sooner than it asked, so none is an error.
    ///
    /// Without optimizations each takes up to 18 KiB of the stack.
    pub const MOST_IN_EACH_OTHER: usize = 16;

    /// The memory for the places of [`with_room`](Self::with_room).
    pub const PLACES: usize = size_of::<Places>();

    /// With the plans of the groups.
    #[must_use]
    pub fn new(labels: Vec<Option<Arc<str>>>, groups: Vec<Group>) -> Self {
        let inside = groups.iter().map(|group| match &group.plan.later {
            Some(later) => later.depth.saturating_add(1),
            None => 1,
        });
        Self {
            depth: inside.max().unwrap_or(0),
            links: groups.iter().map(|group| group.fragments.len()).sum(),
            labels,
            groups,
            with_less: OnceLock::new(),
        }
    }

    /// The plan of the same object with groups that are at most `room` deep in each other,
    /// made with `build` the first time. That is less than
    /// [`MOST_IN_EACH_OTHER`](Self::MOST_IN_EACH_OTHER). Without any, nothing is left for
    /// later.
    ///
    /// # Errors
    ///
    /// Fails if `build` does, and keeps nothing.
    pub fn with_room<E>(
        &self,
        room: usize,
        build: impl FnOnce() -> Result<(Plan, Counted), E>,
    ) -> Result<&(Plan, Counted), E> {
        let plans = self.with_less.get_or_init(Box::default);
        let place = &plans[room.min(Self::MOST_IN_EACH_OTHER - 1)];
        if let Some(plan) = place.get() {
            return Ok(plan);
        }
        #[cfg_attr(not(feature = "grow-stack"), allow(unused_mut))]
        let mut plan = build()?;
        #[cfg(feature = "grow-stack")]
        plan.0.find_nests();
        Ok(place.get_or_init(|| Box::new(plan)))
    }
}

/// The fields of an object that the same fragments with `@defer` ask for. So each field is
/// in one group, and is resolved once.
#[cfg(feature = "incremental-delivery")]
pub struct Group {
    /// The fragments, none of which is in another one of them.
    pub fragments: Vec<Origin>,
    /// Its fields.
    pub plan: Plan,
}

#[cfg(feature = "incremental-delivery")]
impl Group {
    #[must_use]
    /// A group of what these fragments ask for.
    pub fn new(fragments: Vec<Origin>, plan: Plan) -> Self {
        #[cfg(feature = "grow-stack")]
        let mut plan = plan;
        #[cfg(feature = "grow-stack")]
        plan.find_nests();
        Self { fragments, plan }
    }
}

/// A fragment with `@defer` as it is asked of one object. There is one of these for a plan,
/// so its address tells it from others.
#[cfg(feature = "incremental-delivery")]
pub struct Deferred {
    /// What the query calls it.
    pub label: Option<Arc<str>>,
    /// The one that it is in, as seen from its own object. Without one it is in whatever
    /// the object is resolved for.
    pub parent: Option<Origin>,
}

/// A fragment with `@defer` as an object sees it whose selections are from it.
#[cfg(feature = "incremental-delivery")]
#[derive(Clone)]
pub struct Origin {
    /// Which one it is.
    pub fragment: Arc<Deferred>,
    /// How many fields there are from the fragment's object to this one.
    pub up: u32,
}

#[cfg(feature = "incremental-delivery")]
impl Origin {
    /// The same fragment as an object sees it that is so many fields further down.
    #[must_use]
    pub fn down(&self, levels: u32) -> Self {
        Self {
            fragment: self.fragment.clone(),
            up: self.up + levels,
        }
    }
}

/// Which fragments with `@defer` selections are from.
#[cfg(feature = "incremental-delivery")]
pub enum Origins {
    /// They may be from several.
    Known {
        /// Those that the object is resolved for. None if it is not for them alone.
        here: Vec<Origin>,
        /// The selections in order: up to where each piece goes, and what it is from.
        /// Without a fragment it is from what the object is resolved for.
        pieces: Vec<(usize, Option<Origin>)>,
    },
    /// It does not matter, as no fragment in there is left for later.
    AtOnce,
}

/// Nothing is known of the plan yet, or a field has to be waited for.
pub const NOT_IMMEDIATE: u8 = 0;
/// No field of the plan has to be waited for.
pub const IMMEDIATE: u8 = 1;
/// The same for a plan that [is checked](Plan::is_checked).
pub const IMMEDIATE_CHECKED: u8 = 2;
/// The same for an object that holds all of its fields, which are numbers, booleans or
/// `null`. They are written many at a time, whether the plan is checked or not.
pub const IMMEDIATE_NUMBERS: u8 = 3;
/// The same for one that has texts and other values among them.
pub const IMMEDIATE_MIXED: u8 = 4;
/// Whether nothing in an object, or in a field, has to wait. It says so of the types,
/// not of an object: whether a resolver may wait is in its [`Source`], which is set when
/// the plan is made. So the answer is one of these for good:
///
/// - It never waits: every field is written or has a resolver that returns at once, and
///   so has every type of object there may be in it. Then the object is written in one
///   go, its resolvers are called on the way, and nothing is ever polled.
/// - It may wait, as some field has another source. Then each object has the futures of
///   its own fields, whether they wait in the end or not.
///
/// It is not known as long as a type was not seen that the schema has there. That is
/// taken for the second, which is right for all objects, so a type that comes late, or
/// an answer that is found late, costs time and nothing else.
///
/// An object is asked about once, before the first of its resolvers is called, and does
/// what the answer says to its end. What other requests find meanwhile is for the
/// objects after it. So no object goes from the first to the second, and no field is
/// left out or resolved twice. This holds because no two Rust types of one name are in a
/// schema, but for those it was told to allow, which have no [`PlannedField::types`].
/// Whoever writes an object in one go still has to refuse what waits after all, with an
/// error, rather than to start over.
///
/// Types that never come, as in a list that is always empty, would make every object
/// look through all plans again. So it is only looked for the first time that it is
/// asked, the second, the fourth and so on.
#[derive(Debug, Default)]
pub struct Settled {
    /// Zero as long as it is not known, then [`SETTLED`] or [`WAITS`].
    state: AtomicU8,
    asked: AtomicU32,
    /// See [`Plan::nests`].
    #[cfg(feature = "grow-stack")]
    nests: bool,
}

const SETTLED: u8 = 1;
const WAITS: u8 = 2;

impl Settled {
    /// For an object that is not done when its text is.
    #[cfg(feature = "incremental-delivery")]
    #[must_use]
    pub fn waits() -> Self {
        Self {
            state: AtomicU8::new(WAITS),
            asked: AtomicU32::new(0),
            #[cfg(feature = "grow-stack")]
            nests: false,
        }
    }

    #[inline]
    fn get(&self, look: impl FnOnce() -> Option<bool>) -> Option<bool> {
        match self.state.load(Ordering::Relaxed) {
            SETTLED => Some(true),
            WAITS => Some(false),
            _ => {
                // Which of two threads was first does not matter.
                let asked = self.asked.load(Ordering::Relaxed).wrapping_add(1);
                self.asked.store(asked, Ordering::Relaxed);
                if asked.is_power_of_two() {
                    self.find(look)
                } else {
                    None
                }
            }
        }
    }

    /// The same without counting. What looks for something greater asks this, or it
    /// would take longer with every level.
    fn find(&self, look: impl FnOnce() -> Option<bool>) -> Option<bool> {
        match self.state.load(Ordering::Relaxed) {
            SETTLED => Some(true),
            WAITS => Some(false),
            _ => {
                let found = look()?;
                let state = if found { SETTLED } else { WAITS };
                self.state.store(state, Ordering::Relaxed);
                Some(found)
            }
        }
    }
}

/// One field of a [`Plan`].
pub struct PlannedField {
    /// The field as the query has it, with the selections of every place it was
    /// selected in.
    pub field: Positioned<Field>,
    /// The JSON before its value: a comma and the key.
    pub key: Key,
    /// How to get its value.
    pub source: Source,
    /// Which part of the object has the field, when it is in one: the number of
    /// a part, then of a part in that one, and so on. Of a [`Source::Flattened`] it is the
    /// number of the resolver that returns what has the field, if that is known.
    pub parts: Box<[u16]>,
    /// Whether that is not where the field before it is, or for the first field not
    /// the object itself. Who writes one after the other goes to a part once then.
    pub moves: bool,
    /// Stands for the table the slot in `source` counts in.
    pub table: usize,
    /// The guards that are asked before the field.
    pub guards: Guards,
    /// Whether the field may be `null`: then it is when there is an error in
    /// it, and otherwise the object it is in fails with it.
    pub nullable: bool,
    /// Whether it has arguments that its resolver may read, or there is no telling.
    pub takes: bool,
    /// How many types of objects there may be in it: those that the type it has
    /// in the schema stands for. Zero if there is no telling, as for a Rust type
    /// that is not from the macros and may give any object.
    pub types: u32,
    /// See [`PlannedField::settled`].
    pub settled: Settled,
    /// Which extensions of the schema do not want to be told of the field. Half of
    /// the bits say which were asked.
    pub unwanted: AtomicU64,
    /// Whether it has a [`LaterDirective::Stream`], which says how its list is sent.
    #[cfg(feature = "incremental-delivery")]
    pub is_streamed: bool,
}

// Each object goes over these. With one word more it takes longer for every field.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<PlannedField>() <= 216);

#[cfg(feature = "grow-stack")]
impl Made {
    /// Sets [`Plan::nests`]. A plan that others have as well was here before.
    fn with_nests(mut self) -> Self {
        let plan = match &mut self {
            Self::Here(plan) => Some(plan),
            Self::Shared(plan) => Arc::get_mut(plan),
        };
        if let Some(plan) = plan {
            plan.find_nests();
        }
        self
    }
}

impl Plan {
    /// The labels in [`Later`].
    #[cfg(feature = "incremental-delivery")]
    pub fn labels(&self) -> impl Iterator<Item = Option<&str>> {
        let labels = self.later.iter().flat_map(|later| &later.labels);
        labels.map(Option::as_deref)
    }

    /// What comes after the rest of the object.
    #[cfg(feature = "incremental-delivery")]
    #[must_use]
    pub fn groups(&self) -> &[Group] {
        self.later.as_deref().map_or(&[], |later| &later.groups)
    }

    #[cfg(feature = "grow-stack")]
    fn find_nests(&mut self) {
        let nests = |field: &PlannedField| !field.field.node.selection_set.node.items.is_empty();
        self.settled.nests = self.fields.iter().any(nests);
        // The groups are resolved inside of the object too.
        #[cfg(feature = "incremental-delivery")]
        {
            self.settled.nests |= !self.groups().is_empty();
        }
    }

    /// Whether one of the fields has selections, so that there may be a level more. Known
    /// of each plan that a selection set has.
    #[cfg(feature = "grow-stack")]
    #[inline(always)]
    #[must_use]
    pub fn nests(&self) -> bool {
        self.settled.nests
    }

    /// Whether nothing in such an object has to wait, whatever its resolvers
    /// return. `None` as long as some type that may be in it was not seen.
    ///
    /// Only fields count whose Rust types are sure to give objects of the types
    /// that the schema tells. The plans of these are with its selection set.
    #[inline]
    pub fn settled(&self) -> Option<bool> {
        self.settled.get(|| self.settle())
    }

    #[inline(never)]
    fn settle(&self) -> Option<bool> {
        let mut all = Some(true);
        for field in &self.fields {
            match field.find_settled() {
                Some(true) => {}
                Some(false) => return Some(false),
                None => all = None,
            }
        }
        all
    }
}

impl PlannedField {
    /// The same for what is in one of the fields.
    #[inline]
    #[must_use]
    pub fn settled(&self) -> Option<bool> {
        self.at_once()
            .unwrap_or_else(|| self.settled.get(|| self.settle()))
    }

    fn find_settled(&self) -> Option<bool> {
        self.at_once()
            .unwrap_or_else(|| self.settled.find(|| self.settle()))
    }

    /// What there is to say without a look at the plans in it, if that is enough.
    #[inline]
    fn at_once(&self) -> Option<Option<bool>> {
        match self.source {
            Source::Typename | Source::Now(_) | Source::Quick(_) => Some(Some(true)),
            Source::Ready(_) | Source::Nested(_) if self.types > 0 => None,
            _ => Some(Some(false)),
        }
    }

    #[inline(never)]
    fn settle(&self) -> Option<bool> {
        let plans = &self.field.node.selection_set.node.plans;
        let mut all = Some(true);
        let mut types = 0_u32;
        for (at, plan) in plans.iter().enumerate() {
            // Two Rust types may share a name.
            let seen = plans
                .iter()
                .take(at)
                .any(|it| it.type_name == plan.type_name);
            types = types.saturating_add(u32::from(!seen));
            match plan.settled.find(|| plan.settle()) {
                Some(true) => {}
                Some(false) => return Some(false),
                None => all = None,
            }
        }
        if types < self.types { None } else { all }
    }

    /// Whether all there is to do is to call a resolver: there is no guard to
    /// ask, and no directive to run.
    #[must_use]
    pub fn is_plain(&self) -> bool {
        matches!(self.source, Source::Call(_) | Source::Ready(_))
            && self.guards.is_none()
            && self.field.node.directives.is_empty()
    }
}

/// Whether a guard is asked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Asked {
    /// There is none.
    #[default]
    No,
    /// It does not look at the object. A [`Source::Batch`] asks it once for all objects.
    Once,
    /// It may look at the object, so it is asked for each.
    Each,
}

impl Asked {
    const fn from_bits(bits: u8) -> Self {
        match bits & 0b11 {
            0 => Self::No,
            1 => Self::Once,
            _ => Self::Each,
        }
    }
}

/// The guards that are asked before a field, one after the other: that of the object, which
/// is for all of its fields, that of the `ComplexObject` impl that has the field, which is
/// for all fields in it, and that of the field itself. All of them have to agree, and the
/// first that does not is the last one that is asked.
///
/// It is one number, with two bits for each, so that a field without a guard costs one
/// look at whether it is zero.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Guards(u8);

impl Guards {
    /// Of a field that nothing guards.
    pub const NONE: Self = Self(0);

    const INPUTS: u8 = 1 << 6;

    /// These three, in the order in which they are asked.
    #[must_use]
    pub const fn new(object: Asked, complex: Asked, field: Asked) -> Self {
        Self(object as u8 | (complex as u8) << 2 | (field as u8) << 4)
    }

    /// Whether nothing guards the field.
    #[must_use]
    pub const fn is_none(self) -> bool {
        self.0 == 0
    }

    /// That of the object, of the impl and of the field.
    #[must_use]
    pub const fn all(self) -> [Asked; 3] {
        [
            Asked::from_bits(self.0),
            Asked::from_bits(self.0 >> 2),
            Asked::from_bits(self.0 >> 4),
        ]
    }

    /// The same with this one for the field itself.
    #[must_use]
    pub const fn with_field(self, field: Asked) -> Self {
        let [object, complex, _] = self.all();
        Self::new(object, complex, field).with_inputs(self.inputs())
    }

    /// Whether there are guards on fields of input objects that the arguments may have.
    /// They are asked after those of the object and of the impl, and before that of the
    /// field. They do not look at the object.
    #[must_use]
    pub const fn inputs(self) -> bool {
        self.0 & Self::INPUTS != 0
    }

    /// The same with these or without.
    #[must_use]
    pub const fn with_inputs(self, inputs: bool) -> Self {
        Self(match inputs {
            true => self.0 | Self::INPUTS,
            false => self.0 & !Self::INPUTS,
        })
    }

    /// Those that can be asked once for many objects, and those that are asked for each of
    /// them after that. The order stays as it is: what comes after one that is asked for
    /// each is as well, whether or not it looks at the object.
    #[must_use]
    pub const fn split(self) -> (Self, Self) {
        const NO: Asked = Asked::No;
        let inputs = self.inputs();
        match self.all() {
            [Asked::Each, ..] => (Self::NONE, self),
            [object, Asked::Each, field] => {
                let each = Self::new(NO, Asked::Each, field);
                (Self::new(object, NO, NO), each.with_inputs(inputs))
            }
            [object, complex, Asked::Each] => (
                Self::new(object, complex, NO).with_inputs(inputs),
                Self::new(NO, NO, Asked::Each),
            ),
            _ => (self, Self::NONE),
        }
    }
}

impl fmt::Debug for Guards {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut guards = f.debug_tuple("Guards");
        guards.field(&self.all());
        if self.inputs() {
            guards.field(&"inputs");
        }
        guards.finish()
    }
}

/// How to get the value of a field. The numbers are slots in the table of the
/// object, or of the part of it that has the field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// It is the name of the object's type.
    Typename,
    /// The object holds it, and it is written without waiting.
    Now(u16),
    /// The object holds it, but there are objects in it, which may have to wait.
    Nested(u16),
    /// The object holds it, but there is something to do first: ask a guard, or
    /// run a directive.
    Held(u16),
    /// It has a resolver that returns without waiting, and there is nothing in
    /// what it returns that could: no selections, no guard, no directives.
    Quick(u16),
    /// The same, but there are selections, so there may be objects in what it
    /// returns that have to wait.
    Ready(u16),
    /// It has a resolver.
    Call(u16),
    /// It has a resolver that takes many objects at once.
    Batch(u16),
    /// It has such a resolver, but is resolved for each object on its own.
    BatchOfOne(u16),
    /// If the object has it, then in something that another resolver returns.
    Flattened,
    /// It is one that every query object has, wherever that object is.
    OfQuery(QueryField),
    /// It was selected several times, and not in the same way. It is an error, as there
    /// is one value for all of them.
    Conflict(Difference),
    /// The object does not have it.
    Unknown,
}

/// What is not the same for two fields with one name in the response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Difference {
    /// They are different fields, with an alias.
    Name,
    /// The arguments.
    Arguments,
    /// The custom directives, or their order.
    Directives,
}

/// A field that every query object has, whatever its table says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryField {
    /// `__schema`.
    Schema,
    /// `__type`.
    Type,
    /// `_entities`, for federation.
    Entities,
    /// `_service`, for federation.
    Service,
}

impl QueryField {
    /// Whether it is about the schema, as all there is to ask for may be.
    #[must_use]
    pub fn is_introspection(self) -> bool {
        match self {
            Self::Schema | Self::Type => true,
            Self::Entities | Self::Service => false,
        }
    }
}

impl Plans {
    /// How many bytes each plan takes here beside itself, and so do the origins.
    pub const PLACE: usize = size_of::<Node>();

    /// Without plans, for selections that are not all from one fragment.
    #[cfg(feature = "incremental-delivery")]
    #[must_use]
    pub fn with_origins(origins: Origins) -> Self {
        Self {
            first: OnceLock::from(Node::of_origins(Arc::new(origins))),
        }
    }

    /// Without plans, for selections of which no fragment is left for later.
    #[cfg(feature = "incremental-delivery")]
    #[must_use]
    pub fn at_once() -> Self {
        Self::with_origins(Origins::AtOnce)
    }

    /// Which fragments the selections are from, if that is not one.
    #[cfg(feature = "incremental-delivery")]
    #[must_use]
    pub fn origins(&self) -> Option<&Origins> {
        self.shared_origins().map(|origins| &**origins)
    }

    #[cfg(feature = "incremental-delivery")]
    fn shared_origins(&self) -> Option<&Arc<Origins>> {
        match &self.first.get()?.entry {
            Entry::Origins(origins) => Some(origins),
            Entry::Plan(_) => None,
        }
    }

    fn iter(&self) -> impl Iterator<Item = &Plan> {
        let first = self.first.get();
        std::iter::successors(first, |node| node.next.get())
            .filter_map(|node| node.plan())
            .map(|plan| &**plan)
    }

    /// The plan made for a table.
    #[inline]
    #[must_use]
    pub fn of_table(&self, table: usize) -> Option<&Plan> {
        let mut slot = &self.first;
        loop {
            let node = slot.get()?;
            if node.table == table
                && let Some(plan) = node.plan()
            {
                return Some(plan);
            }
            slot = &node.next;
        }
    }

    /// What the plan made for a table was counted as.
    #[must_use]
    pub fn counted(&self, table: usize) -> Counted {
        let nodes = std::iter::successors(self.first.get(), |node| node.next.get());
        let mut nodes = nodes.filter(|node| node.table == table && node.plan().is_some());
        nodes
            .next()
            .map_or_else(Counted::default, |node| node.counted)
    }

    /// The plan for objects of a type, made with `build` the first time. It has to be a
    /// plan with that `table`.
    ///
    /// # Errors
    ///
    /// Fails if `build` does, and keeps nothing.
    pub fn get_or_build<E>(
        &self,
        table: usize,
        build: impl FnOnce() -> Result<(Made, Counted), E>,
    ) -> Result<&Made, E> {
        let mut slot = &self.first;
        let mut build = Some(build);
        let mut made = None;
        loop {
            if let Some(node) = slot.get() {
                // Two Rust types may share a name, but then not their table.
                if node.table == table
                    && let Some(plan) = node.plan()
                {
                    return Ok(plan);
                }
                slot = &node.next;
                continue;
            }
            if let Some(build) = build.take() {
                let (plan, counted) = build()?;
                #[cfg(feature = "grow-stack")]
                let plan = plan.with_nests();
                made = Some(Node::new(table, counted, Entry::Plan(plan)));
            }
            // Another request may have been faster, with this type or another
            // one: then go on from what it put here.
            if let Some(node) = made.take() {
                made = slot.set(node).err();
            }
        }
    }
}

impl Clone for Plans {
    fn clone(&self) -> Self {
        #[cfg(feature = "incremental-delivery")]
        if let Some(origins) = self.shared_origins() {
            return Self {
                first: OnceLock::from(Node::of_origins(origins.clone())),
            };
        }
        Self::default()
    }
}

impl fmt::Debug for Plans {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Plans")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Selection;

    fn plan(type_name: &str, table: usize) -> Result<Plan, ()> {
        Ok(Plan {
            type_name: type_name.to_owned().into(),
            table,
            fields: Vec::new(),
            immediate: AtomicU8::new(IMMEDIATE),
            is_checked: false,
            keys: 0,
            size: AtomicUsize::new(0),
            futures: AtomicUsize::new(0),
            beside: AtomicUsize::new(0),
            slots: 0,
            plain: 0,
            batches: false,
            calls: false,
            settled: Settled::default(),
            nested_waits: AtomicBool::new(false),
            waits: AtomicU32::new(0),
            #[cfg(feature = "incremental-delivery")]
            later: None,
        })
    }

    fn here(plan: Result<Plan, ()>) -> Result<(Made, Counted), ()> {
        plan.map(|plan| (Made::Here(plan), Counted::default()))
    }

    #[test]
    fn a_plan_is_made_once_per_type() {
        let plans = Plans::default();
        let first = plans.get_or_build(0, || here(plan("A", 0))).unwrap();
        plans.get_or_build(1, || here(plan("B", 1))).unwrap();
        let again = plans.get_or_build(0, || Err(())).unwrap();
        assert!(std::ptr::eq(first, again));
        assert!(plans.get_or_build(1, || Err(())).is_ok());
        assert!(plans.get_or_build(2, || Err(())).is_err());
        assert!(plans.clone().get_or_build(0, || Err(())).is_err());
    }

    fn field(source: Source, types: u32) -> PlannedField {
        let operation = crate::parse_query("{ a { b } }").unwrap();
        let (_, operation) = operation.operations.iter().next().unwrap();
        let Selection::Field(field) = &operation.node.selection_set.node.items[0].node else {
            panic!("it is a field");
        };
        PlannedField {
            key: Key::new(&graphql_turbo_value::Name::new("a"), true),
            source,
            parts: Box::default(),
            moves: false,
            table: 0,
            guards: Guards::NONE,
            nullable: false,
            #[cfg(feature = "incremental-delivery")]
            is_streamed: false,
            takes: false,
            types,
            settled: Settled::default(),
            unwanted: AtomicU64::new(0),
            field: field.clone(),
        }
    }

    #[test]
    fn a_guard_stays_behind_one_that_is_asked_for_each_object() {
        use Asked::{Each, No, Once};
        let of = Guards::new;
        for (guards, once, each) in [
            (Guards::NONE, Guards::NONE, Guards::NONE),
            (of(Once, Once, Once), of(Once, Once, Once), Guards::NONE),
            (of(Once, No, Each), of(Once, No, No), of(No, No, Each)),
            (of(Each, No, Once), Guards::NONE, of(Each, No, Once)),
            (of(Once, Each, Once), of(Once, No, No), of(No, Each, Once)),
            (of(No, No, Once), of(No, No, Once), Guards::NONE),
        ] {
            assert_eq!(guards.split(), (once, each), "{guards:?}");
            // Those of the input fields are between that of the impl and that of the field.
            let is_before = !matches!(guards.all(), [Each, ..] | [_, Each, _]);
            let expected = (once.with_inputs(is_before), each.with_inputs(!is_before));
            assert_eq!(guards.with_inputs(true).split(), expected, "{guards:?}");
            assert_eq!(guards.with_inputs(true).all(), guards.all());
            assert_eq!(guards.with_inputs(true).with_inputs(false), guards);
        }
    }

    #[test]
    fn three_guards_in_one_number() {
        let all = [Asked::No, Asked::Once, Asked::Each];
        for object in all {
            for complex in all {
                for field in all {
                    let guards = Guards::new(object, complex, field);
                    assert_eq!(guards.all(), [object, complex, field]);
                    assert_eq!(guards.is_none(), guards.all() == [Asked::No; 3]);
                    let other = guards.with_field(Asked::Once);
                    assert_eq!(other.all(), [object, complex, Asked::Once]);
                }
            }
        }
    }

    fn with(type_name: &str, table: usize, fields: Vec<PlannedField>) -> Result<Plan, ()> {
        Ok(Plan {
            fields,
            ..plan(type_name, table)?
        })
    }

    fn inside(field: &PlannedField) -> &Plans {
        &field.field.node.selection_set.node.plans
    }

    #[test]
    fn whether_nothing_has_to_wait() {
        let settled = |fields| with("A", 0, fields).unwrap().settled();
        assert_eq!(settled(Vec::new()), Some(true));
        assert_eq!(
            settled(vec![field(Source::Quick(0), 0), field(Source::Now(1), 0)]),
            Some(true)
        );
        assert_eq!(
            settled(vec![field(Source::Quick(0), 0), field(Source::Call(1), 0)]),
            Some(false)
        );
        // Of a type that the schema does not have.
        assert_eq!(settled(vec![field(Source::Ready(0), 0)]), Some(false));
    }

    #[test]
    fn it_is_not_known_before_all_types_were_seen() {
        let outer = with("Query", 9, vec![field(Source::Ready(0), 2)]).unwrap();
        assert_eq!(outer.settled(), None);
        let plans = inside(&outer.fields[0]);
        plans
            .get_or_build(0, || here(with("A", 0, vec![field(Source::Quick(0), 0)])))
            .unwrap();
        // Another Rust type of the same name does not count.
        plans.get_or_build(1, || here(plan("A", 1))).unwrap();
        assert_eq!(outer.settled(), None);
        // It is not looked for the third time.
        assert_eq!(outer.settled(), None);
        plans.get_or_build(2, || here(plan("B", 2))).unwrap();
        assert_eq!(outer.settled(), Some(true));
    }

    #[test]
    fn it_is_looked_for_less_and_less_often() {
        let outer = with("Query", 9, vec![field(Source::Ready(0), 1)]).unwrap();
        for _ in 0..4 {
            assert_eq!(outer.settled(), None);
        }
        put(&outer, plan("A", 0).unwrap());
        // The next time is the eighth.
        for _ in 5..8 {
            assert_eq!(outer.settled(), None);
        }
        assert_eq!(outer.settled(), Some(true));
        assert_eq!(outer.settled(), Some(true));
    }

    #[test]
    fn a_deep_one_is_not_later() {
        let mut inner = plan("A", 0).unwrap();
        for table in 1..10 {
            let outer = with("A", table, vec![field(Source::Ready(0), 1)]).unwrap();
            put(&outer, inner);
            inner = outer;
        }
        assert_eq!(inner.settled(), Some(true));
    }

    /// Puts a plan into that of an object around it.
    fn put(outer: &Plan, inner: Plan) -> &Plan {
        let table = inner.table;
        inside(&outer.fields[0])
            .get_or_build(table, || here(Ok(inner)))
            .unwrap()
    }

    #[test]
    fn it_is_found_at_the_next_look_at_any_depth() {
        let one = |name, table| with(name, table, vec![field(Source::Ready(0), 1)]).unwrap();
        let outer = one("Query", 9);
        let deep = put(put(&outer, one("B", 1)), one("C", 2));
        for _ in 0..5 {
            assert_eq!(outer.settled(), None);
        }
        put(deep, plan("D", 3).unwrap());
        for _ in 6..8 {
            assert_eq!(outer.settled(), None);
        }
        assert_eq!(outer.settled(), Some(true));
    }

    #[test]
    fn one_type_that_waits_is_enough() {
        let outer = with("Query", 9, vec![field(Source::Nested(0), 2)]).unwrap();
        inside(&outer.fields[0])
            .get_or_build(0, || here(with("A", 0, vec![field(Source::Call(0), 0)])))
            .unwrap();
        assert_eq!(outer.settled(), Some(false));
    }

    #[test]
    fn threads_agree_on_the_plan() {
        let plans = Plans::default();
        let seen: Vec<usize> = std::thread::scope(|scope| {
            let threads: Vec<_> = (8..16)
                .map(|number| {
                    let plans = &plans;
                    scope.spawn(move || {
                        let other = format!("T{number}");
                        plans
                            .get_or_build(number, || here(plan(&other, number)))
                            .unwrap();
                        std::ptr::from_ref(plans.get_or_build(0, || here(plan("A", 0))).unwrap())
                            as usize
                    })
                })
                .collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert!(seen.windows(2).all(|pair| pair[0] == pair[1]));
    }

    /// They come before the plans, which are found all the same, and a copy has only them.
    #[test]
    #[cfg(feature = "incremental-delivery")]
    fn origins_are_kept_beside_the_plans() {
        let plans = Plans::at_once();
        assert!(plans.of_table(0).is_none());
        for table in 0..3 {
            let built = plans.get_or_build(table, || here(plan("A", table)));
            assert_eq!(built.map(|plan| plan.table), Ok(table));
        }
        let found = [0, 1, 2, 3].map(|table| plans.of_table(table).map(|plan| plan.table));
        assert_eq!(found, [Some(0), Some(1), Some(2), None]);
        assert_eq!(plans.iter().count(), 3);
        assert!(matches!(plans.origins(), Some(Origins::AtOnce)));

        let copy = plans.clone();
        assert!(matches!(copy.origins(), Some(Origins::AtOnce)));
        assert_eq!(copy.iter().count(), 0);
        assert!(Plans::default().origins().is_none());
    }
}
