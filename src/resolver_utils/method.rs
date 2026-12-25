//! What calls the methods of the user.
//!
//! The code for an object names the method and its arguments, and these do the rest: they
//! read the arguments, call the method, and keep the future or the value. There is one
//! function for each number of arguments, and the compiler makes one copy of it for each
//! method. That takes much less than the same code written out for the method, which would
//! have to be checked every time. And no future is ever in the function that chooses among
//! all the methods, whose part of the stack would have room for each of them.

use std::{
    alloc::Layout,
    future::Future,
    mem::{ManuallyDrop, MaybeUninit},
};

use super::{
    layout::{Args, read_args},
    output::Call,
    pinned::{moved_beside, own},
    sent::Sent,
};
use crate::{Context, Error, InputType, OutputType};

macro_rules! methods {
    ($(($now:ident $try_now:ident $later:ident $try_later:ident) $($arg:ident $value:ident)*;)*) => {$(
        /// The method returns a value.
        #[doc(hidden)]
        pub fn $now<'a, S: ?Sized, $($arg: InputType,)* T: OutputType + 'a>(
            method: fn(&'a S, &'a Context<'a>, $($arg),*) -> T,
            this: &'a S,
            ctx: &'a Context<'a>,
            names: &[&str],
        ) -> Call<'a> {
            methods!(@ read ctx names $($arg $value)*);
            super::now(method(this, ctx, $($value),*))
        }

        /// The method returns a value or an error.
        #[doc(hidden)]
        pub fn $try_now<'a, S: ?Sized, $($arg: InputType,)* T: OutputType + 'a, E: Into<Error>>(
            method: fn(&'a S, &'a Context<'a>, $($arg),*) -> Result<T, E>,
            this: &'a S,
            ctx: &'a Context<'a>,
            names: &[&str],
        ) -> Call<'a> {
            methods!(@ read ctx names $($arg $value)*);
            super::try_now(method(this, ctx, $($value),*))
        }

        /// The method returns a future.
        #[doc(hidden)]
        pub fn $later<'a, S: ?Sized, $($arg: InputType,)* T, F>(
            _: Sent<F>,
            method: fn(&'a S, &'a Context<'a>, $($arg),*) -> F,
            this: &'a S,
            ctx: &'a Context<'a>,
            names: &[&str],
        ) -> Call<'a>
        where
            T: OutputType + 'a,
            F: Future<Output = T> + 'a,
        {
            methods!(@ read ctx names $($arg $value)*);
            let future = ManuallyDrop::new(method(this, ctx, $($value),*));
            let from = &raw const future;
            // SAFETY: as in `later`.
            Call::waits_sure(unsafe {
                own(moved_beside(from as *const u8, const { Layout::new::<F>() }) as *mut F)
            })
        }

        /// The method returns a future that may fail.
        #[doc(hidden)]
        pub fn $try_later<'a, S: ?Sized, $($arg: InputType,)* T, E, F>(
            _: Sent<F>,
            method: fn(&'a S, &'a Context<'a>, $($arg),*) -> F,
            this: &'a S,
            ctx: &'a Context<'a>,
            names: &[&str],
        ) -> Call<'a>
        where
            T: OutputType + 'a,
            E: Into<Error>,
            F: Future<Output = Result<T, E>> + 'a,
        {
            methods!(@ read ctx names $($arg $value)*);
            let future = ManuallyDrop::new(method(this, ctx, $($value),*));
            let from = &raw const future;
            // SAFETY: as in `later`.
            Call::waits_fallible(unsafe {
                own(moved_beside(from as *const u8, const { Layout::new::<F>() }) as *mut F)
            })
        }
    )*};
    (@ read $ctx:ident $names:ident) => {
        let _ = $names;
    };
    (@ read $ctx:ident $names:ident $($arg:ident $value:ident)*) => {
        let mut all = MaybeUninit::<($($arg,)*)>::uninit();
        // SAFETY: there is room for the arguments, and `OF` is right about them.
        let err = unsafe {
            read_args($ctx, $names, <($($arg,)*)>::OF, all.as_mut_ptr().cast())
        };
        if let Some(err) = err {
            return Call::stop(err);
        }
        // SAFETY: there was no error, so all of them are there.
        let ($($value,)*) = unsafe { all.assume_init() };
    };
}

methods! {
    (now_0 try_now_0 later_0 try_later_0);
    (now_1 try_now_1 later_1 try_later_1) A a;
    (now_2 try_now_2 later_2 try_later_2) A a B b;
    (now_3 try_now_3 later_3 try_later_3) A a B b C c;
    (now_4 try_now_4 later_4 try_later_4) A a B b C c D d;
    (now_5 try_now_5 later_5 try_later_5) A a B b C c D d G g;
    (now_6 try_now_6 later_6 try_later_6) A a B b C c D d G g H h;
    (now_7 try_now_7 later_7 try_later_7) A a B b C c D d G g H h I i;
    (now_8 try_now_8 later_8 try_later_8) A a B b C c D d G g H h I i J j;
}
