use crate::{
    Any, Context, ContextBase, ErrorCode, ServerError, ServerResult, SimpleObject, Value,
    model::{__Schema, __Type},
    registry::SDLExportOptions,
    resolver_utils::{ContainerType, find_entity_params, resolve_entity, resolve_output},
    schema::IntrospectionMode,
};

/// Federation service
#[derive(SimpleObject)]
#[graphql(internal, name = "_Service")]
struct Service {
    sdl: String,
}

pub(crate) fn introspection_only<T>(ctx: &ContextBase<'_, T>) -> bool {
    ctx.schema_env.registry.introspection_mode == IntrospectionMode::IntrospectionOnly
        || ctx.query_env.introspection_mode == IntrospectionMode::IntrospectionOnly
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
    root: &dyn ContainerType,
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

/// Resolves one of the fields that every query object has. `None` for any other.
pub(crate) async fn resolve_meta_field(
    root: &dyn ContainerType,
    ctx: &Context<'_>,
) -> ServerResult<Option<Value>> {
    if ctx.item.node.name.node == "__schema" {
        check_introspection(ctx)?;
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
            Some("__Type"),
        )
        .await
        .map(Some);
    } else if !matches!(ctx.item.node.name.node.as_str(), "_entities" | "_service") {
        return Ok(None);
    }

    if introspection_only(ctx) {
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
                Some("_Service!"),
            )
            .await
            .map(Some);
        }
    }

    Ok(None)
}
