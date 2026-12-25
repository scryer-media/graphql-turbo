use crate::{
    Any, Context, ContextBase, ServerError, ServerResult, SimpleObject, Value,
    model::{__Schema, __Type},
    registry::SDLExportOptions,
    resolver_utils::{ContainerType, find_entity_params, resolve_entity, resolve_output},
    schema::IntrospectionMode,
};

/// Federation service
#[derive(SimpleObject)]
#[graphql(internal, name = "_Service")]
struct Service {
    sdl: Option<String>,
}

pub(crate) fn introspection_only<T>(ctx: &ContextBase<'_, T>) -> bool {
    ctx.schema_env.registry.introspection_mode == IntrospectionMode::IntrospectionOnly
        || ctx.query_env.introspection_mode == IntrospectionMode::IntrospectionOnly
}

/// Resolves one of the fields that every query object has. `None` for any other.
pub(crate) async fn resolve_meta_field(
    root: &dyn ContainerType,
    ctx: &Context<'_>,
) -> ServerResult<Option<Value>> {
    if !matches!(
        ctx.item.node.name.node.as_str(),
        "__schema" | "__type" | "_entities" | "_service"
    ) {
        return Ok(None);
    }
    if matches!(
        ctx.schema_env.registry.introspection_mode,
        IntrospectionMode::Enabled | IntrospectionMode::IntrospectionOnly
    ) && matches!(
        ctx.query_env.introspection_mode,
        IntrospectionMode::Enabled | IntrospectionMode::IntrospectionOnly,
    ) {
        if ctx.item.node.name.node == "__schema" {
            let mut ctx_obj = ctx.with_selection_set(&ctx.item.node.selection_set);
            ctx_obj.is_for_introspection = true;
            let visible_types = ctx.schema_env.registry.find_visible_types(ctx);
            return resolve_output(
                &__Schema::new(&ctx.schema_env.registry, &visible_types),
                &ctx_obj,
                ctx.item,
                Some("__Schema!"),
            )
            .await
            .map(Some);
        } else if ctx.item.node.name.node == "__type" {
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
                Some("__Type"),
            )
            .await
            .map(Some);
        }
    }

    if introspection_only(ctx) {
        return Ok(None);
    }

    if ctx.schema_env.registry.enable_federation || ctx.schema_env.registry.has_entities() {
        if ctx.item.node.name.node == "_entities" {
            let (_, representations) = ctx.param_value::<Vec<Any>>("representations", None)?;
            let res =
                futures_util::future::try_join_all(representations.iter().map(|item| async move {
                    let entity = match find_entity_params(ctx, &item.0)? {
                        Some((params, typename)) => {
                            resolve_entity(root, ctx, typename, params).await?
                        }
                        None => None,
                    };
                    entity.ok_or_else(|| ServerError::new("Entity not found.", Some(ctx.item.pos)))
                }))
                .await?;
            return Ok(Some(Value::List(res)));
        } else if ctx.item.node.name.node == "_service" {
            let mut ctx_obj = ctx.with_selection_set(&ctx.item.node.selection_set);
            ctx_obj.is_for_introspection = true;
            return resolve_output(
                &Service {
                    sdl: Some(
                        ctx.schema_env
                            .registry
                            .export_sdl(SDLExportOptions::new().federation().compose_directive()),
                    ),
                },
                &ctx_obj,
                ctx.item,
                Some("_Service!"),
            )
            .await
            .map(Some);
        }
    }

    Ok(None)
}
