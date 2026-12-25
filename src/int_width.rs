use std::{
    cell::Cell,
    pin::Pin,
    task::{Context, Poll},
};

use futures_util::{Stream, StreamExt, stream::BoxStream};

use crate::{Number, Response};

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

    /// For a value that comes from a resolver and not from a request.
    #[cfg(feature = "dynamic-schema")]
    pub(crate) const UNLIMITED: Self = Self {
        #[cfg(feature = "big-numbers")]
        digits: u32::MAX,
        bytes: u32::MAX,
        ..Self::DEFAULT
    };

    /// The rules for a scalar that is parsed or checked now.
    pub(crate) fn current() -> Self {
        RULES.get()
    }

    /// Makes them those for this thread, and gives the ones that were.
    pub(crate) fn enter(self) -> Self {
        RULES.replace(self)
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

/// Polls what a schema does with a request. A scalar may run another schema while
/// it is parsed, which then has its own rules and not those of the scalar.
///
/// A schema with other rules than the default ones makes them those of the thread
/// for each value. One with the default rules does not, so they are made to be
/// those here, which is one look at them for all of the values.
fn with_own_rules<T>(poll: impl FnOnce() -> T) -> T {
    #[cfg(feature = "dataloader")]
    let poll = || crate::after_poll::poll(poll);
    if InputRules::current() == InputRules::DEFAULT {
        poll()
    } else {
        InputRules::DEFAULT.apply(poll)
    }
}

pin_project_lite::pin_project! {
    /// A future of a schema, see [`with_own_rules`]. As large as that future: a
    /// pointer to it would stay in the future of the request.
    pub(crate) struct OwnRules<F> {
        #[pin]
        pub(crate) future: F,
    }
}

impl<F: Future> Future for OwnRules<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        with_own_rules(|| self.project().future.poll(cx))
    }
}

/// The same for the responses of a schema.
pub(crate) struct OwnRulesStream(pub(crate) BoxStream<'static, Response>);

impl Stream for OwnRulesStream {
    type Item = Response;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Response>> {
        with_own_rules(|| self.0.poll_next_unpin(cx))
    }
}

impl Default for InputRules {
    fn default() -> Self {
        Self::DEFAULT
    }
}
