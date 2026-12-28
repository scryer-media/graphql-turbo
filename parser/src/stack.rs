// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! More stack for what calls itself once for each level of a document, which is what the
//! feature `grow-stack` is for. Without it, or where the stack cannot grow, there is as much
//! as the thread has, and the limits are for that.

/// Whether [`with_stack`] adds to the stack.
#[doc(hidden)] // For `graphql-turbo`.
pub const STACK_GROWS: bool = cfg!(all(
    feature = "grow-stack",
    not(target_family = "wasm"),
    any(unix, windows),
    // `stacker` has code for these to go to another stack.
    any(
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "loongarch64",
        target_arch = "powerpc64",
        target_arch = "riscv64",
        target_arch = "s390x",
        target_arch = "x86",
        target_arch = "x86_64",
    )
));

/// How much there is for one level and all that it calls before the next one, which is the
/// code of a resolver too. The deepest value of an argument takes 0.6 MiB of it without
/// optimizations.
#[cfg(all(feature = "grow-stack", not(target_family = "wasm")))]
const FREE: usize = 768 << 10;

/// How much there is added at once. Only what is used of it takes memory.
#[cfg(all(feature = "grow-stack", not(target_family = "wasm")))]
const MORE: usize = 4 << 20;

/// Runs what goes one level deeper, with more stack if there is little left.
#[doc(hidden)] // For `graphql-turbo`.
#[inline(always)]
pub fn with_stack<T>(run: impl FnOnce() -> T) -> T {
    with_stack_if(true, run)
}

/// The same for what may go deeper, and `goes` says whether it does. The last level has the
/// room of the one before, so what is there most often, such as each object of a list, does
/// not ask how much stack is left.
#[doc(hidden)] // For `graphql-turbo`.
#[inline(always)]
pub fn with_stack_if<T>(goes: bool, run: impl FnOnce() -> T) -> T {
    #[cfg(all(feature = "grow-stack", not(target_family = "wasm")))]
    if STACK_GROWS && goes && stacker::remaining_stack().is_none_or(|left| left < FREE) {
        return stacker::grow(MORE, run);
    }
    let _ = goes;
    run()
}
