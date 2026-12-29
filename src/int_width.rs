// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::cell::Cell;

use crate::{
    Number,
    limit_table::{limit_shape, limit_table},
};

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

/// What is set on a schema for the scalars, with the limits of a single value.
macro_rules! input_rules {
    (
        refused $({ $($refused:tt)* })*
        of_a_value $({
            [$(#[$cfg:meta])*]
            $(#[$doc:meta])*
            $value:ident = $default:expr, safe $safe:expr;
            $($setter:tt)*
        })*
        not_reported $($rest:tt)*
    ) => {
        /// What is set on a schema for the scalars that a request has values of. A
        /// scalar is only given its value, so it asks the thread for the rest.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(crate) struct InputRules {
            pub(crate) int_width: IntWidth,
            $($(#[$cfg])* $(#[$doc])* pub(crate) $value: u32,)*
        }

        impl InputRules {
            pub(crate) const DEFAULT: Self = Self {
                int_width: IntWidth::Bits32,
                $($(#[$cfg])* $value: $default,)*
            };

            /// The largest numbers with which no value makes a request take too much. The
            /// text of a number has what it stands for counted by `limit_input_values`, also
            /// where an exponent makes it longer, and bytes take less than their text.
            pub(crate) const SAFE_MAX: Self = Self {
                $($(#[$cfg])* $value: $safe,)*
                ..Self::DEFAULT
            };

            /// The larger of each number and that of [`Self::SAFE_MAX`]. The width of an
            /// `Int` is no limit, but a part of what the schema says.
            pub(crate) const fn or_safe_max(self) -> Self {
                let safe = Self::SAFE_MAX;
                Self {
                    int_width: self.int_width,
                    $($(#[$cfg])* $value: limit_shape!(larger number self.$value, safe.$value),)*
                }
            }

            /// For a value that comes from a resolver and not from a request.
            #[cfg(feature = "dynamic-schema")]
            pub(crate) const UNLIMITED: Self = Self {
                $($(#[$cfg])* $value: u32::MAX,)*
                ..Self::DEFAULT
            };
        }
    };
}

limit_table!(input_rules);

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
