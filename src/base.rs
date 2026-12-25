// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    borrow::Cow,
    sync::{Arc, Weak},
};

use graphql_turbo_value::ConstValue;

use crate::{
    Context, Error, InputValueResult, Value,
    error::InputErrorParts,
    registry::{self, Registry},
    resolver_utils::{
        Call, ObjectTable, Output, Reads, Returned, Shows, Stream, Supplied, View, from_read,
        layout,
    },
};

#[doc(hidden)]
pub trait Description {
    fn description() -> &'static str;
}

/// Used to specify the GraphQL Type name.
pub trait TypeName: Send + Sync {
    /// Returns a GraphQL type name.
    fn type_name() -> Cow<'static, str>;
}

/// What a type is called that is not nullable.
#[inline(never)]
pub(crate) fn non_null(type_name: fn() -> Cow<'static, str>) -> registry::Text {
    registry::non_null_name(&type_name())
}

/// Represents a GraphQL input type.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is no GraphQL input type",
    label = "an argument or a field of an input object cannot be this",
    note = "derive `InputObject`, `OneofObject`, `Enum` or `NewType` for it, or use `#[Scalar]`",
    note = "the context is `ctx: &Context<'_>` right after `&self`, and borrowed text is written as `&str` and not as a type alias"
)]
pub trait InputType: Send + Sync + Sized {
    /// The raw type used for validator.
    ///
    /// Usually it is `Self`, but the wrapper type is its internal type.
    ///
    /// For example:
    ///
    /// `i32::RawValueType` is `i32`
    /// `Option<i32>::RawValueType` is `i32`.
    type RawValueType: ?Sized;

    /// Whether the items of a list are in the order of the request. Those of a set
    /// are not.
    #[doc(hidden)]
    const HAS_ORDER: bool = true;

    /// The name of the type.
    ///
    /// This and [`create_type_info`](Self::create_type_info) have a default for the
    /// types of the derive macros, which have a table. Another type does not compile
    /// where it is used without them.
    ///
    /// ```compile_fail,E0080
    /// use graphql_turbo::*;
    ///
    /// struct Number(i32);
    ///
    /// impl InputType for Number {
    ///     type RawValueType = Self;
    ///
    ///     fn parse(_: Option<Value>) -> InputValueResult<Self> {
    ///         Ok(Self(1))
    ///     }
    ///
    ///     fn to_value(&self) -> Result<Value> {
    ///         Ok(Value::from(self.0))
    ///     }
    ///
    ///     fn as_raw_value(&self) -> Option<&Self> {
    ///         Some(self)
    ///     }
    /// }
    ///
    /// # fn main() {
    /// Number::type_name();
    /// # }
    /// ```
    fn type_name() -> Cow<'static, str> {
        Cow::Borrowed(const { Self::TYPE_REF.table_name() })
    }

    /// Qualified typename.
    fn qualified_type_name() -> registry::Text {
        non_null(Self::type_name)
    }

    /// Create type information in the registry and return qualified typename.
    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        registry.create_type_by_ref(const { Self::TYPE_REF.with_table() })
    }

    /// Where the derive macros' static tables find this type: its own table,
    /// a wrapper of another type's, or `create_type_info`.
    #[doc(hidden)]
    const TYPE_REF: registry::TypeRef = match Self::READS.type_ref() {
        Some(table) => table,
        None => registry::TypeRef::input_code::<Self>(),
    };

    /// How the library reads a value of this type without code for it.
    #[doc(hidden)]
    const READS: Reads<Self> = Reads::UNKNOWN;

    /// Parse from `Value`. None represents undefined.
    ///
    /// This, [`to_value`](Self::to_value) and [`as_raw_value`](Self::as_raw_value)
    /// have a default for the types of the derive macros. Another type does not
    /// compile where it is used without them.
    ///
    /// ```compile_fail,E0080
    /// use graphql_turbo::*;
    ///
    /// struct Number(i32);
    ///
    /// impl InputType for Number {
    ///     type RawValueType = Self;
    ///
    ///     fn type_name() -> std::borrow::Cow<'static, str> {
    ///         "Number".into()
    ///     }
    ///
    ///     fn create_type_info(_: &mut registry::Registry) -> registry::Text {
    ///         "Number!".into()
    ///     }
    /// }
    ///
    /// # fn main() {
    /// Number::parse(None);
    /// # }
    /// ```
    fn parse(value: Option<Value>) -> InputValueResult<Self> {
        #[cfg(not(feature = "resolvers"))]
        {
            let _ = value;
            crate::resolver_utils::schema_only_input()
        }
        #[cfg(feature = "resolvers")]
        {
            const { Self::READS.expect() }
            from_read(layout::read(&mut Supplied::from(value)))
        }
    }

    /// The same for a value that stays where it is, with the error that all types
    /// share: code that is compiled for every type does with less that way.
    #[doc(hidden)]
    fn read_value(value: &mut Supplied<'_>) -> Result<Self, Box<InputErrorParts>> {
        #[cfg(feature = "resolvers")]
        if const { Self::READS.is_known() } {
            return layout::read(value);
        }
        match Self::parse(value.take()) {
            Ok(value) => Ok(value),
            Err(error) => Err(error.parts),
        }
    }

    /// Convert to a `Value`, for defaults and the arguments of directives.
    ///
    /// # Errors
    ///
    /// When there is no value for it, such as for a number that is not finite.
    fn to_value(&self) -> crate::Result<Value> {
        const { Self::READS.expect() }
        layout::write(self)
    }

    /// Returns a reference to the raw value.
    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        #[cfg(feature = "resolvers")]
        const {
            Self::READS.expect()
        }
        Self::READS.raw(self)
    }
}

/// Represents a GraphQL output type. What a value of it is, [`Output`] says.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is no GraphQL output type",
    label = "a field cannot return this",
    note = "derive `SimpleObject`, `Enum`, `Union`, `Interface` or `NewType` for it, or use `#[Object]` or `#[Scalar]`",
    note = "a type with `InputObject` is for arguments only: it can derive `SimpleObject` as well"
)]
pub trait OutputType: Output {
    /// The name of the type.
    ///
    /// This and [`create_type_info`](Self::create_type_info) have a default for the
    /// types of the derive macros, which have a table. Another type does not compile
    /// where it is used without them.
    fn type_name() -> Cow<'static, str> {
        Cow::Borrowed(const { Self::TYPE_REF.table_name() })
    }

    /// Qualified typename.
    fn qualified_type_name() -> registry::Text {
        non_null(Self::type_name)
    }

    /// Create type information in the registry and return qualified typename.
    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        registry.create_type_by_ref(const { Self::TYPE_REF.with_table() })
    }

    /// Where the derive macros' static tables find this type: its own table,
    /// a wrapper of another type's, or `create_type_info`.
    #[doc(hidden)]
    const TYPE_REF: registry::TypeRef = match Self::SHOWS.type_ref() {
        Some(table) => table,
        None => registry::TypeRef::output_code::<Self>(),
    };

    /// How the library gets to the view of a value without code for this type.
    #[doc(hidden)]
    const SHOWS: Shows<Self> = Self::HELD;
}

impl<T: Output + ?Sized> Output for &T {
    fn view(&self) -> View<'_> {
        T::view(self)
    }

    fn into_returned<'a>(self) -> Returned<'a>
    where
        Self: 'a,
    {
        Returned::view(T::view(self))
    }
}

impl<T: Output + ?Sized> Output for Box<T> {
    fn view(&self) -> View<'_> {
        T::view(self)
    }
}

impl<T: Output + ?Sized> Output for Arc<T> {
    fn view(&self) -> View<'_> {
        T::view(self)
    }
}

impl<T: OutputType + ?Sized> Output for Weak<T> {
    fn view(&self) -> View<'_> {
        View::made(self.upgrade())
    }

    fn into_returned<'a>(self) -> Returned<'a>
    where
        Self: 'a,
    {
        self.upgrade().into_returned()
    }
}

/// An error where a value would be, which may be `null` or not.
#[cold]
#[inline(never)]
fn no_value<'a>(err: Error, type_name: fn() -> registry::Text) -> View<'a> {
    let view = View::error(err);
    if type_name().ends_with('!') {
        view
    } else {
        view.nullable()
    }
}

impl<T: OutputType, E: Into<Error> + Send + Sync + Clone> Output for Result<T, E> {
    fn view(&self) -> View<'_> {
        match self {
            Ok(value) => value.view(),
            Err(err) => no_value(err.clone().into(), T::qualified_type_name),
        }
    }

    fn into_returned<'a>(self) -> Returned<'a>
    where
        Self: 'a,
    {
        match self {
            Ok(value) => value.into_returned(),
            Err(err) => Returned::view(no_value(err.into(), T::qualified_type_name)),
        }
    }

    fn is_error(&self) -> bool
    where
        Self: Sized,
    {
        self.is_err()
    }
}

impl<T: OutputType + ?Sized> OutputType for &T {
    const SHOWS: Shows<Self> = Shows::reference();

    const TYPE_REF: registry::TypeRef = T::TYPE_REF;

    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn qualified_type_name() -> registry::Text {
        T::qualified_type_name()
    }

    fn create_type_info(registry: &mut Registry) -> registry::Text {
        T::create_type_info(registry)
    }
}

impl<T: OutputType + Sync, E: Into<Error> + Send + Sync + Clone> OutputType for Result<T, E> {
    const TYPE_REF: registry::TypeRef = T::TYPE_REF;

    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn qualified_type_name() -> registry::Text {
        T::qualified_type_name()
    }

    fn create_type_info(registry: &mut Registry) -> registry::Text {
        T::create_type_info(registry)
    }
}

/// A GraphQL object.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is no GraphQL object",
    label = "this has to be an object",
    note = "derive `SimpleObject` for it, or use `#[Object]`"
)]
pub trait ObjectType: OutputType {
    /// Whether it is [`EmptyFields`](crate::connection::EmptyFields), for what has other
    /// code for an object that never has a field.
    #[doc(hidden)]
    const NO_FIELDS: bool = false;

    /// Whether it stands for no object at all, as [`EmptyMutation`] does.
    ///
    /// [`EmptyMutation`]: crate::EmptyMutation
    #[doc(hidden)]
    fn is_empty() -> bool {
        false
    }
}

impl<T: ObjectType + ?Sized> ObjectType for &T {}

impl<T: ObjectType + ?Sized> ObjectType for Box<T> {}

impl<T: ObjectType + ?Sized> ObjectType for Arc<T> {}

/// A GraphQL interface.
pub trait InterfaceType: OutputType {}

/// A GraphQL interface.
pub trait UnionType: OutputType {}

/// A GraphQL input object.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is no GraphQL input object",
    label = "this has to be an input object",
    note = "derive `InputObject` or `OneofObject` for it"
)]
pub trait InputObjectType: InputType {}

/// A GraphQL oneof input object.
pub trait OneofObjectType: InputObjectType {}

impl<T: OutputType + ?Sized> OutputType for Box<T> {
    const SHOWS: Shows<Self> = Shows::boxed();

    const TYPE_REF: registry::TypeRef = T::TYPE_REF;

    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn qualified_type_name() -> registry::Text {
        T::qualified_type_name()
    }

    fn create_type_info(registry: &mut Registry) -> registry::Text {
        T::create_type_info(registry)
    }
}

impl<T: InputType> InputType for Box<T> {
    const READS: Reads<Self> = Reads::boxed();

    type RawValueType = T::RawValueType;

    const TYPE_REF: registry::TypeRef = T::TYPE_REF;

    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn qualified_type_name() -> registry::Text {
        T::qualified_type_name()
    }

    fn create_type_info(registry: &mut Registry) -> registry::Text {
        T::create_type_info(registry)
    }

    fn parse(value: Option<ConstValue>) -> InputValueResult<Self> {
        from_read(layout::read(&mut Supplied::from(value)))
    }

    fn read_value(value: &mut Supplied<'_>) -> Result<Self, Box<InputErrorParts>> {
        layout::read(value)
    }

    fn to_value(&self) -> crate::Result<ConstValue> {
        T::to_value(self)
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        self.as_ref().as_raw_value()
    }
}

impl<T: OutputType + ?Sized> OutputType for Arc<T> {
    const SHOWS: Shows<Self> = Shows::shared();

    const TYPE_REF: registry::TypeRef = T::TYPE_REF;

    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn qualified_type_name() -> registry::Text {
        T::qualified_type_name()
    }

    fn create_type_info(registry: &mut Registry) -> registry::Text {
        T::create_type_info(registry)
    }
}

impl<T: InputType> InputType for Arc<T> {
    const READS: Reads<Self> = Reads::shared();

    type RawValueType = T::RawValueType;

    const TYPE_REF: registry::TypeRef = T::TYPE_REF;

    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn qualified_type_name() -> registry::Text {
        T::qualified_type_name()
    }

    fn create_type_info(registry: &mut Registry) -> registry::Text {
        T::create_type_info(registry)
    }

    fn parse(value: Option<ConstValue>) -> InputValueResult<Self> {
        from_read(layout::read(&mut Supplied::from(value)))
    }

    fn read_value(value: &mut Supplied<'_>) -> Result<Self, Box<InputErrorParts>> {
        layout::read(value)
    }

    fn to_value(&self) -> crate::Result<ConstValue> {
        T::to_value(self)
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        self.as_ref().as_raw_value()
    }
}

impl<T: OutputType + ?Sized> OutputType for Weak<T> {
    fn type_name() -> Cow<'static, str> {
        <Option<Arc<T>> as OutputType>::type_name()
    }

    fn qualified_type_name() -> registry::Text {
        <Option<Arc<T>> as OutputType>::qualified_type_name()
    }

    fn create_type_info(registry: &mut Registry) -> registry::Text {
        <Option<Arc<T>> as OutputType>::create_type_info(registry)
    }
}

#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` has `#[graphql(complex)]` and no resolvers",
    label = "there is no `#[ComplexObject]` for this",
    note = "write `#[ComplexObject] impl {Self} {{ .. }}`, or remove `complex`"
)]
pub trait ComplexObject: Send + Sync + HasComplex {
    /// The fields for the schema. An impl has this or `FIELD_LIST`: it does not compile
    /// where it is used without both.
    fn fields(
        registry: &mut registry::Registry,
    ) -> Vec<(crate::registry::Text, registry::MetaField)> {
        const { Self::FIELD_LIST.expect_static() }.build(registry)
    }

    /// The fields for the `SimpleObject`'s static table: a table of their own
    /// when the derive could build one, otherwise `fields`.
    const FIELD_LIST: registry::FieldList =
        registry::FieldList::Code(<Self as ComplexObject>::fields);

    /// The fields, whose slots the methods below take. They are those of
    /// `ContainerType`.
    const TABLE: &'static ObjectTable;

    fn call<'a>(&'a self, _slot: u16, _ctx: &'a Context<'a>) -> Call<'a> {
        Call::none()
    }

    fn guard<'a>(&'a self, _slot: u16, ctx: &'a Context<'a>) -> Call<'a> {
        Call::refuse(ctx)
    }

    fn batch<'a>(
        &'a self,
        _slot: u16,
        _objects: &'a [crate::resolver_utils::ObjectRef<'a>],
        _ctx: &'a Context<'a>,
    ) -> Call<'a> {
        Call::none()
    }

    fn flattened<'a>(&'a self, _number: u16, _ctx: &'a Context<'a>) -> Call<'a> {
        Call::none()
    }
}

/// An object that also has the fields of a [`ComplexObject`]. `SimpleObject` implements it
/// if it was told so.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "the resolvers of this `#[ComplexObject]` are not in the schema",
    label = "`{Self}` has no `#[graphql(complex)]`",
    note = "write `#[derive(SimpleObject)] #[graphql(complex)]` for `{Self}`"
)]
pub trait HasComplex {}

/// What a resolver may fail with.
///
/// It says what `Into<Error>` would not to who returns something else.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "a resolver cannot fail with `{Self}`",
    label = "`{Self}` is no error that a response can have",
    note = "implement `Display` for `{Self}`, which makes it one, or return `graphql_turbo::Result` and convert the error"
)]
pub trait ResolverError: Into<Error> {}

#[diagnostic::do_not_recommend]
impl<E: Into<Error>> ResolverError for E {}

/// What the resolver of a subscription returns.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` is no stream",
    label = "the resolver of a subscription returns a stream",
    note = "return `impl Stream<Item = {Self}>` for events of this type"
)]
pub trait EventStream: Stream {}

#[diagnostic::do_not_recommend]
impl<S: Stream> EventStream for S {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pointers_and_results_are_named_like_what_they_hold() {
        fn check<T: OutputType>() {
            assert_eq!(T::qualified_type_name(), "Int");
            assert_eq!(Vec::<T>::qualified_type_name(), "[Int]!");
        }
        check::<Option<i32>>();
        check::<&Option<i32>>();
        check::<Box<Option<i32>>>();
        check::<Arc<Option<i32>>>();
        check::<Weak<i32>>();
        check::<Result<Option<i32>, Error>>();
        assert_eq!(
            <Box<Option<i32>> as InputType>::qualified_type_name(),
            "Int"
        );
        assert_eq!(
            <Arc<Option<i32>> as InputType>::qualified_type_name(),
            "Int"
        );
        assert_eq!(<&i32 as OutputType>::qualified_type_name(), "Int!");
    }
}
