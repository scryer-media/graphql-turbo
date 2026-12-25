use std::{borrow::Cow, pin::Pin, sync::atomic::AtomicU64};

use futures_util::{Future, FutureExt, future::BoxFuture};
use graphql_turbo_parser::{Positioned, types::Field};

use crate::{
    Context, ContextSelectionSet, Error, ErrorCode, IntrospectionMode, Name, SDLExportOptions,
    ServerError, ServerResult, SimpleObject, Value,
    dynamic::{
        FieldFuture, FieldValue, Object, ObjectAccessor, ResolverContext, Schema, Type, TypeRef,
        field::FieldValueInner, input_value::coerce_arguments,
    },
    extensions::ResolveInfo,
    hash::{HashSet, IndexMap},
    int_width::InputRules,
    parser::types::Selection,
    resolver_utils::{INT_TOO_WIDE, WriteScope, create_value_object, resolve_field_with_hooks},
    types::{check_introspection, resolve_schema},
};

/// Federation service
#[derive(SimpleObject)]
#[graphql(internal, name = "_Service")]
struct Service {
    sdl: String,
}

type BoxFieldFuture<'a> = Pin<Box<dyn Future<Output = ServerResult<(Name, Value)>> + 'a + Send>>;

pub(crate) async fn resolve_container(
    schema: &Schema,
    object: &Object,
    ctx: &ContextSelectionSet<'_>,
    parent_value: &FieldValue<'_>,
    serial: bool,
) -> ServerResult<Option<Value>> {
    let mut grouped_fields = IndexMap::default();
    collect_fields(
        &mut grouped_fields,
        &object.name,
        ctx,
        &mut HashSet::default(),
    )?;
    let mut fields = Vec::new();
    collect_field_futures(
        &mut fields,
        schema,
        object,
        ctx,
        parent_value,
        &grouped_fields,
    );

    let res = if !serial {
        futures_util::future::try_join_all(fields).await?
    } else {
        let mut results = Vec::with_capacity(fields.len());
        for field in fields {
            results.push(field.await?);
        }
        results
    };

    Ok(Some(create_value_object(res)))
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

fn collect_schema_field<'a>(
    fields: &mut Vec<BoxFieldFuture<'a>>,
    ctx: &ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
) {
    let ctx = ctx.clone();
    fields.push(
        async move {
            let ctx_field = ctx.with_field(field);
            let value = resolve_schema(&ctx_field).await?;
            Ok((field.node.response_key().node.clone(), value))
        }
        .boxed(),
    );
}

fn collect_type_field<'a>(
    fields: &mut Vec<BoxFieldFuture<'a>>,
    ctx: &ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
) {
    let ctx = ctx.clone();
    fields.push(
        async move {
            let ctx_field = ctx.with_field(field);
            if let Err(error) = check_introspection(&ctx_field) {
                ctx.add_error_for_null(error)?;
                return Ok((field.node.response_key().node.clone(), Value::Null));
            }
            let (_, type_name) = ctx_field.param_value::<String>("name", None)?;
            let mut ctx_obj = ctx.with_selection_set(&ctx_field.item.node.selection_set);
            ctx_obj.is_for_introspection = true;
            let visible_types = ctx.schema_env.registry.find_visible_types(&ctx_field);
            let value = crate::resolver_utils::resolve_output(
                &ctx.schema_env
                    .registry
                    .types
                    .get(type_name.as_str())
                    .filter(|_| visible_types.contains(type_name.as_str()))
                    .map(|ty| {
                        crate::model::__Type::new_simple(
                            &ctx.schema_env.registry,
                            &visible_types,
                            ty,
                        )
                    }),
                &ctx_obj,
                ctx_field.item,
                None,
            )
            .await?;
            Ok((field.node.response_key().node.clone(), value))
        }
        .boxed(),
    );
}

fn collect_service_field<'a>(
    fields: &mut Vec<BoxFieldFuture<'a>>,
    ctx: &ContextSelectionSet<'a>,
    field: &'a Positioned<Field>,
) {
    let ctx = ctx.clone();
    fields.push(
        async move {
            let ctx_field = ctx.with_field(field);
            let mut ctx_obj = ctx.with_selection_set(&ctx_field.item.node.selection_set);
            ctx_obj.is_for_introspection = true;

            let output_type = crate::resolver_utils::resolve_output(
                &Service {
                    sdl: ctx
                        .schema_env
                        .registry
                        .export_sdl(SDLExportOptions::new().federation().compose_directive()),
                },
                &ctx_obj,
                ctx_field.item,
                None,
            )
            .await?;

            Ok((field.node.response_key().node.clone(), output_type))
        }
        .boxed(),
    );
}

fn collect_entities_field<'a>(
    fields: &mut Vec<BoxFieldFuture<'a>>,
    schema: &'a Schema,
    ctx: &ContextSelectionSet<'a>,
    parent_value: &'a FieldValue,
    field: &'a Positioned<Field>,
) {
    let ctx = ctx.clone();
    fields.push(
        async move {
            let ctx_field = ctx.with_field(field);
            let entity_resolver = schema.0.entity_resolver.as_ref().ok_or_else(|| {
                ctx_field.set_error_path(
                    Error::coded(
                        ErrorCode::InternalServerError,
                        "internal: missing entity resolver",
                    )
                    .into_server_error(ctx_field.item.pos),
                )
            })?;
            let entity_type = TypeRef::named_list_nn("_Entity");

            let arguments = ObjectAccessor(Cow::Owned(
                field
                    .node
                    .arguments
                    .iter()
                    .map(|(name, value)| {
                        // Drop omitted variable-backed arguments instead of materializing them as
                        // `null`.
                        ctx_field
                            .resolve_input_value(value)
                            .map(|value| value.map(|value| (name.node.clone(), value)))
                    })
                    .collect::<ServerResult<Vec<_>>>()?
                    .into_iter()
                    .flatten()
                    .collect::<IndexMap<_, _>>(),
            ));

            let field_future = (entity_resolver)(ResolverContext {
                ctx: &ctx_field,
                args: arguments,
                parent_value,
            });

            let field_value = match field_future {
                FieldFuture::Future(fut) => fut
                    .await
                    .map_err(|err| ctx_field.set_error_path(err.into_server_error(field.pos)))?,
                FieldFuture::Value(value) => value,
            };
            let value = resolve(schema, &ctx_field, &entity_type, field_value.as_ref(), 0)
                .await?
                .unwrap_or_default();
            Ok((field.node.response_key().node.clone(), value))
        }
        .boxed(),
    );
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
    fields.push(
        async move {
            let ctx_field = ctx.with_field(field);
            let known = AtomicU64::new(0);
            let unwanted = ctx_field.query_env.extensions.unwanted(
                &known,
                &object.name,
                &field_def.name,
                ctx_field.is_for_introspection,
            );

            let resolve_fut =
                async {
                    field_def.guards.check(&ctx_field).await.map_err(|err| {
                        ctx_field.set_error_path(err.into_server_error(field.pos))
                    })?;
                    let arguments = coerce_arguments(schema, &ctx_field, &field_def.arguments)?;
                    let field_future = (field_def.resolver_fn)(ResolverContext {
                        ctx: &ctx_field,
                        args: arguments,
                        parent_value,
                    });

                    let field_value = match field_future {
                        FieldFuture::Value(field_value) => field_value,
                        FieldFuture::Future(future) => future.await.map_err(|err| {
                            ctx_field.set_error_path(err.into_server_error(field.pos))
                        })?,
                    };

                    let value = resolve(
                        schema,
                        &ctx_field,
                        &field_def.ty,
                        field_value.as_ref(),
                        unwanted,
                    )
                    .await?;

                    Ok(value)
                };
            futures_util::pin_mut!(resolve_fut);

            let type_name = Cow::Borrowed(object.name.as_ref());
            let res_value =
                match resolve_field_with_hooks(&ctx_field, type_name, &known, &mut resolve_fut)
                    .await
                    .map_err(|err| {
                        if err.path().is_empty() {
                            ctx_field.set_error_path(err)
                        } else {
                            err
                        }
                    }) {
                    Ok(value) => {
                        let len = field.node.response_key().node.len() + 4;
                        WriteScope::new(&ctx_field)
                            .add_bytes(len)
                            .map_err(|err| *err)?;
                        value.unwrap_or_default()
                    }
                    Err(err) if field_def.ty.is_nullable() => {
                        ctx_field.add_error_for_null(err)?;
                        Value::Null
                    }
                    Err(err) => return Err(err),
                };
            Ok((field.node.response_key().node.clone(), res_value))
        }
        .boxed(),
    );
}

fn collect_field_futures<'a>(
    fields: &mut Vec<BoxFieldFuture<'a>>,
    schema: &'a Schema,
    object: &'a Object,
    ctx: &ContextSelectionSet<'a>,
    parent_value: &'a FieldValue,
    grouped_fields: &'a IndexMap<Name, Positioned<Field>>,
) {
    for field in grouped_fields.values() {
        if field.node.name.node == "__typename" {
            collect_typename_field(fields, object, field);
            continue;
        }

        if object.name == schema.0.env.registry.query_type {
            // is query root
            if field.node.name.node == "__schema" {
                collect_schema_field(fields, ctx, field);
                continue;
            } else if field.node.name.node == "__type" {
                collect_type_field(fields, ctx, field);
                continue;
            } else if ctx.schema_env.registry.enable_federation
                && field.node.name.node == "_service"
            {
                collect_service_field(fields, ctx, field);
                continue;
            } else if ctx.schema_env.registry.enable_federation
                && field.node.name.node == "_entities"
            {
                collect_entities_field(fields, schema, ctx, parent_value, field);
                continue;
            }
        }

        if ctx.schema_env.registry.introspection_mode == IntrospectionMode::IntrospectionOnly
            || ctx.query_env.introspection_mode == IntrospectionMode::IntrospectionOnly
        {
            fields.push(
                async move { Ok((field.node.response_key().node.clone(), Value::Null)) }.boxed(),
            );
            continue;
        }

        if let Some(field_def) = object.fields.get(field.node.name.node.as_str()) {
            collect_field(fields, schema, object, ctx, parent_value, field_def, field);
        }
    }
}

pub(super) fn collect_fields(
    fields: &mut IndexMap<Name, Positioned<Field>>,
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
                    previous
                        .node
                        .selection_set
                        .node
                        .items
                        .to_mut()
                        .extend(field.node.selection_set.node.items.iter().cloned());
                } else {
                    fields.insert(field.node.response_key().node.clone(), field.clone());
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
    async move {
        match (type_ref, value) {
            (TypeRef::NonNull(type_ref), value) => {
                match resolve(schema, ctx, type_ref, value, unwanted).await? {
                    None | Some(Value::Null) => Err(ctx.set_error_path(
                        Error::coded(
                            ErrorCode::InternalServerError,
                            "internal: non-null types require a return value",
                        )
                        .into_server_error(ctx.item.pos),
                    )),
                    value => Ok(value),
                }
            }

            (_, None | Some(FieldValue(FieldValueInner::Value(Value::Null)))) => Ok(None),

            (TypeRef::Named(type_name), Some(value)) => {
                resolve_value(schema, ctx, &schema.0.types[type_name.as_ref()], value).await
            }
            (TypeRef::List(type_ref), Some(FieldValue(FieldValueInner::List(values)))) => {
                resolve_list(schema, ctx, type_ref, values, unwanted).await
            }
            (
                TypeRef::List(type_ref),
                Some(FieldValue(FieldValueInner::Value(Value::List(values)))),
            ) => {
                let values = values
                    .iter()
                    .cloned()
                    .map(FieldValue::value)
                    .collect::<Vec<_>>();
                resolve_list(schema, ctx, type_ref, &values, unwanted).await
            }
            (TypeRef::List(_), Some(_)) => Err(ctx.set_error_path(
                Error::coded(ErrorCode::InternalServerError, "internal: expects an array")
                    .into_server_error(ctx.item.pos),
            )),
        }
    }
    .boxed()
}

async fn resolve_list<'a>(
    schema: &'a Schema,
    ctx: &'a Context<'a>,
    type_ref: &'a TypeRef,
    values: &[FieldValue<'_>],
    unwanted: u32,
) -> ServerResult<Option<Value>> {
    let mut futures = Vec::with_capacity(values.len());
    for (idx, value) in values.iter().enumerate() {
        let ctx_item = ctx.with_index(idx);

        futures.push(async move {
            let extensions = &ctx_item.query_env.extensions;
            let resolve = resolve(schema, &ctx_item, type_ref, Some(value), unwanted);
            let tell = async |mut resolve: BoxFuture<'_, _>| {
                let parent_type = format!("[{}]", type_ref);
                let return_type = type_ref.to_string();
                let resolve_info = ResolveInfo {
                    path_node: ctx_item.path_node.as_ref().unwrap(),
                    parent_type: &parent_type,
                    return_type: &return_type,
                    name: ctx.item.node.name.node.as_str(),
                    alias: ctx
                        .item
                        .node
                        .alias
                        .as_ref()
                        .map(|alias| alias.node.as_str()),
                    is_for_introspection: ctx_item.is_for_introspection,
                    field: &ctx_item.item.node,
                };

                extensions
                    .resolve(unwanted, resolve_info, &mut resolve)
                    .await
            };
            let result = if extensions.tells(unwanted) {
                tell(resolve).await
            } else {
                resolve.await
            };
            match result {
                Ok(value) => Ok(value.unwrap_or_default()),
                Err(err) if type_ref.is_nullable() => {
                    ctx_item.add_error_for_null(ctx_item.complete_error_path(err))?;
                    Ok(Value::Null)
                }
                Err(err) => Err(err),
            }
        });
    }
    let values = futures_util::future::try_join_all(futures).await?;
    Ok(Some(Value::List(values)))
}

async fn resolve_value(
    schema: &Schema,
    ctx: &Context<'_>,
    field_type: &Type,
    value: &FieldValue<'_>,
) -> ServerResult<Option<Value>> {
    match (field_type, &value.0) {
        (Type::Scalar(scalar), FieldValueInner::Value(Value::Number(number)))
            if scalar.name == TypeRef::INT
                && !number.is_f64()
                && !schema.0.env.registry.int_width.fits(number) =>
        {
            Err(ctx.set_error_path(ServerError::coded(
                ErrorCode::InternalServerError,
                INT_TOO_WIDE,
                Some(ctx.item.pos),
            )))
        }

        (Type::Scalar(scalar), FieldValueInner::Value(value))
            if InputRules::UNLIMITED.apply(|| scalar.validate(value)) =>
        {
            let len = value.json_len();
            WriteScope::new(ctx).add_bytes(len).map_err(|err| *err)?;
            Ok(Some(match value {
                // An ID is always text in a response.
                Value::Number(number) if scalar.name == TypeRef::ID => {
                    Value::String(number.to_string())
                }
                value => value.clone(),
            }))
        }
        (Type::Scalar(scalar), _) => Err(ctx.set_error_path(
            Error::coded(ErrorCode::InternalServerError, format!(
                "internal: invalid value for scalar \"{}\", expected \"FieldValue::Value\"",
                scalar.name
            ))
            .into_server_error(ctx.item.pos),
        )),

        (Type::Object(object), _) => {
            resolve_container(
                schema,
                object,
                &ctx.with_selection_set(&ctx.item.node.selection_set),
                value,
                false,
            )
            .await
        }

        (Type::InputObject(obj), _) => Err(ctx.set_error_path(
            Error::coded(ErrorCode::InternalServerError, format!(
                "internal: cannot use input object \"{}\" as output value",
                obj.name
            ))
            .into_server_error(ctx.item.pos),
        )),

        (Type::Enum(e), FieldValueInner::Value(Value::Enum(name))) => {
            if !e.enum_values.contains_key(name.as_ref()) {
                return Err(ctx.set_error_path(
                    Error::coded(ErrorCode::InternalServerError, format!("internal: invalid item for enum \"{}\"", e.name))
                        .into_server_error(ctx.item.pos),
                ));
            }
            Ok(Some(Value::Enum(name.clone())))
        }
        (Type::Enum(e), FieldValueInner::Value(Value::String(name))) => {
            if !e.enum_values.contains_key(name.as_str()) {
                return Err(ctx.set_error_path(
                    Error::coded(ErrorCode::InternalServerError, format!("internal: invalid item for enum \"{}\"", e.name))
                        .into_server_error(ctx.item.pos),
                ));
            }
            Ok(Some(Value::Enum(Name::new(name))))
        }
        (Type::Enum(e), _) => Err(ctx.set_error_path(
            Error::coded(ErrorCode::InternalServerError, format!("internal: invalid item for enum \"{}\"", e.name))
                .into_server_error(ctx.item.pos),
        )),

        (Type::Interface(interface), FieldValueInner::WithType { value, ty }) => {
            let is_contains_obj = schema
                .0
                .env
                .registry
                .types
                .get(&interface.name)
                .and_then(|meta_type| {
                    meta_type
                        .possible_types()
                        .map(|possible_types| possible_types.contains(ty.as_ref()))
                })
                .unwrap_or_default();
            if !is_contains_obj {
                return Err(ctx.set_error_path(
                    Error::coded(ErrorCode::InternalServerError, format!(
                        "internal: object \"{}\" does not implement interface \"{}\"",
                        ty, interface.name,
                    ))
                    .into_server_error(ctx.item.pos),
                ));
            }

            let object_type = schema
                .0
                .types
                .get(ty.as_ref())
                .ok_or_else(|| {
                    ctx.set_error_path(
                        Error::coded(ErrorCode::InternalServerError, format!("internal: object \"{}\" does not registered", ty))
                            .into_server_error(ctx.item.pos),
                    )
                })?
                .as_object()
                .ok_or_else(|| {
                    ctx.set_error_path(
                        Error::coded(ErrorCode::InternalServerError, format!("internal: type \"{}\" is not object", ty))
                            .into_server_error(ctx.item.pos),
                    )
                })?;

            resolve_container(
                schema,
                object_type,
                &ctx.with_selection_set(&ctx.item.node.selection_set),
                value,
                false,
            )
            .await
        }
        (Type::Interface(interface), _) => Err(ctx.set_error_path(
            Error::coded(ErrorCode::InternalServerError, format!(
                "internal: invalid value for interface \"{}\", expected \"FieldValue::WithType\"",
                interface.name
            ))
            .into_server_error(ctx.item.pos),
        )),

        (Type::Union(union), FieldValueInner::WithType { value, ty }) => {
            if !union.possible_types.contains(ty.as_ref()) {
                return Err(ctx.set_error_path(
                    Error::coded(ErrorCode::InternalServerError, format!(
                        "internal: union \"{}\" does not contain object \"{}\"",
                        union.name, ty,
                    ))
                    .into_server_error(ctx.item.pos),
                ));
            }

            let object_type = schema
                .0
                .types
                .get(ty.as_ref())
                .ok_or_else(|| {
                    ctx.set_error_path(
                        Error::coded(ErrorCode::InternalServerError, format!("internal: object \"{}\" does not registered", ty))
                            .into_server_error(ctx.item.pos),
                    )
                })?
                .as_object()
                .ok_or_else(|| {
                    ctx.set_error_path(
                        Error::coded(ErrorCode::InternalServerError, format!("internal: type \"{}\" is not object", ty))
                            .into_server_error(ctx.item.pos),
                    )
                })?;

            resolve_container(
                schema,
                object_type,
                &ctx.with_selection_set(&ctx.item.node.selection_set),
                value,
                false,
            )
            .await
        }
        (Type::Union(union), _) => Err(ctx.set_error_path(
            Error::coded(ErrorCode::InternalServerError, format!(
                "internal: invalid value for union \"{}\", expected \"FieldValue::WithType\"",
                union.name
            ))
            .into_server_error(ctx.item.pos),
        )),
        (Type::Subscription(subscription), _) => Err(ctx.set_error_path(
            Error::coded(ErrorCode::InternalServerError, format!(
                "internal: cannot use subscription \"{}\" as output value",
                subscription.name
            ))
            .into_server_error(ctx.item.pos),
        )),
        (Type::Upload, _) => Err(ctx.set_error_path(
            Error::coded(ErrorCode::InternalServerError, "internal: cannot use upload as output value")
                .into_server_error(ctx.item.pos),
        )),
    }
}
