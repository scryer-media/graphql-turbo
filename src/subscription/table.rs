// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Which fields a subscription has. A field is looked up by its name once, and has a slot
//! from then on.

/// The fields of a subscription type. The slots count through its own, or through those of
/// its members, one member after the other.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct SubscriptionTable {
    /// A name that is empty is of a field that is not compiled in.
    names: &'static [&'static str],
    /// Whether the type has a guard, which is for its own fields.
    #[cfg_attr(
        not(feature = "resolvers"),
        allow(dead_code, reason = "nobody asks it")
    )]
    guarded: bool,
    /// The slots of the own fields that this guard is not for.
    #[cfg_attr(
        not(feature = "resolvers"),
        allow(dead_code, reason = "nobody asks it")
    )]
    skips: &'static [u16],
    members: &'static [SubscriptionTable],
}

impl SubscriptionTable {
    #[must_use]
    pub const fn new(names: &'static [&'static str]) -> Self {
        Self {
            names,
            guarded: false,
            skips: &[],
            members: &[],
        }
    }

    /// Those of a type with a guard, which is not for the fields at the slots in `skips`.
    #[must_use]
    pub const fn guarded(names: &'static [&'static str], skips: &'static [u16]) -> Self {
        Self {
            names,
            guarded: true,
            skips,
            members: &[],
        }
    }

    /// Those of a `MergedSubscription`.
    #[must_use]
    pub const fn merged(members: &'static [Self]) -> Self {
        Self {
            names: &[],
            guarded: false,
            skips: &[],
            members,
        }
    }

    /// Which member a slot is in, and the slot that it has there. There is no such member
    /// if there is no such slot.
    #[must_use]
    pub fn member(&self, slot: u16) -> (usize, u16) {
        let mut slot = usize::from(slot);
        for (number, member) in self.members.iter().enumerate() {
            let len = member.len();
            if slot < len {
                // It was in a `u16` before it got smaller.
                return (number, u16::try_from(slot).unwrap_or(u16::MAX));
            }
            slot -= len;
        }
        (self.members.len(), u16::MAX)
    }

    fn len(&self) -> usize {
        self.names.len() + self.members.iter().map(Self::len).sum::<usize>()
    }

    /// Whether the guard of the type that has the field at this slot is for it.
    #[cfg(feature = "resolvers")]
    pub(crate) fn is_guarded(&self, slot: u16) -> bool {
        if usize::from(slot) < self.names.len() {
            return self.guarded && !self.skips.contains(&slot);
        }
        let (member, slot) = self.member(slot);
        let member = self.members.get(member);
        member.is_some_and(|member| member.is_guarded(slot))
    }

    /// The slot of the field with this name.
    #[cfg(feature = "resolvers")]
    pub(crate) fn slot(&self, name: &str) -> Option<u16> {
        self.find(name).and_then(|slot| u16::try_from(slot).ok())
    }

    #[cfg(feature = "resolvers")]
    fn find(&self, name: &str) -> Option<usize> {
        if let Some(slot) = self.names.iter().position(|it| *it == name) {
            return Some(slot);
        }
        let mut before = self.names.len();
        for member in self.members {
            if let Some(slot) = member.find(name) {
                return Some(before + slot);
            }
            before += member.len();
        }
        None
    }
}

#[cfg(all(test, feature = "resolvers"))]
mod tests {
    use super::*;

    const NONE: SubscriptionTable = SubscriptionTable::new(&[]);
    const TWO: SubscriptionTable = SubscriptionTable::new(&["a", "b"]);
    const ONE: SubscriptionTable = SubscriptionTable::new(&["c"]);
    const INNER: SubscriptionTable = SubscriptionTable::merged(&[ONE, NONE, TWO]);
    const ALL: SubscriptionTable =
        SubscriptionTable::merged(&[NONE, SubscriptionTable::new(&["", "d"]), INNER]);

    #[test]
    fn slots_go_through_the_members() {
        for (name, slot) in [("d", 1), ("c", 2), ("a", 3), ("b", 4)] {
            assert_eq!(ALL.slot(name), Some(slot), "{name}");
        }
        assert_eq!(ALL.slot("e"), None);
        assert_eq!(NONE.slot("a"), None);
    }

    #[test]
    fn the_guard_of_a_member_is_for_its_fields() {
        const GUARDED: SubscriptionTable = SubscriptionTable::guarded(&["a", "b"], &[1]);
        const MERGED: SubscriptionTable =
            SubscriptionTable::merged(&[ONE, SubscriptionTable::merged(&[NONE, GUARDED]), TWO]);
        let guarded: Vec<_> = (0..7).map(|slot| MERGED.is_guarded(slot)).collect();
        assert_eq!(guarded, [false, true, false, false, false, false, false]);
        assert!(!MERGED.is_guarded(u16::MAX));
        assert!(GUARDED.is_guarded(0));
        assert!(!GUARDED.is_guarded(1));
        assert!(!TWO.is_guarded(0));
    }

    #[test]
    fn a_member_has_slots_of_its_own() {
        for (slot, member) in [
            (0, (1, 0)),
            (1, (1, 1)),
            (2, (2, 0)),
            (3, (2, 1)),
            (4, (2, 2)),
            (5, (3, u16::MAX)),
            (u16::MAX, (3, u16::MAX)),
        ] {
            assert_eq!(ALL.member(slot), member, "{slot}");
        }
        assert_eq!(INNER.member(1), (2, 0));
        assert_eq!(TWO.member(0), (0, u16::MAX));
    }
}
