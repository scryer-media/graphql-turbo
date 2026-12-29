// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The names and the values of an enum, for all enums at once.

use std::marker::PhantomData;

use super::{
    held::{Shows, Way},
    read::{Gone, How, Ops, ReadOps, Reads},
};
use crate::{
    InputType,
    error::InputErrorParts,
    registry::{Kept, TypeRef, TypeTable},
    resolver_utils::{
        ObjectName, Supplied,
        r#enum::{EnumTable, enum_name, enum_ref, find_name},
    },
};

impl<T: super::EnumType + InputType<RawValueType = T>> Reads<T> {
    /// An enum that registers itself in code. It is one of its values.
    #[must_use]
    pub const fn enumeration() -> Self {
        let ops = Ops::new(
            const {
                &enum_of::<T>(
                    const {
                        &EnumHead::of::<T>(
                            TypeRef::new(
                                const { &TypeTable::code(<T as InputType>::create_type_info) },
                            ),
                            ObjectName::Code(<T as InputType>::type_name),
                        )
                    },
                )
            },
        );
        Self::known(Some(ops), None, true)
    }

    /// An enum with a table, in which its name is.
    #[must_use]
    pub const fn named() -> Self {
        let ops = Ops::new(const { &enum_of::<T>(HeadOf::<T>::HEAD) });
        Self::known(Some(ops), Some(HeadOf::<T>::HEAD.ty), true)
    }
}

impl<T: super::EnumType> Shows<T> {
    /// The same for the values of one.
    #[must_use]
    pub const fn named() -> Self {
        Self::by(Way::Enum(Kept::new(HeadOf::<T>::HEAD)))
    }
}

/// What there is to know of an enum without its type.
pub(crate) struct EnumHead {
    pub(super) ty: TypeRef,
    pub(super) name: ObjectName,
    names: &'static [&'static str],
    /// The first of `len` values of `size` bytes in a row, one for each of these names.
    values: *const u8,
    len: usize,
    size: usize,
    /// The name of a value, or `None` if it is found by the byte of it.
    shown: Option<unsafe fn(*const u8) -> &'static str>,
}

// SAFETY: the only pointer is to values that are there for good, and `EnumType` is `Send`
// and `Copy`: another thread copies them, and does nothing else with them.
unsafe impl Send for EnumHead {}
// SAFETY: as above.
unsafe impl Sync for EnumHead {}

impl EnumHead {
    pub(super) const fn of<T: super::EnumType>(ty: TypeRef, name: ObjectName) -> Self {
        assert!(
            T::NAMES.len() == T::VALUES.len(),
            "an enum has to have a name for each value, and a value for each name"
        );
        Self {
            ty,
            name,
            names: T::NAMES,
            values: T::VALUES.as_ptr().cast(),
            len: T::VALUES.len(),
            size: size_of::<T>(),
            shown: if T::TABLE.whole {
                None
            } else {
                Some(name_at::<T>())
            },
        }
    }

    /// # Safety
    ///
    /// There is a value of the enum at `at`.
    #[inline]
    pub(super) unsafe fn name_at(&self, at: *const u8) -> &'static str {
        // SAFETY: as above. Without a function for it, the enum is a whole one, and so are
        // its values.
        unsafe {
            match self.shown {
                None => name_of_bytes(self.names, self.values, self.len, self.size, at),
                Some(name) => name(at),
            }
        }
    }
}

impl<T> EnumTable<T> {
    /// The same for an enum, so that the library finds the names without code for it.
    ///
    /// # Safety
    ///
    /// If a `T` has the size of one byte, that has been written in all there are.
    pub const unsafe fn whole(
        texts: [&'static str; 3],
        names: &'static [&'static str],
        values: &'static [T],
        descriptions: &'static [&'static str],
    ) -> Self {
        let mut table = Self::new(texts, names, values, descriptions);
        table.whole = size_of::<T>() <= 1;
        table
    }
}

/// The name of a value of an enum whose table is a `whole` one.
pub(in crate::resolver_utils) fn whole_name<T: super::EnumType>(value: &T) -> &'static str {
    assert!(T::TABLE.whole);
    // SAFETY: so all bytes of this and of the others have been written, which have the
    // same size.
    unsafe {
        name_of_bytes(
            T::NAMES,
            T::VALUES.as_ptr().cast(),
            T::VALUES.len(),
            size_of::<T>(),
            std::ptr::from_ref(value).cast(),
        )
    }
}

/// The name of the value at `at`, which is the one of `len` from `values` on that has the
/// same byte. Every enum shares it.
///
/// # Safety
///
/// All of these are there, and have `size` bytes, at most one, which have been written.
#[inline]
unsafe fn name_of_bytes(
    names: &[&'static str],
    values: *const u8,
    len: usize,
    size: usize,
    at: *const u8,
) -> &'static str {
    if size == 0 {
        return enum_name(names, 0);
    }
    // SAFETY: as the caller says.
    let (value, values) = unsafe { (at.read(), std::slice::from_raw_parts(values, len)) };
    // Most count from 0, as the names do.
    let index = usize::from(value);
    if values.get(index) == Some(&value) {
        return enum_name(names, index);
    }
    let index = values.iter().position(|other| *other == value);
    enum_name(names, index.unwrap_or(usize::MAX))
}

/// See [`with_ref`].
const fn name_at<T: super::EnumType>() -> unsafe fn(*const u8) -> &'static str {
    // SAFETY: who calls it knows that there is a `T`, which can be copied.
    |at| unsafe { at.cast::<T>().read() }.name()
}

/// The one of an enum with a table.
struct HeadOf<T>(PhantomData<T>);

impl<T: super::EnumType> HeadOf<T> {
    const HEAD: &'static EnumHead =
        &EnumHead::of::<T>(enum_ref::<T>(), ObjectName::Listed(T::TABLE.listed));
}

/// Not one more function for each step: the compiler goes through them for each enum.
#[inline]
const fn enum_of<T: super::EnumType>(head: &'static EnumHead) -> ReadOps {
    ReadOps {
        size: size_of::<T>(),
        align: align_of::<T>(),
        // It can be copied.
        gone: Gone::Nothing,
        how: How::Enum(Kept::new(head)),
    }
}

/// Reads an enum.
///
/// # Safety
///
/// There is room for a value of the type that `head` is for.
#[inline(never)]
pub(super) unsafe fn read_enum(
    head: &'static EnumHead,
    to: *mut u8,
    value: &mut Supplied<'_>,
) -> Option<Box<InputErrorParts>> {
    let EnumHead {
        name,
        names,
        values,
        len,
        size,
        ..
    } = head;
    let mut index = 0;
    if let Some(error) = find_name(value, names, *len, &|| name.get(), &mut index) {
        return Some(error);
    }
    if index >= *len {
        return Some(value.unexpected(name.get()));
    }
    // SAFETY: `index` is less than `len`, and `EnumHead::of` has `values` from a slice of so
    // many values of the enum, which have `size` bytes and can be copied. There is room for
    // one at `to`.
    // It is not read as a number: nobody says that all of it was written.
    unsafe {
        match *size {
            // As nearly every enum is, and there is no call for it then.
            1 => values.add(index).copy_to_nonoverlapping(to, 1),
            size => values.add(index * size).copy_to_nonoverlapping(to, size),
        }
    };
    None
}
