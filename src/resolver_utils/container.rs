// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{any::Any, borrow::Cow, future::Future, pin::Pin, sync::atomic::AtomicU64};

#[cfg(feature = "dynamic-schema")]
use crate::dynamic::NamedObject;
use crate::{
    Context, ContextBase, ContextSelectionSet, ErrorCode, Name, Positioned, ServerError,
    ServerResult, Value,
    extensions::{ResolveFut, ResolveInfo},
    hash::IndexMap,
    merged_fields::differing,
    parser::types::{
        Field,
        plan::{PlannedField, Source},
    },
    resolver_utils::{
        HeldColumns, HeldObject,
        list::{FirstItems, Told, resolve_items},
        output::{Call, Kind, Returned, View, Viewed},
        pinned::{Pinned, pin},
        rows::single_batch_value,
        value::{resolve_inside, resolve_view},
    },
    types::resolve_query_field,
};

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

    /// Calls a field's resolver. The executor asks the field's guard before.
    #[doc(hidden)]
    fn call<'a>(&'a self, _slot: u16, _ctx: &'a Context<'a>) -> Call<'a> {
        Call::none()
    }

    /// Asks the guard of a field.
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

    /// Finds the GraphQL entity with the given name from its keys.
    #[doc(hidden)]
    fn find_entity<'a>(
        &'a self,
        _ctx: &'a Context<'a>,
        _typename: &str,
        _params: &'a IndexMap<Name, Value>,
    ) -> Option<Call<'a>> {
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
    ) -> Option<Call<'a>> {
        T::find_entity(self, ctx, typename, params)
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

    /// The same for a field that is in a part of the object. `None` if there is no such
    /// part.
    fn held_in_part<'a>(
        object: Self::Object<'a>,
        planned: &PlannedField,
        slot: u16,
    ) -> Option<View<'a>>;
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

    /// Goes to the part of the object that a field is in which is not in the object
    /// itself. Says whether there is one.
    fn enter_part(object: &mut Self::Object<'_>, planned: &PlannedField) -> bool;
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

    #[inline]
    fn held_in_part<'a>(
        mut object: Self::Object<'a>,
        planned: &PlannedField,
        slot: u16,
    ) -> Option<View<'a>> {
        Self::enter_part(&mut object, planned).then(|| Self::held(object, slot))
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
    fn held_in_part<'a>(
        _object: Self::Object<'a>,
        _planned: &PlannedField,
        _slot: u16,
    ) -> Option<View<'a>> {
        None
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

    #[inline(never)]
    fn enter_part(object: &mut Self::Object<'_>, planned: &PlannedField) -> bool {
        for part in &planned.parts {
            let Kind::Object(ObjectRef::Rust(part)) = object.part(*part).kind else {
                return false;
            };
            *object = part;
        }
        Self::key(*object) == planned.table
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
    fn held_in_part<'a>(
        _object: Self::Object<'a>,
        _planned: &PlannedField,
        _slot: u16,
    ) -> Option<View<'a>> {
        None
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

    #[inline]
    fn enter_part(_object: &mut Self::Object<'_>, _planned: &PlannedField) -> bool {
        false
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
    fn table(self) -> &'static ObjectTable {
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

    fn find_entity(
        self,
        ctx: &'a Context<'a>,
        typename: &str,
        params: &'a IndexMap<Name, Value>,
    ) -> Option<Call<'a>> {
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
    /// The slots of the fields with a guard.
    pub guards: &'static [u16],
    /// Those of `batches` whose guard does not look at the object, so that it is asked
    /// once for all objects. The others are asked for each.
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
            let found = if slot < usize::from(self.now) {
                Found::Quick
            } else {
                Found::Call
            };
            return Some((found, self.held() + slot));
        }
        slot(self.batches).map(|slot| (Found::Batch, self.held() + self.calls.len() + slot))
    }

    fn has_guard(&self, slot: usize) -> bool {
        self.guards.iter().any(|it| usize::from(*it) == slot)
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
pub(super) struct Place {
    pub parts: Vec<u16>,
    pub table: usize,
    pub found: Found,
    pub slot: u16,
    pub guard: bool,
    /// Whether the guard gives one answer for all objects.
    pub guard_once: bool,
}

/// Whether an object has a field.
pub(super) enum Located {
    Here(Place),
    /// Not for sure: an object that would tell is not there yet.
    Later,
    Nowhere,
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
        let (slot, guard) = object.find(name)?;
        return Some(Place {
            parts: Vec::new(),
            table: object.key(),
            found: Found::Call,
            slot,
            guard,
            guard_once: false,
        });
    }
    let table = object.table();
    let place = |(found, slot), from: usize, of: &ObjectTable, parts: &[u16]| {
        Some(Place {
            parts: parts.to_vec(),
            table: table.address(),
            found,
            slot: u16::try_from(from + slot).ok()?,
            guard: of.has_guard(slot),
            guard_once: of.guards_once.iter().any(|it| usize::from(*it) == slot),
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
pub(super) fn part_of<'a, F: Form>(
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

/// Resolves what a resolver returned, or the one value in it if `$batch` says that it
/// was asked for many objects at once. This is no function for the same reason as
/// `resolve_inside`.
macro_rules! resolve_called {
    ($returned:expr, $batch:expr, $ctx:expr, $told:expr) => {{
        let (returned, batch, ctx, told) = ($returned, $batch, $ctx, $told);
        let returned = if batch {
            Err(returned)
        } else {
            returned.into_value()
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

/// The same for what stays in here.
pub(super) type FieldFuture<'a> =
    Pinned<dyn Future<Output = ServerResult<Option<Value>>> + Send + 'a>;

/// The future of a field.
pub(super) fn resolve_field<'a>(
    object: ObjectRef<'a>,
    planned: &'a PlannedField,
    way: Way<'a>,
    ctx: Context<'a>,
) -> FieldFuture<'a> {
    if way.closed && !matches!(planned.source, Source::OfQuery(field) if field.is_introspection()) {
        return pin(async { Ok(None) });
    }
    if let Source::Conflict(difference) = planned.source {
        return pin(async move {
            let err = differing(&planned.field, difference);
            failed(&ctx, planned.nullable, err).map(Some)
        });
    }
    let tells = way.tells(&ctx, planned);
    if tells || !planned.field.node.directives.is_empty() {
        return pin(async move {
            let told = tells.then(|| told_of(&ctx, planned, way)).flatten();
            let mut future = Box::pin(run_field(object, planned, way, &ctx, told.as_ref()));
            let type_name = Cow::Borrowed(way.type_name);
            let hooks = resolve_field_with_hooks(&ctx, type_name, &planned.unwanted, &mut future);
            std::pin::pin!(hooks)
                .await
                .or_else(|err| failed(&ctx, planned.nullable, err).map(Some))
        });
    }
    pin(async move {
        std::pin::pin!(run_field(object, planned, way, &ctx, None))
            .await
            .or_else(|err| failed(&ctx, planned.nullable, err).map(Some))
    })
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
    Some(Told {
        ty: &field.ty,
        unwanted,
    })
}

async fn run_field<'a>(
    object: ObjectRef<'a>,
    planned: &'a PlannedField,
    way: Way<'a>,
    ctx: &'a Context<'a>,
    told: Option<&'a Told<'a>>,
) -> ServerResult<Option<Value>> {
    match std::pin::pin!(call_field(object, planned, way, ctx, told)).await {
        Ok(Called::Done(value)) => return Ok(value),
        Ok(Called::Returned(returned, batch)) => resolve_called!(returned, batch, ctx, told),
        Err(err) => Err(err),
    }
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
            let value = Box::pin(resolve_query_field(object, ctx, field, told)).await?;
            return Ok(Called::Done(Some(value)));
        }
        Source::Typename => return Ok(Called::Done(Some(Value::from(way.type_name)))),
        Source::Flattened => return run_named(object, ctx, told).await.map(Called::Done),
        Source::Now(slot) | Source::Nested(slot) | Source::Held(slot) => (Found::Held, slot),
        Source::Quick(slot) | Source::Ready(slot) | Source::Call(slot) => (Found::Call, slot),
        Source::Batch(slot) | Source::BatchOfOne(slot) => (Found::Batch, slot),
    };
    let Some(part) = any_part_of(object, planned) else {
        return run_named(object, ctx, told).await.map(Called::Done);
    };
    let returned = call_slot(part, found, slot, planned.guard, ctx).await?;
    Ok(Called::Returned(returned, matches!(found, Found::Batch)))
}

/// Calls what gives the field at a slot. Every guard of a field that is not resolved
/// for many objects at once is asked here, before anything else is done.
async fn call_slot<'a>(
    object: ObjectRef<'a>,
    found: Found,
    slot: u16,
    guard: bool,
    ctx: &'a Context<'a>,
) -> ServerResult<Returned<'a>> {
    if guard {
        object.guard(slot, ctx).wait(ctx).await?;
    }
    match found {
        Found::Held => Ok(Returned::view(object.held(slot))),
        Found::Quick | Found::Call => object.call(slot, ctx).wait(ctx).await,
        Found::Batch => object.batch(slot, &[], ctx).wait(ctx).await,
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
    pin(async move {
        resolve_called!(returned, false, ctx, None)
            .or_else(|err| failed(ctx, nullable, err))
            .map(Some)
    })
}

/// Resolves the rest of a list that the resolver of a plain field returned.
pub(super) fn finish_list<'a>(
    returned: Returned<'a>,
    begun: FirstItems,
    ctx: &'a Context<'a>,
    nullable: bool,
) -> FieldFuture<'a> {
    pin(async move {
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
    })
}

/// Resolves the field an object has by the name in `ctx`, when the plan does not
/// say where it is.
fn run_named<'a>(
    object: ObjectRef<'a>,
    ctx: &'a Context<'a>,
    told: Option<&'a Told<'a>>,
) -> BoxFieldResult<'a> {
    Box::pin(async move {
        if let Located::Here(place) = locate(object, ctx.item.node.name.node.as_str()) {
            let mut part = object;
            for number in &place.parts {
                match part.part(*number).into_object() {
                    Ok(Some(next)) => part = next,
                    Ok(None) | Err(_) => return Ok(None),
                }
            }
            let returned = call_slot(part, place.found, place.slot, place.guard, ctx).await?;
            let batch = matches!(place.found, Found::Batch);
            return resolve_called!(returned, batch, ctx, told).map(Some);
        }
        let table = object.table();
        for number in 0..table.parts {
            let part = object
                .part(number)
                .into_object()
                .map_err(|err| err.into_server_error(ctx.item.pos))?;
            if let Some(part) = part
                && let Some(value) = run_named(part, ctx, told).await?
            {
                return Ok(Some(value));
            }
        }
        for number in 0..table.all_flattened() {
            let returned = object.flattened(number, ctx).wait(ctx).await?;
            let view = returned.as_view();
            if let Some(part) = view.as_object()
                && let Some(value) = run_named(part, ctx, told).await?
            {
                return Ok(Some(value));
            }
        }
        Ok(None)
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
        if let Some(call) = object.find_entity(ctx, typename, params) {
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

/// Resolves a value with the selection set of its field. `told` is what
/// extensions are told of its items.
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
    type_name: Cow<'_, str>,
    known: &AtomicU64,
    resolve_fut: ResolveFut<'_>,
) -> ServerResult<Option<Value>> {
    let field = ctx_field.item;
    let extensions = &ctx_field.query_env.extensions;
    let registry = &ctx_field.schema_env.registry;
    let ty = registry.types.get(type_name.as_ref());
    let meta = ty.and_then(|ty| ty.field_by_name(field.node.name.node.as_str()));
    let Some(meta) = meta else {
        return Err(unknown_field(ctx_field, &type_name));
    };
    let is_for_introspection = ctx_field.is_for_introspection;
    let unwanted = extensions.unwanted(known, &type_name, &meta.name, is_for_introspection);
    let resolve_info = ResolveInfo {
        path_node: ctx_field.path_node.as_ref().unwrap(),
        parent_type: &type_name,
        return_type: &meta.ty,
        name: field.node.name.node.as_str(),
        alias: field.node.alias.as_ref().map(|alias| alias.node.as_str()),
        is_for_introspection,
        field: &field.node,
    };

    if field.node.directives.is_empty() {
        return std::pin::pin!(extensions.resolve(unwanted, resolve_info, resolve_fut)).await;
    }

    let mut resolve_fut = in_directives(ctx_field, resolve_fut)?;
    std::pin::pin!(extensions.resolve(unwanted, resolve_info, &mut resolve_fut)).await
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
    let result = if ctx_field.item.node.directives.is_empty() {
        extensions.resolve(unwanted, info, resolve_fut).await
    } else {
        match in_directives(ctx_field, resolve_fut) {
            Ok(mut resolve_fut) => extensions.resolve(unwanted, info, &mut resolve_fut).await,
            Err(err) => Err(err),
        }
    };
    result.map_err(|err| ctx_field.complete_error_path(err))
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
            let directive_instance = directive_factory.create(&ctx_directive, &directive.node)?;
            resolve_fut = Box::pin(async move {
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
