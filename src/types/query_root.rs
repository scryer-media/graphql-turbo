// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#[cfg(feature = "dynamic-schema")]
use crate::resolver_utils::finish;
#[cfg(feature = "incremental-delivery")]
use crate::resolver_utils::later::stay_values;
use crate::{
    Any, Context, ErrorCode, SchemaEnv, ServerError, ServerResult, SimpleObject, Value,
    budget::side_by_side::{Child, Order, Siblings, SideBySide, resolve_values},
    context::QueryEnv,
    introspection::KnownSchema,
    model::{__Schema, __Type},
    parser::__private::plan::QueryField,
    registry::SDLExportOptions,
    resolver_utils::{
        Batches, InBatch, ObjectRef, Told, find_entity_params, resolve_entity, resolve_output,
    },
    schema::IntrospectionMode,
};

/// Federation service
#[derive(SimpleObject)]
#[graphql(internal, name = "_Service")]
struct Service {
    sdl: String,
}

/// Whether a request may only ask for the schema, so that nothing of the application
/// runs for it.
pub(crate) fn introspection_only(schema: &SchemaEnv, request: &QueryEnv) -> bool {
    schema.registry.introspection_mode == IntrospectionMode::IntrospectionOnly
        || request.introspection_mode() == IntrospectionMode::IntrospectionOnly
}

/// The error of a field that asks for the schema, if that is not allowed.
fn check_introspection(ctx: &Context<'_>) -> ServerResult<()> {
    if ctx.schema_env.registry.introspection_mode == IntrospectionMode::Disabled
        || ctx.query_env.introspection_mode() == IntrospectionMode::Disabled
    {
        return Err(introspection_disabled(ctx));
    }
    Ok(())
}

#[cold]
#[inline(never)]
fn introspection_disabled(ctx: &Context<'_>) -> ServerError {
    ctx.set_error_path(ServerError::coded(
        ErrorCode::IntrospectionDisabled,
        "Introspection is disabled.",
        Some(ctx.item.pos),
    ))
}

/// Finds the entity of a representation, or gives null and an error for it. The
/// others are not affected.
async fn find_entity(
    root: ObjectRef<'_>,
    ctx: Context<'_>,
    representation: &Value,
) -> ServerResult<Value> {
    let error = match find_entity_params(&ctx, representation) {
        Ok(Some((params, typename))) => match resolve_entity(root, &ctx, typename, params).await {
            Ok(Some(entity)) => return Ok(entity),
            Ok(None) => None,
            Err(error) => Some(error),
        },
        Ok(None) => None,
        Err(error) => Some(error),
    };
    let error = error.unwrap_or_else(|| {
        let message = "No entity resolver takes this representation.";
        ServerError::coded(ErrorCode::BadUserInput, message, Some(ctx.item.pos))
    });
    ctx.add_error_for_null(ctx.complete_error_path(error))?;
    Ok(Value::Null)
}

/// The same for one that a resolver takes with others.
async fn find_in_batch(entity: InBatch<'_, '_>, ctx: Context<'_>) -> ServerResult<Value> {
    let result = entity.resolve(&ctx).await;
    if let Err(error) = result {
        ctx.add_error_for_null(ctx.complete_error_path(error))?;
        return Ok(Value::Null);
    }
    result
}

/// Resolves `__schema`.
async fn resolve_schema(ctx: &Context<'_>) -> ServerResult<Value> {
    check_introspection(ctx)?;
    let known = ctx.query_env.known_schema();
    // It is that of the operation itself. A field may return the root again, and then
    // there is another one in it. An extension may do something else for each field,
    // every time.
    let is_first = ctx.path_node.is_some_and(|node| node.parent.is_none());
    let known = known.filter(|_| is_first && !ctx.query_env.extensions.has_resolve_hooks());
    // Some of it may not be in the value.
    #[cfg(feature = "incremental-delivery")]
    let known = known.filter(|_| ctx.query_env.later().is_none());
    let errors = ctx.query_env.counters().errors();
    if let Some(value) = known.and_then(KnownSchema::value) {
        return Ok(value);
    }
    let mut ctx_obj = ctx.with_selection_set(&ctx.item.node.selection_set);
    ctx_obj.is_for_introspection = true;
    let visible_types = ctx.schema_env.registry.find_visible_types(ctx);
    let schema = __Schema::new(&ctx.schema_env.registry, &visible_types);
    let value = resolve_output(&schema, &ctx_obj, ctx.item, None).await?;
    // An error is not in the value. With `ValidationMode::Fast` there may be some.
    if let Some(known) = known
        && ctx.query_env.counters().errors() == errors
    {
        known.keep(&value);
    }
    Ok(value)
}

/// Resolves `__type`.
async fn resolve_type(ctx: &Context<'_>) -> ServerResult<Value> {
    if let Err(error) = check_introspection(ctx) {
        ctx.add_error_for_null(error)?;
        return Ok(Value::Null);
    }
    ctx.query_env.begin_values();
    let (_, type_name) = ctx.param_value::<String>("name", None)?;
    let _held = ctx.query_env.hold_values();
    let mut ctx_obj = ctx.with_selection_set(&ctx.item.node.selection_set);
    ctx_obj.is_for_introspection = true;
    let registry = &ctx.schema_env.registry;
    let visible_types = registry.find_visible_types(ctx);
    let ty = registry
        .types
        .get(type_name.as_str())
        .filter(|_| visible_types.contains(type_name.as_str()))
        .map(|ty| __Type::new_simple(registry, &visible_types, ty));
    resolve_output(&ty, &ctx_obj, ctx.item, None).await
}

/// Resolves `_service`.
async fn resolve_service(ctx: &Context<'_>) -> ServerResult<Value> {
    let mut ctx_obj = ctx.with_selection_set(&ctx.item.node.selection_set);
    ctx_obj.is_for_introspection = true;
    let options = SDLExportOptions::new().federation().compose_directive();
    let service = Service {
        sdl: ctx.schema_env.registry.export_sdl(options),
    };
    resolve_output(&service, &ctx_obj, ctx.item, None).await
}

/// Resolves one of the fields that every query object has, of which `root` is one.
pub(crate) async fn resolve_query_field<'a>(
    root: ObjectRef<'a>,
    ctx: &'a Context<'a>,
    field: QueryField,
    told: Option<&'a Told<'a>>,
) -> ServerResult<Value> {
    match field {
        QueryField::Schema => resolve_schema(ctx).await,
        QueryField::Type => resolve_type(ctx).await,
        QueryField::Service => resolve_service(ctx).await,
        QueryField::Entities => {
            // Only a dynamic schema has a resolver whose answer has items to tell of.
            #[cfg(not(feature = "dynamic-schema"))]
            let _ = told;
            ctx.query_env.begin_values();
            let (_, representations) = ctx.param_value::<Vec<Any>>("representations", None)?;
            // They are here until all entities are.
            let _held = ctx.query_env.hold_values();
            #[cfg(feature = "dynamic-schema")]
            if let Some(guard) = root.guard_entities(ctx) {
                guard.wait(ctx).await?;
            }
            #[cfg(feature = "dynamic-schema")]
            let representations = match root.find_entities(ctx, representations) {
                Ok(call) => return finish(call.wait(ctx).await?, ctx, told).await,
                Err(representations) => representations,
            };
            #[expect(
                clippy::needless_late_init,
                reason = "the calls of the batches borrow it, so it is dropped after them"
            )]
            let contexts;
            let batches = Batches::find(root, ctx, &representations);
            contexts = batches.contexts(ctx);
            let find = &mut |at: usize| {
                let Some(item) = representations.get(at) else {
                    return Ok(Child::Done(Value::Null));
                };
                if let Some(entity) = batches.entity(at, &contexts) {
                    let entity = find_in_batch(entity, ctx.with_index(at));
                    return Ok(Child::Waits(Box::pin(entity)));
                }
                let entity = find_entity(root, ctx.with_index(at), &item.0);
                Ok(Child::Waits(Box::pin(entity)))
            };
            let requested = ctx.query_env.requested();
            let len = representations.len();
            let level = SideBySide::new(requested, Siblings::Items, Order::Together);
            let entities = resolve_values(level, ctx.query_env, len, find).await?;
            let values = entities.values.into_iter().map(Option::unwrap_or_default);
            let value = Value::List(values.collect());
            #[cfg(feature = "incremental-delivery")]
            if !entities.kept.is_empty() {
                let left = stay_values(ctx.query_env, value, entities.kept);
                return Ok(Box::pin(left).await);
            }
            Ok(value)
        }
    }
}
