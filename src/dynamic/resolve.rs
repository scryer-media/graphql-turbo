// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    borrow::Cow,
    sync::{OnceLock, atomic::AtomicU64},
};

use futures_util::future::{BoxFuture, ready};
use graphql_turbo_parser::{Positioned, types::Field};
use graphql_turbo_value::{key_len, list_len, object_len};

use crate::{
    Context, ContextSelectionSet, Error, ErrorCode, Name, ServerError, ServerResult, Value,
    apart::{apart, boxed},
    budget::side_by_side::{Child, Siblings, one_by_one, side_by_side},
    dynamic::{
        FieldFuture, FieldValue, Object, ObjectAccessor, ResolverContext, Type, TypeRef, Types,
        field::FieldValueInner, input_value::given_arguments, read::read_arguments,
        request::root_value,
    },
    extensions::ResolveInfo,
    hash::{HashSet, IndexMap},
    int_width::InputRules,
    merged_fields::{difference, differing},
    parser::types::{
        Selection,
        plan::{Difference, QueryField},
    },
    resolver_utils::{INT_TOO_WIDE, Root, WriteScope, resolve_field_with_hooks},
    schema::no_object,
    types::{
        check_introspection, introspection_only, resolve_schema, resolve_service, resolve_type,
    },
};

/// The fields with one name in the response, which are one field.
pub(super) struct Merged {
    /// The first one, with the selections of all.
    pub field: Positioned<Field>,
    /// What is not the same for one of the others. Then it is an error, as there is one
    /// value for all of them.
    pub conflict: Option<Difference>,
    /// The fields of its objects.
    groups: Groups,
}

/// The fields that are selected on the objects of a field, for each type of object that
/// it gave so far. They are the same for all objects of a type.
#[derive(Default)]
pub(crate) struct Groups(OnceLock<Box<Group>>);

struct Group {
    /// Where the type of the objects is.
    object: usize,
    fields: IndexMap<Name, Merged>,
    /// Of other types.
    next: Groups,
}

impl Groups {
    fn of(
        &self,
        object: &Object,
        ctx: &ContextSelectionSet<'_>,
    ) -> ServerResult<&IndexMap<Name, Merged>> {
        let address = std::ptr::from_ref(object).addr();
        let mut groups = self;
        loop {
            match groups.0.get() {
                Some(group) if group.object == address => return Ok(&group.fields),
                Some(group) => groups = &group.next,
                None => {
                    let group = Box::new(Group {
                        object: address,
                        fields: group_fields(object, ctx)?,
                        next: Self::default(),
                    });
                    // If there is one by now, it is looked at next.
                    let _ = groups.0.set(group);
                }
            }
        }
    }
}

/// Notes some more of the response.
fn note(ctx: &Context<'_>, len: usize) -> ServerResult<()> {
    WriteScope::new(ctx).add_bytes(len).map_err(|err| *err)
}

/// Resolves the object that an operation starts at.
pub(crate) async fn resolve_root(
    types: &Types,
    ctx: &ContextSelectionSet<'_>,
    root: Root,
) -> ServerResult<Value> {
    let registry = &ctx.schema_env.registry;
    let name = match root {
        Root::Query => Some(&registry.query_type),
        Root::Mutation => registry.mutation_type.as_ref(),
    };
    let object = name.and_then(|name| types.by_name.get(name));
    let object = object.and_then(Type::as_object).ok_or_else(no_object)?;
    let value = root_value(ctx.query_env);
    let serial = root == Root::Mutation;
    let groups = Groups::default();
    let value = resolve_container(types, object, ctx, &groups, value, serial).await?;
    Ok(value.unwrap_or_default())
}

async fn resolve_container<'a>(
    types: &'a Types,
    object: &'a Object,
    ctx: &'a ContextSelectionSet<'a>,
    groups: &'a Groups,
    parent_value: &'a FieldValue<'a>,
    serial: bool,
) -> ServerResult<Option<Value>> {
    let fields = groups.of(object, ctx)?;
    let scope = WriteScope::new(ctx);
    // The keys and the values are noted on their own.
    scope
        .add_bytes(object_len(fields.len()))
        .map_err(|err| *err)?;
    let container = Container {
        types,
        object,
        ctx,
        parent_value,
        is_query: object.name == ctx.schema_env.registry.query_type,
        closed: introspection_only(ctx.schema_env, ctx.query_env),
    };
    let begin = &mut |at: usize| match fields.get_index(at) {
        Some((_, merged)) => container.begin(merged),
        None => Ok(Child::Nothing),
    };
    let limits = &ctx.schema_env.limits;
    let values = if serial {
        apart(|| one_by_one(fields.len(), begin)).await?
    } else {
        apart(|| {
            side_by_side(
                scope.requested(),
                limits,
                Siblings::Fields,
                fields.len(),
                begin,
            )
        })
        .await?
    };
    Ok(Some(object_of(fields, values)))
}

fn object_of(fields: &IndexMap<Name, Merged>, values: Vec<Option<Value>>) -> Value {
    let mut map = IndexMap::with_capacity_and_hasher(values.len(), Default::default());
    for (name, value) in fields.keys().zip(values) {
        if let Some(value) = value {
            map.insert(name.clone(), value);
        }
    }
    Value::Object(map)
}

#[cfg_attr(unoptimized, inline(never))]
fn group_fields(
    object: &Object,
    ctx: &ContextSelectionSet<'_>,
) -> ServerResult<IndexMap<Name, Merged>> {
    let mut fields = IndexMap::default();
    collect_fields(&mut fields, &object.name, ctx, &mut HashSet::default())?;
    Ok(fields)
}

/// An object whose fields are resolved.
struct Container<'a> {
    types: &'a Types,
    object: &'a Object,
    ctx: &'a ContextSelectionSet<'a>,
    parent_value: &'a FieldValue<'a>,
    is_query: bool,
    /// Whether the request may only ask for the schema.
    closed: bool,
}

impl<'a> Container<'a> {
    /// Begins a field, and notes its key before that.
    #[cfg_attr(unoptimized, inline(never))]
    fn begin(&self, merged: &'a Merged) -> ServerResult<Child<'a>> {
        let Merged {
            field, conflict, ..
        } = merged;
        let name = field.node.name.node.as_str();
        let key = key_len(&field.node.response_key().node);
        let note = |len| {
            let scope = WriteScope::new(self.ctx);
            scope.add_bytes(len).map_err(|err| *err)
        };
        if name == "__typename" && conflict.is_none() {
            let value = Value::from(self.object.name.as_ref());
            note(key + value.json_len())?;
            return Ok(Child::Done(value));
        }

        let query_field = if self.is_query {
            self.ctx.schema_env.registry.query_field(name)
        } else {
            None
        };

        // Before anything that could give the field a value.
        if self.closed && !query_field.is_some_and(QueryField::is_introspection) {
            note(key + Value::Null.json_len())?;
            return Ok(Child::Done(Value::Null));
        }

        let field_def = self.object.fields.get(name);
        if let Some(difference) = *conflict {
            let nullable = match query_field {
                Some(query_field) => is_nullable(query_field),
                None => field_def.is_some_and(|field| field.ty.is_nullable()),
            };
            note(key)?;
            let err = differing(field, difference);
            return finish_field(Err(err), &self.ctx.with_field(field), nullable).map(Child::Done);
        }

        if let Some(query_field) = query_field {
            note(key)?;
            return Ok(Child::Waits(self.begin_query_field(query_field, merged)));
        }

        let Some(field_def) = field_def else {
            return Ok(Child::Nothing);
        };
        note(key)?;
        Ok(Child::Waits(self.begin_field(field_def, merged)))
    }

    /// A field that every query object has. Directives and extensions are around it as
    /// they are around the others.
    fn begin_query_field(
        &self,
        query_field: QueryField,
        merged: &'a Merged,
    ) -> BoxFuture<'a, ServerResult<Value>> {
        let (types, object, parent_value) = (self.types, self.object, self.parent_value);
        let ctx = self.ctx.with_field(&merged.field);
        let groups = &merged.groups;
        boxed(|| async move {
            let ctx = &ctx;
            // Where nobody may ask for the schema, the query object has no such field that
            // extensions could be told of.
            let allowed = if query_field.is_introspection() {
                check_introspection(ctx)
            } else {
                Ok(())
            };
            let result = match allowed {
                Ok(()) => {
                    let known = &AtomicU64::new(0);
                    let resolve_fut = apart(|| {
                        run_query_field(
                            types,
                            object,
                            ctx,
                            groups,
                            parent_value,
                            query_field,
                            known,
                        )
                    });
                    futures_util::pin_mut!(resolve_fut);
                    let type_name = Cow::Borrowed(object.name.as_ref());
                    apart(|| resolve_field_with_hooks(ctx, type_name, known, &mut resolve_fut))
                        .await
                }
                Err(err) => Err(err),
            };
            finish_field(result, ctx, is_nullable(query_field))
        })
    }

    fn begin_field(
        &self,
        field_def: &'a crate::dynamic::Field,
        merged: &'a Merged,
    ) -> BoxFuture<'a, ServerResult<Value>> {
        let (types, object, parent_value) = (self.types, self.object, self.parent_value);
        let ctx = self.ctx.with_field(&merged.field);
        let groups = &merged.groups;
        boxed(|| async move {
            let ctx = &ctx;
            let known = &AtomicU64::new(0);
            let resolve_fut =
                apart(|| run_field(types, object, ctx, groups, parent_value, field_def, known));
            futures_util::pin_mut!(resolve_fut);
            let type_name = Cow::Borrowed(object.name.as_ref());
            let result =
                apart(|| resolve_field_with_hooks(ctx, type_name, known, &mut resolve_fut)).await;
            finish_field(result, ctx, field_def.ty.is_nullable())
        })
    }
}

fn is_nullable(field: QueryField) -> bool {
    match field {
        QueryField::Type => true,
        QueryField::Schema | QueryField::Entities | QueryField::Service => false,
    }
}

async fn run_query_field<'a>(
    types: &'a Types,
    object: &'a Object,
    ctx: &'a Context<'a>,
    groups: &'a Groups,
    parent_value: &'a FieldValue<'a>,
    query_field: QueryField,
    known: &'a AtomicU64,
) -> ServerResult<Option<Value>> {
    let mut value = match query_field {
        QueryField::Schema => resolve_schema(ctx).await?,
        QueryField::Type => resolve_type(ctx).await?,
        QueryField::Service => resolve_service(ctx).await?,
        QueryField::Entities => {
            let value = apart(|| call_entity_resolver(types, ctx, parent_value)).await?;
            let unwanted = ctx.query_env.extensions.unwanted(
                known,
                &object.name,
                &ctx.item.node.name.node,
                ctx.is_for_introspection,
            );
            let ty = TypeRef::named_list_nn("_Entity");
            return resolve(types, ctx, groups, &ty, value.as_ref(), unwanted).await;
        }
    };
    // `finish_field` notes a null.
    if !matches!(value, Value::Null) {
        note(ctx, value.take_uncharged())?;
    }
    Ok(Some(value))
}

async fn call_entity_resolver<'a>(
    types: &'a Types,
    ctx: &'a Context<'a>,
    parent_value: &'a FieldValue<'a>,
) -> ServerResult<Option<FieldValue<'a>>> {
    let located = |err: Error| ctx.set_error_path(err.into_server_error(ctx.item.pos));
    let resolver = types.entity_resolver.as_ref().ok_or_else(|| {
        located(Error::coded(
            ErrorCode::InternalServerError,
            "internal: missing entity resolver",
        ))
    })?;
    let args = ObjectAccessor::arguments(given_arguments(ctx)?);
    match resolver(ResolverContext {
        ctx,
        args,
        parent_value,
    }) {
        FieldFuture::Value(value) => Ok(value),
        FieldFuture::Future(future) => future.await.map_err(located),
    }
}

/// Calls the resolver of a field, and resolves what it returns.
async fn run_field<'a>(
    types: &'a Types,
    object: &'a Object,
    ctx: &'a Context<'a>,
    groups: &'a Groups,
    parent_value: &'a FieldValue<'a>,
    field_def: &'a crate::dynamic::Field,
    known: &'a AtomicU64,
) -> ServerResult<Option<Value>> {
    let value = apart(|| call_field(types, ctx, parent_value, field_def)).await?;
    let unwanted = ctx.query_env.extensions.unwanted(
        known,
        &object.name,
        &field_def.name,
        ctx.is_for_introspection,
    );
    resolve(types, ctx, groups, &field_def.ty, value.as_ref(), unwanted).await
}

async fn call_field<'a>(
    types: &'a Types,
    ctx: &'a Context<'a>,
    parent_value: &'a FieldValue<'a>,
    field_def: &'a crate::dynamic::Field,
) -> ServerResult<Option<FieldValue<'a>>> {
    let located = |err: Error| ctx.set_error_path(err.into_server_error(ctx.item.pos));
    apart(|| field_def.guards.check(ctx))
        .await
        .map_err(located)?;
    let args = read_arguments(types, ctx, &field_def.arguments)?;
    match (field_def.resolver_fn)(ResolverContext {
        ctx,
        args,
        parent_value,
    }) {
        FieldFuture::Value(value) => Ok(value),
        FieldFuture::Future(future) => future.await.map_err(located),
    }
}

/// What a field or an item is in the response. A null is noted here, and any other value
/// where it is made.
#[cfg_attr(unoptimized, inline(never))]
fn finish_field(
    result: ServerResult<Option<Value>>,
    ctx: &Context<'_>,
    nullable: bool,
) -> ServerResult<Value> {
    let value = match result {
        Ok(value) => value.unwrap_or_default(),
        Err(err) => {
            let err = ctx.complete_error_path(err);
            if !nullable {
                return Err(err);
            }
            ctx.add_error_for_null(err)?;
            Value::Null
        }
    };
    if matches!(value, Value::Null) {
        note(ctx, value.json_len())?;
    }
    Ok(value)
}

pub(super) fn collect_fields(
    fields: &mut IndexMap<Name, Merged>,
    object_name: &str,
    ctx: &ContextSelectionSet<'_>,
    visited_fragments: &mut HashSet<Name>,
) -> ServerResult<()> {
    // prepare_request has already applied @skip/@include to operations and
    // fragments.
    for selection in &ctx.item.node.items {
        match &selection.node {
            Selection::Field(field) => {
                // Complete one response key once, with every applicable child
                // selection, before a nullable boundary can consume its error.
                if let Some(previous) = fields.get_mut(&field.node.response_key().node) {
                    let first = &mut previous.field.node;
                    if previous.conflict.is_none() {
                        previous.conflict = difference(first, &field.node);
                    }
                    let more = field.node.selection_set.node.items.iter();
                    if previous.conflict.is_none() {
                        first
                            .selection_set
                            .node
                            .items
                            .to_mut()
                            .extend(more.cloned());
                    }
                } else {
                    let merged = Merged {
                        field: field.clone(),
                        conflict: None,
                        groups: Groups::default(),
                    };
                    fields.insert(field.node.response_key().node.clone(), merged);
                }
            }
            selection => {
                let (type_condition, selection_set) = match selection {
                    Selection::Field(_) => unreachable!(),
                    Selection::FragmentSpread(spread) => {
                        if !visited_fragments.insert(spread.node.fragment_name.node.clone()) {
                            continue;
                        }
                        let fragment = ctx
                            .query_env
                            .prepared
                            .fragments
                            .get(&spread.node.fragment_name.node)
                            .ok_or_else(|| {
                                ServerError::coded(
                                    ErrorCode::ValidationFailed,
                                    format!(
                                        "Unknown fragment \"{}\".",
                                        crate::echo(&spread.node.fragment_name.node)
                                    ),
                                    Some(spread.pos),
                                )
                            })?;
                        (
                            Some(&fragment.node.type_condition),
                            &fragment.node.selection_set,
                        )
                    }
                    Selection::InlineFragment(fragment) => (
                        fragment.node.type_condition.as_ref(),
                        &fragment.node.selection_set,
                    ),
                };
                let matched = type_condition.is_none_or(|condition| {
                    let name = condition.node.on.node.as_str();
                    name == object_name
                        || ctx
                            .schema_env
                            .registry
                            .types
                            .get(name)
                            .and_then(|ty| ty.possible_types())
                            .is_some_and(|types| types.contains(object_name))
                });
                if matched {
                    collect_fields(
                        fields,
                        object_name,
                        &ctx.with_selection_set(selection_set),
                        visited_fragments,
                    )?;
                }
            }
        }
    }
    Ok(())
}

/// Resolves a value of a field. The `unwanted` extensions are not told of the items in
/// it.
pub(crate) fn resolve<'a>(
    types: &'a Types,
    ctx: &'a Context<'a>,
    groups: &'a Groups,
    type_ref: &'a TypeRef,
    value: Option<&'a FieldValue>,
    unwanted: u32,
) -> BoxFuture<'a, ServerResult<Option<Value>>> {
    match (type_ref, value) {
        (TypeRef::NonNull(type_ref), value) => boxed(|| async move {
            let value = resolve(types, ctx, groups, type_ref, value, unwanted).await?;
            not_null(value, ctx)
        }),
        (_, None | Some(FieldValue(FieldValueInner::Value(Value::Null)))) => {
            Box::pin(ready(Ok(None)))
        }
        (TypeRef::Named(type_name), Some(value)) => boxed(|| async move {
            match complete(types, ctx, &types.by_name[type_name.as_ref()], value)? {
                Completed::Leaf(value) => Ok(Some(value)),
                Completed::Object(object, value) => {
                    let ctx = &ctx.with_selection_set(&ctx.item.node.selection_set);
                    apart(|| resolve_container(types, object, ctx, groups, value, false)).await
                }
            }
        }),
        (TypeRef::List(type_ref), Some(FieldValue(FieldValueInner::List(values)))) => {
            boxed(|| resolve_list(types, ctx, groups, type_ref, values, unwanted))
        }
        (
            TypeRef::List(type_ref),
            Some(FieldValue(FieldValueInner::Value(Value::List(values)))),
        ) => boxed(|| async move {
            let values: Vec<_> = values.iter().cloned().map(FieldValue::value).collect();
            apart(|| resolve_list(types, ctx, groups, type_ref, &values, unwanted)).await
        }),
        (TypeRef::List(_), Some(_)) => {
            boxed(|| async move { Err(internal(ctx, "internal: expects an array")) })
        }
    }
}

#[cfg_attr(unoptimized, inline(never))]
fn not_null(value: Option<Value>, ctx: &Context<'_>) -> ServerResult<Option<Value>> {
    match value {
        None | Some(Value::Null) => Err(internal(
            ctx,
            "internal: non-null types require a return value",
        )),
        value => Ok(value),
    }
}

/// The error for a value that does not go with the type of the field.
#[cold]
fn internal(ctx: &Context<'_>, message: impl Into<String>) -> ServerError {
    let err = Error::coded(ErrorCode::InternalServerError, message);
    ctx.set_error_path(err.into_server_error(ctx.item.pos))
}

async fn resolve_list<'a>(
    types: &'a Types,
    ctx: &'a Context<'a>,
    groups: &'a Groups,
    type_ref: &'a TypeRef,
    values: &'a [FieldValue<'a>],
    unwanted: u32,
) -> ServerResult<Option<Value>> {
    // The items are noted on their own.
    note(ctx, list_len(values.len()))?;
    let is_told = ctx.query_env.extensions.tells(unwanted);
    let begin = &mut |at: usize| {
        let Some(value) = values.get(at) else {
            return Ok(Child::Nothing);
        };
        let ctx = ctx.with_index(at);
        if !is_told && let Some(result) = resolve_now(types, &ctx, type_ref, value) {
            return finish_field(result, &ctx, type_ref.is_nullable()).map(Child::Done);
        }
        Ok(Child::Waits(boxed(|| {
            resolve_item(types, ctx, groups, type_ref, value, unwanted)
        })))
    };
    let (requested, limits) = (ctx.query_env.requested(), &ctx.schema_env.limits);
    let items =
        apart(|| side_by_side(requested, limits, Siblings::Items, values.len(), begin)).await?;
    Ok(Some(Value::List(items.into_iter().flatten().collect())))
}

/// An item that has nothing to wait for: a null, a scalar or an enum.
#[cfg_attr(unoptimized, inline(never))]
fn resolve_now(
    types: &Types,
    ctx: &Context<'_>,
    type_ref: &TypeRef,
    value: &FieldValue<'_>,
) -> Option<ServerResult<Option<Value>>> {
    match type_ref {
        TypeRef::NonNull(type_ref) => {
            let result = resolve_now(types, ctx, type_ref, value)?;
            Some(result.and_then(|value| not_null(value, ctx)))
        }
        _ if matches!(value.0, FieldValueInner::Value(Value::Null)) => Some(Ok(None)),
        TypeRef::Named(type_name) => match &types.by_name[type_name.as_ref()] {
            ty @ (Type::Scalar(_) | Type::Enum(_)) => match complete(types, ctx, ty, value) {
                Ok(Completed::Leaf(value)) => Some(Ok(Some(value))),
                Ok(Completed::Object(..)) => None,
                Err(err) => Some(Err(err)),
            },
            _ => None,
        },
        TypeRef::List(_) => None,
    }
}

async fn resolve_item<'a>(
    types: &'a Types,
    ctx: Context<'a>,
    groups: &'a Groups,
    type_ref: &'a TypeRef,
    value: &'a FieldValue<'a>,
    unwanted: u32,
) -> ServerResult<Value> {
    let resolve = resolve(types, &ctx, groups, type_ref, Some(value), unwanted);
    let result = if ctx.query_env.extensions.tells(unwanted) {
        apart(|| tell_item(&ctx, type_ref, resolve, unwanted)).await
    } else {
        resolve.await
    };
    finish_field(result, &ctx, type_ref.is_nullable())
}

/// Resolves an item, and tells the extensions of it.
async fn tell_item(
    ctx: &Context<'_>,
    type_ref: &TypeRef,
    mut resolve: BoxFuture<'_, ServerResult<Option<Value>>>,
    unwanted: u32,
) -> ServerResult<Option<Value>> {
    let parent_type = format!("[{}]", type_ref);
    let return_type = type_ref.to_string();
    let field = &ctx.item.node;
    let resolve_info = ResolveInfo {
        path_node: ctx.path_node.as_ref().unwrap(),
        parent_type: &parent_type,
        return_type: &return_type,
        name: field.name.node.as_str(),
        alias: field.alias.as_ref().map(|alias| alias.node.as_str()),
        is_for_introspection: ctx.is_for_introspection,
        field,
    };
    let extensions = &ctx.query_env.extensions;
    apart(|| extensions.resolve(unwanted, resolve_info, &mut resolve)).await
}

/// What a value is, once it is known to go with the type of the field.
enum Completed<'a> {
    /// It is noted.
    Leaf(Value),
    Object(&'a Object, &'a FieldValue<'a>),
}

fn complete<'a>(
    types: &'a Types,
    ctx: &Context<'_>,
    field_type: &'a Type,
    value: &'a FieldValue<'a>,
) -> ServerResult<Completed<'a>> {
    match (field_type, &value.0) {
        (Type::Scalar(scalar), FieldValueInner::Value(Value::Number(number)))
            if scalar.name == TypeRef::INT
                && !number.is_f64()
                && !ctx.schema_env.registry.input.int_width.fits(number) =>
        {
            Err(internal(ctx, INT_TOO_WIDE))
        }
        (Type::Scalar(scalar), FieldValueInner::Value(value))
            if InputRules::UNLIMITED.apply(|| scalar.validate(value)) =>
        {
            // An ID is always text in a response.
            let id = match value {
                Value::Number(number) if scalar.name == TypeRef::ID => {
                    Some(Value::String(number.to_string()))
                }
                _ => None,
            };
            note(ctx, id.as_ref().unwrap_or(value).json_len())?;
            Ok(Completed::Leaf(id.unwrap_or_else(|| value.clone())))
        }
        (Type::Scalar(scalar), _) => Err(internal(
            ctx,
            format!(
                "internal: invalid value for scalar \"{}\", expected \"FieldValue::Value\"",
                scalar.name
            ),
        )),
        (Type::Object(object), _) => Ok(Completed::Object(object, value)),
        (Type::InputObject(obj), _) => Err(internal(
            ctx,
            format!(
                "internal: cannot use input object \"{}\" as output value",
                obj.name
            ),
        )),
        (Type::Enum(e), value) => {
            let name = match value {
                FieldValueInner::Value(Value::Enum(name)) => Some(name.clone()),
                FieldValueInner::Value(Value::String(name)) => Some(Name::new(name)),
                _ => None,
            };
            match name.filter(|name| e.enum_values.contains_key(name.as_str())) {
                Some(name) => {
                    let value = Value::Enum(name);
                    note(ctx, value.json_len())?;
                    Ok(Completed::Leaf(value))
                }
                None => Err(internal(
                    ctx,
                    format!("internal: invalid item for enum \"{}\"", e.name),
                )),
            }
        }
        (Type::Interface(interface), FieldValueInner::WithType { value, ty }) => {
            let possible = ctx
                .schema_env
                .registry
                .types
                .get(&interface.name)
                .and_then(|meta_type| meta_type.possible_types());
            if !possible.is_some_and(|types| types.contains(ty.as_ref())) {
                return Err(internal(
                    ctx,
                    format!(
                        "internal: object \"{}\" does not implement interface \"{}\"",
                        ty, interface.name,
                    ),
                ));
            }
            Ok(Completed::Object(object_named(types, ctx, ty)?, value))
        }
        (Type::Interface(interface), _) => Err(internal(
            ctx,
            format!(
                "internal: invalid value for interface \"{}\", expected \"FieldValue::WithType\"",
                interface.name
            ),
        )),
        (Type::Union(union), FieldValueInner::WithType { value, ty }) => {
            if !union.possible_types.contains(ty.as_ref()) {
                return Err(internal(
                    ctx,
                    format!(
                        "internal: union \"{}\" does not contain object \"{}\"",
                        union.name, ty,
                    ),
                ));
            }
            Ok(Completed::Object(object_named(types, ctx, ty)?, value))
        }
        (Type::Union(union), _) => Err(internal(
            ctx,
            format!(
                "internal: invalid value for union \"{}\", expected \"FieldValue::WithType\"",
                union.name
            ),
        )),
        (Type::Subscription(subscription), _) => Err(internal(
            ctx,
            format!(
                "internal: cannot use subscription \"{}\" as output value",
                subscription.name
            ),
        )),
        (Type::Upload, _) => Err(internal(ctx, "internal: cannot use upload as output value")),
    }
}

/// The object that a value of an interface or a union says that it is.
fn object_named<'a>(types: &'a Types, ctx: &Context<'_>, ty: &str) -> ServerResult<&'a Object> {
    let Some(object_type) = types.by_name.get(ty) else {
        let message = format!("internal: object \"{}\" does not registered", ty);
        return Err(internal(ctx, message));
    };
    object_type
        .as_object()
        .ok_or_else(|| internal(ctx, format!("internal: type \"{}\" is not object", ty)))
}
