// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a dynamic schema is to the executor, which is the same for all schemas.
//!
//! The executor knows objects, whose fields have numbers, and values, which it asks what
//! they are. Here an [`Object`] with its data is such an object, and a [`FieldValue`]
//! with the [`TypeRef`] it is to have is such a value. No Rust type says that a value is
//! of its type, so that is checked where it is shown.

use std::{
    borrow::Cow,
    pin::Pin,
    sync::atomic::{AtomicUsize, Ordering},
    task::{Context as TaskContext, Poll, ready},
};

use futures_util::future::BoxFuture;

use super::{
    Enum, FieldFuture, FieldValue, Object, ObjectAccessor, ResolverContext, Scalar, Type, TypeRef,
    field::{BoxResolverFn, FieldValueInner},
    read::read_arguments,
    scalar::BuiltIn,
};
use crate::{
    Any, Context, Error, ErrorCode, JsonWriter, Name, Number, Result, SchemaEnv, Value,
    hash::IndexMap,
    int_width::InputRules,
    parser::__private::plan::{Asked, Guards},
    registry::{MetaType, Text},
    resolver_utils::{
        Call, Fallible, INT_TOO_WIDE, Leaf, List, OBJECT_GUARD, Outcome, Output, Returned, ToKeep,
        View, Wait, pin_waiter,
    },
};

/// The types of a dynamic schema, by their names. A schema of Rust types has none here.
#[derive(Default)]
pub(crate) struct Types {
    pub(super) by_name: IndexMap<Text, Type>,
    /// What finds the entities of a request, all of them at once.
    pub(super) entities: Option<EntityResolver>,
}

/// The resolver of `_entities`.
pub(super) struct EntityResolver {
    pub resolver_fn: BoxResolverFn,
    /// The type of the field.
    pub ty: TypeRef,
}

impl Types {
    /// Whether the schema is not a dynamic one, so that nothing is read with these.
    pub(crate) fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }

    /// The object that an operation starts at, if there is one of that name.
    pub(crate) fn root<'a>(
        &'a self,
        name: Option<&Text>,
        value: &'a FieldValue<'a>,
    ) -> Option<NamedObject<'a>> {
        let object = self.by_name.get(name?)?.as_object()?;
        Some(NamedObject { object, value })
    }
}

/// Stands for a type of objects in the plans of a query, see [`NamedObject::key`].
#[derive(Debug)]
pub(super) struct ObjectKey(usize);

impl ObjectKey {
    /// One that no other type has. A document may be there for longer than the schema it
    /// ran on, and so may its plans. So this is no address, which another type may have
    /// later. It is odd, which no address of an
    /// [`ObjectTable`](crate::resolver_utils::ObjectTable) is.
    pub(super) fn next() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        Self(NEXT.fetch_add(2, Ordering::Relaxed))
    }
}

/// An object of a dynamic schema: its type, and the data that its resolvers get. The slot
/// of a field is its place among the fields of the type.
#[derive(Clone, Copy)]
pub struct NamedObject<'a> {
    object: &'a Object,
    value: &'a FieldValue<'a>,
}

impl<'a> NamedObject<'a> {
    #[inline]
    pub(crate) fn key(self) -> usize {
        self.object.key.0
    }

    pub(crate) fn type_name(self) -> &'a str {
        &self.object.name
    }

    /// The slot of a field, and the guards that are asked before it.
    pub(crate) fn find(self, name: &str) -> Option<(u16, Guards)> {
        let (slot, _, field) = self.object.fields.get_full(name)?;
        // A schema with more fields does not finish.
        let guards = Guards {
            object: match field.skip_object_guard {
                true => Asked::No,
                false => self.object.guards.asked(),
            },
            field: field.guards.asked(),
            ..Guards::NONE
        };
        Some((u16::try_from(slot).ok()?, guards))
    }

    /// Asks the guards of a field, or those of the object at [`OBJECT_GUARD`].
    pub(crate) fn guard(self, slot: u16, ctx: &'a Context<'a>) -> Call<'a> {
        if slot == OBJECT_GUARD {
            return Call::check(self.object.guards.check(ctx));
        }
        match self.object.fields.get_index(slot.into()) {
            Some((_, field)) => Call::check(field.guards.check(ctx)),
            None => Call::refuse(ctx),
        }
    }

    pub(crate) fn call(self, slot: u16, ctx: &'a Context<'a>) -> Call<'a> {
        let Some((_, field)) = self.object.fields.get_index(slot.into()) else {
            return Call::none();
        };
        match read_arguments(&ctx.schema_env.types, ctx, &field.parts.arguments) {
            Ok(args) => self.ask(&field.resolver_fn, args, &field.parts.ty, ctx),
            Err(err) => Call::fail(err),
        }
    }

    /// Asks the guards of the query object, which are for its entities as well.
    pub(crate) fn guard_entities(self, ctx: &'a Context<'a>) -> Option<Call<'a>> {
        (!self.object.guards.is_empty()).then(|| self.guard(OBJECT_GUARD, ctx))
    }

    /// Asks the one resolver of a schema for all entities of a request.
    pub(crate) fn entities(self, representations: Vec<Any>, ctx: &'a Context<'a>) -> Call<'a> {
        let Some(entities) = &ctx.schema_env.types.entities else {
            return Call::returned_now(Err(internal("internal: missing entity resolver")));
        };
        let representations = representations.into_iter().map(|any| any.0).collect();
        let mut args = IndexMap::default();
        args.insert(
            Name::new("representations"),
            Cow::Owned(Value::List(representations)),
        );
        let args = ObjectAccessor::arguments(args);
        self.ask(&entities.resolver_fn, args, &entities.ty, ctx)
    }

    fn ask(
        self,
        resolver_fn: &'a BoxResolverFn,
        args: ObjectAccessor<'a>,
        ty: &'a TypeRef,
        ctx: &'a Context<'a>,
    ) -> Call<'a> {
        let asked = resolver_fn(ResolverContext {
            ctx,
            args,
            parent_value: self.value,
        });
        let env = ctx.schema_env;
        match asked {
            FieldFuture::Value(value) => Call::returned_now(Ok(returned(env, ty, value))),
            FieldFuture::Future(future) => {
                Call::waits_fallible(pin_waiter(Resolving { future, env, ty }))
            }
        }
    }
}

/// The future of a resolver, with the type that its value is to have. It is asked as those
/// of other resolvers are, so it is no `Future` itself.
struct Resolving<'a> {
    future: BoxFuture<'a, Result<Option<FieldValue<'a>>>>,
    env: &'a SchemaEnv,
    ty: &'a TypeRef,
}

impl<'a> Wait<'a, Fallible> for Resolving<'a> {
    fn poll_returned(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Outcome<'a>> {
        let value = ready!(self.future.as_mut().poll(cx));
        Poll::Ready(value.map(|value| returned(self.env, self.ty, value)))
    }
}

/// What a resolver returned. Most scalars need nothing to be kept for them.
fn returned<'a>(
    env: &'a SchemaEnv,
    ty: &'a TypeRef,
    value: Option<FieldValue<'a>>,
) -> Returned<'a> {
    let value = value.unwrap_or(FieldValue::NULL);
    let to_keep = show(env, ty, Given::Field(&value), |_| View::null()).into_kept();
    match to_keep {
        // A list is looked at once it is kept.
        ToKeep::Nothing(view) if !matches!(split(ty).0, TypeRef::List(_)) => Returned::view(view),
        ToKeep::Text { nullable } if let FieldValueInner::Value(Value::String(text)) = value.0 => {
            let returned = Returned::value(Value::String(text));
            if nullable {
                returned.nullable()
            } else {
                returned
            }
        }
        _ => Typed {
            env,
            ty,
            value: Held::Own(value),
        }
        .into_returned(),
    }
}

/// A value, and the type that it is to have.
pub(super) struct Typed<'a> {
    env: &'a SchemaEnv,
    ty: &'a TypeRef,
    value: Held<'a>,
}

impl<'a> Typed<'a> {
    /// One that is kept elsewhere.
    pub(super) const fn lent(
        env: &'a SchemaEnv,
        ty: &'a TypeRef,
        value: &'a FieldValue<'a>,
    ) -> Self {
        Self {
            env,
            ty,
            value: Held::Lent(Given::Field(value)),
        }
    }
}

enum Held<'a> {
    Own(FieldValue<'a>),
    Lent(Given<'a>),
}

/// What a resolver gave, or something in it.
#[derive(Clone, Copy)]
enum Given<'a> {
    Field(&'a FieldValue<'a>),
    /// It is in a [`Value`], where there is nothing but these.
    Json(&'a Value),
}

/// The items of a list.
#[derive(Clone, Copy)]
enum Items<'a> {
    Fields(&'a [FieldValue<'a>]),
    Json(&'a [Value]),
}

impl<'a> Given<'a> {
    fn json(self) -> Option<&'a Value> {
        match self {
            Self::Field(FieldValue(FieldValueInner::Value(value))) | Self::Json(value) => {
                Some(value)
            }
            Self::Field(_) => None,
        }
    }

    fn items(self) -> Option<Items<'a>> {
        match self {
            Self::Field(FieldValue(FieldValueInner::List(items))) => Some(Items::Fields(items)),
            given => match given.json()? {
                Value::List(items) => Some(Items::Json(items)),
                _ => None,
            },
        }
    }
}

impl<'a> Items<'a> {
    const fn len(self) -> usize {
        match self {
            Self::Fields(items) => items.len(),
            Self::Json(items) => items.len(),
        }
    }

    fn at(self, index: usize) -> Option<Given<'a>> {
        match self {
            Self::Fields(items) => items.get(index).map(Given::Field),
            Self::Json(items) => items.get(index).map(Given::Json),
        }
    }
}

impl Held<'_> {
    const fn given(&self) -> Given<'_> {
        match self {
            Held::Own(value) => Given::Field(value),
            Held::Lent(given) => *given,
        }
    }
}

impl Output for Typed<'_> {
    fn view(&self) -> View<'_> {
        show(self.env, self.ty, self.value.given(), |len| {
            View::list(self, len)
        })
    }
}

impl List for Typed<'_> {
    fn at(&self, index: usize) -> View<'_> {
        let item = self.value.given().items().and_then(|items| items.at(index));
        let (TypeRef::List(ty), Some(item)) = (split(self.ty).0, item) else {
            return View::null();
        };
        let env = self.env;
        show(env, ty, item, |_| {
            // A list in a list, which has to be somewhere to be asked for its items.
            let value = Held::Lent(item);
            View::kept(Typed { env, ty, value })
        })
    }
}

/// A type without its `!`, and whether it has none.
fn split(ty: &TypeRef) -> (&TypeRef, bool) {
    let mut inner = ty;
    while let TypeRef::NonNull(ty) = inner {
        inner = ty;
    }
    (inner, std::ptr::eq(inner, ty))
}

/// What a value of a type is, if it is one. `list` makes the view of a list with so many
/// items.
fn show<'a>(
    env: &'a SchemaEnv,
    ty: &'a TypeRef,
    given: Given<'a>,
    list: impl FnOnce(usize) -> View<'a>,
) -> View<'a> {
    let (ty, nullable) = split(ty);
    let view = if let Some(Value::Null) = given.json() {
        if nullable {
            return View::null().nullable();
        }
        return wrong("internal: non-null types require a return value");
    } else if let TypeRef::Named(name) = ty {
        match env.types.by_name.get(&**name) {
            Some(ty) => show_named(env, ty, given),
            None => wrong(format!("internal: type \"{name}\" is not registered")),
        }
    } else if let Some(items) = given.items() {
        list(items.len())
    } else {
        wrong("internal: expects an array")
    };
    if nullable { view.nullable() } else { view }
}

/// The same for a type with a name, and a value that is not null.
fn show_named<'a>(env: &'a SchemaEnv, ty: &'a Type, given: Given<'a>) -> View<'a> {
    match ty {
        Type::Scalar(scalar) => given
            .json()
            .and_then(|value| show_scalar(env, scalar, value))
            .unwrap_or_else(|| {
                wrong(format!(
                    "internal: invalid value for scalar \"{}\", expected \"FieldValue::Value\"",
                    scalar.name
                ))
            }),
        Type::Enum(ty) => match given.json().and_then(|value| enum_item(ty, value)) {
            Some(item) => View::scalar(item),
            None => wrong(format!("internal: invalid item for enum \"{}\"", ty.name)),
        },
        Type::Object(object) => match given {
            Given::Field(value) => View::named(NamedObject { object, value }),
            // Its resolvers get a `FieldValue`, so it has to be one.
            Given::Json(value) => View::kept(OfJson {
                object,
                value: FieldValue::value(value.clone()),
            }),
        },
        Type::Interface(interface) => {
            let Some((value, ty)) = with_type(given) else {
                return wrong(format!(
                    "internal: invalid value for interface \"{}\", expected \"FieldValue::WithType\"",
                    interface.name
                ));
            };
            let types = env.registry.types.get(&interface.name);
            let types = types.and_then(MetaType::possible_types);
            if !types.is_some_and(|types| types.contains(ty)) {
                return wrong(format!(
                    "internal: object \"{}\" does not implement interface \"{}\"",
                    ty, interface.name,
                ));
            }
            show_object(env, ty, value)
        }
        Type::Union(union) => {
            let Some((value, ty)) = with_type(given) else {
                return wrong(format!(
                    "internal: invalid value for union \"{}\", expected \"FieldValue::WithType\"",
                    union.name
                ));
            };
            if !union.possible_types.contains(ty) {
                return wrong(format!(
                    "internal: union \"{}\" does not contain object \"{}\"",
                    union.name, ty,
                ));
            }
            show_object(env, ty, value)
        }
        Type::InputObject(object) => wrong(format!(
            "internal: cannot use input object \"{}\" as output value",
            object.name
        )),
        Type::Subscription(subscription) => wrong(format!(
            "internal: cannot use subscription \"{}\" as output value",
            subscription.name
        )),
        Type::Upload => wrong("internal: cannot use upload as output value"),
    }
}

fn with_type(given: Given<'_>) -> Option<(&FieldValue<'_>, &str)> {
    match given {
        Given::Field(FieldValue(FieldValueInner::WithType { value, ty })) => Some((value, ty)),
        _ => None,
    }
}

/// The object that a value of an interface or a union says that it is.
fn show_object<'a>(env: &'a SchemaEnv, ty: &str, value: &'a FieldValue<'a>) -> View<'a> {
    match env.types.by_name.get(ty) {
        Some(Type::Object(object)) => View::named(NamedObject { object, value }),
        Some(_) => wrong(format!("internal: type \"{ty}\" is not an object")),
        None => wrong(format!("internal: object \"{ty}\" is not registered")),
    }
}

/// `None` if it is not one of the scalar.
fn show_scalar<'a>(env: &SchemaEnv, scalar: &Scalar, value: &'a Value) -> Option<View<'a>> {
    Some(match (scalar.built_in, value) {
        (Some(BuiltIn::Boolean), Value::Boolean(value)) => View::bool(*value),
        (Some(BuiltIn::String | BuiltIn::Id), Value::String(text)) => View::string(text),
        (Some(BuiltIn::Int), Value::Number(number)) if !number.is_f64() => {
            if !env.registry.input.int_width.fits(number) {
                return Some(wrong(INT_TOO_WIDE));
            }
            show_number(*number)
        }
        (Some(BuiltIn::Float), Value::Number(number)) => show_number(*number),
        // It is always text in a response.
        (Some(BuiltIn::Id), Value::Number(number)) if number.is_i64() => {
            View::value(Value::String(number.to_string()))
        }
        (None, value) if InputRules::UNLIMITED.apply(|| scalar.validate(value)) => {
            View::scalar(value)
        }
        _ => return None,
    })
}

fn show_number<'a>(number: Number) -> View<'a> {
    match (number.as_i64(), number.as_u64()) {
        (Some(number), _) => View::long(number),
        (None, Some(number)) => View::ulong(number),
        (None, None) => View::value(Value::Number(number)),
    }
}

fn enum_item<'a>(ty: &'a Enum, value: &Value) -> Option<&'a Text> {
    let name = match value {
        Value::Enum(name) => name.as_str(),
        Value::String(name) => name.as_str(),
        _ => return None,
    };
    ty.enum_values.get_key_value(name).map(|(name, _)| name)
}

/// An object whose data is a part of a [`Value`].
struct OfJson<'a> {
    object: &'a Object,
    value: FieldValue<'a>,
}

impl Output for OfJson<'_> {
    fn view(&self) -> View<'_> {
        View::named(NamedObject {
            object: self.object,
            value: &self.value,
        })
    }
}

/// Nothing says that a [`Value`] is of a scalar, so it is one only once it was checked.
impl Leaf for Value {
    fn write(&self, out: &mut JsonWriter) -> bool {
        out.value(self);
        true
    }

    fn value(&self) -> Result<Value> {
        Ok(self.clone())
    }
}

/// The name of an item of an enum. No other text of a schema is in a response.
impl Leaf for Text {
    fn write(&self, out: &mut JsonWriter) -> bool {
        out.string(self);
        true
    }

    fn value(&self) -> Result<Value> {
        Ok(Value::Enum(Name::new(self)))
    }
}

/// The error for a value that does not go with the type of its field.
#[cold]
#[inline(never)]
fn wrong<'a>(message: impl Into<String>) -> View<'a> {
    View::error(internal(message))
}

fn internal(message: impl Into<String>) -> Error {
    Error::coded(ErrorCode::InternalServerError, message)
}
