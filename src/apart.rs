// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Keeps the stack small that a deep query takes, in builds without optimizations.

/// About what the future of a field has on the heap because of [`apart`].
#[cfg(feature = "incremental-delivery")]
pub(crate) const ON_HEAP: usize = if cfg!(unoptimized) { 512 } else { 0 };

/// The future that `make` gives, to be awaited where that is called.
///
/// Without optimizations each value that a function makes has room of its own in the
/// frame of that function, for as long as the function runs. A future is several times
/// as large as what is in use while it is polled, and is copied on its way to where it
/// is awaited, so the frame that polls it has room for it more than once, and the frames
/// of 32 objects inside of each other are on the stack together. So it is made in a frame
/// of its own there, and goes to the heap. With optimizations there is nothing to gain,
/// and this is only the future.
#[cfg(unoptimized)]
#[inline(never)]
pub(crate) fn apart<F: Future>(make: impl FnOnce() -> F) -> Apart<F> {
    Apart {
        made: Box::pin(make()),
        pinned: std::marker::PhantomPinned,
    }
}

/// See above.
#[cfg(not(unoptimized))]
#[inline(always)]
pub(crate) fn apart<F: Future>(make: impl FnOnce() -> F) -> F {
    make()
}

#[cfg(unoptimized)]
pin_project_lite::pin_project! {
    /// A box can be moved even if what is in it cannot. This one is not to be, or there
    /// would be code that compiles only without optimizations.
    pub(crate) struct Apart<F> {
        made: std::pin::Pin<Box<F>>,
        #[pin]
        pinned: std::marker::PhantomPinned,
    }
}

#[cfg(unoptimized)]
impl<F: Future> Future for Apart<F> {
    type Output = F::Output;

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<F::Output> {
        self.project().made.as_mut().poll(cx)
    }
}
