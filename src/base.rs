use std::{
    borrow::Cow,
    sync::{Arc, Weak},
};

use graphql_turbo_value::ConstValue;

use crate::{
    ContainerType, Context, Error, InputValueError, InputValueResult, Value,
    registry::{self, Registry},
    resolver_utils::{Call, ObjectTable, Output, Returned, View},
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
    registry::Text::Owned(format!("{}!", type_name()))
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

    /// Type the name.
    #[cfg(feature = "resolvers")]
    fn type_name() -> Cow<'static, str>;

    // The defaults of this method and others are for the macros, which write only
    // what the schema needs without `resolvers`. Code by hand has to have them, or
    // it does not compile with `resolvers`.
    #[cfg(not(feature = "resolvers"))]
    #[allow(missing_docs)]
    fn type_name() -> Cow<'static, str> {
        Self::TYPE_REF.type_name()
    }

    /// Qualified typename.
    fn qualified_type_name() -> registry::Text {
        non_null(Self::type_name)
    }

    /// Create type information in the registry and return qualified typename.
    #[cfg(feature = "resolvers")]
    fn create_type_info(registry: &mut registry::Registry) -> registry::Text;

    #[cfg(not(feature = "resolvers"))]
    #[allow(missing_docs)]
    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        registry.create_type_by_ref(Self::TYPE_REF)
    }

    /// Where the derive macros' static tables find this type: its own table,
    /// a wrapper of another type's, or `create_type_info`.
    #[doc(hidden)]
    const TYPE_REF: registry::TypeRef = registry::TypeRef::new(&registry::TypeRefKind::Code(
        <Self as InputType>::create_type_info,
    ));

    /// Parse from `Value`. None represents undefined.
    #[cfg(feature = "resolvers")]
    fn parse(value: Option<Value>) -> InputValueResult<Self>;

    #[cfg(not(feature = "resolvers"))]
    #[allow(missing_docs)]
    fn parse(_value: Option<Value>) -> InputValueResult<Self> {
        crate::resolver_utils::schema_only_input()
    }

    /// Convert to a `Value`, for defaults and the arguments of directives.
    ///
    /// # Errors
    ///
    /// When there is no value for it, such as for a number that is not finite.
    fn to_value(&self) -> crate::Result<Value>;

    /// Returns a reference to the raw value.
    #[cfg(feature = "resolvers")]
    fn as_raw_value(&self) -> Option<&Self::RawValueType>;

    #[cfg(not(feature = "resolvers"))]
    #[allow(missing_docs)]
    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        None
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
    /// Type the name.
    #[cfg(feature = "resolvers")]
    fn type_name() -> Cow<'static, str>;

    #[cfg(not(feature = "resolvers"))]
    #[allow(missing_docs)]
    fn type_name() -> Cow<'static, str> {
        Self::TYPE_REF.type_name()
    }

    /// Qualified typename.
    fn qualified_type_name() -> registry::Text {
        non_null(Self::type_name)
    }

    /// Create type information in the registry and return qualified typename.
    #[cfg(feature = "resolvers")]
    fn create_type_info(registry: &mut registry::Registry) -> registry::Text;

    #[cfg(not(feature = "resolvers"))]
    #[allow(missing_docs)]
    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        registry.create_type_by_ref(Self::TYPE_REF)
    }

    /// Where the derive macros' static tables find this type: its own table,
    /// a wrapper of another type's, or `create_type_info`.
    #[doc(hidden)]
    const TYPE_REF: registry::TypeRef = registry::TypeRef::new(&registry::TypeRefKind::Code(
        <Self as OutputType>::create_type_info,
    ));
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
        T::parse(value)
            .map(Box::new)
            .map_err(InputValueError::propagate)
    }

    fn to_value(&self) -> crate::Result<ConstValue> {
        T::to_value(&self)
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        self.as_ref().as_raw_value()
    }
}

impl<T: OutputType + ?Sized> OutputType for Arc<T> {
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
    type RawValueType = T::RawValueType;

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
        T::parse(value)
            .map(Arc::new)
            .map_err(InputValueError::propagate)
    }

    fn to_value(&self) -> crate::Result<ConstValue> {
        T::to_value(&self)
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
pub trait ComplexObject: Send + Sync {
    fn fields(
        registry: &mut registry::Registry,
    ) -> Vec<(crate::registry::Text, registry::MetaField)>;

    /// The fields for the `SimpleObject`'s static table: a table of their own
    /// when the derive could build one, otherwise `fields`.
    const FIELD_LIST: registry::FieldList =
        registry::FieldList::Code(<Self as ComplexObject>::fields);

    /// The fields, whose slots the methods below take. They are those of
    /// [`ContainerType`](crate::ContainerType).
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
        _objects: &'a [&'a dyn ContainerType],
        _ctx: &'a Context<'a>,
    ) -> Call<'a> {
        Call::none()
    }

    fn flattened<'a>(&'a self, _number: u16, _ctx: &'a Context<'a>) -> Call<'a> {
        Call::none()
    }
}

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
