use std::{
    borrow::Cow,
    future::Future,
    pin::Pin,
    sync::{Arc, atomic::Ordering},
    task::Poll,
};

use graphql_turbo_value::EntityMark;
#[cfg(feature = "dynamic-schema")]
use indexmap::map::Entry;

use crate::{
    Context, ContextBase, ContextSelectionSet, Error, ErrorCode, JsonWriter, OutputType,
    Positioned, QueryPathNode, QueryPathSegment, ServerError, ServerResult, Value,
    extensions::{ResolveFut, ResolveInfo},
    parser::types::{
        Field,
        plan::{Plan, PlannedField, Role, Source},
    },
    resolver_utils::{BoxColumn, WriteScope, turns::Turns},
};
#[cfg(feature = "dynamic-schema")]
use crate::{Name, hash::IndexMap};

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
    /// `graphql_turbo::Value`.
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

    /// The fields with a `#[graphql(batch)]` resolver.
    #[doc(hidden)]
    fn batch_fields() -> &'static [&'static str] {
        &[]
    }

    /// Resolves the field at `slot` of `batch_fields` for many objects at once.
    /// `paths` are those of the field in each object, and `ctx` has the first.
    #[doc(hidden)]
    fn resolve_batch<'a>(
        _objects: &'a [&'a Self],
        _slot: u16,
        ctx: Context<'a>,
        _paths: &'a [QueryPathNode<'a>],
    ) -> BoxColumn<'a> {
        Box::pin(std::future::ready(Err(ServerError::coded(
            ErrorCode::InternalServerError,
            "There is no such batch resolver.",
            Some(ctx.item.pos),
        ))))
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

    fn batch_fields() -> &'static [&'static str] {
        T::batch_fields()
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

    fn batch_fields() -> &'static [&'static str] {
        T::batch_fields()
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

    fn batch_fields() -> &'static [&'static str] {
        T::batch_fields()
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
    /// See [`ContainerType::batch_fields`].
    fn erased_batch_fields(&self) -> &'static [&'static str];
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

    fn erased_batch_fields(&self) -> &'static [&'static str] {
        T::batch_fields()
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
    ctx: &'a ContextSelectionSet<'a>,
    root: &'a T,
) -> impl Future<Output = ServerResult<Value>> + Send {
    resolve_generic(ctx, root, true)
}

/// Resolve an container by executing each of the fields serially.
pub fn resolve_container_serial<'a, T: ContainerType + ?Sized>(
    ctx: &'a ContextSelectionSet<'a>,
    root: &'a T,
) -> impl Future<Output = ServerResult<Value>> + Send {
    resolve_generic(ctx, root, false)
}

fn resolve_generic<'a, T: ContainerType + ?Sized>(
    ctx: &'a ContextSelectionSet<'a>,
    root: &'a T,
    parallel: bool,
) -> impl Future<Output = ServerResult<Value>> + Send {
    let mut fields = Fields::new(ctx, parallel);
    std::future::poll_fn(move |cx| fields.poll(cx, &mut |fields| fields.add_set(ctx, root)))
}

/// A container that can say what its fields are, again and again. The derive
/// macros implement it for every type they generate: unlike
/// [`ErasedContainer`], a reference to the type itself is one of these.
#[doc(hidden)]
pub trait ErasedRoot<'a>: Send + Sync {
    /// Calls [`Fields::add_set_erased`] for the container.
    fn erased_add_to(
        &'a self,
        ctx: &'a ContextSelectionSet<'a>,
        fields: &mut Fields<'a>,
    ) -> ServerResult<()>;
}

/// Resolve an erased container, concurrently or serially. The derive macros
/// call this with their generated [`ErasedRoot`] impl.
#[doc(hidden)]
pub fn resolve_container_dyn<'a>(
    ctx: &'a ContextSelectionSet<'a>,
    root: &'a dyn ErasedRoot<'a>,
    parallel: bool,
) -> ResolveContainer<'a> {
    ResolveContainer {
        ctx,
        root,
        fields: Fields::new(ctx, parallel),
    }
}

/// What [`resolve_container_dyn`] returns.
#[doc(hidden)]
pub struct ResolveContainer<'a> {
    ctx: &'a ContextSelectionSet<'a>,
    root: &'a dyn ErasedRoot<'a>,
    fields: Fields<'a>,
}

impl Future for ResolveContainer<'_> {
    type Output = ServerResult<Value>;

    fn poll(self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<Self::Output> {
        let Self { ctx, root, fields } = self.get_mut();
        fields.poll(cx, &mut |fields| root.erased_add_to(ctx, fields))
    }
}

#[cfg(feature = "dynamic-schema")]
pub(crate) fn create_value_object(values: Vec<(Name, Value)>) -> Value {
    let mut map = IndexMap::with_capacity_and_hasher(values.len(), Default::default());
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
                merge_value(prev_value, value);
            }
        }
        _ => {}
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
                return Err(ServerError::coded(
                    ErrorCode::ValidationFailed,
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

/// A field that turned out to have to wait after the text around it was
/// written: where it goes in the text, and the future that resolves it.
struct LateField<'a> {
    hole: usize,
    value: BoxFieldResult<'a>,
}

/// A field that needs more than writing what the object holds.
enum Slot<'a> {
    /// Its resolver has not been polled yet.
    New(BoxFieldResult<'a>),
    /// Its resolver waits for something.
    Waiting(BoxFieldResult<'a>),
    /// Its value is there.
    Done(Value),
    /// The object holds it, and it is written with the rest unless something in
    /// it has to wait.
    Held,
}

/// How far a container is. Every step but the waiting goes over its fields.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Make the futures of the fields with a resolver.
    Start,
    /// Wait for them.
    Wait,
    /// Something has to wait. So start on the objects this one holds as well,
    /// which may have to wait too, rather than when the text is written.
    StartHeld,
    /// Every value is there: write the text.
    Write,
    /// The text is there but for a few fields.
    WaitLate,
}

/// The fields of a container that are being selected.
///
/// Resolvers run first, and the text is only written once all of their values
/// are there. Until then an object that waits is no more than their futures,
/// and what it writes is still at hand when it is copied to where it belongs.
pub struct Fields<'a> {
    step: Step,
    /// Whether the fields may run side by side. Otherwise a field must only
    /// resolve once every field before it has.
    parallel: bool,
    slots: Vec<Slot<'a>>,
    /// How many slots are `New` or `Waiting`.
    unresolved: usize,
    /// How many slots are `Held`.
    held: usize,
    /// The next slot, in the steps that go over the fields.
    next: usize,
    turns: Turns,
    /// Path of the container. Every field context points at this node rather
    /// than at the `ContextSelectionSet` it was collected from, because an
    /// interface or a union collects through a temporary context that carries a
    /// copy of the same path.
    parent_path: Option<&'a QueryPathNode<'a>>,
    /// The text, from the step that writes it.
    out: Option<JsonWriter>,
    late: Vec<LateField<'a>>,
}

impl<'a> Fields<'a> {
    fn new(ctx: &'a ContextSelectionSet<'a>, parallel: bool) -> Self {
        Fields {
            step: Step::Start,
            parallel,
            slots: Vec::new(),
            unresolved: 0,
            held: 0,
            next: 0,
            turns: Turns::default(),
            parent_path: ctx.path_node.as_ref(),
            out: None,
            late: Vec::new(),
        }
    }

    /// Takes the container as far as it gets. `collect` adds its fields, the
    /// same ones each time.
    fn poll(
        &mut self,
        cx: &mut std::task::Context<'_>,
        collect: &mut dyn FnMut(&mut Self) -> ServerResult<()>,
    ) -> Poll<ServerResult<Value>> {
        if self.step == Step::Start {
            collect(self)?;
            self.step = Step::Wait;
            self.poll_new(cx)?;
        } else if self.step == Step::Wait {
            self.poll_woken(cx)?;
        }
        if self.step == Step::Wait {
            if self.unresolved > 0 && self.held > 0 {
                self.go_over(Step::StartHeld, collect)?;
                self.step = Step::Wait;
                self.poll_new(cx)?;
            }
            if self.unresolved > 0 {
                return Poll::Pending;
            }
            self.go_over(Step::Write, collect)?;
            self.out.get_or_insert_with(start_object).close();
            self.step = Step::WaitLate;
        }
        let out = self.out.get_or_insert_with(start_object);
        let mut waiting = Vec::new();
        for mut field in std::mem::take(&mut self.late) {
            match field.value.as_mut().poll(cx)? {
                Poll::Ready(value) => out.fill(field.hole, value.unwrap_or_default()),
                Poll::Pending => waiting.push(field),
            }
        }
        self.late = waiting;
        if self.late.is_empty()
            && let Some(out) = self.out.take()
        {
            Poll::Ready(Ok(out.finish()))
        } else {
            Poll::Pending
        }
    }

    fn go_over(
        &mut self,
        step: Step,
        collect: &mut dyn FnMut(&mut Self) -> ServerResult<()>,
    ) -> ServerResult<()> {
        self.step = step;
        self.next = 0;
        collect(self)
    }

    /// Polls the resolvers that were just made.
    fn poll_new(&mut self, cx: &mut std::task::Context<'_>) -> ServerResult<()> {
        if !self.parallel {
            return self.poll_in_order(cx);
        }
        for (at, slot) in self.slots.iter_mut().enumerate() {
            if let Slot::New(future) = slot {
                let mut cx = std::task::Context::from_waker(self.turns.waker(at, cx.waker()));
                match future.as_mut().poll(&mut cx)? {
                    Poll::Ready(value) => {
                        self.unresolved -= 1;
                        *slot = Slot::Done(value.unwrap_or_default());
                    }
                    Poll::Pending => {
                        if let Slot::New(future) = std::mem::replace(slot, Slot::Held) {
                            *slot = Slot::Waiting(future);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Polls the resolvers that wait and may go on.
    fn poll_woken(&mut self, cx: &mut std::task::Context<'_>) -> ServerResult<()> {
        if !self.parallel {
            return self.poll_in_order(cx);
        }
        let (slots, unresolved) = (&mut self.slots, &mut self.unresolved);
        self.turns.begin(cx.waker());
        self.turns.each(0, slots.len(), cx.waker(), |at, cx| {
            if let Slot::Waiting(future) = &mut slots[at]
                && let Poll::Ready(value) = future.as_mut().poll(cx)?
            {
                *unresolved -= 1;
                slots[at] = Slot::Done(value.unwrap_or_default());
            }
            Ok(())
        })
    }

    /// Polls the resolvers up to the first one that waits.
    fn poll_in_order(&mut self, cx: &mut std::task::Context<'_>) -> ServerResult<()> {
        for slot in &mut self.slots {
            if let Slot::New(future) | Slot::Waiting(future) = slot {
                match future.as_mut().poll(cx)? {
                    Poll::Ready(value) => {
                        self.unresolved -= 1;
                        *slot = Slot::Done(value.unwrap_or_default());
                    }
                    Poll::Pending => break,
                }
            }
        }
        Ok(())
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
    ///
    /// It is called once in each step, which decides what adding means.
    #[doc(hidden)]
    pub fn add_set_erased(
        &mut self,
        ctx: &ContextSelectionSet<'a>,
        root: &dyn ErasedContainer<'a>,
    ) -> ServerResult<()> {
        if root.erased_is_abstract() {
            return root.erased_collect_all_fields(ctx, self);
        }
        let set = Set {
            scope: WriteScope::new(ctx),
            plan: WriteScope::new(ctx).plan(&ctx.item.node, root)?,
            hooks: ctx.query_env.extensions.has_resolve_hooks(),
            ctx,
            root,
        };
        match self.step {
            Step::Start => self.start(&set),
            Step::StartHeld => self.start_held(&set),
            Step::Write => self.write(&set),
            Step::Wait | Step::WaitLate => {}
        }
        Ok(())
    }

    fn start(&mut self, set: &Set<'_, 'a>) {
        let hooks = set.hooks || !self.parallel;
        self.slots.reserve_exact(if hooks {
            set.plan.fields.len()
        } else {
            set.plan.slots
        });
        let start_held = set.plan.nested_waits.load(Ordering::Relaxed);
        for planned in &set.plan.fields {
            let slot = match planned.source {
                Source::Typename => continue,
                Source::Now(_) if !hooks => continue,
                Source::Nested(slot) if !hooks => {
                    if start_held {
                        self.held_slot(set, planned, slot)
                    } else {
                        self.held += 1;
                        Slot::Held
                    }
                }
                _ => {
                    self.unresolved += 1;
                    Slot::New(self.resolve(set, planned))
                }
            };
            self.slots.push(slot);
        }
    }

    fn start_held(&mut self, set: &Set<'_, 'a>) {
        for planned in &set.plan.fields {
            if !self.has_slot(set, planned) {
                continue;
            }
            if let (Source::Nested(slot), Slot::Held) = (planned.source, &self.slots[self.next]) {
                self.held -= 1;
                self.slots[self.next] = self.held_slot(set, planned, slot);
            }
            self.next += 1;
        }
    }

    /// Writes a field the object holds beside the text, or starts its resolver
    /// if it has to wait.
    fn held_slot(&mut self, set: &Set<'_, 'a>, planned: &'a PlannedField, slot: u16) -> Slot<'a> {
        let mut out = JsonWriter::default();
        if set
            .root
            .erased_write_field_now(slot, set.scope, &planned.field, &mut out)
        {
            Slot::Done(out.finish())
        } else {
            self.unresolved += 1;
            Slot::New(self.resolve(set, planned))
        }
    }

    fn write(&mut self, set: &Set<'_, 'a>) {
        let plan = set.plan;
        let mut entity = None;
        let mut out = self.out.take().unwrap_or_else(|| {
            let mut out = JsonWriter::with_capacity(plan.size.load(Ordering::Relaxed));
            entity = plan.entity.map(|kind| out.begin_entity(kind));
            out.raw("{");
            out
        });
        for planned in &plan.fields {
            let start = begin_field(planned, &mut out);
            let value = out.len();
            let mut resolved = None;
            if self.has_slot(set, planned) {
                if let Slot::Done(value) = std::mem::replace(&mut self.slots[self.next], Slot::Held)
                {
                    resolved = Some(value);
                }
                self.next += 1;
            }
            match (resolved, planned.source) {
                (Some(value), _) => out.put(value),
                (None, Source::Typename) => out.string(&plan.type_name),
                (None, source) => {
                    let mark = out.mark();
                    let written = match source {
                        Source::Now(slot) | Source::Nested(slot) => set
                            .root
                            .erased_write_field_now(slot, set.scope, &planned.field, &mut out),
                        _ => false,
                    };
                    if !written {
                        out.rollback(mark);
                        if matches!(source, Source::Nested(_)) {
                            plan.nested_waits.store(true, Ordering::Relaxed);
                        }
                        self.late.push(LateField {
                            hole: out.hole(),
                            value: self.resolve(set, planned),
                        });
                    }
                }
            }
            if let Some(entity) = entity {
                note_entity_field(planned, entity, start, value, &mut out);
            }
        }
        note_size(plan, out.len() + 1);
        self.out = Some(out);
    }

    /// Whether [`Fields::start`] made a slot for the field.
    fn has_slot(&self, set: &Set<'_, 'a>, planned: &PlannedField) -> bool {
        match planned.source {
            Source::Typename => false,
            Source::Now(_) => set.hooks || !self.parallel,
            Source::Nested(_) | Source::Resolver | Source::Batch(_) => true,
        }
    }

    /// The future of a field's resolver.
    fn resolve(&self, set: &Set<'_, 'a>, planned: &'a PlannedField) -> BoxFieldResult<'a> {
        let field = &planned.field;
        let ctx = ContextBase {
            path_node: Some(QueryPathNode {
                parent: self.parent_path,
                segment: QueryPathSegment::Name(&field.node.response_key().node),
            }),
            is_for_introspection: set.ctx.is_for_introspection,
            item: field,
            schema_env: set.ctx.schema_env,
            query_env: set.ctx.query_env,
            execute_data: set.ctx.execute_data,
        };
        let hooks = set.hooks || !field.node.directives.is_empty();
        set.root.erased_resolve_field(ctx, hooks)
    }
}

/// An object and the fields that are asked of it.
struct Set<'r, 'a> {
    ctx: &'r ContextSelectionSet<'a>,
    root: &'r dyn ErasedContainer<'a>,
    scope: WriteScope<'a>,
    plan: &'a Plan,
    /// Whether extensions want to see each field resolve.
    hooks: bool,
}

/// Notes how long the text of an object is, for the room the next one gets.
///
/// It follows what is typical. One huge object may at most double the room, as
/// each of the many small ones that come after it would get that much, and may
/// hold it until the whole response is written. A few large ones in a row reach
/// their size soon enough.
pub(super) fn note_size(plan: &Plan, len: usize) {
    let before = plan.size.load(Ordering::Relaxed);
    let next = if len < before {
        before - (before - len) / 2
    } else {
        len.min((before * 2).max(512))
    };
    plan.size.store(next, Ordering::Relaxed);
}

/// The text of an object that has no fields yet.
fn start_object() -> JsonWriter {
    let mut out = JsonWriter::default();
    out.raw("{");
    out
}

/// Writes a field's key, and the comma before it unless it is the first.
/// Returns where the key starts.
pub(super) fn begin_field(planned: &PlannedField, out: &mut JsonWriter) -> usize {
    if out.ends_with(b'{') {
        out.raw(&planned.key[1..]);
        out.len() - planned.key.len() + 1
    } else {
        out.raw(&planned.key);
        out.len() - planned.key.len() + 1
    }
}

/// Remembers where the two fields that identify an object are.
pub(super) fn note_entity_field(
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
            Source::Now(slot) | Source::Nested(slot)
                if root.erased_write_field_now(slot, scope, &planned.field, out) => {}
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
