// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a field of an input object has beside its place: its default, its limits and
//! what else the attributes say.

use std::{borrow::Cow, marker::PhantomData};

use crate::{
    InputType, InputValueError,
    budget::text_weight,
    error::InputErrorParts,
    registry::{DefaultValue, InputValueExtra},
    validators::limits::{self, Limit},
};

/// The options of the field that has its place at `slot` of the places of a struct. They
/// are for the type that is there.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct Given {
    pub(super) slot: *const u8,
    pub(super) options: ReadOptions,
}

impl Given {
    #[must_use]
    pub const fn new<T>(slot: &*mut T, options: Options<T>) -> Self {
        Self {
            slot: std::ptr::from_ref(slot).cast(),
            options: options.all,
        }
    }
}

macro_rules! given_one {
    ($($name:ident $([$kind:ident])? ($($arg:ident: $ty:ty),*) $([$($bounds:tt)+])?;)*) => {
        /// Each with one of the calls on [`Options`], see `__given!`.
        impl Given {$(
            #[must_use]
            pub const fn $name<T $(, $kind)?>(slot: &*mut T $(, $arg: $ty)*) -> Self
            $(where $($bounds)+)?
            {
                Self::new(slot, Options::NONE.$name($($arg),*))
            }
        )*}
    };
}

given_one! {
    flattened();
    or(text: Option<DefaultValue>, default: fn() -> T);
    is(text: &'static str, default: &'static T) [T: Copy + Send + Sync];
    check(check: fn(&mut T, bool) -> Option<Refusal>);
    text[Kind](limits: &'static [Limit])
        [T: InputType, T::RawValueType: crate::validators::Text<Kind>];
    number(limits: &'static [Limit])
        [T: InputType, T::RawValueType: crate::validators::Number + InputType];
    items[E](limits: &'static [Limit])
        [T: InputType, T::RawValueType: std::ops::Deref<Target = [E]> + InputType];
    secret();
    extra(extra: &'static InputValueExtra);
}

/// What few fields of an input object have.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct ReadOptions {
    pub(super) role: Role,
    pub(super) default: Option<Preset>,
    pub(super) default_value: Option<DefaultValue>,
    pub(super) check: Option<Check>,
    /// Whether errors are not to say what the value was.
    pub(super) secret: bool,
    pub(super) extra: Option<&'static InputValueExtra>,
}

impl ReadOptions {
    pub(super) const NONE: Self = Self {
        role: Role::Named,
        default: None,
        default_value: None,
        check: None,
        secret: false,
        extra: None,
    };

    /// How many values the default counts for, if the schema has it as text.
    pub(super) const fn weight(&self) -> Option<usize> {
        match self.default_value {
            Some(DefaultValue::Text(text)) => Some(text_weight(text)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    /// It is read from the value of its name.
    Named,
    /// It is read from the whole object.
    Flattened,
    /// It is not in the schema, and always has its default.
    Skipped,
}

/// A `fn() -> T`, where `T` is the type of the field.
type Fill = unsafe fn();
/// What a field is when it is not given.
#[derive(Clone, Copy)]
pub(super) enum Preset {
    Made(FillAt, Fill),
    /// A copy of the value there, whose type can be copied.
    Copied(*const u8),
}

impl Preset {
    /// Puts the value at `to`.
    ///
    /// # Safety
    ///
    /// It is for a type of this size, and there is room for one at `to`.
    #[inline]
    pub(super) unsafe fn write(self, to: *mut u8, size: usize) {
        // SAFETY: as above.
        unsafe {
            match self {
                Self::Made(fill, default) => fill(to, default),
                Self::Copied(value) => to.copy_from_nonoverlapping(value, size),
            }
        }
    }
}

// SAFETY: the only pointer is to a value that is there for good and that any thread may
// read, as `Options::is` only takes those.
unsafe impl Send for Preset {}
// SAFETY: as above.
unsafe impl Sync for Preset {}

/// What puts what it returns at an address.
type FillAt = unsafe fn(*mut u8, Fill);
/// What looks at a field that is read.
#[derive(Clone, Copy)]
pub(super) enum Check {
    Code(CheckAt),
    /// What it has to be within.
    Limits(&'static [Limit], WithinAt),
}

/// A `fn(&mut T, bool) -> Option<Refusal>`.
type CheckAt = unsafe fn(*mut u8, bool) -> Option<Refusal>;
type WithinAt = unsafe fn(*const u8, &[Limit]) -> Option<Refusal>;

impl Check {
    /// # Safety
    ///
    /// There is a value of the type that it is for at `at`, and nothing else uses it.
    pub(super) unsafe fn of(self, at: *mut u8, given: bool) -> Option<Refusal> {
        // SAFETY: as above.
        unsafe {
            match self {
                Self::Code(check) => check(at, given),
                Self::Limits(limits, within) => within(at, limits),
            }
        }
    }
}

/// # Safety
///
/// There is room for a `T` at `to`, and `default` is a `fn() -> T`.
unsafe fn default_at<T>(to: *mut u8, default: Fill) {
    // SAFETY: as above.
    unsafe {
        let default = std::mem::transmute::<Fill, fn() -> T>(default);
        to.cast::<T>().write(default());
    }
}

/// The options of a field of the type `T`.
#[doc(hidden)]
pub struct Options<T> {
    all: ReadOptions,
    /// It both takes and makes a `T`, so it is for no other type, however related.
    of: PhantomData<fn(T) -> T>,
}

impl<T> Options<T> {
    pub const NONE: Self = Self::new(ReadOptions::NONE);

    const fn new(all: ReadOptions) -> Self {
        Self {
            all,
            of: PhantomData,
        }
    }

    /// The field reads the whole object.
    #[must_use]
    pub const fn flattened(self) -> Self {
        Self::new(ReadOptions {
            role: Role::Flattened,
            ..self.all
        })
    }

    /// What the field is when it is not given.
    #[must_use]
    pub const fn or(self, text: Option<DefaultValue>, default: fn() -> T) -> Self {
        Self::new(ReadOptions {
            // SAFETY: it is only called as what it is, by the `default_at` with it.
            default: Some(Preset::Made(default_at::<T>, unsafe {
                std::mem::transmute::<fn() -> T, Fill>(default)
            })),
            default_value: text,
            ..self.all
        })
    }

    /// The same for one that can be copied, such as a number, with its text.
    #[must_use]
    pub const fn is(self, text: &'static str, default: &'static T) -> Self
    where
        T: Copy + Send + Sync,
    {
        Self::new(ReadOptions {
            default: Some(Preset::Copied(std::ptr::from_ref(default).cast())),
            default_value: Some(DefaultValue::Text(text)),
            ..self.all
        })
    }

    /// What looks at the field once it is read, and is told whether it was given.
    #[must_use]
    pub const fn check(self, check: fn(&mut T, bool) -> Option<Refusal>) -> Self {
        Self::new(ReadOptions {
            // SAFETY: a reference is passed as a pointer is, and who calls it knows
            // that there is a `T`.
            check: Some(Check::Code(unsafe {
                std::mem::transmute::<fn(&mut T, bool) -> Option<Refusal>, CheckAt>(check)
            })),
            ..self.all
        })
    }

    /// The limits of a text, which are checked once it is read.
    #[must_use]
    pub const fn text<Kind>(self, limits: &'static [Limit]) -> Self
    where
        T: InputType,
        T::RawValueType: crate::validators::Text<Kind>,
    {
        self.limits(limits, text_at::<T, Kind>)
    }

    /// The same for a number.
    #[must_use]
    pub const fn number(self, limits: &'static [Limit]) -> Self
    where
        T: InputType,
        T::RawValueType: crate::validators::Number + InputType,
    {
        self.limits(limits, number_at::<T>)
    }

    /// The same for how many items a list has.
    #[must_use]
    pub const fn items<E>(self, limits: &'static [Limit]) -> Self
    where
        T: InputType,
        T::RawValueType: std::ops::Deref<Target = [E]> + InputType,
    {
        self.limits(limits, items_at::<T, E>)
    }

    const fn limits(self, limits: &'static [Limit], within: WithinAt) -> Self {
        Self::new(ReadOptions {
            check: Some(Check::Limits(limits, within)),
            ..self.all
        })
    }

    /// The errors do not say what the value was.
    #[must_use]
    pub const fn secret(self) -> Self {
        Self::new(ReadOptions {
            secret: true,
            ..self.all
        })
    }

    #[must_use]
    pub const fn extra(self, extra: &'static InputValueExtra) -> Self {
        Self::new(ReadOptions {
            extra: Some(extra),
            ..self.all
        })
    }
}

/// # Safety
///
/// There is a `T` at `at`.
unsafe fn text_at<T: InputType, Kind>(at: *const u8, limits: &[Limit]) -> Option<Refusal>
where
    T::RawValueType: crate::validators::Text<Kind>,
{
    // SAFETY: as above.
    within(unsafe { &*at.cast::<T>() }, limits, limits::text)
}

/// # Safety
///
/// As for [`text_at`].
unsafe fn number_at<T: InputType>(at: *const u8, limits: &[Limit]) -> Option<Refusal>
where
    T::RawValueType: crate::validators::Number + InputType,
{
    // SAFETY: as above.
    within(unsafe { &*at.cast::<T>() }, limits, limits::number)
}

/// # Safety
///
/// As for [`text_at`].
unsafe fn items_at<T: InputType, E>(at: *const u8, limits: &[Limit]) -> Option<Refusal>
where
    T::RawValueType: std::ops::Deref<Target = [E]> + InputType,
{
    // SAFETY: as above.
    within(unsafe { &*at.cast::<T>() }, limits, limits::items)
}

fn within<T: InputType>(value: &T, limits: &[Limit], within: limits::Within<T>) -> Option<Refusal>
where
    T::RawValueType: InputType,
{
    let mut error = within(value, limits)?;
    if T::TYPE_REF.is_secret() {
        error.hide_value();
    }
    Some(Refusal {
        error,
        from: T::RawValueType::type_name(),
    })
}

/// What a validator says of a field.
#[doc(hidden)]
pub struct Refusal {
    pub(super) error: Box<InputErrorParts>,
    pub(super) from: Cow<'static, str>,
}

/// What a validator says of a field.
#[doc(hidden)]
pub fn refusal<T: InputType>(error: InputValueError<T>) -> Option<Refusal> {
    Some(Refusal {
        error: error.parts,
        from: T::type_name(),
    })
}
