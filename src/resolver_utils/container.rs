use std::{
    borrow::Cow,
    future::Future,
    pin::Pin,
    sync::{Arc, atomic::Ordering},
    task::Poll,
};

use async_graphql_value::EntityMark;
#[cfg(feature = "dynamic-schema")]
use indexmap::{IndexMap, map::Entry};

#[cfg(feature = "dynamic-schema")]
use crate::Name;
use crate::{
    Context, ContextBase, ContextSelectionSet, Error, JsonWriter, OutputType, Positioned,
    QueryPathNode, QueryPathSegment, ServerError, ServerResult, Value,
    extensions::{ResolveFut, ResolveInfo},
    parser::types::{
        Field,
        plan::{Plan, PlannedField, Role, Source},
    },
    resolver_utils::WriteScope,
};

/// Represents a GraphQL container object.
///
/// This helper trait allows the type to call `resolve_container` on itself in
/// its `OutputType::resolve` implementation.
pub trait ContainerType: OutputType {
    /// This function returns true of type `EmptyMutation` only.
    #[doc(hidden)]
    fn is_empty() -> bool {
        false
    }

    /// Resolves a field value and outputs it as a json value
    /// `async_graphql::Value`.
    ///
    /// If the field was not found returns None.
    ///
    /// The container and the context share one lifetime, so an implementation
    /// can return a field's future directly. An `async fn` with separate
    /// lifetimes still implements it.
    fn resolve_field<'a>(
        &'a self,
        ctx: &'a Context<'a>,
    ) -> impl Future<Output = ServerResult<Option<Value>>> + Send + 'a;

    /// Resolves a field into a boxed future that owns its context. The erased
    /// containers the derives generate resolve fields through this, so a
    /// container can return a field's future without an `async fn` of its own.
    #[doc(hidden)]
    fn resolve_field_boxed<'a>(&'a self, ctx: Context<'a>) -> BoxFieldResult<'a> {
        Box::pin(async move { self.resolve_field(&ctx).await })
    }

    /// Whether this is an interface or a union, which has no fields of its own:
    /// `collect_all_fields` hands over to the object inside.
    #[doc(hidden)]
    fn is_abstract() -> bool {
        false
    }

    /// The fields `write_field_now` may be asked for, such as those of a
    /// `SimpleObject` without guards.
    #[doc(hidden)]
    fn now_fields() -> &'static [&'static str] {
        &[]
    }

    /// Writes the field at `slot` of `now_fields`, if its value is there and
    /// nothing in it has to wait. When it returns `false`, what was written is
    /// taken back and the field goes through `resolve_field`.
    #[doc(hidden)]
    fn write_field_now(
        &self,
        _slot: u16,
        _scope: WriteScope<'_>,
        _field: &Positioned<Field>,
        _out: &mut JsonWriter,
    ) -> bool {
        false
    }

    /// Collect all the fields of the container that are queried in the
    /// selection set.
    ///
    /// Objects do not have to override this, but interfaces and unions must
    /// call it on their internal type.
    fn collect_all_fields<'a>(
        &'a self,
        ctx: &ContextSelectionSet<'a>,
        fields: &mut Fields<'a>,
    ) -> ServerResult<()>
    where
        Self: Send + Sync,
    {
        fields.add_set(ctx, self)
    }

    /// Find the GraphQL entity with the given name from the parameter.
    ///
    /// Objects should override this in case they are the query root.
    fn find_entity(
        &self,
        _: &Context<'_>,
        _params: &Value,
    ) -> impl Future<Output = ServerResult<Option<Value>>> + Send {
        async { Ok(None) }
    }
}

impl<T: ContainerType + ?Sized> ContainerType for &T {
    fn resolve_field<'a>(
        &'a self,
        ctx: &'a Context<'a>,
    ) -> impl Future<Output = ServerResult<Option<Value>>> + Send + 'a {
        T::resolve_field(*self, ctx)
    }

    fn resolve_field_boxed<'a>(&'a self, ctx: Context<'a>) -> BoxFieldResult<'a> {
        T::resolve_field_boxed(self, ctx)
    }

    fn is_abstract() -> bool {
        T::is_abstract()
    }

    fn now_fields() -> &'static [&'static str] {
        T::now_fields()
    }

    fn write_field_now(
        &self,
        slot: u16,
        scope: WriteScope<'_>,
        field: &Positioned<Field>,
        out: &mut JsonWriter,
    ) -> bool {
        T::write_field_now(self, slot, scope, field, out)
    }

    fn collect_all_fields<'a>(
        &'a self,
        ctx: &ContextSelectionSet<'a>,
        fields: &mut Fields<'a>,
    ) -> ServerResult<()> {
        T::collect_all_fields(self, ctx, fields)
    }

    async fn find_entity(&self, ctx: &Context<'_>, params: &Value) -> ServerResult<Option<Value>> {
        T::find_entity(*self, ctx, params).await
    }
}

impl<T: ContainerType + ?Sized> ContainerType for Arc<T> {
    fn resolve_field<'a>(
        &'a self,
        ctx: &'a Context<'a>,
    ) -> impl Future<Output = ServerResult<Option<Value>>> + Send + 'a {
        T::resolve_field(self, ctx)
    }

    fn resolve_field_boxed<'a>(&'a self, ctx: Context<'a>) -> BoxFieldResult<'a> {
        T::resolve_field_boxed(self, ctx)
    }

    fn is_abstract() -> bool {
        T::is_abstract()
    }

    fn now_fields() -> &'static [&'static str] {
        T::now_fields()
    }

    fn write_field_now(
        &self,
        slot: u16,
        scope: WriteScope<'_>,
        field: &Positioned<Field>,
        out: &mut JsonWriter,
    ) -> bool {
        T::write_field_now(self, slot, scope, field, out)
    }

    fn collect_all_fields<'a>(
        &'a self,
        ctx: &ContextSelectionSet<'a>,
        fields: &mut Fields<'a>,
    ) -> ServerResult<()> {
        T::collect_all_fields(self, ctx, fields)
    }

    async fn find_entity(&self, ctx: &Context<'_>, params: &Value) -> ServerResult<Option<Value>> {
        T::find_entity(self, ctx, params).await
    }
}

impl<T: ContainerType + ?Sized> ContainerType for Box<T> {
    fn resolve_field<'a>(
        &'a self,
        ctx: &'a Context<'a>,
    ) -> impl Future<Output = ServerResult<Option<Value>>> + Send + 'a {
        T::resolve_field(self, ctx)
    }

    fn resolve_field_boxed<'a>(&'a self, ctx: Context<'a>) -> BoxFieldResult<'a> {
        T::resolve_field_boxed(self, ctx)
    }

    fn is_abstract() -> bool {
        T::is_abstract()
    }

    fn now_fields() -> &'static [&'static str] {
        T::now_fields()
    }

    fn write_field_now(
        &self,
        slot: u16,
        scope: WriteScope<'_>,
        field: &Positioned<Field>,
        out: &mut JsonWriter,
    ) -> bool {
        T::write_field_now(self, slot, scope, field, out)
    }

    fn collect_all_fields<'a>(
        &'a self,
        ctx: &ContextSelectionSet<'a>,
        fields: &mut Fields<'a>,
    ) -> ServerResult<()> {
        T::collect_all_fields(self, ctx, fields)
    }

    async fn find_entity(&self, ctx: &Context<'_>, params: &Value) -> ServerResult<Option<Value>> {
        T::find_entity(self, ctx, params).await
    }
}

impl<T: ContainerType, E: Into<Error> + Send + Sync + Clone> ContainerType for Result<T, E> {
    fn resolve_field<'a>(
        &'a self,
        ctx: &'a Context<'a>,
    ) -> impl Future<Output = ServerResult<Option<Value>>> + Send + 'a {
        match self {
            Ok(value) => futures_util::future::Either::Left(T::resolve_field(value, ctx)),
            Err(err) => futures_util::future::Either::Right(std::future::ready(Err(
                ctx.set_error_path(err.clone().into().into_server_error(ctx.item.pos))
            ))),
        }
    }

    async fn find_entity(&self, ctx: &Context<'_>, params: &Value) -> ServerResult<Option<Value>> {
        match self {
            Ok(value) => T::find_entity(value, ctx, params).await,
            Err(err) => Err(ctx.set_error_path(err.clone().into().into_server_error(ctx.item.pos))),
        }
    }
}

#[doc(hidden)]
pub type BoxFieldResult<'a> =
    Pin<Box<dyn Future<Output = ServerResult<Option<Value>>> + Send + 'a>>;

/// Object-safe view of a borrowed [`ContainerType`], so field collection is
/// compiled once instead of once per GraphQL type.
///
/// The derive macros implement it for `&Self` on every type they generate, so
/// resolving one object type and then the next goes through no generic library
/// code. Generic code instantiated once per type would otherwise nest once per
/// type along a chain of object types and hit rustc's recursion limit.
/// Hand-written containers go through [`GenericContainer`] instead.
#[doc(hidden)]
pub trait ErasedContainer<'a>: Send + Sync {
    /// Resolves a field. With `hooks`, the field also runs through the
    /// request's extensions and the field's custom directives.
    fn erased_resolve_field(&self, ctx: Context<'a>, hooks: bool) -> BoxFieldResult<'a>;
    /// See [`ContainerType::is_abstract`].
    fn erased_is_abstract(&self) -> bool;
    /// See [`ContainerType::now_fields`].
    fn erased_now_fields(&self) -> &'static [&'static str];
    /// Writes a field without a future, if the container can. See
    /// [`ContainerType::write_field_now`].
    fn erased_write_field_now(
        &self,
        slot: u16,
        scope: WriteScope<'_>,
        field: &Positioned<Field>,
        out: &mut JsonWriter,
    ) -> bool;
    /// The container's GraphQL type name.
    fn erased_type_name(&self) -> Cow<'static, str>;
    /// The container's concrete type name for `__typename` and fragments.
    fn erased_introspection_type_name(&self) -> Cow<'static, str>;
    /// Collects the container's fields selected by `ctx`.
    fn erased_collect_all_fields(
        &self,
        ctx: &ContextSelectionSet<'a>,
        fields: &mut Fields<'a>,
    ) -> ServerResult<()>;
}

/// The generic [`ErasedContainer`] for containers the derive macros did not
/// generate, such as hand-written `ContainerType` impls.
#[doc(hidden)]
pub struct GenericContainer<'a, T: ?Sized>(pub &'a T);

impl<'a, T: ContainerType + ?Sized> ErasedContainer<'a> for GenericContainer<'a, T> {
    fn erased_is_abstract(&self) -> bool {
        T::is_abstract()
    }

    fn erased_now_fields(&self) -> &'static [&'static str] {
        T::now_fields()
    }

    fn erased_write_field_now(
        &self,
        slot: u16,
        scope: WriteScope<'_>,
        field: &Positioned<Field>,
        out: &mut JsonWriter,
    ) -> bool {
        T::write_field_now(self.0, slot, scope, field, out)
    }

    fn erased_resolve_field(&self, ctx: Context<'a>, hooks: bool) -> BoxFieldResult<'a> {
        let root = self.0;
        if hooks {
            Box::pin(async move {
                let resolve_fut = root.resolve_field(&ctx);
                futures_util::pin_mut!(resolve_fut);
                resolve_field_with_hooks(&ctx, T::type_name(), &mut resolve_fut).await
            })
        } else {
            Box::pin(async move { root.resolve_field(&ctx).await })
        }
    }

    fn erased_type_name(&self) -> Cow<'static, str> {
        T::type_name()
    }

    fn erased_introspection_type_name(&self) -> Cow<'static, str> {
        T::introspection_type_name(self.0)
    }

    fn erased_collect_all_fields(
        &self,
        ctx: &ContextSelectionSet<'a>,
        fields: &mut Fields<'a>,
    ) -> ServerResult<()> {
        T::collect_all_fields(self.0, ctx, fields)
    }
}

/// The future for a field holding `value`, resolved with the field's
/// selection set. Generic only over the field's type, so every field of that
/// type, in any container, shares it.
#[doc(hidden)]
pub fn resolve_field_value<'a, T: OutputType + ?Sized>(
    value: &'a T,
    ctx: Context<'a>,
) -> BoxFieldResult<'a> {
    Box::pin(async move {
        OutputType::resolve(
            value,
            &ctx.with_selection_set(&ctx.item.node.selection_set),
            ctx.item,
        )
        .await
        .map(Some)
        .map_err(|err| ctx.set_error_path(err))
    })
}

/// Resolve an container by executing each of the fields concurrently.
pub fn resolve_container<'a, T: ContainerType + ?Sized>(
    ctx: &ContextSelectionSet<'a>,
    root: &'a T,
) -> impl Future<Output = ServerResult<Value>> + Send {
    join_fields(Fields::collect(ctx, root, true), true)
}

/// Resolve an container by executing each of the fields serially.
pub fn resolve_container_serial<'a, T: ContainerType + ?Sized>(
    ctx: &ContextSelectionSet<'a>,
    root: &'a T,
) -> impl Future<Output = ServerResult<Value>> + Send {
    join_fields(Fields::collect(ctx, root, false), false)
}

/// Resolve an erased container, concurrently or serially. The derive macros
/// call this with their generated [`ErasedContainer`] impl.
#[doc(hidden)]
pub fn resolve_container_dyn<'a>(
    ctx: &'a ContextSelectionSet<'a>,
    root: &dyn ErasedContainer<'a>,
    parallel: bool,
) -> impl Future<Output = ServerResult<Value>> + Send + use<'a> {
    // `root` is only used to collect the fields, so the future does not
    // borrow it, and a derived `resolve` can pass a reference to its local.
    let mut fields = Fields::new(ctx, parallel);
    let fields = fields.add_set_erased(ctx, root).map(|()| fields);
    join_fields(fields, parallel)
}

#[cfg(feature = "dynamic-schema")]
pub(crate) fn create_value_object(values: Vec<(Name, Value)>) -> Value {
    let mut map = IndexMap::with_capacity(values.len());
    for (name, value) in values {
        insert_value(&mut map, name, value);
    }
    Value::Object(map)
}

#[cfg(feature = "dynamic-schema")]
fn insert_value(target: &mut IndexMap<Name, Value>, name: Name, value: Value) {
    match target.entry(name) {
        Entry::Vacant(entry) => {
            entry.insert(value);
        }
        Entry::Occupied(entry) => merge_value(entry.into_mut(), value),
    }
}

/// Merges the value of a field that was selected twice into the first one.
#[cfg(feature = "dynamic-schema")]
#[cold]
fn merge_value(prev_value: &mut Value, value: Value) {
    match (prev_value, value) {
        (Value::Object(target_map), Value::Object(obj)) => {
            for (key, value) in obj {
                insert_value(target_map, key, value);
            }
        }
        (Value::List(target_list), Value::List(list)) => {
            for (prev_value, value) in target_list.iter_mut().zip(list) {
                if let Value::Object(target_map) = prev_value
                    && let Value::Object(obj) = value
                {
                    for (key, value) in obj {
                        insert_value(target_map, key, value);
                    }
                }
            }
        }
        _ => {}
    }
}

/// Above this many fields that wait, `try_join_all` (which only polls the ones
/// that were woken) is used instead of polling every one of them on each wake.
const JOIN_IN_PLACE_MAX: usize = 32;

async fn join_fields(fields: ServerResult<Fields<'_>>, parallel: bool) -> ServerResult<Value> {
    let (mut out, waiting) = fields?.close();
    if parallel && waiting.len() > JOIN_IN_PLACE_MAX {
        let values =
            futures_util::future::try_join_all(waiting.into_iter().map(|field| async move {
                Ok::<_, ServerError>((field.hole, field.value.await?))
            }))
            .await?;
        for (hole, value) in values {
            out.fill(hole, value.unwrap_or_default());
        }
        return Ok(out.finish());
    }
    if !waiting.is_empty() {
        JoinFields {
            out: &mut out,
            waiting: waiting.into_iter().map(Some).collect(),
            parallel,
        }
        .await?;
    }
    Ok(out.finish())
}

/// Waits for every field of a container in place and puts each value where it
/// belongs in the text. Serially, a field is only polled once every field
/// before it has its value.
struct JoinFields<'w, 'a> {
    out: &'w mut JsonWriter,
    waiting: Vec<Option<WaitingField<'a>>>,
    parallel: bool,
}

impl Future for JoinFields<'_, '_> {
    type Output = ServerResult<()>;

    fn poll(self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut done = true;
        for slot in &mut this.waiting {
            if let Some(field) = slot {
                match field.value.as_mut().poll(cx) {
                    Poll::Ready(Ok(value)) => {
                        this.out.fill(field.hole, value.unwrap_or_default());
                        *slot = None;
                    }
                    Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                    Poll::Pending if this.parallel => done = false,
                    Poll::Pending => return Poll::Pending,
                }
            }
        }
        if done {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }
}

/// Wraps a field's boxed future so that it runs through the request's
/// extensions and the field's custom directives. Not generic, so the derives
/// share it for every container type.
#[doc(hidden)]
pub fn resolve_boxed_field_with_hooks<'a>(
    ctx: Context<'a>,
    type_name: Cow<'static, str>,
    mut resolve_fut: BoxFieldResult<'a>,
) -> BoxFieldResult<'a> {
    Box::pin(async move { resolve_field_with_hooks(&ctx, type_name, &mut resolve_fut).await })
}

/// Runs a field's resolver through the request's extensions and the field's
/// custom directives.
#[doc(hidden)]
pub async fn resolve_field_with_hooks(
    ctx_field: &Context<'_>,
    type_name: Cow<'static, str>,
    resolve_fut: ResolveFut<'_>,
) -> ServerResult<Option<Value>> {
    let field = ctx_field.item;
    let field_name = &field.node.response_key().node;
    let extensions = &ctx_field.query_env.extensions;
    let resolve_info = ResolveInfo {
        path_node: ctx_field.path_node.as_ref().unwrap(),
        parent_type: &type_name,
        return_type: match ctx_field
            .schema_env
            .registry
            .types
            .get(type_name.as_ref())
            .and_then(|ty| ty.field_by_name(field.node.name.node.as_str()))
            .map(|field| &field.ty)
        {
            Some(ty) => &ty,
            None => {
                return Err(ServerError::new(
                    format!(
                        r#"Cannot query field "{}" on type "{}"."#,
                        field_name, type_name
                    ),
                    Some(ctx_field.item.pos),
                ));
            }
        },
        name: field.node.name.node.as_str(),
        alias: field.node.alias.as_ref().map(|alias| alias.node.as_str()),
        is_for_introspection: ctx_field.is_for_introspection,
        field: &field.node,
    };

    if field.node.directives.is_empty() {
        return extensions.resolve(resolve_info, resolve_fut).await;
    }

    let mut resolve_fut: BoxFieldResult<'_> = Box::pin(resolve_fut);
    for directive in &field.node.directives {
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
            resolve_fut = Box::pin({
                let ctx_field = ctx_field.clone();
                async move {
                    directive_instance
                        .resolve_field(&ctx_field, &mut resolve_fut)
                        .await
                }
            });
        }
    }

    extensions.resolve(resolve_info, &mut resolve_fut).await
}

/// A field whose value is not there yet: where it goes in the text, and the
/// future that resolves it.
struct WaitingField<'a> {
    hole: usize,
    value: BoxFieldResult<'a>,
}

/// The fields of a container that are being selected.
///
/// Fields that hold their value already are written straight away. The others
/// leave a hole in the text and a future to fill it.
pub struct Fields<'a> {
    out: JsonWriter,
    waiting: Vec<WaitingField<'a>>,
    entity: Option<EntityMark>,
    /// Path of the container. Every field context points at this node rather
    /// than at the `ContextSelectionSet` it was collected from, because an
    /// interface or a union collects through a temporary context that carries a
    /// copy of the same path.
    parent_path: Option<&'a QueryPathNode<'a>>,
    /// Whether a field may be written while the fields are collected. Not for
    /// serial containers, where a field must only resolve once every field
    /// before it has.
    eager: bool,
    /// The plan of the object, which remembers what room the next one needs.
    plan: Option<&'a Plan>,
}

impl<'a> Fields<'a> {
    fn new(ctx: &'a ContextSelectionSet<'a>, eager: bool) -> Self {
        Fields {
            out: JsonWriter::default(),
            waiting: Vec::new(),
            entity: None,
            parent_path: ctx.path_node.as_ref(),
            eager,
            plan: None,
        }
    }

    fn collect<T: ContainerType + ?Sized>(
        ctx: &'a ContextSelectionSet<'a>,
        root: &'a T,
        eager: bool,
    ) -> ServerResult<Self> {
        let mut fields = Fields::new(ctx, eager);
        fields.add_set(ctx, root)?;
        Ok(fields)
    }

    /// Ends the object.
    fn close(self) -> (JsonWriter, Vec<WaitingField<'a>>) {
        let mut out = self.out;
        if out.is_empty() {
            out.raw("{");
        }
        out.raw("}");
        if let Some(entity) = self.entity {
            out.end_entity(entity);
        }
        if let Some(plan) = self.plan {
            // Room for the larger ones: growing copies what is there.
            let (len, before) = (out.len(), plan.size.load(Ordering::Relaxed));
            plan.size.store(
                len.max(before - before.saturating_sub(len) / 8),
                Ordering::Relaxed,
            );
            plan.waiting.store(self.waiting.len(), Ordering::Relaxed);
        }
        (out, self.waiting)
    }

    /// Add another set of fields to this set of fields using the given
    /// container.
    pub fn add_set<T: ContainerType + ?Sized>(
        &mut self,
        ctx: &ContextSelectionSet<'a>,
        root: &'a T,
    ) -> ServerResult<()> {
        self.add_set_erased(ctx, &GenericContainer(root))
    }

    /// Add another set of fields using an erased container. The derive macros
    /// call this from their generated `collect_all_fields`.
    #[doc(hidden)]
    pub fn add_set_erased(
        &mut self,
        ctx: &ContextSelectionSet<'a>,
        root: &dyn ErasedContainer<'a>,
    ) -> ServerResult<()> {
        if root.erased_is_abstract() {
            return root.erased_collect_all_fields(ctx, self);
        }

        let scope = WriteScope::new(ctx);
        let plan = scope.plan(&ctx.item.node, root)?;
        if self.out.is_empty() {
            self.out = JsonWriter::with_capacity(plan.size.load(Ordering::Relaxed));
            self.plan = Some(plan);
            let waiting = plan.waiting.load(Ordering::Relaxed);
            self.waiting.reserve_exact(waiting);
            self.out.reserve_holes(waiting);
            self.entity = plan.entity.map(|kind| self.out.begin_entity(kind));
            self.out.raw("{");
        }

        for planned in &plan.fields {
            let start = begin_field(planned, &mut self.out);
            let value = self.out.len();
            let field = &planned.field;
            match planned.source {
                Source::Typename => self.out.string(&plan.type_name),
                source => {
                    let hooks = ctx.query_env.extensions.has_resolve_hooks()
                        || !field.node.directives.is_empty();
                    let written = match source {
                        Source::Now(slot) if self.eager && !hooks => {
                            let mark = self.out.mark();
                            let written =
                                root.erased_write_field_now(slot, scope, field, &mut self.out);
                            if !written {
                                self.out.rollback(mark);
                            }
                            written
                        }
                        _ => false,
                    };
                    if !written {
                        let ctx_field = ContextBase {
                            path_node: Some(QueryPathNode {
                                parent: self.parent_path,
                                segment: QueryPathSegment::Name(&field.node.response_key().node),
                            }),
                            is_for_introspection: ctx.is_for_introspection,
                            item: field,
                            schema_env: ctx.schema_env,
                            query_env: ctx.query_env,
                            execute_data: ctx.execute_data,
                        };
                        self.waiting.push(WaitingField {
                            hole: self.out.hole(),
                            value: root.erased_resolve_field(ctx_field, hooks),
                        });
                    }
                }
            }
            if let Some(entity) = self.entity {
                note_entity_field(planned, entity, start, value, &mut self.out);
            }
        }
        Ok(())
    }
}

/// Writes a field's key, and the comma before it unless it is the first.
/// Returns where the key starts.
fn begin_field(planned: &PlannedField, out: &mut JsonWriter) -> usize {
    if out.ends_with(b'{') {
        out.raw(&planned.key[1..]);
        out.len() - planned.key.len() + 1
    } else {
        out.raw(&planned.key);
        out.len() - planned.key.len() + 1
    }
}

/// Remembers where the two fields that identify an object are.
fn note_entity_field(
    planned: &PlannedField,
    entity: EntityMark,
    start: usize,
    value: usize,
    out: &mut JsonWriter,
) {
    match planned.role {
        Role::Typename => out.entity_typename(entity, start),
        Role::Id => out.entity_id(entity, start, value),
        Role::Other => {}
    }
}

/// Writes a whole object if none of its fields has to wait. The derive macros
/// call this for the types whose fields may all be there already. When it
/// returns `false`, the caller takes back what was written.
#[doc(hidden)]
pub fn write_container_now<'a>(
    root: &dyn ErasedContainer<'a>,
    scope: WriteScope<'_>,
    field: &Positioned<Field>,
    out: &mut JsonWriter,
) -> bool {
    // An error is reported by the resolver that then runs instead.
    let Ok(plan) = scope.plan(&field.node.selection_set.node, root) else {
        return false;
    };
    if !plan.immediate.load(Ordering::Relaxed) {
        return false;
    }
    let entity = plan.entity.map(|kind| out.begin_entity(kind));
    out.raw("{");
    for planned in &plan.fields {
        let start = begin_field(planned, out);
        let value = out.len();
        match planned.source {
            Source::Typename => out.string(&plan.type_name),
            Source::Now(slot) if root.erased_write_field_now(slot, scope, &planned.field, out) => {}
            _ => {
                plan.immediate.store(false, Ordering::Relaxed);
                return false;
            }
        }
        if let Some(entity) = entity {
            note_entity_field(planned, entity, start, value, out);
        }
    }
    out.raw("}");
    if let Some(entity) = entity {
        out.end_entity(entity);
    }
    true
}
