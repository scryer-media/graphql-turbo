use std::borrow::Cow;

use crate::{
    Any, Context, ContextSelectionSet, ErrorCode, JsonWriter, ObjectType, OutputType, Positioned,
    ServerError, ServerResult, SimpleObject, Value,
    model::{__Schema, __Type},
    parser::types::Field,
    registry::SDLExportOptions,
    resolver_utils::{
        BoxFieldResult, ContainerType, ErasedContainer, ErasedRoot, Fields, WriteScope,
        resolve_boxed_field_with_hooks,
    },
    schema::IntrospectionMode,
};

/// Federation service
#[derive(SimpleObject)]
#[graphql(internal, name = "_Service")]
struct Service {
    sdl: String,
}

/// A query or mutation object, without its type. A schema holds its roots as
/// these.
pub(crate) trait RootObject: Send + Sync {
    fn type_name(&self) -> Cow<'static, str>;

    /// Calls [`ContainerType::collect_all_fields`].
    fn collect<'a>(
        &'a self,
        ctx: &ContextSelectionSet<'a>,
        fields: &mut Fields<'a>,
    ) -> ServerResult<()>;

    fn resolve_field<'a>(&'a self, ctx: Context<'a>) -> BoxFieldResult<'a>;

    fn find_entity<'a>(&'a self, ctx: &'a Context<'a>, params: &'a Value) -> BoxFieldResult<'a>;
}

impl<T: ObjectType> RootObject for T {
    fn type_name(&self) -> Cow<'static, str> {
        T::type_name()
    }

    fn collect<'a>(
        &'a self,
        ctx: &ContextSelectionSet<'a>,
        fields: &mut Fields<'a>,
    ) -> ServerResult<()> {
        self.collect_all_fields(ctx, fields)
    }

    fn resolve_field<'a>(&'a self, ctx: Context<'a>) -> BoxFieldResult<'a> {
        self.resolve_field_boxed(ctx)
    }

    fn find_entity<'a>(&'a self, ctx: &'a Context<'a>, params: &'a Value) -> BoxFieldResult<'a> {
        Box::pin(ContainerType::find_entity(self, ctx, params))
    }
}

/// The mutation object, as a container to resolve.
pub(crate) struct MutationRoot<'a>(pub &'a dyn RootObject);

impl<'a> ErasedRoot<'a> for MutationRoot<'a> {
    fn erased_add_to(
        &'a self,
        ctx: &'a ContextSelectionSet<'a>,
        fields: &mut Fields<'a>,
    ) -> ServerResult<()> {
        self.0.collect(ctx, fields)
    }
}

/// The query object, with the fields that every schema has.
pub(crate) struct QueryRoot<'a>(pub &'a dyn RootObject);

impl<'a> ErasedRoot<'a> for QueryRoot<'a> {
    fn erased_add_to(
        &'a self,
        ctx: &'a ContextSelectionSet<'a>,
        fields: &mut Fields<'a>,
    ) -> ServerResult<()> {
        fields.add_set_erased(ctx, self)
    }
}

impl<'a> ErasedContainer<'a> for QueryRoot<'a> {
    fn erased_resolve_field(&self, ctx: Context<'a>, hooks: bool) -> BoxFieldResult<'a> {
        let root = self.0;
        let future: BoxFieldResult<'a> = {
            let ctx = ctx.clone();
            match ctx.item.node.name.node.as_str() {
                "__schema" | "__type" | "_entities" | "_service" => {
                    Box::pin(async move { resolve_field(root, &ctx).await })
                }
                _ if introspection_only(&ctx) => Box::pin(std::future::ready(Ok(None))),
                _ => root.resolve_field(ctx),
            }
        };
        if hooks {
            resolve_boxed_field_with_hooks(ctx, root.type_name(), future)
        } else {
            future
        }
    }

    fn erased_is_abstract(&self) -> bool {
        false
    }

    // Every field goes through `erased_resolve_field`, which may refuse it.
    fn erased_now_fields(&self) -> &'static [&'static str] {
        &[]
    }

    fn erased_batch_fields(&self) -> &'static [&'static str] {
        &[]
    }

    fn erased_write_field_now(
        &self,
        _slot: u16,
        _scope: WriteScope<'_>,
        _field: &Positioned<Field>,
        _out: &mut JsonWriter,
    ) -> bool {
        false
    }

    fn erased_type_name(&self) -> Cow<'static, str> {
        self.0.type_name()
    }

    fn erased_introspection_type_name(&self) -> Cow<'static, str> {
        self.0.type_name()
    }

    fn erased_collect_all_fields(
        &self,
        ctx: &ContextSelectionSet<'a>,
        fields: &mut Fields<'a>,
    ) -> ServerResult<()> {
        fields.add_set_erased(ctx, self)
    }
}

fn introspection_only(ctx: &Context<'_>) -> bool {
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
async fn find_entity(root: &dyn RootObject, ctx: Context<'_>, representation: &Value) -> Value {
    let error = match root.find_entity(&ctx, representation).await {
        Ok(Some(entity)) => return entity,
        Ok(None) => {
            let message = "No entity resolver takes this representation.";
            ServerError::coded(ErrorCode::BadUserInput, message, Some(ctx.item.pos))
        }
        Err(error) => error,
    };
    ctx.add_error(ctx.complete_error_path(error));
    Value::Null
}

async fn resolve_field(root: &dyn RootObject, ctx: &Context<'_>) -> ServerResult<Option<Value>> {
    if ctx.item.node.name.node == "__schema" {
        check_introspection(ctx)?;
        let mut ctx_obj = ctx.with_selection_set(&ctx.item.node.selection_set);
        ctx_obj.is_for_introspection = true;
        let visible_types = ctx.schema_env.registry.find_visible_types(ctx);
        return OutputType::resolve(
            &__Schema::new(&ctx.schema_env.registry, &visible_types),
            &ctx_obj,
            ctx.item,
        )
        .await
        .map(Some);
    } else if ctx.item.node.name.node == "__type" {
        if let Err(error) = check_introspection(ctx) {
            ctx.add_error(error);
            return Ok(Some(Value::Null));
        }
        let (_, type_name) = ctx.param_value::<String>("name", None)?;
        let mut ctx_obj = ctx.with_selection_set(&ctx.item.node.selection_set);
        ctx_obj.is_for_introspection = true;
        let visible_types = ctx.schema_env.registry.find_visible_types(ctx);
        return OutputType::resolve(
            &ctx.schema_env
                .registry
                .types
                .get(&type_name)
                .filter(|_| visible_types.contains(type_name.as_str()))
                .map(|ty| __Type::new_simple(&ctx.schema_env.registry, &visible_types, ty)),
            &ctx_obj,
            ctx.item,
        )
        .await
        .map(Some);
    }

    if introspection_only(ctx) {
        return Ok(None);
    }

    if ctx.schema_env.registry.enable_federation || ctx.schema_env.registry.has_entities() {
        if ctx.item.node.name.node == "_entities" {
            let (_, representations) = ctx.param_value::<Vec<Any>>("representations", None)?;
            let find = representations.iter().enumerate();
            let find = find.map(|(idx, item)| find_entity(root, ctx.with_index(idx), &item.0));
            let res = futures_util::future::join_all(find).await;
            return Ok(Some(Value::List(res)));
        } else if ctx.item.node.name.node == "_service" {
            let mut ctx_obj = ctx.with_selection_set(&ctx.item.node.selection_set);
            ctx_obj.is_for_introspection = true;
            return OutputType::resolve(
                &Service {
                    sdl: ctx
                        .schema_env
                        .registry
                        .export_sdl(SDLExportOptions::new().federation().compose_directive()),
                },
                &ctx_obj,
                ctx.item,
            )
            .await
            .map(Some);
        }
    }

    root.resolve_field(ctx.clone()).await
}
