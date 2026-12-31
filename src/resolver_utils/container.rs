// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    any::Any,
    borrow::Cow,
    future::{Future, poll_fn},
    pin::{Pin, pin as pin_here},
    sync::atomic::AtomicU64,
    task::Poll,
};

#[cfg(feature = "dynamic-schema")]
use crate::dynamic::NamedObject;
use crate::parser::__private::plan::{Asked, Guards, PlannedField, QueryField, Source};
use crate::{
    Context, ContextBase, ContextSelectionSet, ErrorCode, Name, Positioned, ServerError,
    ServerResult, Value,
    extensions::{ExtensionContext, NextFuture, ResolveFut, ResolveInfo},
    hash::{HashMap, IndexMap},
    merged_fields::differing,
    parser::types::Field,
    registry::{FlattenedOwner, Registry},
    resolver_utils::{
        HeldColumns, HeldObject,
        entities::EntityBatch,
        input_guards::{guard_arguments, guard_directives, guard_entity},
        list::{FirstItems, Told, resolve_items},
        output::{Call, Kind, Returned, View, Viewed},
        pinned::{Pinned, pin},
        rows::single_batch_value,
        stage::Staged,
        value::{resolve_inside, resolve_view},
    },
    types::resolve_query_field,
};

#[cfg(feature = "incremental-delivery")]
use crate::resolver_utils::stage::{Until, may_have_text};

/// A GraphQL object, without its type.
///
/// The derive macros implement it for the objects they generate. Its fields are
/// in a table, and each one has a number in there: its slot. What a query does
/// with an object is worked out from that table, and an object is only asked to
/// do what needs its type.
#[doc(hidden)]
pub trait ContainerType: Send + Sync {
    /// The object's fields.
    #[doc(hidden)]
    fn table(&self) -> &'static ObjectTable {
        const EMPTY: &ObjectTable = &ObjectTable::EMPTY;
        EMPTY
    }

    /// The value of a field that the object holds.
    #[doc(hidden)]
    fn held(&self, _slot: u16) -> View<'_> {
        View::null()
    }

    /// Calls a field's resolver. The executor asks the guards of the field before.
    #[doc(hidden)]
    fn call<'a>(&'a self, _slot: u16, _ctx: &'a Context<'a>) -> Call<'a> {
        Call::none()
    }

    /// Asks the guard of the field at a slot, or that of the object at [`OBJECT_GUARD`].
    #[doc(hidden)]
    fn guard<'a>(&'a self, _slot: u16, ctx: &'a Context<'a>) -> Call<'a> {
        Call::refuse(ctx)
    }

    /// Calls a resolver that takes many objects at once: `objects`, which are
    /// all of this type, or this one when there are none.
    #[doc(hidden)]
    fn batch<'a>(
        &'a self,
        _slot: u16,
        _objects: &'a [ObjectRef<'a>],
        _ctx: &'a Context<'a>,
    ) -> Call<'a> {
        Call::none()
    }

    /// The object with its type, if `batch` can take many of them.
    #[doc(hidden)]
    fn as_any(&self) -> Option<&dyn Any> {
        None
    }

    /// An object whose fields are this one's as well.
    #[doc(hidden)]
    fn part(&self, _number: u16) -> View<'_> {
        View::null()
    }

    /// Calls a resolver that returns such an object.
    #[doc(hidden)]
    fn flattened<'a>(&'a self, _number: u16, _ctx: &'a Context<'a>) -> Call<'a> {
        Call::none()
    }

    /// Finds the GraphQL entity with the given name from its keys. The other says whether
    /// the guard of the object is for this resolver, which has not run before that is asked.
    #[doc(hidden)]
    fn find_entity<'a>(
        &'a self,
        _ctx: &'a Context<'a>,
        _typename: &str,
        _params: &'a IndexMap<Name, Value>,
    ) -> Option<(Call<'a>, bool)> {
        None
    }

    /// The number of the resolver that takes a representation with these keys and others at
    /// once. `None` if there is none, or if [`find_entity`](Self::find_entity) takes it.
    #[doc(hidden)]
    fn entity_batch(&self, _typename: &str, _params: &IndexMap<Name, Value>) -> Option<u16> {
        None
    }

    /// Finds the entities of all representations that such a resolver takes. The other is as
    /// in [`find_entity`](Self::find_entity).
    #[doc(hidden)]
    fn batch_entities<'a>(
        &'a self,
        _ctx: &'a Context<'a>,
        _number: u16,
        _batch: &mut EntityBatch<'a>,
    ) -> Option<(Call<'a>, bool)> {
        None
    }
}

impl<T: ContainerType + ?Sized> ContainerType for &T {
    fn table(&self) -> &'static ObjectTable {
        T::table(self)
    }

    fn held(&self, slot: u16) -> View<'_> {
        T::held(self, slot)
    }

    fn call<'a>(&'a self, slot: u16, ctx: &'a Context<'a>) -> Call<'a> {
        T::call(self, slot, ctx)
    }

    fn guard<'a>(&'a self, slot: u16, ctx: &'a Context<'a>) -> Call<'a> {
        T::guard(self, slot, ctx)
    }

    fn batch<'a>(
        &'a self,
        slot: u16,
        objects: &'a [ObjectRef<'a>],
        ctx: &'a Context<'a>,
    ) -> Call<'a> {
        T::batch(self, slot, objects, ctx)
    }

    fn as_any(&self) -> Option<&dyn Any> {
        T::as_any(self)
    }

    fn part(&self, number: u16) -> View<'_> {
        T::part(self, number)
    }

    fn flattened<'a>(&'a self, number: u16, ctx: &'a Context<'a>) -> Call<'a> {
        T::flattened(self, number, ctx)
    }

    fn find_entity<'a>(
        &'a self,
        ctx: &'a Context<'a>,
        typename: &str,
        params: &'a IndexMap<Name, Value>,
    ) -> Option<(Call<'a>, bool)> {
        T::find_entity(self, ctx, typename, params)
    }

    fn entity_batch(&self, typename: &str, params: &IndexMap<Name, Value>) -> Option<u16> {
        T::entity_batch(self, typename, params)
    }

    fn batch_entities<'a>(
        &'a self,
        ctx: &'a Context<'a>,
        number: u16,
        batch: &mut EntityBatch<'a>,
    ) -> Option<(Call<'a>, bool)> {
        T::batch_entities(self, ctx, number, batch)
    }
}

/// An object of any type, as what resolves it gets it.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum ObjectRef<'a> {
    Rust(RustObject<'a>),
    /// One of a dynamic schema, whose fields are known by their names.
    #[cfg(feature = "dynamic-schema")]
    Named(NamedObject<'a>),
}

/// An object of a Rust type.
///
/// Most only hold their fields. Those come without a trait object, so the compiler
/// makes no code for each such type that nothing here would ever call.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum RustObject<'a> {
    Plain(HeldObject<'a>),
    Dyn(&'a dyn ContainerType),
}

/// What gives the fields that an object holds.
pub(crate) trait Holds: Copy + Send + Sync + 'static {
    type Object<'a>: Copy + Send + Sync;

    fn held(object: Self::Object<'_>, slot: u16) -> View<'_>;

    /// Goes to the part of the object that a field is in which is not in the object
    /// itself. Says whether there is one.
    fn enter_part(object: &mut Self::Object<'_>, planned: &PlannedField) -> bool;
}

/// Which of the forms of [`ObjectRef`] an object has. What goes over the fields of an
/// object is told once, before the first one, and does not ask for each of them.
// Without a lifetime, which the compiler could not tell to be `Send` in a future.
pub(crate) trait Form: Holds {
    /// The same object, borrowed for less long.
    fn near<'b, 'a: 'b>(object: Self::Object<'a>) -> Self::Object<'b>;

    fn any(object: Self::Object<'_>) -> ObjectRef<'_>;

    /// See [`ObjectRef::key`].
    fn key(object: Self::Object<'_>) -> usize;

    /// The object if all that it can do is to hold its fields.
    fn as_held(object: Self::Object<'_>) -> Option<HeldObject<'_>>;

    fn call<'a>(object: Self::Object<'a>, slot: u16, ctx: &'a Context<'a>) -> Call<'a>;
}

/// [`ObjectRef::Rust`].
#[derive(Clone, Copy)]
pub(crate) struct OfRust;

impl Holds for OfRust {
    type Object<'a> = RustObject<'a>;

    #[inline]
    fn held(object: Self::Object<'_>, slot: u16) -> View<'_> {
        match object {
            RustObject::Plain(object) => object.held(slot),
            RustObject::Dyn(object) => object.held(slot),
        }
    }

    #[inline(never)]
    fn enter_part(object: &mut Self::Object<'_>, planned: &PlannedField) -> bool {
        // Not in the memory of the caller for each of them.
        let mut inner = *object;
        for part in &planned.parts {
            let Kind::Object(ObjectRef::Rust(part)) = inner.part(*part).kind else {
                return false;
            };
            inner = part;
        }
        *object = inner;
        Self::key(inner) == planned.table
    }
}

/// A [`HeldObject`].
#[derive(Clone, Copy)]
pub(super) struct OfHeld;

impl Holds for OfHeld {
    type Object<'a> = HeldObject<'a>;

    #[inline]
    fn held(object: Self::Object<'_>, slot: u16) -> View<'_> {
        object.held(slot)
    }

    /// It has no parts.
    #[inline]
    fn enter_part(_object: &mut Self::Object<'_>, _planned: &PlannedField) -> bool {
        false
    }
}

impl Form for OfRust {
    #[inline]
    fn near<'b, 'a: 'b>(object: Self::Object<'a>) -> Self::Object<'b> {
        object
    }

    #[inline]
    fn any(object: Self::Object<'_>) -> ObjectRef<'_> {
        ObjectRef::Rust(object)
    }

    #[inline]
    fn key(object: Self::Object<'_>) -> usize {
        object.table().address()
    }

    #[inline]
    fn as_held(object: Self::Object<'_>) -> Option<HeldObject<'_>> {
        match object {
            RustObject::Plain(object) => Some(object),
            RustObject::Dyn(_) => None,
        }
    }

    #[inline]
    fn call<'a>(object: Self::Object<'a>, slot: u16, ctx: &'a Context<'a>) -> Call<'a> {
        match object {
            RustObject::Plain(_) => Call::none(),
            RustObject::Dyn(object) => object.call(slot, ctx),
        }
    }
}

/// [`ObjectRef::Named`].
#[cfg(feature = "dynamic-schema")]
#[derive(Clone, Copy)]
pub(crate) struct OfNames;

#[cfg(feature = "dynamic-schema")]
impl Holds for OfNames {
    type Object<'a> = NamedObject<'a>;

    /// It has data for its resolvers, and no fields.
    #[inline]
    fn held(_object: Self::Object<'_>, _slot: u16) -> View<'_> {
        View::null()
    }

    #[inline]
    fn enter_part(_object: &mut Self::Object<'_>, _planned: &PlannedField) -> bool {
        false
    }
}

#[cfg(feature = "dynamic-schema")]
impl Form for OfNames {
    #[inline]
    fn near<'b, 'a: 'b>(object: Self::Object<'a>) -> Self::Object<'b> {
        object
    }

    #[inline]
    fn any(object: Self::Object<'_>) -> ObjectRef<'_> {
        ObjectRef::Named(object)
    }

    #[inline]
    fn key(object: Self::Object<'_>) -> usize {
        object.key()
    }

    #[inline]
    fn as_held(_object: Self::Object<'_>) -> Option<HeldObject<'_>> {
        None
    }

    #[inline]
    fn call<'a>(object: Self::Object<'a>, slot: u16, ctx: &'a Context<'a>) -> Call<'a> {
        object.call(slot, ctx)
    }
}

impl<'a> RustObject<'a> {
    /// What the macros say of the fields.
    #[inline]
    fn table(self) -> &'static ObjectTable {
        match self {
            Self::Plain(object) => object.table(),
            Self::Dyn(object) => object.table(),
        }
    }

    fn part(self, number: u16) -> View<'a> {
        match self {
            Self::Plain(_) => View::null(),
            Self::Dyn(object) => object.part(number),
        }
    }
}

impl<'a> ObjectRef<'a> {
    /// The object of a Rust type that it is, if it is one.
    #[inline]
    pub(super) fn as_rust(&self) -> Option<&RustObject<'a>> {
        match self {
            Self::Rust(object) => Some(object),
            #[cfg(feature = "dynamic-schema")]
            Self::Named(_) => None,
        }
    }

    /// The same if it has methods beside its fields.
    fn as_dyn(self) -> Option<&'a dyn ContainerType> {
        match self.as_rust()? {
            RustObject::Dyn(object) => Some(*object),
            RustObject::Plain(_) => None,
        }
    }

    /// What the macros say of the fields. Of an object without them there is nothing to
    /// say here, see [`locate_in`].
    #[inline]
    pub(super) fn table(self) -> &'static ObjectTable {
        match self {
            Self::Rust(object) => object.table(),
            #[cfg(feature = "dynamic-schema")]
            Self::Named(_) => const { &ObjectTable::EMPTY },
        }
    }

    /// Tells types of objects apart, and stands for the slots of one in a plan. One type
    /// that is there twice may have two, and two that have the same fields may have one:
    /// neither matters.
    #[inline]
    pub(super) fn key(self) -> usize {
        match self {
            Self::Rust(object) => OfRust::key(object),
            #[cfg(feature = "dynamic-schema")]
            Self::Named(object) => object.key(),
        }
    }

    /// The name of its type. Only the root that stands in for the query has none.
    pub(super) fn type_name(self) -> Cow<'a, str> {
        match self {
            Self::Rust(object) => object.table().name.get(),
            #[cfg(feature = "dynamic-schema")]
            Self::Named(object) => Cow::Borrowed(object.type_name()),
        }
    }

    /// Whether a field may only be resolved once the one before it has.
    pub(super) fn is_serial(self) -> bool {
        self.table().serial
    }

    /// Whether it, or a part of it, has a resolver that takes many objects at once.
    pub(super) fn has_batches(self) -> bool {
        let table = self.table();
        table.has_batches()
            || (0..table.parts).any(|part| {
                let part = self.part(part).into_object();
                part.is_ok_and(|part| part.is_some_and(Self::has_batches))
            })
    }

    pub(super) fn held(self, slot: u16) -> View<'a> {
        match self {
            Self::Rust(object) => OfRust::held(object, slot),
            #[cfg(feature = "dynamic-schema")]
            Self::Named(object) => OfNames::held(object, slot),
        }
    }

    fn call(self, slot: u16, ctx: &'a Context<'a>) -> Call<'a> {
        match self {
            Self::Rust(object) => OfRust::call(object, slot, ctx),
            #[cfg(feature = "dynamic-schema")]
            Self::Named(object) => object.call(slot, ctx),
        }
    }

    pub(super) fn guard(self, slot: u16, ctx: &'a Context<'a>) -> Call<'a> {
        match self {
            Self::Rust(RustObject::Plain(_)) => Call::refuse(ctx),
            Self::Rust(RustObject::Dyn(object)) => object.guard(slot, ctx),
            #[cfg(feature = "dynamic-schema")]
            Self::Named(object) => object.guard(slot, ctx),
        }
    }

    pub(super) fn batch(
        self,
        slot: u16,
        objects: &'a [ObjectRef<'a>],
        ctx: &'a Context<'a>,
    ) -> Call<'a> {
        match self.as_dyn() {
            Some(object) => object.batch(slot, objects, ctx),
            None => Call::none(),
        }
    }

    pub(super) fn as_any(self) -> Option<&'a dyn Any> {
        self.as_dyn()?.as_any()
    }

    pub(super) fn part(self, number: u16) -> View<'a> {
        match self.as_rust() {
            Some(object) => object.part(number),
            None => View::null(),
        }
    }

    fn flattened(self, number: u16, ctx: &'a Context<'a>) -> Call<'a> {
        match self.as_dyn() {
            Some(object) => object.flattened(number, ctx),
            None => Call::none(),
        }
    }

    /// Asks the guard of the entities, if they are found at once and there is one. Those
    /// that are found one by one ask their own.
    #[cfg(feature = "dynamic-schema")]
    pub(crate) fn guard_entities(self, ctx: &'a Context<'a>) -> Option<Call<'a>> {
        match self {
            Self::Named(object) => object.guard_entities(ctx),
            Self::Rust(_) => None,
        }
    }

    /// Asks for all entities at once, if that is how they are found.
    #[cfg(feature = "dynamic-schema")]
    pub(crate) fn find_entities(
        self,
        ctx: &'a Context<'a>,
        representations: Vec<crate::Any>,
    ) -> Result<Call<'a>, Vec<crate::Any>> {
        match self {
            Self::Named(object) => Ok(object.entities(representations, ctx)),
            Self::Rust(_) => Err(representations),
        }
    }

    pub(super) fn entity_batch(
        self,
        typename: &str,
        params: &IndexMap<Name, Value>,
    ) -> Option<u16> {
        self.as_dyn()?.entity_batch(typename, params)
    }

    pub(super) fn batch_entities(
        self,
        ctx: &'a Context<'a>,
        number: u16,
        batch: &mut EntityBatch<'a>,
    ) -> Option<(Call<'a>, bool)> {
        self.as_dyn()?.batch_entities(ctx, number, batch)
    }

    pub(super) fn find_entity(
        self,
        ctx: &'a Context<'a>,
        typename: &str,
        params: &'a IndexMap<Name, Value>,
    ) -> Option<(Call<'a>, bool)> {
        self.as_dyn()?.find_entity(ctx, typename, params)
    }

    /// Where the object is. Nothing for one without a size, which may be in the
    /// same place as others, or for one that no resolver takes with others.
    pub(super) fn address(self) -> Option<usize> {
        match self.as_rust()? {
            RustObject::Plain(object) => Some(object.address()),
            RustObject::Dyn(object) => (size_of_val(*object) > 0)
                .then(|| std::ptr::from_ref(*object).cast::<()>() as usize),
        }
    }
}

/// Where [`ContainerType::guard`] has the guard of the object. No field has this slot. The
/// code that the macros generate has the same number.
pub(crate) const OBJECT_GUARD: u16 = u16::MAX;

/// The fields of an object type, by how their values are had. The slots count
/// through `held`, `calls` and `batches`, and go on with those of `complex`.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct ObjectTable {
    pub name: ObjectName,
    /// Whether a field may only be resolved once the one before it has.
    pub serial: bool,
    /// The fields [`ContainerType::held`] knows. A name that is empty is of a
    /// field that is not compiled in.
    pub held: &'static [&'static str],
    /// The same for an object that is a struct, in place of `held`. Only
    /// [`held`](super::held) knows where they are.
    pub fields: HeldColumns,
    /// The fields [`ContainerType::call`] knows.
    pub calls: &'static [&'static str],
    /// How many of these, from the first one, have a resolver that returns
    /// without waiting.
    pub now: u16,
    /// The fields [`ContainerType::batch`] knows.
    pub batches: &'static [&'static str],
    /// Whether the object has a guard, which is for each of its fields and for those of
    /// `complex`. It is asked before that of a field.
    ///
    /// In the table of a `ComplexObject` it is the guard of that impl. Its slot is the one
    /// after the last field, as the object before it may have another at [`OBJECT_GUARD`].
    pub object_guard: Asked,
    /// The slots of the fields that `object_guard` is not for. Those of `flattened` go on
    /// after the last field here.
    pub skips: &'static [u16],
    /// The slots of the fields with a guard of their own.
    pub guards: &'static [u16],
    /// Those of `guards` that are for one of `batches` and do not look at the object, so
    /// that they are asked once for all objects. The others are asked for each.
    pub guards_once: &'static [u16],
    /// How many parts [`ContainerType::part`] knows.
    pub parts: u16,
    /// How many resolvers [`ContainerType::flattened`] knows.
    pub flattened: u16,
    /// The fields of a `ComplexObject`.
    pub complex: Option<&'static ObjectTable>,
}

/// The name of an object type.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub enum ObjectName {
    Static(&'static str),
    /// The same in the name of a list, `[Name!]!`, which the macros write.
    Listed(&'static str),
    Code(fn() -> Cow<'static, str>),
}

impl ObjectName {
    pub(super) fn get(self) -> Cow<'static, str> {
        match self {
            Self::Static(name) => Cow::Borrowed(name),
            Self::Listed(name) => Cow::Borrowed(crate::registry::name_in_list(name)),
            Self::Code(name) => name(),
        }
    }
}

impl ObjectTable {
    /// An object without fields.
    pub const EMPTY: Self = Self {
        name: ObjectName::Static(""),
        serial: false,
        held: &[],
        fields: HeldColumns::NONE,
        calls: &[],
        now: 0,
        batches: &[],
        object_guard: Asked::No,
        skips: &[],
        guards: &[],
        guards_once: &[],
        parts: 0,
        flattened: 0,
        complex: None,
    };

    /// How many fields the object holds.
    const fn held(&self) -> usize {
        self.held.len() + self.fields.len()
    }

    /// How many slots the table has without those of `complex`. The code the
    /// macros generate counts the same.
    const fn len(&self) -> usize {
        self.held() + self.calls.len() + self.batches.len()
    }

    fn address(&self) -> usize {
        std::ptr::from_ref(self) as usize
    }

    fn has_batches(&self) -> bool {
        !self.batches.is_empty() || self.complex.is_some_and(Self::has_batches)
    }

    fn all_flattened(&self) -> u16 {
        self.flattened + self.complex.map_or(0, Self::all_flattened)
    }

    fn find(&self, name: &str) -> Option<(Found, usize)> {
        let slot = |names: &[&str]| names.iter().position(|it| *it == name);
        let field = || self.fields.names().position(|it| it == name);
        if let Some(slot) = slot(self.held).or_else(field) {
            return Some((Found::Held, slot));
        }
        if let Some(slot) = slot(self.calls) {
            return Some((self.found_by_call(slot), self.held() + slot));
        }
        slot(self.batches).map(|slot| (Found::Batch, self.held() + self.calls.len() + slot))
    }

    fn found_by_call(&self, slot: usize) -> Found {
        if slot < usize::from(self.now) {
            Found::Quick
        } else {
            Found::Call
        }
    }

    /// What [`find`](Self::find) says of each name, in the order of the slots.
    fn all(&self) -> impl Iterator<Item = (&'static str, (Found, usize))> {
        let held = self.held.iter().copied().chain(self.fields.names());
        let held = held.map(|name| (name, Found::Held));
        let calls = self.calls.iter().enumerate();
        let calls = calls.map(|(slot, name)| (*name, self.found_by_call(slot)));
        let batches = self.batches.iter().map(|name| (*name, Found::Batch));
        let all = held.chain(calls).chain(batches).enumerate();
        all.map(|(slot, (name, found))| (name, (found, slot)))
    }

    /// The guards that the object has for all fields of `of`, which is this table or
    /// `complex`.
    fn inherited(&self, of: &Self) -> Guards {
        let complex = match std::ptr::eq(self, of) {
            true => Asked::No,
            false => of.object_guard,
        };
        Guards::new(self.object_guard, complex, Asked::No)
    }

    /// Whether a field of `of` may have something to ask.
    fn guards_any(&self, of: &Self) -> bool {
        !(of.guards.is_empty() && self.inherited(of).is_none())
    }

    /// What is asked before the field at a slot of `of`.
    fn guards(&self, of: &Self, slot: usize) -> Guards {
        if !self.guards_any(of) {
            return Guards::NONE;
        }
        let has = |slots: &[u16]| slots.iter().any(|it| usize::from(*it) == slot);
        let guards = match has(of.skips) {
            true => Guards::NONE,
            false => self.inherited(of),
        };
        match has(of.guards) {
            true if has(of.guards_once) => guards.with_field(Asked::Once),
            true => guards.with_field(Asked::Each),
            false => guards,
        }
    }

    /// What is asked before the resolver that [`ContainerType::flattened`] knows by this
    /// number. It asks the guard of that itself.
    fn guards_of_flattened(&self, number: u16) -> Guards {
        let (of, number) = match (number.checked_sub(self.flattened), self.complex) {
            (Some(number), Some(complex)) => (complex, number),
            _ => (self, number),
        };
        self.guards(of, of.len() + usize::from(number))
    }

    /// Which of the resolvers that [`ContainerType::flattened`] knows has a field of the
    /// object with this name in the schema.
    fn flattened_owner(&self, registry: &Registry, field: &str) -> FlattenedOwner {
        match self.all_flattened() {
            0 => FlattenedOwner::Nobody,
            count => registry.flattened_owner(&self.name.get(), field, count),
        }
    }
}

/// The same for a field that is planned, if there is one.
pub(super) fn flattened_number(
    object: ObjectRef<'_>,
    registry: &Registry,
    field: &str,
) -> Option<u16> {
    match object.table().flattened_owner(registry, field) {
        FlattenedOwner::Resolver(number) => Some(number),
        FlattenedOwner::Nobody | FlattenedOwner::Unknown => None,
    }
}

/// How the value of a field is had.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Found {
    Held,
    /// By a call that returns without waiting.
    Quick,
    Call,
    Batch,
}

/// Where a field is.
#[derive(Clone)]
pub(super) struct Place {
    pub parts: Vec<u16>,
    pub table: usize,
    pub found: Found,
    pub slot: u16,
    pub guards: Guards,
}

/// Whether an object has a field.
pub(super) enum Located {
    Here(Place),
    /// Not for sure: an object that would tell is not there yet.
    Later,
    Nowhere,
}

/// Where some fields of an object and its parts are by their names, to look for many of
/// them: [`locate`] compares the names one by one. It has no others, as a type can have
/// many more than a query asks for.
pub(super) struct Places<'a> {
    /// `None` for one that was not found.
    by_name: HashMap<&'a str, Option<Place>>,
    /// Whether an object that would tell of more is not there yet.
    later: bool,
}

impl<'a> Places<'a> {
    /// `None` if [`locate`] takes no longer for these names.
    pub(super) fn for_many(
        object: ObjectRef<'_>,
        names: impl ExactSizeIterator<Item = &'a str>,
    ) -> Option<Self> {
        const FEW: usize = 16;
        const FEW_NAMES: usize = 8;
        // One of a dynamic schema has them by name.
        let table = object.as_rust()?.table();
        let is_small = table.parts == 0 && table.complex.is_none() && table.len() <= FEW_NAMES;
        if names.len() <= FEW || is_small {
            return None;
        }
        let mut all = Self {
            by_name: names.map(|name| (name, None)).collect(),
            later: false,
        };
        all.add_object(object, &mut Vec::new());
        Some(all)
    }

    /// In the order in which [`locate_in`] looks: the first of a name counts.
    fn add_object(&mut self, object: ObjectRef<'_>, parts: &mut Vec<u16>) {
        let table = object.table();
        self.add_table(table, table, 0, parts);
        for number in 0..table.parts {
            parts.push(number);
            match object.part(number).into_object() {
                Ok(Some(part)) => self.add_object(part, parts),
                Ok(None) | Err(_) => self.later = true,
            }
            parts.pop();
        }
        if let Some(complex) = table.complex {
            self.add_table(table, complex, table.len(), parts);
        }
        self.later |= table.all_flattened() > 0;
    }

    fn add_table(&mut self, table: &ObjectTable, of: &ObjectTable, from: usize, parts: &[u16]) {
        // As `ObjectTable::guards` says of one.
        let mut all = vec![table.inherited(of); of.len()];
        for slot in of.skips {
            if let Some(it) = all.get_mut(usize::from(*slot)) {
                *it = Guards::NONE;
            }
        }
        for (slots, asked) in [(of.guards, Asked::Each), (of.guards_once, Asked::Once)] {
            for slot in slots {
                if let Some(it) = all.get_mut(usize::from(*slot)) {
                    *it = it.with_field(asked);
                }
            }
        }
        for ((name, (found, slot)), guards) in of.all().zip(all) {
            let Ok(slot) = u16::try_from(from + slot) else {
                break;
            };
            if let Some(place @ None) = self.by_name.get_mut(name) {
                *place = Some(Place {
                    parts: parts.to_vec(),
                    table: table.address(),
                    found,
                    slot,
                    guards,
                });
            }
        }
    }

    /// For one of the names that it was made for.
    pub(super) fn locate(&self, name: &str) -> Located {
        match self.by_name.get(name) {
            Some(Some(place)) => Located::Here(place.clone()),
            _ if self.later => Located::Later,
            _ => Located::Nowhere,
        }
    }
}

/// Looks for a field in an object and its parts.
pub(super) fn locate(object: ObjectRef<'_>, name: &str) -> Located {
    let mut parts = Vec::new();
    let mut later = false;
    match locate_in(object, name, &mut parts, &mut later) {
        Some(place) => Located::Here(place),
        None if later => Located::Later,
        None => Located::Nowhere,
    }
}

fn locate_in(
    object: ObjectRef<'_>,
    name: &str,
    parts: &mut Vec<u16>,
    later: &mut bool,
) -> Option<Place> {
    #[cfg(feature = "dynamic-schema")]
    if let ObjectRef::Named(object) = object {
        let (slot, guards) = object.find(name)?;
        return Some(Place {
            parts: Vec::new(),
            table: object.key(),
            found: Found::Call,
            slot,
            guards,
        });
    }
    let table = object.table();
    let place = |(found, slot), from: usize, of: &ObjectTable, parts: &[u16]| {
        Some(Place {
            parts: parts.to_vec(),
            table: table.address(),
            found,
            slot: u16::try_from(from + slot).ok()?,
            guards: table.guards(of, slot),
        })
    };
    if let Some(found) = table.find(name) {
        return place(found, 0, table, parts);
    }
    for number in 0..table.parts {
        parts.push(number);
        match object.part(number).into_object() {
            Ok(Some(part)) => {
                if let Some(place) = locate_in(part, name, parts, later) {
                    return Some(place);
                }
            }
            Ok(None) | Err(_) => *later = true,
        }
        parts.pop();
    }
    if let Some(complex) = table.complex
        && let Some(found) = complex.find(name)
    {
        return place(found, table.len(), complex, parts);
    }
    *later |= table.all_flattened() > 0;
    None
}

/// The part of an object that a planned field is in. `None` if this object is
/// not like the one the plan was made with.
#[inline]
pub(super) fn part_of<'a, F: Holds>(
    mut object: F::Object<'a>,
    planned: &PlannedField,
) -> Option<F::Object<'a>> {
    (planned.parts.is_empty() || F::enter_part(&mut object, planned)).then_some(object)
}

/// The same for an object of any form.
pub(super) fn any_part_of<'a>(
    object: ObjectRef<'a>,
    planned: &PlannedField,
) -> Option<ObjectRef<'a>> {
    match object {
        ObjectRef::Rust(object) => part_of::<OfRust>(object, planned).map(ObjectRef::Rust),
        #[cfg(feature = "dynamic-schema")]
        ObjectRef::Named(object) => part_of::<OfNames>(object, planned).map(ObjectRef::Named),
    }
}

#[doc(hidden)]
pub type BoxFieldResult<'a> =
    Pin<Box<dyn Future<Output = ServerResult<Option<Value>>> + Send + 'a>>;

/// How the fields of an object are resolved, whichever they are.
#[derive(Clone, Copy)]
pub(super) struct Way<'a> {
    pub type_name: &'a str,
    /// Whether extensions are told of some fields of the object, or of what is in
    /// them.
    pub hooks: bool,
    /// Whether the request may only ask for the schema. Then every other field is null,
    /// and nothing that could give it a value runs: no resolver, no directive and no
    /// extension.
    pub closed: bool,
}

impl Way<'_> {
    #[inline(never)]
    fn unwanted(self, ctx: &Context<'_>, planned: &PlannedField) -> u32 {
        ctx.query_env.extensions.unwanted(
            &planned.unwanted,
            self.type_name,
            &planned.field.node.name.node,
            ctx.is_for_introspection,
        )
    }

    /// Whether an extension is told of the field.
    #[inline(always)]
    fn tells(self, ctx: &Context<'_>, planned: &PlannedField) -> bool {
        let extensions = &ctx.query_env.extensions;
        self.hooks && extensions.tells(self.unwanted(ctx, planned))
    }
}

impl<'a> Way<'a> {
    /// The name of the type, if the arguments of the field may have guarded input fields.
    pub(super) fn guarded_inputs(self, planned: &PlannedField) -> Option<&'a str> {
        planned.guards.inputs().then_some(self.type_name)
    }
}

/// Resolves what a resolver returned, or the one value in it if `$batch` says that it
/// was asked for many objects at once. This is no function for the same reason as
/// `resolve_inside`.
macro_rules! resolve_called {
    ($returned:expr, $batch:expr, $ctx:expr, $told:expr) => {{
        let (returned, batch, ctx, told) = ($returned, $batch, $ctx, $told);
        let returned = if batch {
            Err(returned)
        } else {
            returned.into_value(ctx.limits().response_bytes)
        };
        match returned {
            Ok(value) => Ok(value),
            Err(returned) => {
                let all = returned.as_view();
                let one = batch.then(|| single_batch_value(ctx, &all)).transpose();
                match one {
                    Ok(one) => {
                        let view = one.as_ref().unwrap_or(&all);
                        let inside = ctx.with_selection_set(&ctx.item.node.selection_set);
                        resolve_inside!(apart: view, &inside, ctx.item, told)
                    }
                    Err(err) => Err(err),
                }
            }
        }
    }};
}

pub(super) type FieldFuture<'a> =
    Staged<Pinned<dyn Future<Output = ServerResult<Option<Value>>> + Send + 'a>>;

/// The future of a field.
pub(super) fn resolve_field<'a>(
    object: ObjectRef<'a>,
    planned: &'a PlannedField,
    way: Way<'a>,
    ctx: Context<'a>,
) -> FieldFuture<'a> {
    if way.closed && !matches!(planned.source, Source::OfQuery(field) if field.is_introspection()) {
        return Staged::new(pin(async { Ok(None) }));
    }
    if let Source::Conflict(difference) = planned.source {
        return Staged::new(pin(async move {
            let err = differing(&planned.field, difference);
            failed(&ctx, planned.nullable, err).map(Some)
        }));
    }
    let tells = way.tells(&ctx, planned);
    if tells || !planned.field.node.directives.is_empty() {
        #[cfg(feature = "incremental-delivery")]
        if may_have_text(ctx.query_env) {
            return resolve_field_until(object, planned, way, ctx, tells);
        }
        return Staged::new(pin(async move {
            let told = tells.then(|| told_of(&ctx, planned, way)).flatten();
            let told = Told::of(planned, told.as_ref());
            let mut future = run_on_heap(object, planned, way, &ctx, told);
            let hooks =
                resolve_field_with_hooks(&ctx, way.type_name, &planned.unwanted, &mut future);
            end_field(std::pin::pin!(hooks).await, &ctx, planned)
        }));
    }
    Staged::new(pin(async move {
        let future = run_field(object, planned, way, &ctx, Told::of(planned, None));
        end_field(std::pin::pin!(future).await, &ctx, planned)
    }))
}

/// [`resolve_field`] for one with hooks that may have its text before it is done.
// Apart, as few requests have any such field, and the frame of others is smaller.
#[cfg(feature = "incremental-delivery")]
fn resolve_field_until<'a>(
    object: ObjectRef<'a>,
    planned: &'a PlannedField,
    way: Way<'a>,
    ctx: Context<'a>,
    tells: bool,
) -> FieldFuture<'a> {
    Staged::new(pin(async move {
        let told = tells.then(|| told_of(&ctx, planned, way)).flatten();
        let told = Told::of(planned, told.as_ref());
        let future = run_on_heap(object, planned, way, &ctx, told);
        let boxed = size_of_val(&*future) + crate::apart::ON_HEAP;
        let mut future = Until::new(ctx.query_env, future);
        let hooks = resolve_field_with_hooks(&ctx, way.type_name, &planned.unwanted, &mut future);
        let mut result = end_field(std::pin::pin!(hooks).await, &ctx, planned);
        if let Some(rest) = future.goes_on(&mut result, boxed) {
            rest.await;
        }
        result
    }))
}

/// What a field ends with. This is apart, as what the field is awaited in is on the stack
/// below all that is in it.
#[inline]
fn end_field(
    result: ServerResult<Option<Value>>,
    ctx: &Context<'_>,
    planned: &PlannedField,
) -> ServerResult<Option<Value>> {
    result.or_else(|err| failed(ctx, planned.nullable, err).map(Some))
}

/// What becomes of a field with an error in it: `null` if it may be that, and
/// the error is reported. Otherwise the object it is in fails.
#[cold]
#[inline(never)]
pub(super) fn failed(ctx: &Context<'_>, nullable: bool, err: ServerError) -> ServerResult<Value> {
    let err = ctx.complete_error_path(err);
    if !nullable {
        return Err(err);
    }
    ctx.add_error_for_null(err)?;
    Ok(Value::Null)
}

/// What extensions are told of the items of a field, if any of them wants it.
fn told_of<'a>(ctx: &Context<'a>, planned: &PlannedField, way: Way<'_>) -> Option<Told<'a>> {
    let ty = ctx.schema_env.registry.types.get(way.type_name)?;
    let field = ty.field_by_name(ctx.item.node.name.node.as_str())?;
    let unwanted = way.unwanted(ctx, planned);
    Some(Told::new(field.ty(), unwanted, planned))
}

/// Polls a future in a frame of its own, which is gone when it is ready.
#[inline(never)]
fn polled<F: Future>(future: Pin<&mut F>, cx: &mut std::task::Context<'_>) -> Poll<F::Output> {
    future.poll(cx)
}

/// [`run_field`] for what goes around it. This is apart so that the future is not on the
/// stack below the field: the frame that makes it has room for all of it, and the frames of
/// fields inside of each other are on the stack together.
#[inline(never)]
fn run_on_heap<'a>(
    object: ObjectRef<'a>,
    planned: &'a PlannedField,
    way: Way<'a>,
    ctx: &'a Context<'a>,
    told: Option<&'a Told<'a>>,
) -> Pin<Box<impl Future<Output = ServerResult<Option<Value>>> + Send + 'a>> {
    Box::pin(run_field(object, planned, way, ctx, told))
}

async fn run_field<'a>(
    object: ObjectRef<'a>,
    planned: &'a PlannedField,
    way: Way<'a>,
    ctx: &'a Context<'a>,
    told: Option<&'a Told<'a>>,
) -> ServerResult<Option<Value>> {
    // The call is gone before what it returned is resolved. Both are large, and a field that
    // waits has room for only one of them that way.
    let (returned, batch) = {
        let mut call = pin_here!(call_field(object, planned, way, ctx, told));
        match poll_fn(|cx| polled(call.as_mut(), cx)).await {
            Ok(Called::Done(value)) => return Ok(value),
            Ok(Called::Returned(returned, batch)) => (returned, batch),
            Err(err) => return Err(ctx.complete_error_path(err)),
        }
    };
    resolve_called!(returned, batch, ctx, told)
        .map(Some)
        .map_err(|err| ctx.complete_error_path(err))
}

/// What became of a field once its resolver returned.
enum Called<'a> {
    Done(Option<Value>),
    /// Something in it may have to be resolved. The other says whether it is what a
    /// resolver for many objects gave.
    Returned(Returned<'a>, bool),
}

/// Calls the resolver of a field, or finds the value otherwise.
async fn call_field<'a>(
    object: ObjectRef<'a>,
    planned: &'a PlannedField,
    way: Way<'a>,
    ctx: &'a Context<'a>,
    told: Option<&'a Told<'a>>,
) -> ServerResult<Called<'a>> {
    let (found, slot) = match planned.source {
        Source::Unknown => return Ok(Called::Done(None)),
        Source::Conflict(difference) => return Err(differing(&planned.field, difference)),
        Source::OfQuery(field) => {
            let value = query_field_on_heap(object, ctx, field, told).await?;
            return Ok(Called::Done(Some(value)));
        }
        Source::Typename => return Ok(Called::Done(Some(Value::from(way.type_name)))),
        Source::Flattened => {
            let inputs = way.guarded_inputs(planned);
            let value = match *planned.parts {
                [number] => run_flattened(object, number, inputs, ctx, told, 0),
                _ => run_named(object, inputs, ctx, told, 0),
            };
            return value.await.map(Called::Done);
        }
        Source::Now(slot) | Source::Nested(slot) | Source::Held(slot) => (Found::Held, slot),
        Source::Quick(slot) | Source::Ready(slot) | Source::Call(slot) => (Found::Call, slot),
        Source::Batch(slot) | Source::BatchOfOne(slot) => (Found::Batch, slot),
    };
    let Some(part) = any_part_of(object, planned) else {
        let inputs = way.guarded_inputs(planned);
        return run_named(object, inputs, ctx, told, 0)
            .await
            .map(Called::Done);
    };
    let (guards, takes) = (planned.guards, planned.takes);
    let returned = if guards.inputs() {
        // Few fields have these, and the others have no room for them.
        let inputs = way.guarded_inputs(planned);
        call_guarded(part, found, slot, guards, takes, inputs, ctx).await?
    } else {
        call_slot(part, found, slot, guards, takes, ctx).await?
    };
    Ok(Called::Returned(returned, matches!(found, Found::Batch)))
}

/// [`resolve_query_field`], which only the query root has, so that nothing of it is on the
/// stack for the other fields.
#[inline(never)]
fn query_field_on_heap<'a>(
    object: ObjectRef<'a>,
    ctx: &'a Context<'a>,
    field: QueryField,
    told: Option<&'a Told<'a>>,
) -> Pin<Box<dyn Future<Output = ServerResult<Value>> + Send + 'a>> {
    Box::pin(resolve_query_field(object, ctx, field, told))
}

/// Calls what gives the field at a slot. All guards of a field that is not resolved
/// for many objects at once are asked here, before anything else is done, or were before
/// this if there are some for its input fields. `takes` is whether there may be arguments
/// to read.
async fn call_slot<'a>(
    object: ObjectRef<'a>,
    found: Found,
    slot: u16,
    mut guards: Guards,
    takes: bool,
    ctx: &'a Context<'a>,
) -> ServerResult<Returned<'a>> {
    // Not with `ask_guards`: each field that waits would have room for its future.
    while !guards.is_none() {
        next_guard(object, slot, &mut guards, takes, None, ctx)
            .wait(ctx)
            .await?;
    }
    let call = || match found {
        Found::Held => Call::none(),
        Found::Quick | Found::Call => object.call(slot, ctx),
        Found::Batch => object.batch(slot, &[], ctx),
    };
    let call = match found {
        Found::Held => return Ok(Returned::view(object.held(slot))),
        _ if takes => Call::holding(ctx, call),
        _ => call(),
    };
    call.wait(ctx).await
}

/// Asks these guards of a field, one after the other. The first that refuses is the error,
/// and the next ones are not asked. `takes` is as in [`call_slot`]. `inputs` is the name of
/// the type with the field, if its arguments may have input fields with guards.
pub(super) async fn ask_guards<'a>(
    object: ObjectRef<'a>,
    slot: u16,
    mut guards: Guards,
    takes: bool,
    inputs: Option<&'a str>,
    ctx: &'a Context<'a>,
) -> ServerResult<()> {
    while !guards.is_none() {
        next_guard(object, slot, &mut guards, takes, inputs, ctx)
            .wait(ctx)
            .await?;
    }
    Ok(())
}

/// [`call_slot`] for a field that has guards on its input fields. All of its guards are asked
/// here.
#[inline(never)]
fn call_guarded<'a>(
    object: ObjectRef<'a>,
    found: Found,
    slot: u16,
    guards: Guards,
    takes: bool,
    inputs: Option<&'a str>,
    ctx: &'a Context<'a>,
) -> Pin<Box<dyn Future<Output = ServerResult<Returned<'a>>> + Send + 'a>> {
    Box::pin(async move {
        ask_guards(object, slot, guards, takes, inputs, ctx).await?;
        call_slot(object, found, slot, Guards::NONE, takes, ctx).await
    })
}

/// Calls the first of these guards of a field, which are not none, and leaves the others:
/// this is the one place that does, for every field of an object.
fn next_guard<'a>(
    object: ObjectRef<'a>,
    slot: u16,
    guards: &mut Guards,
    takes: bool,
    inputs: Option<&str>,
    ctx: &'a Context<'a>,
) -> Call<'a> {
    let [of_object, of_complex, of_field] = guards.all();
    let of_inputs = guards.inputs();
    let slot = if of_object != Asked::No {
        *guards = Guards::new(Asked::No, of_complex, of_field).with_inputs(of_inputs);
        OBJECT_GUARD
    } else if of_complex != Asked::No {
        *guards = Guards::new(Asked::No, Asked::No, of_field).with_inputs(of_inputs);
        // It is after the last field of the impl, see `ObjectTable::object_guard`.
        let table = object.table();
        let after = table.len() + table.complex.map_or(0, ObjectTable::len);
        u16::try_from(after).unwrap_or(OBJECT_GUARD)
    } else if of_inputs {
        *guards = guards.with_inputs(false);
        return guard_arguments(ctx, inputs);
    } else {
        *guards = Guards::NONE;
        slot
    };
    let ask = || object.guard(slot, ctx);
    match takes {
        true => Call::guard_holding(ctx, ask),
        false => ask(),
    }
}

/// Resolves what a resolver returned.
pub(crate) async fn finish(
    returned: Returned<'_>,
    ctx: &Context<'_>,
    told: Option<&Told<'_>>,
) -> ServerResult<Value> {
    resolve_called!(returned, false, ctx, told)
}

/// Resolves what the resolver of a plain field returned.
pub(super) fn finish_field<'a>(
    returned: Returned<'a>,
    ctx: &'a Context<'a>,
    nullable: bool,
) -> FieldFuture<'a> {
    Staged::new(pin(async move {
        resolve_called!(returned, false, ctx, None)
            .or_else(|err| failed(ctx, nullable, err))
            .map(Some)
    }))
}

/// Resolves the rest of a list that the resolver of a plain field returned.
pub(super) fn finish_list<'a>(
    returned: Returned<'a>,
    begun: FirstItems,
    ctx: &'a Context<'a>,
    nullable: bool,
) -> FieldFuture<'a> {
    Staged::new(pin(async move {
        let view = returned.as_view();
        let Some(items) = view.as_items() else {
            return Ok(None);
        };
        let nullable = nullable || view.nullable;
        let ctx_items = ctx.with_selection_set(&ctx.item.node.selection_set);
        std::pin::pin!(resolve_items(
            items,
            Some(begun),
            &ctx_items,
            ctx.item,
            None
        ))
        .await
        .or_else(|err| failed(ctx, nullable, err))
        .map(Some)
    }))
}

/// How many flattened or merged objects may be in each other, on the way to a field.
const MOST_FLATTENED: u8 = 32;

/// Resolves the field an object has by the name in `ctx`, when the plan does not
/// say where it is. `inputs` is as in [`ask_guards`]. The object is in so many others that
/// do not have the field.
fn run_named<'a>(
    object: ObjectRef<'a>,
    inputs: Option<&'a str>,
    ctx: &'a Context<'a>,
    told: Option<&'a Told<'a>>,
    depth: u8,
) -> BoxFieldResult<'a> {
    Box::pin(async move {
        // A flattened resolver may return its own object again, and then this has no end.
        if depth > MOST_FLATTENED {
            let code = ErrorCode::InternalServerError;
            let message = "The flattened objects of the type are in each other too deep.";
            return Err(ServerError::coded(code, message, Some(ctx.item.pos)));
        }
        if let Located::Here(place) = locate(object, ctx.item.node.name.node.as_str()) {
            let mut part = object;
            for number in &place.parts {
                match part.part(*number).into_object() {
                    Ok(Some(next)) => part = next,
                    Ok(None) | Err(_) => return Ok(None),
                }
            }
            let mut guards = place.guards;
            if inputs.is_some() {
                let all = guards.with_inputs(true);
                ask_guards(part, place.slot, all, true, inputs, ctx).await?;
                guards = Guards::NONE;
            }
            let returned = call_slot(part, place.found, place.slot, guards, true, ctx).await?;
            let batch = matches!(place.found, Found::Batch);
            return resolve_called!(returned, batch, ctx, told).map(Some);
        }
        let table = object.table();
        let name = ctx.item.node.name.node.as_str();
        let registry = &ctx.schema_env.registry;
        let resolvers = match table.flattened_owner(registry, name) {
            FlattenedOwner::Resolver(number) => {
                return run_flattened(object, number, inputs, ctx, told, depth).await;
            }
            FlattenedOwner::Nobody => 0,
            FlattenedOwner::Unknown => table.all_flattened(),
        };
        for number in 0..table.parts {
            let part = object
                .part(number)
                .into_object()
                .map_err(|err| err.into_server_error(ctx.item.pos))?;
            if let Some(part) = part
                && let Some(value) = run_named(part, inputs, ctx, told, depth + 1).await?
            {
                return Ok(Some(value));
            }
        }
        for number in 0..resolvers {
            if let Some(value) = run_flattened(object, number, inputs, ctx, told, depth).await? {
                return Ok(Some(value));
            }
        }
        Ok(None)
    })
}

/// Resolves the field with the name in `ctx` of what the resolver returns that
/// [`ContainerType::flattened`] knows by this number. Nothing if that does not have it. `inputs` is as in [`ask_guards`].
fn run_flattened<'a>(
    object: ObjectRef<'a>,
    number: u16,
    inputs: Option<&'a str>,
    ctx: &'a Context<'a>,
    told: Option<&'a Told<'a>>,
    depth: u8,
) -> BoxFieldResult<'a> {
    Box::pin(async move {
        // The slot is for the guard of a field, which is not asked here.
        let guards = object.table().guards_of_flattened(number);
        if !guards.is_none() {
            ask_guards(object, OBJECT_GUARD, guards, false, None, ctx).await?;
        }
        let returned = object.flattened(number, ctx).wait(ctx).await?;
        let view = returned.as_view();
        match view.as_object() {
            Some(part) => run_named(part, inputs, ctx, told, depth + 1).await,
            None => Ok(None),
        }
    })
}

/// Finds an entity in an object or its parts, and resolves it.
pub(crate) fn resolve_entity<'a>(
    object: ObjectRef<'a>,
    ctx: &'a Context<'a>,
    typename: &'a str,
    params: &'a IndexMap<Name, Value>,
) -> BoxFieldResult<'a> {
    Box::pin(async move {
        let mut found = None;
        let call = Call::holding(ctx, || {
            let entity = object.find_entity(ctx, typename, params);
            entity.map_or_else(Call::none, |(call, guarded)| {
                found = Some(guarded);
                call
            })
        });
        if let Some(guarded) = found {
            if guarded {
                let guard = object.table().object_guard;
                let guards = Guards::new(guard, Asked::No, Asked::No);
                ask_guards(object, OBJECT_GUARD, guards, false, None, ctx).await?;
            }
            if let Some(asks) = guard_entity(ctx, typename, params) {
                asks.await?;
            }
            let returned = call.wait(ctx).await?;
            return finish(returned, ctx, None).await.map(Some);
        }
        for number in 0..object.table().parts {
            if let Ok(Some(part)) = object.part(number).into_object()
                && let Some(value) = resolve_entity(part, ctx, typename, params).await?
            {
                return Ok(Some(value));
            }
        }
        Ok(None)
    })
}

/// Resolves a value with the selection set of its field.
#[inline(never)] // Its future would be on the stack below what is in it.
pub(crate) fn resolve_output<'a>(
    value: &'a dyn Viewed,
    ctx: &'a ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
    told: Option<&'a Told<'a>>,
) -> Pin<Box<dyn Future<Output = ServerResult<Value>> + Send + 'a>> {
    Box::pin(async move { resolve_view(&value.viewed(), ctx, field, told).await })
}

/// Runs a field's resolver through the request's extensions and the field's
/// custom directives. `known` is where it is kept which extensions do not want
/// the field.
async fn resolve_field_with_hooks(
    ctx_field: &Context<'_>,
    type_name: &str,
    known: &AtomicU64,
    resolve_fut: ResolveFut<'_>,
) -> ServerResult<Option<Value>> {
    let field = ctx_field.item;
    let extensions = &ctx_field.query_env.extensions;
    let registry = &ctx_field.schema_env.registry;
    let ty = registry.types.get(type_name);
    let meta = ty.and_then(|ty| ty.field_by_name(field.node.name.node.as_str()));
    let Some(meta) = meta else {
        return Err(unknown_field(ctx_field, type_name));
    };
    let is_for_introspection = ctx_field.is_for_introspection;
    let unwanted = extensions.unwanted(known, type_name, meta.name(), is_for_introspection);
    let told = extensions.create_context();
    let mut inside;
    let resolve_fut: ResolveFut<'_> = if field.node.directives.is_empty() {
        resolve_fut
    } else {
        inside = in_guarded_directives(ctx_field, resolve_fut)?;
        &mut inside
    };
    through_extensions(
        ctx_field,
        type_name,
        meta.ty(),
        &told,
        unwanted,
        resolve_fut,
    )
    .await
}

/// Has the extensions resolve a field. What they are told of it is made here, so that it is
/// not on the stack below the field.
#[inline(never)]
fn through_extensions<'a>(
    ctx_field: &'a Context<'a>,
    parent_type: &'a str,
    return_type: &'a str,
    told: &'a ExtensionContext<'a>,
    unwanted: u32,
    resolve_fut: ResolveFut<'a>,
) -> NextFuture<'a, ServerResult<Option<Value>>> {
    let field = &ctx_field.item.node;
    let info = ResolveInfo {
        path_node: ctx_field.path_node.as_ref().unwrap(),
        parent_type,
        return_type,
        name: field.name.node.as_str(),
        alias: field.alias.as_ref().map(|alias| alias.node.as_str()),
        is_for_introspection: ctx_field.is_for_introspection,
        field,
    };
    let extensions = &ctx_field.query_env.extensions;
    extensions.resolve(told, unwanted, info, resolve_fut)
}

/// Runs an event of a subscription through the request's extensions and the custom
/// directives of its field, as [`resolve_field_with_hooks`] does a field. An error in
/// it has the path of the field.
pub(crate) async fn resolve_event_with_hooks(
    ctx_field: &Context<'_>,
    unwanted: u32,
    info: ResolveInfo<'_>,
    resolve_fut: ResolveFut<'_>,
) -> ServerResult<Option<Value>> {
    let extensions = &ctx_field.query_env.extensions;
    let told = extensions.create_context();
    let result = if ctx_field.item.node.directives.is_empty() {
        extensions.resolve(&told, unwanted, info, resolve_fut).await
    } else {
        match in_directives(ctx_field, resolve_fut) {
            Ok(mut inside) => extensions.resolve(&told, unwanted, info, &mut inside).await,
            Err(err) => Err(err),
        }
    };
    result.map_err(|err| ctx_field.complete_error_path(err))
}

/// [`in_directives`], once the guards of what these are given have agreed. That waits in the
/// box here: a field without directives has no room for it.
fn in_guarded_directives<'a>(
    ctx_field: &'a Context<'a>,
    resolve_fut: ResolveFut<'a>,
) -> ServerResult<BoxFieldResult<'a>> {
    let Some(asks) = guard_directives(ctx_field) else {
        return in_directives(ctx_field, resolve_fut);
    };
    Ok(Box::pin(async move {
        asks.await?;
        in_directives(ctx_field, resolve_fut)?.await
    }))
}

/// Puts the custom directives of a field around its future. This is apart so that
/// nothing it makes is on the stack below the field.
fn in_directives<'a>(
    ctx_field: &'a Context<'a>,
    resolve_fut: ResolveFut<'a>,
) -> ServerResult<BoxFieldResult<'a>> {
    let mut resolve_fut: BoxFieldResult<'a> = Box::pin(resolve_fut);
    for directive in &ctx_field.item.node.directives {
        if let Some(directive_factory) = ctx_field
            .schema_env
            .custom_directives
            .get(directive.node.name.node.as_str())
        {
            let ctx_directive = ContextBase {
                path_node: ctx_field.path_node,
                is_for_introspection: false,
                item: directive,
                schema_env: ctx_field.schema_env,
                query_env: ctx_field.query_env,
                execute_data: ctx_field.execute_data,
            };
            ctx_field.query_env.begin_values();
            let directive_instance = directive_factory.create(&ctx_directive, &directive.node)?;
            // It has them until the field is done.
            let held = ctx_field.query_env.hold_values();
            resolve_fut = Box::pin(async move {
                let _held = held;
                directive_instance
                    .resolve_field(ctx_field, &mut resolve_fut)
                    .await
            });
        }
    }
    Ok(resolve_fut)
}

#[cold]
#[inline(never)]
fn unknown_field(ctx: &Context<'_>, type_name: &str) -> ServerError {
    let name = &ctx.item.node.response_key().node;
    let message = format!(r#"Cannot query field "{name}" on type "{type_name}"."#);
    ServerError::coded(ErrorCode::ValidationFailed, message, Some(ctx.item.pos))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolver_utils::object;

    /// An object with parts. One that it does not have here is not there yet.
    struct Wide {
        table: &'static ObjectTable,
        parts: Vec<Wide>,
    }

    impl ContainerType for Wide {
        fn table(&self) -> &'static ObjectTable {
            self.table
        }

        fn part(&self, number: u16) -> View<'_> {
            let part = self.parts.get(usize::from(number));
            part.map_or(View::null(), |part| object(part))
        }
    }

    fn names(all: Vec<String>) -> &'static [&'static str] {
        let all = all.into_iter().map(|name| &*String::leak(name));
        Vec::leak(all.collect())
    }

    /// With `count` fields of each kind, and some that others have too.
    fn table(name: &str, count: usize, table: ObjectTable) -> &'static ObjectTable {
        let of = |kind: &str| {
            let own = (0..count).map(|at| format!("{name}_{kind}{at}"));
            names(own.chain(["shared".to_owned(), kind.to_owned()]).collect())
        };
        let each = u16::try_from(count + 2).unwrap();
        let object_guard = match name {
            "whole" | "deep" => Asked::Once,
            "complex" => Asked::Each,
            _ => Asked::No,
        };
        Box::leak(Box::new(ObjectTable {
            held: of("held"),
            calls: of("call"),
            now: 2,
            batches: of("batch"),
            object_guard,
            skips: Vec::leak(vec![0, 2 * each]),
            guards: Vec::leak(vec![1, each, 2 * each, 2 * each + 1]),
            guards_once: Vec::leak(vec![2 * each + 1]),
            ..table
        }))
    }

    fn wide(count: usize, has_last: bool) -> Wide {
        let complex = Some(table("complex", count, ObjectTable::EMPTY));
        let part = |name, parts: Vec<Wide>| Wide {
            table: table(
                name,
                count,
                ObjectTable {
                    parts: u16::try_from(parts.len()).unwrap(),
                    complex,
                    ..ObjectTable::EMPTY
                },
            ),
            parts,
        };
        let mut whole = part(
            "whole",
            vec![
                part("a", vec![part("deep", Vec::new())]),
                part("b", Vec::new()),
            ],
        );
        if !has_last {
            whole.parts.pop();
        }
        whole
    }

    /// What there is to say of a field.
    fn told(located: Located) -> Option<(Vec<u16>, usize, u16, u8, Guards)> {
        match located {
            Located::Here(place) => Some((
                place.parts,
                place.table,
                place.slot,
                place.found as u8,
                place.guards,
            )),
            Located::Later => Some((Vec::new(), 0, 0, 0, Guards::NONE)),
            Located::Nowhere => None,
        }
    }

    #[test]
    fn many_fields_are_found_where_one_is() {
        for (count, has_last) in [(1, true), (40, true), (40, false)] {
            let whole = wide(count, has_last);
            let view = object(&whole);
            let whole = view.into_object().unwrap().unwrap();
            let owners = ["whole", "a", "deep", "b", "complex", "nobody"];
            let kinds = ["held", "call", "batch", "shared", "none"];
            let own = owners.iter().flat_map(|owner| {
                let kinds = kinds.iter();
                kinds.flat_map(move |kind| (0..count).map(move |at| format!("{owner}_{kind}{at}")))
            });
            let all: Vec<_> = own.chain(kinds.map(str::to_owned)).collect();
            let places = Places::for_many(whole, all.iter().map(String::as_str)).unwrap();
            let mut found = 0;
            for name in &all {
                let place = told(places.locate(name));
                assert_eq!(place, told(locate(whole, name)), "{name}");
                found += usize::from(place.is_some_and(|place| place.1 != 0));
            }
            // Three kinds for each owner that is there, and the four names they all have.
            assert_eq!(found, if has_last { 5 } else { 4 } * 3 * count + 4);
        }
    }

    #[test]
    fn the_guards_of_an_object_come_before_that_of_a_field() {
        let whole = wide(1, true);
        let view = object(&whole);
        let whole = view.into_object().unwrap().unwrap();
        let (no, once, each) = (Asked::No, Asked::Once, Asked::Each);
        for (name, object, complex, field) in [
            ("whole_held0", no, no, no),
            ("whole_call0", once, no, each),
            ("whole_batch0", no, no, each),
            ("a_call0", no, no, each),
            ("deep_call0", once, no, each),
            ("complex_held0", no, no, no),
            ("complex_call0", once, each, each),
            ("complex_batch0", no, no, each),
            ("batch", once, no, no),
        ] {
            let Located::Here(place) = locate(whole, name) else {
                panic!("{name} is not there");
            };
            let expected = Guards::new(object, complex, field);
            assert_eq!(place.guards, expected, "{name}");
        }
        let table = ObjectTable {
            flattened: 2,
            object_guard: once,
            skips: &[1],
            complex: Some(&ObjectTable {
                calls: &["a"],
                flattened: 2,
                object_guard: Asked::Each,
                skips: &[1],
                ..ObjectTable::EMPTY
            }),
            ..ObjectTable::EMPTY
        };
        let of = |object, complex| Guards::new(object, complex, no);
        let all = [of(once, no), Guards::NONE, Guards::NONE, of(once, each)];
        for (number, expected) in (0..).zip(all) {
            assert_eq!(table.guards_of_flattened(number), expected, "{number}");
        }
    }

    #[test]
    fn few_fields_are_looked_for_one_by_one() {
        let small = Wide {
            table: table("small", 0, ObjectTable::EMPTY),
            parts: Vec::new(),
        };
        let large = wide(1, true);
        let of = |of: &Wide, count| {
            let view = object(of);
            let names = vec!["name"; count];
            Places::for_many(view.into_object().unwrap().unwrap(), names.into_iter()).is_some()
        };
        assert!(!of(&small, 1000));
        assert!(!of(&large, 16));
        assert!(of(&large, 17));
    }

    #[test]
    fn an_index_has_what_is_asked_for() {
        let whole = wide(300, true);
        let view = object(&whole);
        let names: Vec<_> = (0..20).map(|at| format!("whole_held{at}")).collect();
        let whole = view.into_object().unwrap().unwrap();
        let places = Places::for_many(whole, names.iter().map(String::as_str)).unwrap();
        assert_eq!(places.by_name.len(), 20);
        assert!(places.by_name.values().all(Option::is_some));
    }
}
