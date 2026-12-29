// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the operations of one connection are limited to, each limit in one row.

use super::WebSocketOptions;
use crate::{ErrorCode, LimitMode, ServerError};

/// Makes all that there is for each limit: the constant with its default, what
/// [`LimitMode::SafeMax`] has at least, the error for an operation that goes beyond it, and
/// the setter of the [`WebSocketOptions`].
macro_rules! connection_limits {
    ($({
        $(#[$kind_doc:meta])*
        $kind:ident => $code:ident, $message:literal;
        $(#[$default_doc:meta])*
        $default:ident = $value:expr, safe $safe:expr;
        $(#[$setter_doc:meta])*
        fn $name:ident;
    })+) => {
        $($(#[$default_doc])* pub const $default: usize = $value;)+

        /// Which limit an operation goes beyond.
        #[derive(Clone, Copy)]
        pub(super) enum ConnectionLimit {
            $($(#[$kind_doc])* $kind,)+
        }

        /// What the options say of each limit, if they do.
        #[derive(Clone, Default)]
        pub(super) struct ConnectionLimits {
            $($name: Option<usize>,)+
        }

        impl ConnectionLimits {
            /// What a connection is held to in this mode.
            pub(super) fn get(&self, limit: ConnectionLimit, mode: LimitMode) -> usize {
                let (set, default, safe) = match limit {
                    $(ConnectionLimit::$kind => (self.$name, $default, $safe),)+
                };
                match mode {
                    LimitMode::Strict => set.unwrap_or(default),
                    LimitMode::SafeMax => set.unwrap_or(default).max(safe),
                }
            }
        }

        impl ConnectionLimit {
            /// Each with the name of its setter.
            #[cfg(test)]
            pub(super) const ALL: &[(&str, Self)] = &[$((stringify!($name), Self::$kind),)+];

            /// The error for an operation that is refused as there is no more than `max`.
            pub(super) fn error(self, max: usize) -> ServerError {
                let (code, message) = match self {
                    $(Self::$kind => (ErrorCode::$code, format!($message, max)),)+
                };
                ServerError::coded(code, message, None).with_extension("limit", max)
            }
        }

        impl WebSocketOptions {
            $(
                $(#[$setter_doc])*
                #[must_use]
                pub fn $name(mut self, max: usize) -> Self {
                    self.settings_mut().limits.$name = Some(max);
                    self
                }
            )+
        }
    };
}

connection_limits! {
    {
        /// How many there are at once.
        Operations => TooManyOperations, "The connection has more than `{}` operations at once";
        /// How many operations a connection has at once if nothing else is set, with
        /// [`LimitMode::Strict`].
        // In `SafeMax`: an idle subscription takes about 1.3 KB beside what the size counts.
        DEFAULT_MAX_OPERATIONS = 200, safe 10_000;
        /// Sets how many operations a connection has at once. The default is
        /// [`DEFAULT_MAX_OPERATIONS`]. One more is answered with an `error` message, which has
        /// the code [`ErrorCode::TooManyOperations`]. The connection and its other operations
        /// stay.
        ///
        /// A connection with [`LimitMode::SafeMax`] has the larger of this and 10,000. The
        /// mode is that in the data of the connection, or else that of the schema.
        fn max_operations;
    }
    {
        /// How many bytes their requests hold together.
        OperationsSize => OperationsTooLarge, "The operations of the connection hold more than `{}` bytes";
        /// About how many bytes the requests of the operations of a connection hold together
        /// if nothing else is set, with [`LimitMode::Strict`]: 64 MiB.
        // In `SafeMax`: as many operations as it allows have 26 KB each.
        DEFAULT_MAX_OPERATIONS_SIZE = 64 * 1024 * 1024, safe 256 * 1024 * 1024;
        /// Sets about how many bytes the requests of the operations of a connection hold
        /// together. The default is [`DEFAULT_MAX_OPERATIONS_SIZE`]. With
        /// [`LimitMode::SafeMax`] it is the larger of this and 256 MiB.
        ///
        /// An operation holds its variables and its document until it ends. For the document
        /// 40 bytes are counted for each one of the query, which few documents take. One that
        /// a request names by its hash counts as if its text had been sent. One that several
        /// operations of the connection share counts once, but there has to be room for all of
        /// it when an operation starts.
        ///
        /// One more is refused as with [`max_operations`](Self::max_operations), with the code
        /// [`ErrorCode::OperationsTooLarge`]. An operation that is the only one is never refused
        /// for its size, as [`max_json_size`](crate::http::RequestOptions::max_json_size)
        /// limits it already.
        fn max_operations_size;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_safe_maximum_never_lowers_a_limit() {
        use ConnectionLimit::{Operations, OperationsSize};
        use LimitMode::{SafeMax, Strict};
        const MIB: usize = 1024 * 1024;
        for (limit, set, strict, safe) in [
            (Operations, None, 200, 10_000),
            (Operations, Some(0), 0, 10_000),
            (Operations, Some(10_001), 10_001, 10_001),
            (OperationsSize, None, 64 * MIB, 256 * MIB),
            (OperationsSize, Some(0), 0, 256 * MIB),
            (OperationsSize, Some(300 * MIB), 300 * MIB, 300 * MIB),
        ] {
            let limits = ConnectionLimits {
                max_operations: set,
                max_operations_size: set,
            };
            assert_eq!(limits.get(limit, Strict), strict);
            assert_eq!(limits.get(limit, SafeMax), safe);
        }
    }
}
