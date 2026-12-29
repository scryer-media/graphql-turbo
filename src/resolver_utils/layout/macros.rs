// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The macros that make the tables, for the derive macros to call.

/// A [`Given`] of the calls on [`Options`]. Most fields that have any have one, and then
/// the compiler has one function to look at and not three.
#[doc(hidden)]
#[macro_export]
macro_rules! __given {
    ([$($slot:tt)+] $given:tt .$name:tt($($of:tt)*)) => {{
        // An error about the type of the field is where these names are.
        use $crate::__private::$given;
        $given::$name($($slot)+, $($of)*)
    }};
    ([$($slot:tt)+] $given:tt $($options:tt)+) => {
        $crate::__private::Given::new(
            $($slot)+,
            $crate::__private::Options::NONE $($options)+,
        )
    };
}

/// The places of these fields of the struct that the pointer `$object` is for. It is for
/// an `unsafe` block with a `use` for the names that are called, out of [`places`], where
/// there is nothing that is `unsafe`. That is what makes them those of the library: what
/// else has such a name where the macro is used is not called. It takes nothing but names,
/// those of fields with a `&` after each: nothing but a `&` can be before `raw mut`, and
/// nothing but a name after the `.` of a struct.
///
/// An error about a field is where its `&` is and up to its name, for these are the ends of
/// the expression. That is so with a `tt` only, for an `ident` is where the macro has it,
/// and if the names of the calls come from the same macro outside as these.
#[doc(hidden)]
#[macro_export]
macro_rules! __places {
    ($object:ident [$($then:tt)?] {$places:tt [$($field:tt $and:tt)*]}) => {
        $places($($and raw mut (*$object).$field),*)
    };
    ($object:ident [$then:tt] {$places:tt [$($field:tt $and:tt)*]} $($rest:tt)+) => {
        $then(
            $places($($and raw mut (*$object).$field),*),
            $crate::__places!($object [$then] $($rest)+),
        )
    };
    (
        $object:ident [$then:tt] {$places:tt [$($field:tt $and:tt)*] $($same:tt)+} $($rest:tt)*
    ) => {
        $then(
            $places($($and raw mut (*$object).$field),*),
            $crate::__places!($object [$then] {$places $($same)+} $($rest)*),
        )
    };
}

/// The same for the places of fields that are not in the schema, with a `;` between groups.
#[doc(hidden)]
#[macro_export]
macro_rules! __made_places {
    ($object:ident $places:ident $($field:ident)*) => {
        $crate::__private::places::$places($(&raw mut (*$object).$field),*)
    };
    ($object:ident $places:ident $($field:ident)*; $($rest:tt)+) => {
        $crate::__private::places::__PlacesThen(
            $crate::__private::places::$places($(&raw mut (*$object).$field),*),
            $crate::__made_places!($object $($rest)+),
        )
    };
}

/// The [`Fields`] of an object, `Self`: how many there are, the fields of the struct, the
/// texts and the rest that are in the [`HeldColumns`]. No more than 16 fields are after
/// the name of what has the places of so many, in braces.
///
/// ```
/// use graphql_turbo::__private::{Fields, HeldColumns};
///
/// struct Size {
///     width: i32,
///     height: i32,
/// }
///
/// impl Size {
///     const FIELDS: Fields<Self, HeldColumns> = graphql_turbo::__held_fields!(
///         2 [] [{__Places2 [width & height &]}] "%width &height " []
///     );
/// }
/// # fn main() {
/// Size::FIELDS.entries();
/// # }
/// ```
///
/// A field of a packed struct cannot be borrowed:
///
/// ```compile_fail,E0080
/// #[derive(graphql_turbo::SimpleObject)]
/// #[repr(packed)]
/// struct Packed {
///     small: bool,
///     wide: f64,
/// }
/// # fn main() {
/// graphql_turbo::__private::plain(&Packed { small: true, wide: 0.5 });
/// # }
/// ```
///
/// The fields are those of no other struct:
///
/// ```compile_fail,E0308
/// # use graphql_turbo::__private::{Fields, HeldColumns};
/// struct Small {
///     value: bool,
/// }
/// struct Large {
///     value: String,
/// }
///
/// impl Small {
///     const FIELDS: Fields<Large, HeldColumns> =
///         graphql_turbo::__held_fields!(1 [] [{__Places1 [value &]}] "%value " []);
/// }
/// ```
///
/// Nor are they those of a union:
///
/// ```compile_fail
/// # use graphql_turbo::__private::{Fields, HeldColumns};
/// union Either {
///     number: u64,
///     text: &'static str,
/// }
///
/// impl Either {
///     const FIELDS: Fields<Self, HeldColumns> =
///         graphql_turbo::__held_fields!(1 [] [{__Places1 [text &]}] "$text " []);
/// }
/// ```
///
/// There are as many as it says:
///
/// ```compile_fail,E0080
/// # use graphql_turbo::__private::{Fields, HeldColumns};
/// struct Small {
///     value: bool,
/// }
///
/// impl Small {
///     const FIELDS: Fields<Self, HeldColumns> =
///         graphql_turbo::__held_fields!(2 [] [{__Places1 [value &]}] "%value " []);
/// }
/// # fn main() {
/// Small::FIELDS.entries();
/// # }
/// ```
///
/// A call of the functions that this is made of is no way around `unsafe`:
///
/// ```compile_fail,E0133
/// use graphql_turbo::__private::{held_fields, places::__Places1};
///
/// let (one, mut two) = (1_u8, true);
/// let _: [_; 1] = held_fields(&raw const one, __Places1(&raw mut two));
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! __held_fields {
    (
        $count:literal
        [$($then:tt)?] [$({$places:tt $([$($field:tt $and:tt)*])+})+] $texts:literal $more:expr
    ) => {{
        // What comes from outside is not in the `unsafe` block.
        let __gql_more = const { &$more };
        let __gql_fields: &'static [_; $count] = &const {
            let mut __gql_object = $crate::__private::mem::MaybeUninit::<Self>::uninit();
            let __gql_object = &raw mut __gql_object as *mut Self;
            // SAFETY: as in `__held_object`.
            unsafe {
                let Self { .. } = *__gql_object;
                use $crate::__private::places::{$($then,)? $($places),*};
                $crate::__private::held_fields(
                    __gql_object,
                    $crate::__places!(__gql_object [$($then)?] $({$places $([$($field $and)*])+})+),
                )
            }
        };
        // SAFETY: the places are those of fields of an object of this type.
        unsafe {
            $crate::__private::Fields::<Self, _>::new(
                $crate::__private::HeldColumns::new(__gql_fields, $texts, __gql_more),
            )
        }
    }};
}

/// All that an object needs that only holds its fields: how many there are, its name and
/// its description in the schema, the texts and the fields as for [`__held_fields!`], and
/// a [`HeldMore`] if there is more to it.
///
/// One static has all of it, so that the compiler checks and evaluates one.
///
/// What is written in it is no way around `unsafe`:
///
/// ```compile_fail,E0133
/// struct Small {
///     value: bool,
/// }
/// graphql_turbo::__held_object! {
///     Small 1 "[Small!]!" "" "%value " [] [{__Places1 [value &]}] std::mem::zeroed()
/// }
/// # fn main() {}
/// ```
///
/// Nor is a function of the user called in the macro's own `unsafe` block:
///
/// ```compile_fail,E0432
/// use graphql_turbo::__private::places::__Places1;
///
/// struct Small {
///     value: bool,
/// }
/// const unsafe fn odd(at: *mut bool) -> __Places1<bool> {
///     __Places1(at)
/// }
/// graphql_turbo::__held_object! { Small 1 "[Small!]!" "" "%value " [] [{odd [value &]}] }
/// # fn main() {}
/// ```
///
/// Nor can it be used for a union:
///
/// ```compile_fail
/// union Either {
///     number: u64,
///     text: &'static str,
/// }
/// graphql_turbo::__held_object! { Either 1 "[Either!]!" "" "$text " [] [{__Places1 [text &]}] }
/// # fn main() {}
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! __held_object {
    (
        $ty:tt $(#[allow($allow:ident)])? $count:literal $name:literal $description:literal $texts:literal
        [$($then:tt)?] [$({$places:tt $([$($field:tt $and:tt)*])+})+] $($more:expr)?
    ) => {
        impl $crate::ObjectType for $ty {}
        impl $crate::OutputType for $ty {}
        $(#[allow($allow)])?
        impl $crate::__private::Output for $ty {
            const HELD: $crate::__private::Shows<Self> = {
                static __GQL_TABLE: $crate::__private::HeldTable<$count> = {
                    // What comes from outside is not in the `unsafe` block.
                    let __gql_more = [$(const { &$more })?];
                    let mut __gql_object =
                        $crate::__private::mem::MaybeUninit::<$ty>::uninit();
                    let __gql_object = &raw mut __gql_object as *mut $ty;
                    // SAFETY: only places are taken, and nothing of the object is read, for
                    // the pattern takes nothing of it. It does not compile for a union,
                    // whose patterns have no `..`, and a constant does not compile if the
                    // field is one of what the type is a `Deref` to. So the places are those
                    // of fields of an object of this type, and it is this static that the
                    // table is for.
                    unsafe {
                        let $ty { .. } = *__gql_object;
                        use $crate::__private::places::{$($then,)? $($places),*};
                        $crate::__private::held_table(
                            &__GQL_TABLE,
                            [$crate::__rust_name!($ty), $name, $description, $texts],
                            __gql_more,
                            __gql_object,
                            $crate::__places!(__gql_object [$($then)?] $({$places $([$($field $and)*])+})+),
                        )
                    }
                };
                // SAFETY: it is the table of this type.
                unsafe { $crate::__private::Shows::object(&__GQL_TABLE) }
            };
        }
    };
}

/// The same for an input object, which has to have every field of the struct: how many
/// there are, the names in the schema, their descriptions, the fields, the calls on
/// [`Options`] for some, and the fields that are not in the schema. Before such calls is a
/// name for all the places, and before each where in them its field is. An error about the
/// type of the field is where the tokens of that are.
///
/// ```
/// use graphql_turbo::__private::{Fields, ReadColumns};
///
/// struct Size {
///     width: i32,
///     height: i32,
/// }
///
/// impl Size {
///     const FIELDS: Fields<Self, ReadColumns> = graphql_turbo::__read_fields!(
///         2 ["width" "height"] "" [] [{__Places2 [width & height &]}] [all [& Given all.1](.or(None, || 2))] [__Places0]
///     );
/// }
/// # fn main() {
/// Size::FIELDS.entries();
/// # }
/// ```
///
/// One is missing here:
///
/// ```compile_fail
/// # use graphql_turbo::__private::{Fields, ReadColumns};
/// # struct Size {
/// #     width: i32,
/// #     height: i32,
/// # }
/// # impl Size {
/// const FIELDS: Fields<Self, ReadColumns> = graphql_turbo::__read_fields!(
///     1 ["width"] "" [] [{__Places1 [width &]}] [] [__Places0]
/// );
/// # }
/// ```
///
/// And there twice here:
///
/// ```compile_fail,E0025
/// # use graphql_turbo::__private::{Fields, ReadColumns};
/// # struct Size {
/// #     width: i32,
/// #     height: i32,
/// # }
/// # impl Size {
/// const FIELDS: Fields<Self, ReadColumns> = graphql_turbo::__read_fields!(
///     3 ["width" "height"] "" [] [{__Places2 [width & height &]}] [] [__Places1 width]
/// );
/// # }
/// ```
///
/// A default is not in an `unsafe` block, nor may it be of another type:
///
/// ```compile_fail,E0133
/// # use graphql_turbo::__private::{Fields, ReadColumns};
/// # struct Size {
/// #     width: i32,
/// # }
/// unsafe fn width() -> i32 {
///     1
/// }
/// # impl Size {
/// const FIELDS: Fields<Self, ReadColumns> = graphql_turbo::__read_fields!(
///     1 ["width"] "" [] [{__Places1 [width &]}] [all [& Given all.0](.or(None, || width()))] [__Places0]
/// );
/// # }
/// ```
///
/// ```compile_fail,E0308
/// # use graphql_turbo::__private::{Fields, ReadColumns};
/// # struct Size {
/// #     width: i32,
/// # }
/// # impl Size {
/// const FIELDS: Fields<Self, ReadColumns> = graphql_turbo::__read_fields!(
///     1 ["width"] "" [] [{__Places1 [width &]}] [all [& Given all.0](.or(None, || 1_i64))] [__Places0]
/// );
/// # }
/// ```
///
/// ```compile_fail,E0308
/// # use graphql_turbo::__private::{Fields, ReadColumns};
/// # struct Size {
/// #     width: i32,
/// # }
/// # impl Size {
/// const FIELDS: Fields<Self, ReadColumns> = graphql_turbo::__read_fields!(
///     1 ["width"] "" [] [{__Places1 [width &]}] [all [& Given all.0](.is("1", &1_i64))] [__Places0]
/// );
/// # }
/// ```
///
/// Options are for no place but one of these:
///
/// ```compile_fail,E0080
/// # use graphql_turbo::__private::{Fields, ReadColumns};
/// # struct Size {
/// #     width: i32,
/// # }
/// # impl Size {
/// const FIELDS: Fields<Self, ReadColumns> = graphql_turbo::__read_fields!(
///     1 ["width"] "" [] [{__Places1 [width &]}]
///     [all [& Given (std::ptr::null_mut::<i64>())](.or(None, || 1))] [__Places0]
/// );
/// # }
/// # fn main() {
/// Size::FIELDS.entries();
/// # }
/// ```
///
/// The fields are those of no other struct, nor of a union:
///
/// ```compile_fail,E0308
/// # use graphql_turbo::__private::{Fields, ReadColumns};
/// # struct Size {
/// #     width: i32,
/// # }
/// struct Large {
///     width: String,
/// }
/// # impl Size {
/// const FIELDS: Fields<Large, ReadColumns> =
///     graphql_turbo::__read_fields!(1 ["width"] "" [] [{__Places1 [width &]}] [] [__Places0]);
/// # }
/// ```
///
/// ```compile_fail
/// # use graphql_turbo::__private::{Fields, ReadColumns};
/// union Either {
///     width: i32,
/// }
/// impl Either {
///     const FIELDS: Fields<Self, ReadColumns> =
///         graphql_turbo::__read_fields!(1 ["width"] "" [] [{__Places1 [width &]}] [] [__Places0]);
/// }
/// ```
///
/// A field that is a `fn(&'a str)` is not one that is only for a `&'static str`, although
/// that is a supertype of it. It would keep the text of a caller for good:
///
/// ```compile_fail
/// use std::borrow::Cow;
///
/// use graphql_turbo::{registry::*, *};
///
/// struct Keep<'a>(fn(&'a str));
///
/// impl InputType for Keep<'static> {
///     type RawValueType = Self;
///
///     fn type_name() -> Cow<'static, str> {
///         "Keep".into()
///     }
///
///     fn create_type_info(registry: &mut Registry) -> Text {
///         <bool as InputType>::create_type_info(registry)
///     }
///
///     fn parse(_: Option<Value>) -> InputValueResult<Self> {
///         Ok(Keep(|_| {}))
///     }
///
///     fn to_value(&self) -> Result<Value> {
///         Ok(Value::Null)
///     }
///
///     fn as_raw_value(&self) -> Option<&Self> {
///         Some(self)
///     }
/// }
///
/// #[derive(InputObject)]
/// struct Holder<'a> {
///     keep: Keep<'a>,
/// }
/// # fn main() {}
/// ```
///
/// What is written in it is no way around `unsafe`:
///
/// ```compile_fail,E0133
/// # use graphql_turbo::__private::{Fields, ReadColumns};
/// # const unsafe fn seven() -> fn() -> u8 {
/// #     || 7
/// # }
/// struct Small {
///     value: u8,
/// }
/// impl Small {
///     const FIELDS: Fields<Self, ReadColumns> = graphql_turbo::__read_fields!(
///         1 ["value"] "" [] [{__Places1 [value &]}] [all [& Given all.0](.or(None, seven()))] [__Places0]
///     );
/// }
/// ```
///
/// ```compile_fail,E0133
/// use graphql_turbo::__private::{places::{__Places0, __Places1}, read_fields, readable};
///
/// let (one, mut two) = (1_u8, true);
/// let places = readable(__Places1(&raw mut two));
/// let _: [_; 1] = read_fields(&raw const one, &[""], &places, [], __Places0());
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! __read_fields {
    (
        $count:literal [$($name:literal)*] $descriptions:literal
        [$($then:tt)?] [$({$places:tt $([$($field:tt $and:tt)*])+})+] [$($all:ident $([$at:tt $given:tt $($slot:tt)+]($($options:tt)+))+)?]
        [$($more_places:ident $($skipped:ident)*);+]
    ) => {{
        let __gql_fields: &'static [_; $count] = &const {
            let mut __gql_object = $crate::__private::mem::MaybeUninit::<Self>::uninit();
            let __gql_object = &raw mut __gql_object as *mut Self;
            // SAFETY: as in `__read_object`.
            let mut __gql_places = unsafe {
                let Self { $($($($field: _,)*)+)+ $($($skipped: _,)*)+ } = *__gql_object;
                let Self { .. } = *__gql_object;
                use $crate::__private::places::{$($then,)? $($places),*};
                $crate::__private::readable($crate::__places!(__gql_object [$($then)?] $({$places $([$($field $and)*])+})+))
            };
            // What comes from outside is not in the `unsafe` block.
            $(let $all = &__gql_places.0;)?
            let __gql_given = [$($($crate::__given!([$at $($slot)+] $given $($options)+)),+)?];
            // SAFETY: as above.
            unsafe {
                $crate::__private::read_fields(
                    __gql_object,
                    &[$($name),*],
                    &raw mut __gql_places,
                    __gql_given,
                    $crate::__made_places!(__gql_object $($more_places $($skipped)*);+),
                )
            }
        };
        // SAFETY: the places are those of fields of an object of this type, and there is
        // one for each of these.
        unsafe {
            $crate::__private::Fields::<Self, _>::new(
                $crate::__private::ReadColumns::new(__gql_fields, $descriptions),
            )
        }
    }};
}

/// All that an input object needs whose fields are read without any code for it: its name
/// and its description in the schema, the same as for [`__read_fields!`], and an
/// [`InputObjectDesc`] if there is more to it.
///
/// ```compile_fail,E0133
/// struct Small {
///     value: u8,
/// }
/// graphql_turbo::__read_object! {
///     Small "[Small!]!" "" 1 ["value"] "" [] [{__Places1 [value &]}] [] [__Places0] std::mem::zeroed()
/// }
/// # fn main() {}
/// ```
///
/// ```compile_fail
/// struct Small {
///     value: u8,
///     other: u8,
/// }
/// graphql_turbo::__read_object! {
///     Small "[Small!]!" "" 1 ["value"] "" [] [{__Places1 [value &]}] [] [__Places0]
/// }
/// # fn main() {}
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! __read_object {
    (
        $ty:tt $(#[allow($allow:ident)])? $listed:literal $description:literal
        $count:literal [$($name:literal)*] $descriptions:literal
        [$($then:tt)?] [$({$places:tt $([$($field:tt $and:tt)*])+})+] [$($all:ident $([$at:tt $given:tt $($slot:tt)+]($($options:tt)+))+)?]
        [$($more_places:ident $($skipped:ident)*);+] $($more:expr)?
    ) => {
        $(#[allow($allow)])?
        impl $crate::InputType for $ty {
            type RawValueType = Self;

            const READS: $crate::__private::Reads<Self> = {
                static __GQL_TABLE: $crate::__private::ReadTable<$count> = {
                    use $crate::__private::NotDropped as _;

                    let mut __gql_object =
                        $crate::__private::mem::MaybeUninit::<$ty>::uninit();
                    let __gql_object = &raw mut __gql_object as *mut $ty;
                    // SAFETY: only places are taken, and nothing of the object is read, for
                    // the patterns take nothing of it. The first one does not compile if a
                    // field is missing or there twice, nor if one is no field of the type
                    // itself. The second one does not for a union.
                    let mut __gql_places = unsafe {
                        let $ty { $($($($field: _,)*)+)+ $($($skipped: _,)*)+ } = *__gql_object;
                        let $ty { .. } = *__gql_object;
                        use $crate::__private::places::{$($then,)? $($places),*};
                        $crate::__private::readable($crate::__places!(__gql_object [$($then)?] $({$places $([$($field $and)*])+})+))
                    };
                    // What comes from outside is not in the `unsafe` block.
                    $(let $all = &__gql_places.0;)?
                    let __gql_given = [$($($crate::__given!([$at $($slot)+] $given $($options)+)),+)?];
                    let __gql_more = [$(const { &$more })?];
                    // SAFETY: as above, so the places are those of the fields of an object
                    // of this type, and there is one for each of these. The options are for
                    // some that are in there: a constant does not compile that measures how
                    // far apart the places of two variables are. It is this static that the
                    // table is for.
                    unsafe {
                        $crate::__private::read_table(
                            &__GQL_TABLE,
                            [$crate::__rust_name!($ty), $listed, $description, $descriptions],
                            __gql_more,
                            $crate::__private::Dropped::<$ty>::BY_ITSELF,
                            __gql_object,
                            &[$($name),*],
                            &raw mut __gql_places,
                            __gql_given,
                            $crate::__made_places!(__gql_object $($more_places $($skipped)*);+),
                        )
                    }
                };
                // SAFETY: it is the table of this type.
                unsafe { $crate::__private::Reads::object(&__GQL_TABLE) }
            };
        }
        impl $crate::InputObjectType for $ty {}
    };
}
