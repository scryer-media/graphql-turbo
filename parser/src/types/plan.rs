//! What the executor worked out about a selection set, kept with it so that a
//! query run again does not have to be worked out again.

use std::{
    fmt,
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicUsize},
    },
};

use super::Field;
use crate::Positioned;

/// The plans of one selection set: one per type of object it was run on.
///
/// They are not part of the query, so a copy starts without any.
#[derive(Default)]
pub struct Plans {
    /// Stands for the response keys that lead here from the root of the query.
    pub route: u64,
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
    /// The fields the object can write without waiting, which [`Source::Now`]
    /// counts from.
    pub now_fields: &'static [&'static str],
    /// What to write, in order.
    pub fields: Vec<PlannedField>,
    /// Set when both `__typename` and `id` are selected: stands for the type and
    /// the route.
    pub entity: Option<u64>,
    /// Whether every field may be written without waiting. Turns false for good
    /// when one could not be, since the next object is likely the same.
    pub immediate: AtomicBool,
    /// How many bytes to make room for: about what the last objects took.
    pub size: AtomicUsize,
    /// How many fields need more than writing what the object holds.
    pub slots: usize,
    /// Whether one of the fields is a [`Source::Batch`].
    pub batches: bool,
    /// Whether an object inside one of these had to wait. Turns true for good
    /// when one had to, since the next one is likely the same.
    pub nested_waits: AtomicBool,
}

/// One field of a [`Plan`].
pub struct PlannedField {
    /// The field as the query has it, with the selections of every place it was
    /// selected in.
    pub field: Positioned<Field>,
    /// The JSON before its value: a comma and the key.
    pub key: Box<str>,
    /// How to get its value.
    pub source: Source,
    /// Whether it is what [`Plan::entity`] needs.
    pub role: Role,
}

/// How to get the value of a field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// It is the name of the object's type.
    Typename,
    /// The object can write this one of its fields without waiting.
    Now(u16),
    /// The object holds this one of its fields, but there are objects in it,
    /// which may have to wait.
    Nested(u16),
    /// It has a resolver that may wait.
    Resolver,
    /// It has a resolver, this one of its type's, that takes many objects at
    /// once.
    Batch(u16),
}

/// What a field is to telling objects apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// It is under the key `__typename`.
    Typename,
    /// It is under the key `id`.
    Id,
    /// Nothing.
    Other,
}

impl Plans {
    /// No plans yet, for a selection set at `route`.
    #[must_use]
    pub fn at(route: u64) -> Self {
        Self {
            route,
            first: OnceLock::new(),
        }
    }

    /// The plan for objects of a type, made with `build` the first time.
    ///
    /// # Errors
    ///
    /// Fails if `build` does, and keeps nothing.
    pub fn get_or_build<E>(
        &self,
        type_name: &str,
        now_fields: &'static [&'static str],
        build: impl FnOnce() -> Result<Plan, E>,
    ) -> Result<&Plan, E> {
        let mut slot = &self.first;
        let mut build = Some(build);
        let mut made = None;
        loop {
            if let Some(node) = slot.get() {
                // Two Rust types may share a name, but then not their table.
                if std::ptr::eq(node.plan.now_fields, now_fields)
                    && *node.plan.type_name == *type_name
                {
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
        Self::at(self.route)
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

    fn plan(type_name: &str) -> Result<Plan, ()> {
        Ok(Plan {
            type_name: type_name.into(),
            now_fields: &[],
            fields: Vec::new(),
            entity: None,
            immediate: AtomicBool::new(true),
            size: AtomicUsize::new(0),
            slots: 0,
            batches: false,
            nested_waits: AtomicBool::new(false),
        })
    }

    #[test]
    fn a_plan_is_made_once_per_type() {
        let plans = Plans::default();
        let first = plans.get_or_build("A", &[], || plan("A")).unwrap();
        plans.get_or_build("B", &[], || plan("B")).unwrap();
        let again = plans.get_or_build("A", &[], || Err(())).unwrap();
        assert!(std::ptr::eq(first, again));
        assert!(plans.get_or_build("B", &[], || Err(())).is_ok());
        assert!(plans.get_or_build("C", &[], || Err(())).is_err());
        assert!(plans.clone().get_or_build("A", &[], || Err(())).is_err());
    }

    #[test]
    fn threads_agree_on_the_plan() {
        let plans = Plans::default();
        let seen: Vec<usize> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|n| {
                    let plans = &plans;
                    scope.spawn(move || {
                        let other = format!("T{n}");
                        plans.get_or_build(&other, &[], || plan(&other)).unwrap();
                        std::ptr::from_ref(plans.get_or_build("A", &[], || plan("A")).unwrap())
                            as usize
                    })
                })
                .collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert!(seen.windows(2).all(|pair| pair[0] == pair[1]));
    }
}
