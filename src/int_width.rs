// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::cell::Cell;

use crate::Number;

#[cfg(feature = "resolvers")]
mod own_rules;

#[cfg(feature = "resolvers")]
pub(crate) use own_rules::{OwnRules, OwnRulesStream};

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

/// What is set on a schema for the scalars that a request has values of. A
/// scalar is only given its value, so it asks the thread for the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InputRules {
    pub(crate) int_width: IntWidth,
    /// How many digits a `BigInt` and a `BigDecimal` may have.
    #[cfg(feature = "big-numbers")]
    pub(crate) digits: u32,
    /// How many bytes a `Bytes` may stand for.
    pub(crate) bytes: u32,
}

/// Each argument has two of these.
const _: () = assert!(size_of::<InputRules>() <= 16);

thread_local! {
    /// The rules of the schema whose input this thread parses. Parsing does not
    /// wait for anything.
    static RULES: Cell<InputRules> = const { Cell::new(InputRules::DEFAULT) };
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
        InputRules::current().int_width
    }
}

impl InputRules {
    pub(crate) const DEFAULT: Self = Self {
        int_width: IntWidth::Bits32,
        #[cfg(feature = "big-numbers")]
        digits: crate::types::BIG_NUMBER_DIGITS,
        bytes: crate::types::BYTES_LIMIT,
    };

    /// The largest numbers with which no value makes a request take too much.
    pub(crate) const SAFE_MAX: Self = Self {
        #[cfg(feature = "big-numbers")]
        digits: 1_000_000,
        bytes: u32::MAX,
        ..Self::DEFAULT
    };

    /// The larger of each number and that of [`Self::SAFE_MAX`]. The width of an `Int` is no
    /// limit, but a part of what the schema says.
    pub(crate) const fn or_safe_max(self) -> Self {
        const fn larger(one: u32, other: u32) -> u32 {
            if one > other { one } else { other }
        }

        Self {
            int_width: self.int_width,
            #[cfg(feature = "big-numbers")]
            digits: larger(self.digits, Self::SAFE_MAX.digits),
            bytes: larger(self.bytes, Self::SAFE_MAX.bytes),
        }
    }

    /// For a value that comes from a resolver and not from a request.
    #[cfg(feature = "dynamic-schema")]
    pub(crate) const UNLIMITED: Self = Self {
        #[cfg(feature = "big-numbers")]
        digits: u32::MAX,
        bytes: u32::MAX,
        ..Self::DEFAULT
    };

    /// The rules for a scalar that is parsed or checked now.
    // `LocalKey::get` and `replace` are no inline functions, and these are called for each
    // value. What is in there has nothing to drop, so it is there as long as its thread.
    #[inline]
    pub(crate) fn current() -> Self {
        RULES.try_with(Cell::get).unwrap_or(Self::DEFAULT)
    }

    /// Makes them those for this thread, and gives the ones that were.
    #[inline]
    pub(crate) fn enter(self) -> Self {
        RULES
            .try_with(|rules| rules.replace(self))
            .unwrap_or(Self::DEFAULT)
    }

    /// Calls `check` where these are the rules.
    pub(crate) fn apply<T>(self, check: impl FnOnce() -> T) -> T {
        struct Leave(InputRules);

        impl Drop for Leave {
            fn drop(&mut self) {
                self.0.enter();
            }
        }

        let _leave = Leave(self.enter());
        check()
    }
}

impl Default for InputRules {
    fn default() -> Self {
        Self::DEFAULT
    }
}
