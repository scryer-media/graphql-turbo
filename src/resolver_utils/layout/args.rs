// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The arguments of a field, which are read into a tuple of them.

#[cfg(feature = "resolvers")]
use std::mem::{MaybeUninit, offset_of};

use super::read::Ops;
#[cfg(feature = "resolvers")]
use super::{
    Known,
    read::{each_dropped, read_one},
};
#[cfg(feature = "resolvers")]
use crate::{
    Context, InputType, ServerError, budget::SMALL_ROOM, context::Argument,
    resolver_utils::Supplied,
};

/// The types of the arguments of a field, as a tuple of them.
///
/// # Safety
///
/// `OF` has what is known of each type, and where it is in the tuple.
#[doc(hidden)]
#[diagnostic::on_unimplemented(message = "the types of these arguments are not all input types")]
pub unsafe trait Args: Sized {
    const OF: &'static [ArgPlace];
    /// What reads them, if they are all arguments of the field.
    #[cfg(feature = "resolvers")]
    const READ: ReadArgs;
    /// The same for some of them.
    #[cfg(feature = "resolvers")]
    const READ_SOME: ReadArgs;
}

/// Reads arguments of these names into the room for a tuple of them. Without an error all of
/// them are there, and with one none is.
///
/// Whoever calls it says that there is the room, and that the places are right about it.
#[cfg(feature = "resolvers")]
#[doc(hidden)]
pub type ReadArgs =
    unsafe fn(&Context<'_>, &[&str], &'static [ArgPlace], *mut u8) -> Option<Box<ServerError>>;

/// Where an argument is in the tuple of all of them.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct ArgPlace(Ops, usize);

#[cfg(feature = "resolvers")]
macro_rules! args {
    ($($name:ident $index:tt)*) => {
        args!(@ [] $($name $index)*);
    };
    (@ [$($done:tt)*]) => {};
    (@ [$($done:ident $at:tt)*] $name:ident $index:tt $($rest:tt)*) => {
        // SAFETY: these are the types, and the compiler says where each one is.
        unsafe impl<$($done: InputType,)* $name: InputType> Args for ($($done,)* $name,) {
            const OF: &'static [ArgPlace] = &[
                $(ArgPlace(Known::<$done>::OPS, offset_of!(Self, $at)),)*
                ArgPlace(Known::<$name>::OPS, offset_of!(Self, $index)),
            ];
            const READ: ReadArgs = if $(size_of::<$done>() > SMALL_ROOM ||)*
                size_of::<$name>() > SMALL_ROOM
            {
                read_large_args::<true>
            } else {
                read_small_args::<true>
            };
            const READ_SOME: ReadArgs = if $(size_of::<$done>() > SMALL_ROOM ||)*
                size_of::<$name>() > SMALL_ROOM
            {
                read_large_args::<false>
            } else {
                read_small_args::<false>
            };
        }
        args!(@ [$($done $at)* $name $index] $($rest)*);
    };
}
#[cfg(feature = "resolvers")]
args!(A 0 B 1 C 2 D 3 E 4 F 5 G 6 H 7 I 8 J 9 K 10 L 11);

#[cfg(feature = "resolvers")]
/// All arguments of a field, up to the first one that is wrong.
#[doc(hidden)]
pub fn args<T: Args>(ctx: &Context<'_>, names: &[&str]) -> Result<T, Box<ServerError>> {
    let mut all = MaybeUninit::<T>::uninit();
    // SAFETY: `T::OF` is right about `T`, and there is room for one.
    match unsafe { T::READ(ctx, names, T::OF, all.as_mut_ptr().cast()) } {
        // SAFETY: there was no error, so all of them are there.
        None => Ok(unsafe { all.assume_init() }),
        Some(err) => Err(err),
    }
}

/// Says that nothing is read yet of the arguments of a field. What was read for another one
/// is counted no more, unless its resolver waits.
#[cfg(feature = "resolvers")]
#[doc(hidden)]
#[inline]
pub fn begin_args(ctx: &Context<'_>) {
    ctx.query_env.begin_values();
}

#[cfg(feature = "resolvers")]
/// The same as [`args`] for some of the arguments, after [`begin_args`].
#[doc(hidden)]
pub fn some_args<T: Args>(ctx: &Context<'_>, names: &[&str]) -> Result<T, Box<ServerError>> {
    let mut all = MaybeUninit::<T>::uninit();
    // SAFETY: `T::OF` is right about `T`, and there is room for one.
    match unsafe { T::READ_SOME(ctx, names, T::OF, all.as_mut_ptr().cast()) } {
        // SAFETY: there was no error, so all of them are there.
        None => Ok(unsafe { all.assume_init() }),
        Some(err) => Err(err),
    }
}

/// The one for arguments that take no more than the values that they are read from, as nearly
/// all do: there is nothing to look at for each of them.
///
/// # Safety
///
/// As [`ReadArgs`] says.
#[cfg(feature = "resolvers")]
unsafe fn read_small_args<const ALL: bool>(
    ctx: &Context<'_>,
    names: &[&str],
    of: &'static [ArgPlace],
    to: *mut u8,
) -> Option<Box<ServerError>> {
    // SAFETY: as above.
    unsafe { read_args::<ALL>(ctx, names, of, to, false) }
}

/// The one for arguments of which one takes more, which counts.
///
/// # Safety
///
/// As [`ReadArgs`] says.
#[cfg(feature = "resolvers")]
unsafe fn read_large_args<const ALL: bool>(
    ctx: &Context<'_>,
    names: &[&str],
    of: &'static [ArgPlace],
    to: *mut u8,
) -> Option<Box<ServerError>> {
    // SAFETY: as above.
    unsafe { read_args::<ALL>(ctx, names, of, to, true) }
}

/// Reads the arguments into `to`, of which one is `large` or not. `ALL` is whether there are no
/// others of the field, so that nothing is held yet.
///
/// # Safety
///
/// As [`ReadArgs`] says.
#[cfg(feature = "resolvers")]
#[inline(always)]
unsafe fn read_args<const ALL: bool>(
    ctx: &Context<'_>,
    names: &[&str],
    of: &'static [ArgPlace],
    to: *mut u8,
    large: bool,
) -> Option<Box<ServerError>> {
    /// Those that are read already.
    struct Read {
        of: &'static [ArgPlace],
        at: *mut u8,
    }

    impl Drop for Read {
        fn drop(&mut self) {
            each_dropped(self.of.len(), &|index| {
                if let Some(ArgPlace(ops, offset)) = self.of.get(index) {
                    // SAFETY: only those that are there are put in here, and they are
                    // forgotten when all of them are.
                    unsafe { ops.get().drop_at(self.at.add(*offset)) };
                }
            });
        }
    }

    let values = ctx.values();
    if ALL {
        values.begin();
    }
    let mut read = Read { of: &[], at: to };
    let mut argument = Argument::new(ctx.item.pos);
    argument.enter(ctx.input_rules());
    for (index, ArgPlace(ops, offset)) in of.iter().enumerate() {
        let name = names.get(index).copied().unwrap_or_default();
        let mut value = Supplied::absent(&values);
        let err = match ctx.argument_into(name, &mut argument, &mut value) {
            None if large && let Some(error) = value.spend_argument(ops.get().size) => {
                Some(argument.refused(error))
            }
            None => {
                // SAFETY: `of` is right, so there is room for it.
                let error = unsafe { read_one(ops.get(), to.add(*offset), &mut value) };
                value.free();
                std::mem::forget(value);
                error.map(|error| argument.refused(error))
            }
            err => err,
        };
        if err.is_some() {
            // Before the error is returned: it would stay in memory if one of them panics
            // after that.
            drop(read);
            return err;
        }
        read.of = &of[..=index];
    }
    std::mem::forget(read);
    None
}
