// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{borrow::Cow, pin::Pin, sync::atomic::AtomicU64};

use futures_util::{
    Future, FutureExt,
    future::{BoxFuture, ready, try_join_all},
};
use graphql_turbo_parser::{Positioned, types::Field};

use crate::{
    Context, ContextSelectionSet, Error, ErrorCode, Name, ServerError, ServerResult, Value,
    apart::{apart, boxed},
    dynamic::{
        FieldFuture, FieldValue, Object, ObjectAccessor, ResolverContext, Schema, Type, TypeRef,
        field::FieldValueInner,
        input_value::{coerce_arguments, given_arguments},
    },
    extensions::ResolveInfo,
    hash::{HashSet, IndexMap},
    int_width::InputRules,
    merged_fields::{difference, differing},
    parser::types::{
        Selection,
        plan::{Difference, QueryField},
    },
    resolver_utils::{INT_TOO_WIDE, WriteScope, create_value_object, resolve_field_with_hooks},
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
}

type BoxFieldFuture<'a> = Pin<Box<dyn Future<Output = ServerResult<(Name, Value)>> + 'a + Send>>;

pub(crate) async fn resolve_container(
    schema: &Schema,
    object: &Object,
    ctx: &ContextSelectionSet<'_>,
    parent_value: &FieldValue<'_>,
    serial: bool,
) -> ServerResult<Option<Value>> {
    let grouped_fields = group_fields(object, ctx)?;
    let fields = field_futures(schema, object, ctx, parent_value, &grouped_fields);
    let res = if !serial {
        apart(|| try_join_all(fields)).await?
    } else {
        let mut results = Vec::with_capacity(fields.len());
        for field in fields {
            results.push(field.await?);
        }
        results
    };
    Ok(Some(create_value_object(res)))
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

fn collect_typename_field<'a>(
    fields: &mut Vec<BoxFieldFuture<'a>>,
    object: &'a Object,
    field: &'a Positioned<Field>,
) {
    fields.push(
        async move {
            Ok((
                field.node.response_key().node.clone(),
                Value::from(object.name.as_ref()),
            ))
        }
        .boxed(),
    )
}

/// A field that every query object has. Directives and extensions are around it as they
/// are around the others.
fn collect_query_field<'a>(
    fields: &mut Vec<BoxFieldFuture<'a>>,
    schema: &'a Schema,
    object: &'a Object,
    ctx: &ContextSelectionSet<'a>,
    parent_value: &'a FieldValue,
    query_field: QueryField,
    field: &'a Positioned<Field>,
) {
    let ctx = ctx.clone();
    fields.push(boxed(|| async move {
        let ctx = &ctx.with_field(field);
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
                    run_query_field(schema, object, ctx, parent_value, query_field, known)
                });
                futures_util::pin_mut!(resolve_fut);
                let type_name = Cow::Borrowed(object.name.as_ref());
                apart(|| resolve_field_with_hooks(ctx, type_name, known, &mut resolve_fut)).await
            }
            Err(err) => Err(err),
        };
        finish_field(result, ctx, is_nullable(query_field))
    }));
}

fn is_nullable(field: QueryField) -> bool {
    match field {
        QueryField::Type => true,
        QueryField::Schema | QueryField::Entities | QueryField::Service => false,
    }
}

async fn run_query_field<'a>(
    schema: &'a Schema,
    object: &'a Object,
    ctx: &'a Context<'a>,
    parent_value: &'a FieldValue<'a>,
    query_field: QueryField,
    known: &'a AtomicU64,
) -> ServerResult<Option<Value>> {
    match query_field {
        QueryField::Schema => resolve_schema(ctx).await.map(Some),
        QueryField::Type => resolve_type(ctx).await.map(Some),
        QueryField::Service => resolve_service(ctx).await.map(Some),
        QueryField::Entities => {
            let value = apart(|| call_entity_resolver(schema, ctx, parent_value)).await?;
            let unwanted = ctx.query_env.extensions.unwanted(
                known,
                &object.name,
                &ctx.item.node.name.node,
                ctx.is_for_introspection,
            );
            let ty = TypeRef::named_list_nn("_Entity");
            resolve(schema, ctx, &ty, value.as_ref(), unwanted).await
        }
    }
}

async fn call_entity_resolver<'a>(
    schema: &'a Schema,
    ctx: &'a Context<'a>,
    parent_value: &'a FieldValue<'a>,
) -> ServerResult<Option<FieldValue<'a>>> {
    let located = |err: Error| ctx.set_error_path(err.into_server_error(ctx.item.pos));
    let resolver = schema.0.entity_resolver.as_ref().ok_or_else(|| {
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

fn collect_field<'a>(
    fields: &mut Vec<BoxFieldFuture<'a>>,
    schema: &'a Schema,
    object: &'a Object,
    ctx: &ContextSelectionSet<'a>,
    parent_value: &'a FieldValue,
    field_def: &'a crate::dynamic::Field,
    field: &'a Positioned<Field>,
) {
    let ctx = ctx.clone();
    fields.push(boxed(|| async move {
        let ctx = &ctx.with_field(field);
        let known = &AtomicU64::new(0);
        let resolve_fut = apart(|| run_field(schema, object, ctx, parent_value, field_def, known));
        futures_util::pin_mut!(resolve_fut);
        let type_name = Cow::Borrowed(object.name.as_ref());
        let result =
            apart(|| resolve_field_with_hooks(ctx, type_name, known, &mut resolve_fut)).await;
        finish_field(result, ctx, field_def.ty.is_nullable())
    }));
}

/// Calls the resolver of a field, and resolves what it returns.
async fn run_field<'a>(
    schema: &'a Schema,
    object: &'a Object,
    ctx: &'a Context<'a>,
    parent_value: &'a FieldValue<'a>,
    field_def: &'a crate::dynamic::Field,
    known: &'a AtomicU64,
) -> ServerResult<Option<Value>> {
    let value = apart(|| call_field(schema, ctx, parent_value, field_def)).await?;
    let unwanted = ctx.query_env.extensions.unwanted(
        known,
        &object.name,
        &field_def.name,
        ctx.is_for_introspection,
    );
    resolve(schema, ctx, &field_def.ty, value.as_ref(), unwanted).await
}

async fn call_field<'a>(
    schema: &'a Schema,
    ctx: &'a Context<'a>,
    parent_value: &'a FieldValue<'a>,
    field_def: &'a crate::dynamic::Field,
) -> ServerResult<Option<FieldValue<'a>>> {
    let located = |err: Error| ctx.set_error_path(err.into_server_error(ctx.item.pos));
    apart(|| field_def.guards.check(ctx))
        .await
        .map_err(located)?;
    let args = coerce_arguments(schema, ctx, &field_def.arguments)?;
    match (field_def.resolver_fn)(ResolverContext {
        ctx,
        args,
        parent_value,
    }) {
        FieldFuture::Value(value) => Ok(value),
        FieldFuture::Future(future) => future.await.map_err(located),
    }
}

/// What a field is in the response.
#[cfg_attr(unoptimized, inline(never))]
fn finish_field(
    result: ServerResult<Option<Value>>,
    ctx: &Context<'_>,
    nullable: bool,
) -> ServerResult<(Name, Value)> {
    let name = &ctx.item.node.response_key().node;
    let value = match result {
        Ok(value) => {
            WriteScope::new(ctx)
                .add_bytes(name.len() + 4)
                .map_err(|err| *err)?;
            value.unwrap_or_default()
        }
        Err(err) => {
            let err = if err.path().is_empty() {
                ctx.set_error_path(err)
            } else {
                err
            };
            if !nullable {
                return Err(err);
            }
            ctx.add_error_for_null(err)?;
            Value::Null
        }
    };
    Ok((name.clone(), value))
}

fn field_futures<'a>(
    schema: &'a Schema,
    object: &'a Object,
    ctx: &ContextSelectionSet<'a>,
    parent_value: &'a FieldValue,
    grouped_fields: &'a IndexMap<Name, Merged>,
) -> Vec<BoxFieldFuture<'a>> {
    let mut fields = Vec::with_capacity(grouped_fields.len());
    let into = &mut fields;
    let registry = &ctx.schema_env.registry;
    let is_query = object.name == registry.query_type;
    let closed = introspection_only(ctx.schema_env, ctx.query_env);
    for Merged { field, conflict } in grouped_fields.values() {
        if field.node.name.node == "__typename" && conflict.is_none() {
            collect_typename_field(into, object, field);
            continue;
        }

        let query_field = if is_query {
            registry.query_field(&field.node.name.node)
        } else {
            None
        };

        // Before anything that could give the field a value.
        if closed && !query_field.is_some_and(QueryField::is_introspection) {
            into.push(
                async move { Ok((field.node.response_key().node.clone(), Value::Null)) }.boxed(),
            );
            continue;
        }

        if let Some(difference) = *conflict {
            let nullable = match query_field {
                Some(query_field) => is_nullable(query_field),
                None => object
                    .fields
                    .get(field.node.name.node.as_str())
                    .is_some_and(|field| field.ty.is_nullable()),
            };
            let ctx = ctx.clone();
            into.push(
                async move {
                    let err = differing(field, difference);
                    finish_field(Err(err), &ctx.with_field(field), nullable)
                }
                .boxed(),
            );
            continue;
        }

        if let Some(query_field) = query_field {
            collect_query_field(into, schema, object, ctx, parent_value, query_field, field);
            continue;
        }

        if let Some(field_def) = object.fields.get(field.node.name.node.as_str()) {
            collect_field(into, schema, object, ctx, parent_value, field_def, field);
        }
    }
    fields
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
    schema: &'a Schema,
    ctx: &'a Context<'a>,
    type_ref: &'a TypeRef,
    value: Option<&'a FieldValue>,
    unwanted: u32,
) -> BoxFuture<'a, ServerResult<Option<Value>>> {
    match (type_ref, value) {
        (TypeRef::NonNull(type_ref), value) => boxed(|| async move {
            let value = resolve(schema, ctx, type_ref, value, unwanted).await?;
            not_null(value, ctx)
        }),
        (_, None | Some(FieldValue(FieldValueInner::Value(Value::Null)))) => {
            Box::pin(ready(Ok(None)))
        }
        (TypeRef::Named(type_name), Some(value)) => boxed(|| async move {
            match complete(schema, ctx, &schema.0.types[type_name.as_ref()], value)? {
                Completed::Leaf(value) => Ok(Some(value)),
                Completed::Object(object, value) => {
                    let ctx = &ctx.with_selection_set(&ctx.item.node.selection_set);
                    apart(|| resolve_container(schema, object, ctx, value, false)).await
                }
            }
        }),
        (TypeRef::List(type_ref), Some(FieldValue(FieldValueInner::List(values)))) => {
            boxed(|| resolve_list(schema, ctx, type_ref, values, unwanted))
        }
        (
            TypeRef::List(type_ref),
            Some(FieldValue(FieldValueInner::Value(Value::List(values)))),
        ) => boxed(|| async move {
            let values: Vec<_> = values.iter().cloned().map(FieldValue::value).collect();
            apart(|| resolve_list(schema, ctx, type_ref, &values, unwanted)).await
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
    schema: &'a Schema,
    ctx: &'a Context<'a>,
    type_ref: &'a TypeRef,
    values: &'a [FieldValue<'a>],
    unwanted: u32,
) -> ServerResult<Option<Value>> {
    let item = |(idx, value)| {
        let ctx_item = ctx.with_index(idx);
        apart(|| resolve_item(schema, ctx_item, type_ref, value, unwanted))
    };
    let values = apart(|| try_join_all(values.iter().enumerate().map(item))).await?;
    Ok(Some(Value::List(values)))
}

async fn resolve_item<'a>(
    schema: &'a Schema,
    ctx: Context<'a>,
    type_ref: &'a TypeRef,
    value: &'a FieldValue<'a>,
    unwanted: u32,
) -> ServerResult<Value> {
    let resolve = resolve(schema, &ctx, type_ref, Some(value), unwanted);
    let result = if ctx.query_env.extensions.tells(unwanted) {
        apart(|| tell_item(&ctx, type_ref, resolve, unwanted)).await
    } else {
        resolve.await
    };
    match result {
        Ok(value) => Ok(value.unwrap_or_default()),
        Err(err) if type_ref.is_nullable() => {
            ctx.add_error_for_null(ctx.complete_error_path(err))?;
            Ok(Value::Null)
        }
        Err(err) => Err(err),
    }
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
    Leaf(Value),
    Object(&'a Object, &'a FieldValue<'a>),
}

fn complete<'a>(
    schema: &'a Schema,
    ctx: &Context<'_>,
    field_type: &'a Type,
    value: &'a FieldValue<'a>,
) -> ServerResult<Completed<'a>> {
    match (field_type, &value.0) {
        (Type::Scalar(scalar), FieldValueInner::Value(Value::Number(number)))
            if scalar.name == TypeRef::INT
                && !number.is_f64()
                && !schema.0.env.registry.int_width.fits(number) =>
        {
            Err(internal(ctx, INT_TOO_WIDE))
        }
        (Type::Scalar(scalar), FieldValueInner::Value(value))
            if InputRules::UNLIMITED.apply(|| scalar.validate(value)) =>
        {
            let len = value.json_len();
            WriteScope::new(ctx).add_bytes(len).map_err(|err| *err)?;
            Ok(Completed::Leaf(match value {
                // An ID is always text in a response.
                Value::Number(number) if scalar.name == TypeRef::ID => {
                    Value::String(number.to_string())
                }
                value => value.clone(),
            }))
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
                Some(name) => Ok(Completed::Leaf(Value::Enum(name))),
                None => Err(internal(
                    ctx,
                    format!("internal: invalid item for enum \"{}\"", e.name),
                )),
            }
        }
        (Type::Interface(interface), FieldValueInner::WithType { value, ty }) => {
            let types = &schema.0.env.registry.types;
            let possible = types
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
            Ok(Completed::Object(object_named(schema, ctx, ty)?, value))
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
            Ok(Completed::Object(object_named(schema, ctx, ty)?, value))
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
fn object_named<'a>(schema: &'a Schema, ctx: &Context<'_>, ty: &str) -> ServerResult<&'a Object> {
    let Some(object_type) = schema.0.types.get(ty) else {
        let message = format!("internal: object \"{}\" does not registered", ty);
        return Err(internal(ctx, message));
    };
    object_type
        .as_object()
        .ok_or_else(|| internal(ctx, format!("internal: type \"{}\" is not object", ty)))
}
