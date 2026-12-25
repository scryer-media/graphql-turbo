//! What the executor worked out about a selection set, kept with it so that a
//! query run again does not have to be worked out again.

use std::{
    fmt,
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
    },
};

use graphql_turbo_value::Key;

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
    plan: Plan,
    next: OnceLock<Box<Node>>,
}

/// How a selection set runs on objects of one type: its fields in order, with
/// fragments taken apart and fields that were selected twice made one.
pub struct Plan {
    /// The object's type.
    pub type_name: Box<str>,
    /// Stands for the table of the object's fields, which every slot counts in.
    pub table: usize,
    /// What to write, in order.
    pub fields: Vec<PlannedField>,
    /// [`IMMEDIATE`] or [`IMMEDIATE_CHECKED`] if every field may be written without
    /// waiting, and without calling a resolver. Turns to [`NOT_IMMEDIATE`] for good
    /// when one could not be, since the next object is likely the same.
    pub immediate: AtomicU8,
    /// Whether the length of the response is looked at after each field.
    pub is_checked: bool,
    /// How many bytes to make room for: about what the last objects took.
    pub size: AtomicUsize,
    /// The same for the futures of its resolvers, if more than one had to wait.
    pub futures: AtomicUsize,
    /// How many fields need more than writing what the object holds.
    pub slots: usize,
    /// How many fields are [plain](PlannedField::is_plain).
    pub plain: usize,
    /// Whether one of the fields is a [`Source::Batch`].
    pub batches: bool,
    /// Whether one of the fields is a [`Source::Quick`] or a [`Source::Ready`].
    pub calls: bool,
    /// See [`Plan::settled`]. Zero as long as it is not known, then [`SETTLED`]
    /// or [`WAITS`].
    pub settled: AtomicU8,
    /// Whether an object inside one of these had to wait. Turns true for good
    /// when one had to, since the next one is likely the same.
    pub nested_waits: AtomicBool,
    /// Whether a resolver had to wait for something. Turns true for good, like
    /// the one before.
    pub waits: AtomicBool,
}

pub const NOT_IMMEDIATE: u8 = 0;
pub const IMMEDIATE: u8 = 1;
/// The same for a plan that [is checked](Plan::is_checked).
pub const IMMEDIATE_CHECKED: u8 = 2;

const SETTLED: u8 = 1;
const WAITS: u8 = 2;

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
    /// a part, then of a part in that one, and so on.
    pub parts: Box<[u16]>,
    /// Stands for the table the slot in `source` counts in.
    pub table: usize,
    /// Whether the field has a guard.
    pub guard: bool,
    /// Whether the field may be `null`: then it is when there is an error in
    /// it, and otherwise the object it is in fails with it.
    pub nullable: bool,
    /// How many types of objects there may be in it: those that the type it has
    /// in the schema stands for. Zero if there is no telling, as for a Rust type
    /// that is not from the macros and may give any object.
    pub types: usize,
}

impl Plan {
    /// Whether nothing in such an object has to wait, whatever its resolvers
    /// return. `None` as long as some type that may be in it was not seen.
    ///
    /// Only fields count whose Rust types are sure to give objects of the types
    /// that the schema tells. The plans of these are with its selection set.
    #[inline]
    pub fn settled(&self) -> Option<bool> {
        // It stands for nothing but itself.
        match self.settled.load(Ordering::Relaxed) {
            SETTLED => Some(true),
            WAITS => Some(false),
            _ => self.settle(),
        }
    }

    #[inline(never)]
    fn settle(&self) -> Option<bool> {
        let mut all = Some(true);
        for field in &self.fields {
            match field.settled() {
                Some(true) => {}
                Some(false) => {
                    all = Some(false);
                    break;
                }
                None => all = None,
            }
        }
        if let Some(all) = all {
            let all = if all { SETTLED } else { WAITS };
            self.settled.store(all, Ordering::Relaxed);
        }
        all
    }
}

impl PlannedField {
    /// The same for what is in one of the fields.
    #[must_use]
    pub fn settled(&self) -> Option<bool> {
        match self.source {
            Source::Typename | Source::Now(_) | Source::Quick(_) => return Some(true),
            Source::Ready(_) | Source::Nested(_) if self.types > 0 => {}
            _ => return Some(false),
        }
        let plans = &self.field.node.selection_set.node.plans;
        let mut all = Some(true);
        let mut types = 0;
        for (at, plan) in plans.iter().enumerate() {
            // Two Rust types may share a name.
            let seen = plans
                .iter()
                .take(at)
                .any(|it| it.type_name == plan.type_name);
            types += usize::from(!seen);
            match plan.settled() {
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
            && !self.guard
            && self.field.node.directives.is_empty()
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
    /// The object does not have it.
    Unknown,
}

impl Plans {
    fn iter(&self) -> impl Iterator<Item = &Plan> {
        let first = self.first.get();
        std::iter::successors(first, |node| node.next.get()).map(|node| &node.plan)
    }

    /// The plan made for a table.
    #[inline]
    #[must_use]
    pub fn of_table(&self, table: usize) -> Option<&Plan> {
        let mut slot = &self.first;
        loop {
            let node = slot.get()?;
            if node.plan.table == table {
                return Some(&node.plan);
            }
            slot = &node.next;
        }
    }

    /// The plan for objects of a type, made with `build` the first time.
    ///
    /// # Errors
    ///
    /// Fails if `build` does, and keeps nothing.
    pub fn get_or_build<E>(
        &self,
        table: usize,
        build: impl FnOnce() -> Result<Plan, E>,
    ) -> Result<&Plan, E> {
        let mut slot = &self.first;
        let mut build = Some(build);
        let mut made = None;
        loop {
            if let Some(node) = slot.get() {
                // Two Rust types may share a name, but then not their table.
                if node.plan.table == table {
                    return Ok(&node.plan);
                }
                slot = &node.next;
                continue;
            }
            if let Some(build) = build.take() {
                made = Some(Box::new(Node {
                    plan: build()?,
                    next: OnceLock::new(),
                }));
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
            type_name: type_name.into(),
            table,
            fields: Vec::new(),
            immediate: AtomicU8::new(IMMEDIATE),
            is_checked: false,
            size: AtomicUsize::new(0),
            futures: AtomicUsize::new(0),
            slots: 0,
            plain: 0,
            batches: false,
            calls: false,
            settled: AtomicU8::new(0),
            nested_waits: AtomicBool::new(false),
            waits: AtomicBool::new(false),
        })
    }

    #[test]
    fn a_plan_is_made_once_per_type() {
        let plans = Plans::default();
        let first = plans.get_or_build(0, || plan("A", 0)).unwrap();
        plans.get_or_build(1, || plan("B", 1)).unwrap();
        let again = plans.get_or_build(0, || Err(())).unwrap();
        assert!(std::ptr::eq(first, again));
        assert!(plans.get_or_build(1, || Err(())).is_ok());
        assert!(plans.get_or_build(2, || Err(())).is_err());
        assert!(plans.clone().get_or_build(0, || Err(())).is_err());
    }

    fn field(source: Source, types: usize) -> PlannedField {
        let operation = crate::parse_query("{ a { b } }").unwrap();
        let (_, operation) = operation.operations.iter().next().unwrap();
        let Selection::Field(field) = &operation.node.selection_set.node.items[0].node else {
            panic!("it is a field");
        };
        PlannedField {
            key: Key::new("a"),
            source,
            parts: Box::default(),
            table: 0,
            guard: false,
            nullable: false,
            types,
            field: field.clone(),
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
            .get_or_build(0, || with("A", 0, vec![field(Source::Quick(0), 0)]))
            .unwrap();
        assert_eq!(outer.settled(), None);
        // Another Rust type of the same name does not count.
        plans.get_or_build(1, || plan("A", 1)).unwrap();
        assert_eq!(outer.settled(), None);
        plans.get_or_build(2, || plan("B", 2)).unwrap();
        assert_eq!(outer.settled(), Some(true));

        let outer = with("Query", 9, vec![field(Source::Nested(0), 2)]).unwrap();
        inside(&outer.fields[0])
            .get_or_build(0, || with("A", 0, vec![field(Source::Call(0), 0)]))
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
                        plans.get_or_build(number, || plan(&other, number)).unwrap();
                        std::ptr::from_ref(plans.get_or_build(0, || plan("A", 0)).unwrap()) as usize
                    })
                })
                .collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert!(seen.windows(2).all(|pair| pair[0] == pair[1]));
    }
}
