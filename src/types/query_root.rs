// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::{
    Any, Context, ErrorCode, SchemaEnv, ServerError, ServerResult, SimpleObject, Value,
    context::QueryEnv,
    introspection::KnownSchema,
    model::{__Schema, __Type},
    registry::SDLExportOptions,
    resolver_utils::{ObjectRef, find_entity_params, resolve_entity, resolve_output},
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
        || request.introspection_mode == IntrospectionMode::IntrospectionOnly
}

/// The error of a field that asks for the schema, if that is not allowed.
pub(crate) fn check_introspection(ctx: &Context<'_>) -> ServerResult<()> {
    if ctx.schema_env.registry.introspection_mode == IntrospectionMode::Disabled
        || ctx.query_env.introspection_mode == IntrospectionMode::Disabled
    {
        let error = ServerError::coded(
            ErrorCode::IntrospectionDisabled,
            "Introspection is disabled.",
            Some(ctx.item.pos),
        );
        return Err(ctx.set_error_path(error));
    }
    Ok(())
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

/// Resolves `__schema`.
pub(crate) async fn resolve_schema(ctx: &Context<'_>) -> ServerResult<Value> {
    check_introspection(ctx)?;
    let known = ctx.query_env.known_schema();
    // It is that of the operation itself. A field may return the root again, and then
    // there is another one in it. An extension may do something else for each field,
    // every time.
    let is_first = ctx.path_node.is_some_and(|node| node.parent.is_none());
    let known = known.filter(|_| is_first && !ctx.query_env.extensions.has_resolve_hooks());
    let errors = ctx.query_env.spent().errors();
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
        && ctx.query_env.spent().errors() == errors
    {
        known.keep(&value);
    }
    Ok(value)
}

/// Resolves one of the fields that every query object has. `None` for any other.
pub(crate) async fn resolve_meta_field(
    root: ObjectRef<'_>,
    ctx: &Context<'_>,
) -> ServerResult<Option<Value>> {
    if ctx.item.node.name.node == "__schema" {
        return resolve_schema(ctx).await.map(Some);
    } else if ctx.item.node.name.node == "__type" {
        if let Err(error) = check_introspection(ctx) {
            ctx.add_error_for_null(error)?;
            return Ok(Some(Value::Null));
        }
        let (_, type_name) = ctx.param_value::<String>("name", None)?;
        let mut ctx_obj = ctx.with_selection_set(&ctx.item.node.selection_set);
        ctx_obj.is_for_introspection = true;
        let visible_types = ctx.schema_env.registry.find_visible_types(ctx);
        return resolve_output(
            &ctx.schema_env
                .registry
                .types
                .get(type_name.as_str())
                .filter(|_| visible_types.contains(type_name.as_str()))
                .map(|ty| __Type::new_simple(&ctx.schema_env.registry, &visible_types, ty)),
            &ctx_obj,
            ctx.item,
            None,
        )
        .await
        .map(Some);
    } else if !matches!(ctx.item.node.name.node.as_str(), "_entities" | "_service") {
        return Ok(None);
    }

    if ctx.schema_env.registry.enable_federation || ctx.schema_env.registry.has_entities() {
        if ctx.item.node.name.node == "_entities" {
            let (_, representations) = ctx.param_value::<Vec<Any>>("representations", None)?;
            let find = representations.iter().enumerate();
            let find = find.map(|(idx, item)| find_entity(root, ctx.with_index(idx), &item.0));
            let res = futures_util::future::try_join_all(find).await?;
            return Ok(Some(Value::List(res)));
        } else if ctx.item.node.name.node == "_service" {
            let mut ctx_obj = ctx.with_selection_set(&ctx.item.node.selection_set);
            ctx_obj.is_for_introspection = true;
            return resolve_output(
                &Service {
                    sdl: ctx
                        .schema_env
                        .registry
                        .export_sdl(SDLExportOptions::new().federation().compose_directive()),
                },
                &ctx_obj,
                ctx.item,
                None,
            )
            .await
            .map(Some);
        }
    }

    Ok(None)
}
