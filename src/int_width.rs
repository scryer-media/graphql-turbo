use std::cell::Cell;

use crate::Number;

/// How many bits an `Int` of a schema has. See
/// [`SchemaBuilder::int_width`](crate::SchemaBuilder::int_width).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum IntWidth {
    /// The 32 bits of the specification. A number that needs more is refused in a
    /// request, and is an error at its field in a response.
    #[default]
    Bits32,
    /// All numbers of the Rust type behind an `Int`: an `i64` has 64 bits, and so
    /// has a `u64`.
    Bits64,
}

thread_local! {
    /// The width in the schema whose input this thread parses. A scalar is only
    /// given its value, and parsing does not wait for anything.
    static WIDTH: Cell<IntWidth> = const { Cell::new(IntWidth::Bits32) };
}

impl IntWidth {
    /// Whether an `Int` can be the number.
    pub(crate) fn fits(self, number: &Number) -> bool {
        match self {
            Self::Bits32 => number
                .as_i64()
                .is_some_and(|number| i32::try_from(number).is_ok()),
            Self::Bits64 => !number.is_f64(),
        }
    }

    /// The width for a scalar that is parsed or checked now.
    pub(crate) fn current() -> Self {
        WIDTH.get()
    }

    /// Makes it the one for this thread, and gives the one that was.
    pub(crate) fn enter(self) -> Self {
        WIDTH.replace(self)
    }

    /// Whether `check` accepts a value where this is the width.
    pub(crate) fn accepts(self, check: impl FnOnce() -> bool) -> bool {
        struct Leave(IntWidth);

        impl Drop for Leave {
            fn drop(&mut self) {
                self.0.enter();
            }
        }

        let _leave = Leave(self.enter());
        check()
    }
}
