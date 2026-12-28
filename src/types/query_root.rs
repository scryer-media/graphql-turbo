// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#[cfg(feature = "dynamic-schema")]
use crate::dynamic::AllEntities;
use crate::{
    Any, Context, ErrorCode, SchemaEnv, ServerError, ServerResult, SimpleObject, Value,
    budget::side_by_side::{Child, Order, Siblings, SideBySide, resolve_values},
    context::QueryEnv,
    introspection::KnownSchema,
    model::{__Schema, __Type},
    parser::types::plan::QueryField,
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
fn check_introspection(ctx: &Context<'_>) -> ServerResult<()> {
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

/// What resolves the entities of the query object, which is all that schemas differ in
/// for the fields that every one has.
pub(crate) enum Entities<'a> {
    /// The resolvers of an object of Rust, each of them for one entity.
    Each(ObjectRef<'a>),
    /// The one resolver of a dynamic schema, for all of them at once.
    #[cfg(feature = "dynamic-schema")]
    All(AllEntities<'a>),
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
async fn resolve_schema(ctx: &Context<'_>) -> ServerResult<Value> {
    check_introspection(ctx)?;
    let known = ctx.query_env.known_schema();
    // It is that of the operation itself. A field may return the root again, and then
    // there is another one in it. An extension may do something else for each field,
    // every time.
    let is_first = ctx.path_node.is_some_and(|node| node.parent.is_none());
    let known = known.filter(|_| is_first && !ctx.query_env.extensions.has_resolve_hooks());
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
    let (_, type_name) = ctx.param_value::<String>("name", None)?;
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

/// Resolves one of the fields that every query object has.
pub(crate) async fn resolve_query_field<'a>(
    entities: Entities<'a>,
    ctx: &'a Context<'a>,
    field: QueryField,
) -> ServerResult<Value> {
    match field {
        QueryField::Schema => resolve_schema(ctx).await,
        QueryField::Type => resolve_type(ctx).await,
        QueryField::Service => resolve_service(ctx).await,
        QueryField::Entities => {
            let (_, representations) = ctx.param_value::<Vec<Any>>("representations", None)?;
            // Without dynamic schemas there is one way only, and the `match` has one arm.
            #[cfg_attr(
                not(feature = "dynamic-schema"),
                expect(
                    clippy::infallible_destructuring_match,
                    reason = "the other arm is of a feature"
                )
            )]
            let root = match entities {
                Entities::Each(root) => root,
                #[cfg(feature = "dynamic-schema")]
                Entities::All(all) => return Box::pin(all.resolve(ctx, representations)).await,
            };
            let find = &mut |at: usize| {
                let Some(item) = representations.get(at) else {
                    return Ok(Child::Done(Value::Null));
                };
                let entity = find_entity(root, ctx.with_index(at), &item.0);
                Ok(Child::Waits(Box::pin(entity)))
            };
            let (requested, limits) = (ctx.query_env.requested(), &ctx.schema_env.limits);
            let len = representations.len();
            let level = SideBySide::new(requested, Siblings::Items, Order::Together);
            let entities = resolve_values(level, limits, len, find).await?;
            Ok(Value::List(
                entities
                    .into_iter()
                    .map(Option::unwrap_or_default)
                    .collect(),
            ))
        }
    }
}
