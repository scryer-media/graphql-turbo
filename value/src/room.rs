// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How much JSON one value may become while it is made. A type can be a lot of it and take
//! no memory itself, so it is no use to ask how long the JSON is once it is there.

use std::cell::Cell;

#[derive(Clone, Copy)]
struct Room {
    /// How many bytes there may still be. As many as fit in a number are no limit.
    left: usize,
    /// Whether there was to be more than that.
    is_over: bool,
}

const NO_LIMIT: Room = Room {
    left: usize::MAX,
    is_over: false,
};

thread_local! {
    static ROOM: Cell<Room> = const { Cell::new(NO_LIMIT) };
}

/// Puts back what was there, also if a type panics.
struct Around(Room);

impl Drop for Around {
    fn drop(&mut self) {
        ROOM.set(self.0);
    }
}

/// Makes a value that may be about `most` bytes of JSON. `None` if it was to be more: then
/// it is not whole, and most of it was not made.
pub fn within<T>(most: usize, make: impl FnOnce() -> T) -> Option<T> {
    let around = Around(ROOM.replace(Room {
        left: most,
        is_over: false,
    }));
    let made = make();
    let is_over = ROOM.get().is_over;
    drop(around);
    (!is_over).then_some(made)
}

/// Asks for room for some more JSON, before it is made. It may be counted as a little less
/// than it is, and never as more.
#[must_use]
pub fn take(bytes: usize) -> bool {
    let Room { left, is_over } = ROOM.get();
    if left == usize::MAX {
        return true;
    }
    let after = left.checked_sub(bytes).filter(|_| !is_over);
    ROOM.set(Room {
        left: after.unwrap_or(0),
        is_over: after.is_none(),
    });
    after.is_some()
}

/// For what is asked for with what is in it, and is not written.
#[cfg(feature = "json")]
pub(crate) fn give_back(bytes: usize) {
    let Room { left, is_over } = ROOM.get();
    if left != usize::MAX {
        let left = left.saturating_add(bytes).min(usize::MAX - 1);
        ROOM.set(Room { left, is_over });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_is_for_one_value() {
        assert_eq!(within(5, || (take(3), take(2))), Some((true, true)));
        let mut asked = Vec::new();
        assert_eq!(
            within(5, || asked.extend([take(3), take(3), take(0)])),
            None
        );
        assert_eq!(asked, [true, false, false]);
        // There is a new one inside, and that of the outer value goes on after it.
        let inner = within(4, || (within(9, || take(9)), take(4)));
        assert_eq!(inner, Some((Some(true), true)));
        assert!(take(usize::MAX) && take(usize::MAX));
    }

    #[test]
    fn a_panic_leaves_no_limit_behind() {
        let panics = || std::panic::catch_unwind(|| within(1, || panic!("no")));
        assert!(panics().is_err());
        assert!(take(2));
    }
}
