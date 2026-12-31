// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a schema says about how requests are checked.

use crate::{
    ErrorCode, LimitKind, Pos, ServerError,
    int_width::InputRules,
    limit_table::{limit_shape, limit_table},
    parser::{self, ItemBudget},
    registry::SchemaError,
};

/// Validation mode
#[derive(Copy, Clone, Debug)]
pub enum ValidationMode {
    /// Execute all validation rules.
    Strict,

    /// The executor itself also has error handling, so it can improve
    /// performance, but it can lose some error messages.
    Fast,
}

/// Which limits a request is held to.
///
/// ```
/// use graphql_turbo::LimitMode;
///
/// assert_eq!(LimitMode::default(), LimitMode::Strict);
/// ```
#[derive(Copy, Clone, Debug, Default, Eq, Hash, PartialEq)]
pub enum LimitMode {
    /// Those of the schema: what its setters say, and the default of each other one.
    #[default]
    Strict,

    /// The largest with which no single request ends the process: none of them overflows
    /// the stack or runs out of memory. Many requests at once still can.
    SafeMax,
}

/// One of something for each [`LimitMode`].
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PerMode<T> {
    strict: T,
    safe_max: T,
}

impl<T> PerMode<T> {
    pub(crate) const fn of(&self, mode: LimitMode) -> &T {
        match mode {
            LimitMode::Strict => &self.strict,
            LimitMode::SafeMax => &self.safe_max,
        }
    }

    pub(crate) const fn of_mut(&mut self, mode: LimitMode) -> &mut T {
        match mode {
            LimitMode::Strict => &mut self.strict,
            LimitMode::SafeMax => &mut self.safe_max,
        }
    }

    pub(crate) fn map<U>(self, mut f: impl FnMut(T) -> U) -> PerMode<U> {
        PerMode {
            strict: f(self.strict),
            safe_max: f(self.safe_max),
        }
    }
}

/// The most that a schema can say for the fields. What they take on the stack is known, but
/// not how much of it a thread has. If it grows, this bounds what the paths of errors take.
const MOST_RECURSIVE_DEPTH: usize = if parser::STACK_GROWS {
    256
} else {
    Limits::DEFAULT.recursive_depth
};

/// The most that a schema can say for all selection sets, which is as deep as the parser
/// goes.
const MOST_NESTED_SELECTIONS: usize = parser::MAX_NESTED_SELECTIONS;

/// The struct with the limits, and what is said of each of them alike.
macro_rules! limits {
    (
        refused $({
            $(#[$kind_doc:meta])*
            $kind:ident = $wire:literal => $($code:ident),+;
            $shape:ident $field:ident = $default:expr, safe $safe:expr
                $(, most $most:path)? $(, cut $cut:path)?;
            $(#[$setter_doc:meta])*
            fn $setter:ident($arg:ident);
        })*
        of_a_value $({ $($value:tt)* })*
        setting $({
            $(#[$doc:meta])*
            $own:ident: $own_type:ty = $own_default:expr;
            $(#[$own_setter_doc:meta])*
            fn $own_setter:ident($own_arg:ident);
        })*
        of_a_directive $({
            [$(#[$cfg:meta])*]
            $(#[$part_doc:meta])*
            $part:ident = $part_default:expr, safe $part_safe:expr;
            $($part_setter:tt)*
        })*
        unreported $({
            $(#[$total_doc:meta])*
            $total:ident = $total_default:expr, safe $total_safe:expr => $total_code:ident;
            $($total_setter:tt)*
        })*
        fixed $({
            $(#[$fixed_doc:meta])*
            $fixed:ident: $fixed_type:ty = $fixed_default:expr;
        })*
    ) => {
        /// The limits of a schema.
        #[derive(Copy, Clone, Debug)]
        pub(crate) struct Limits {
            $(pub(crate) $field: limit_shape!(type $shape),)*
            $($(#[$doc])* pub(crate) $own: $own_type,)*
            $($(#[$cfg])* $(#[$part_doc])* pub(crate) $part: usize,)*
            $($(#[$total_doc])* pub(crate) $total: usize,)*
            $($(#[$fixed_doc])* pub(crate) $fixed: $fixed_type,)*
            /// What a scalar goes by while it is parsed.
            pub(crate) input: InputRules,
        }

        impl Limits {
            /// Those of a schema without any of the setters. They are chosen to keep what the
            /// library holds for one request near 256 MiB, without what the resolvers hold.
            pub(crate) const DEFAULT: Self = Self {
                $($field: $default,)*
                $($own: $own_default,)*
                $($(#[$cfg])* $part: $part_default,)*
                $($total: $total_default,)*
                $($fixed: $fixed_default,)*
                input: InputRules::DEFAULT,
            };

            /// The largest with which no single request ends the process, or the default of
            /// those that would be less than it. What the table says of one item is with
            /// optimizations on a 64-bit target.
            pub(crate) const SAFE_MAX: Self = Self {
                $($field: $safe,)*
                $($own: $own_default,)*
                $($(#[$cfg])* $part: $part_safe,)*
                $($total: $total_safe,)*
                $($fixed: $fixed_default,)*
                input: InputRules::SAFE_MAX,
            };

            /// The larger of each limit and [`Self::SAFE_MAX`]. What only says how a request
            /// is worked on stays as it is.
            pub(crate) const fn or_safe_max(self) -> Self {
                let safe = Self::SAFE_MAX;
                Self {
                    $($field: limit_shape!(larger $shape self.$field, safe.$field),)*
                    $($own: self.$own,)*
                    $(
                        $(#[$cfg])*
                        $part: limit_shape!(larger number self.$part, safe.$part),
                    )*
                    $($total: limit_shape!(larger number self.$total, safe.$total),)*
                    $($fixed: self.$fixed,)*
                    input: self.input.or_safe_max(),
                }
            }

            /// Whether the stack is enough for what the setters allow.
            ///
            /// # Errors
            ///
            /// Returns the first limit that is larger than it can be.
            pub(crate) const fn check_nesting(&self) -> Result<(), SchemaError> {
                $($(
                    if self.$field > $most {
                        return Err(SchemaError::LimitTooLarge {
                            limit: LimitKind::$kind,
                            value: self.$field,
                            most: $most,
                        });
                    }
                )?)*
                Ok(())
            }

            /// The number for one of the limits, or `None` if there is no such limit.
            pub(crate) const fn of(&self, kind: LimitKind) -> Option<usize> {
                match kind {
                    $(LimitKind::$kind => limit_shape!(get $shape self.$field),)*
                }
            }
        }
    };
}

limit_table!(limits);

impl Limits {
    /// The most that a response may be told to have. No text in memory is longer.
    pub(crate) const MOST_BYTES: usize = usize::MAX / 2;

    /// Those of a schema whose setters say these.
    pub(crate) const fn by_mode(self) -> PerMode<Self> {
        PerMode {
            strict: self,
            safe_max: self.or_safe_max(),
        }
    }

    /// How deep the parser goes into the selection sets of one definition. It is the same
    /// for each mode, as a document that was parsed for one is kept for the other. The walk
    /// of the operation holds it to the limit itself.
    pub(crate) const fn parsed_nesting(&self) -> usize {
        let safe = Self::SAFE_MAX.nested_selections;
        if self.nested_selections > safe {
            self.nested_selections
        } else {
            safe
        }
    }

    /// The error for something that is past the limit its `code` is about, see
    /// [`ServerError::past_limit`].
    #[cold]
    pub(crate) fn refuse(
        &self,
        code: ErrorCode,
        message: impl Into<String>,
        pos: Option<Pos>,
        actual: Option<usize>,
    ) -> ServerError {
        let limit = code.limit_kind().and_then(|kind| self.of(kind));
        ServerError::past_limit(code, message, pos, limit, actual)
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::DEFAULT
    }
}
