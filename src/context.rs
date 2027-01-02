// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Query context.

use std::{
    any::{Any, TypeId},
    borrow::Cow,
    fmt::{Debug, Formatter},
    ops::Deref,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
};

use graphql_turbo_parser::types::ConstDirective;
use graphql_turbo_value::{Node, Value as InputValue, Variables};

mod data;
mod flat;
mod names;
mod path;
#[allow(unsafe_code)]
mod shared;

pub(crate) use data::SharedData;
pub use data::{Data, DataContext};
pub(crate) use flat::FlatArguments;
pub(crate) use names::{find_field, is_same_name, position_of_field};
pub use path::{Parents, QueryPathNode, QueryPathSegment};

#[cfg(feature = "incremental-delivery")]
use crate::resolver_utils::outbox::Outbox;
use crate::{
    Error, ErrorCode, InputType, InputValueError, Lookahead, Name, OutputType, PathSegment, Pos,
    Positioned, Response, Result, ServerError, ServerResult, UploadValue, Value,
    budget::{
        Answer, Batch, Charged, Counters, HeldValues, Meter, Peers, Requested, ValueMeter, Values,
        connection::{Answering, Asked},
        text_weight,
    },
    document_cache::Prepared,
    error::{InputErrorParts, input_server_error},
    extensions::{Extensions, LimitsUsed},
    hash::{HashSet, IndexMap},
    http::Room,
    int_width::InputRules,
    introspection::KnownSchema,
    parser::__private::plan::Plan,
    parser::types::{
        Directive, Field, FragmentDefinition, FragmentSpread, Selection, SelectionSet,
        TypeCondition,
    },
    resolver_utils::{KnownInputs, Source, Supplied},
    response_stream::has_sent,
    schema::{IntrospectionMode, SchemaEnv},
    validation::{Limits, ValidationResult},
};

/// Context for `SelectionSet`
pub type ContextSelectionSet<'a> = ContextBase<'a, &'a Positioned<SelectionSet>>;

/// Context object for resolve field
pub type Context<'a> = ContextBase<'a, &'a Positioned<Field>>;

/// Context object for execute directive.
pub type ContextDirective<'a> = ContextBase<'a, &'a Positioned<Directive>>;

/// Query context.
///
/// **This type is not stable and should not be used directly.**
#[derive(Clone)]
pub struct ContextBase<'a, T> {
    /// The current path node being resolved.
    pub path_node: Option<QueryPathNode<'a>>,
    /// If `true` means the current field is for introspection.
    pub(crate) is_for_introspection: bool,
    /// What it is the context of: the field, the directive or the selection, with its place
    /// in the document.
    pub item: T,
    pub(crate) schema_env: &'a SchemaEnv,
    pub(crate) query_env: &'a QueryEnv,
    pub(crate) execute_data: Option<&'a Data>,
}

/// What few requests have. The state of all others has a pointer less for each.
#[derive(Default)]
pub(crate) struct Seldom {
    /// Where the `__schema` of the query is, if it is always the same.
    pub(crate) known_schema: Option<Arc<KnownSchema>>,
    pub(crate) uploads: Vec<Arc<UploadValue>>,
    pub(crate) introspection_mode: IntrospectionMode,
    /// See [`QueryEnvInner::has_many_fields`].
    pub(crate) has_many_fields: bool,
    /// See [`QueryEnvInner::tracks_plans`].
    pub(crate) tracks_plans: bool,
    /// Whether a resolver of a dynamic schema is called without all of the rules having
    /// looked at the values. They do not in the fast mode, and an extension may answer for
    /// them.
    #[cfg(feature = "dynamic-schema")]
    pub(crate) is_unchecked: bool,
    /// What it used of the limits before it ran, if an extension wants to know that.
    pub(crate) limits_used: Option<Box<LimitsUsed>>,
    /// See [`QueryEnvInner::later`].
    #[cfg(feature = "incremental-delivery")]
    pub(crate) later: Option<Box<Outbox>>,
}

pub(crate) struct QueryEnvInner {
    pub extensions: Extensions,
    pub variables: Variables,
    pub prepared: Prepared,
    pub seldom: Option<Box<Seldom>>,
    /// Most requests have neither, and pay only for the place of this.
    pub(crate) found: OnceLock<Box<Found>>,
    /// What it is held to, which is one of those that the schema has. They are looked at for
    /// each argument and each value, so they are at hand here.
    pub(crate) limits: Arc<Limits>,
    pub(crate) answer: Answer,
    pub(crate) requested: Requested,
    /// The others that it uses up the limits with.
    pub(crate) peers: Option<Arc<Peers>>,
}

/// What is found out while a request runs and is for all of it. It is made with the first of
/// them.
#[derive(Default)]
pub(crate) struct Found {
    /// The headers that the resolvers set.
    http_headers: Mutex<http::HeaderMap>,
    known_inputs: KnownInputs,
    known_plans: Mutex<KnownPlans>,
}

/// The plans that a request counted, if it has to. It has the operation that these are part
/// of, so each stays where it is.
#[derive(Default)]
pub(crate) struct KnownPlans(HashSet<usize>);

impl KnownPlans {
    /// Whether it was not counted before.
    pub(crate) fn insert(&mut self, plan: &Plan) -> bool {
        self.0.insert(std::ptr::from_ref(plan).addr())
    }

    pub(crate) fn remove(&mut self, plan: &Plan) {
        self.0.remove(&std::ptr::from_ref(plan).addr());
    }
}

#[derive(Clone)]
pub(crate) struct QueryEnv(Arc<QueryEnvInner>, Option<Arc<Answer>>);

impl QueryEnvInner {
    pub(crate) fn known_schema(&self) -> Option<&KnownSchema> {
        self.seldom.as_deref()?.known_schema.as_deref()
    }

    /// What is sent after the response, for an operation with `@defer` or `@stream`.
    #[cfg(feature = "incremental-delivery")]
    #[inline]
    pub(crate) fn later(&self) -> Option<&Outbox> {
        self.seldom.as_deref()?.later.as_deref()
    }

    pub(crate) fn uploads(&self) -> &[Arc<UploadValue>] {
        self.seldom.as_deref().map_or(&[], |seldom| &seldom.uploads)
    }

    pub(crate) fn introspection_mode(&self) -> IntrospectionMode {
        let seldom = self.seldom.as_deref();
        seldom.map_or_else(Default::default, |seldom| seldom.introspection_mode)
    }

    /// Whether all of the rules looked at the values, see [`Seldom::is_unchecked`].
    #[cfg(feature = "dynamic-schema")]
    pub(crate) fn is_checked(&self) -> bool {
        !matches!(self.seldom.as_deref(), Some(seldom) if seldom.is_unchecked)
    }

    /// Whether there are so many fields that the length of the response is looked
    /// at after each, and not only after each item of a list.
    pub(crate) fn has_many_fields(&self) -> bool {
        self.seldom
            .as_deref()
            .is_some_and(|seldom| seldom.has_many_fields)
    }

    /// Whether it has to count the plans that other requests made. The operation has them
    /// already, so a request with few selections for the types that there are cannot run too
    /// many of them, and does not look.
    #[inline]
    pub(crate) fn tracks_plans(&self) -> bool {
        self.seldom
            .as_deref()
            .is_some_and(|seldom| seldom.tracks_plans)
    }
}

impl Deref for QueryEnv {
    type Target = QueryEnvInner;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl QueryEnvInner {
    /// The headers, also after a panic in [`http::HeaderMap`], which has one about
    /// a name that is none before it changes anything.
    fn headers(&self) -> MutexGuard<'_, http::HeaderMap> {
        let found = self.found.get_or_init(Default::default);
        found
            .http_headers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The headers that the resolvers set, which are the ones of the response.
    pub(crate) fn take_http_headers(&self) -> http::HeaderMap {
        match self.found.get() {
            Some(_) => std::mem::take(&mut *self.headers()),
            None => Default::default(),
        }
    }
}

impl QueryEnvInner {
    /// Not in [`QueryEnv::meter`], which is in many places: most requests are alone.
    #[inline(never)]
    fn meter_beside<'a>(&'a self, peers: &'a Peers) -> Meter<'a> {
        match peers {
            Peers::Batch(batch) => batch.meter(),
            Peers::Connection(_) => Meter::new(&self.answer.counters, &self.requested),
        }
    }
}

impl Asked for QueryEnv {
    fn meter(&self) -> Meter<'_> {
        self.meter()
    }

    fn limits(&self) -> &Limits {
        &self.limits
    }

    #[inline]
    fn is_sent(&self) -> bool {
        // Only an extension can wait between the two.
        self.answer().is_made() && (self.extensions.is_empty() || has_sent())
    }
}

impl QueryEnv {
    pub(crate) fn new(inner: QueryEnvInner) -> QueryEnv {
        QueryEnv(Arc::new(inner), None)
    }

    /// Which guarded input fields there are in the variables that were looked into.
    pub(crate) fn known_inputs(&self) -> &KnownInputs {
        &self.found.get_or_init(Default::default).known_inputs
    }

    /// The plans that are counted already, also after a panic.
    pub(crate) fn known_plans(&self) -> MutexGuard<'_, KnownPlans> {
        let found = self.found.get_or_init(Default::default);
        let plans = found.known_plans.lock();
        plans.unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts the answer to an event. It is of the same request, but has neither the
    /// errors of another event nor what that used up.
    #[inline]
    pub(crate) fn start_event(&mut self) {
        // The last event is over, so its memory is free unless something kept it.
        let last = self.1.as_mut().and_then(Arc::get_mut);
        if !last.is_some_and(Answer::begin_anew) {
            self.start_with_new_answer();
        }
    }

    /// For what is sent after the response, with errors of its own.
    #[cfg(feature = "incremental-delivery")]
    pub(crate) fn part(&self) -> Self {
        Self(self.0.clone(), Some(Arc::new(self.answer().part())))
    }

    /// See [`Answer::room_for_parts`].
    #[cfg(feature = "incremental-delivery")]
    pub(crate) fn room_for_parts(&self) -> usize {
        self.answer().room_for_parts()
    }

    /// For the first event, and the few after one with an error.
    #[cold]
    #[inline(never)]
    fn start_with_new_answer(&mut self) {
        self.1 = Some(Arc::default());
    }

    /// Whether the answer to the request is in parts. If so, an answer that is not the one of
    /// the request is a part. If not it is an event: a subscription has nothing for later.
    #[inline]
    fn is_in_parts(&self) -> bool {
        #[cfg(feature = "incremental-delivery")]
        return self.later().is_some();
        #[cfg(not(feature = "incremental-delivery"))]
        false
    }

    #[inline]
    fn answer(&self) -> &Answer {
        self.1.as_deref().unwrap_or(&self.0.answer)
    }

    /// The counters that no other request has, which all parts of an answer have together.
    #[inline]
    fn own_counters(&self) -> &Counters {
        match self.1.as_deref() {
            Some(event) if !self.is_in_parts() => &event.counters,
            _ => &self.0.answer.counters,
        }
    }

    /// Where it is counted what is used up. No other place chooses. An event is never of a
    /// request in a batch.
    #[inline]
    pub(crate) fn meter(&self) -> Meter<'_> {
        if let Some(event) = &self.1
            && !self.is_in_parts()
        {
            return Meter::new(&event.counters, &self.0.requested);
        }
        match &self.0.peers {
            Some(peers) => self.0.meter_beside(peers),
            None => Meter::new(&self.0.answer.counters, &self.0.requested),
        }
    }

    /// What the answer has used up.
    #[inline]
    pub(crate) fn counters(&self) -> &Counters {
        self.meter().counters
    }

    /// Whoever reads arguments next holds none yet.
    #[inline]
    pub(crate) fn begin_values(&self) {
        self.own_counters().begin_values();
    }

    /// Counts a value of that weight, which is lent to a resolver. `false` if there may not
    /// be as many values. With `FIRST` the resolver holds no others.
    #[inline]
    pub(crate) fn lend<const FIRST: bool>(&self, weight: usize) -> bool {
        // A longer text counts for all that is read as well.
        weight == 1 && self.own_counters().add_as_before::<FIRST>(weight)
            || self.add_values(weight, FIRST)
    }

    #[cold]
    #[inline(never)]
    fn add_values(&self, count: usize, is_first: bool) -> bool {
        if is_first {
            self.begin_values();
        }
        self.values(&self.limits).add(count).is_some()
    }

    /// What resolvers hold of the request, and of its batch if it is in one.
    #[cfg(test)]
    pub(crate) fn held_values(&self) -> Vec<usize> {
        let batch = self.0.peers.as_deref().and_then(Peers::batch);
        let batch = batch.map(Batch::held_values);
        let own = self.own_counters().held_values();
        std::iter::once(own).chain(batch).collect()
    }

    /// What was read since then, which counts for as long as there is what this gives.
    pub(crate) fn hold_values(&self) -> HeldValues<'_> {
        let batch = self.0.peers.as_deref().and_then(Peers::batch);
        HeldValues::new(self.own_counters(), batch)
    }

    /// What the request counts for as long as it goes on.
    #[inline]
    pub(crate) fn requested(&self) -> &Requested {
        self.meter().requested
    }

    /// Its part of what the operations of its WebSocket connection have together.
    #[inline]
    pub(crate) fn room(&self) -> Option<&Room> {
        self.0.peers.as_deref()?.room()
    }

    /// What an answer runs in, so that it counts for its connection.
    #[inline]
    pub(crate) fn answering(&self) -> Answering<'_> {
        Answering::new(self.room().map(Room::operation))
    }

    pub(crate) fn add_error(&self, error: ServerError) {
        self.answer()
            .add_error(self.counters(), &self.limits, error);
    }

    /// Notes the error that ends an answer or a part of one. It goes into the response like
    /// that of a field, and a batch or an answer in parts can have many.
    pub(crate) fn note_failure(&self, error: &ServerError) {
        self.counters().note_last_error(error, &self.limits);
    }

    /// The response for what an operation came to, or a part of one, which has its own errors.
    pub(crate) fn response_of(&self, result: ServerResult<Value>) -> Response {
        let mut response = match result {
            Ok(value) => Response::new(value),
            Err(err) => {
                self.note_failure(&err);
                Response::from_errors(vec![err])
            }
        };
        let uncounted = response.data.take_uncharged();
        self.finish(&mut response, uncounted);
        response
    }

    /// Moves the errors of the fields to the response, or refuses it if there is
    /// more than the schema allows. `uncounted` is how much of the data was not noted.
    pub(crate) fn finish(&self, response: &mut Response, uncounted: usize) {
        let (limits, operation) = (&self.limits, &self.0.prepared);
        let (counters, is_event) = (self.counters(), self.1.is_some());
        self.answer()
            .finish(response, uncounted, counters, limits, operation, is_event);
        let Some(seldom) = self.seldom.as_deref() else {
            return;
        };
        // More comes after it, so whoever runs the operation knows when to tell.
        #[cfg(feature = "incremental-delivery")]
        if seldom.later.is_some() {
            return;
        }
        if let Some(used) = &seldom.limits_used {
            self.tell_limits_used(used);
        }
    }

    /// The same for an event. It has counters of its own, and nothing comes after it.
    pub(crate) fn finish_event(&self, response: &mut Response, uncounted: usize) {
        let (limits, operation) = (&self.limits, &self.0.prepared);
        let event = self.answer();
        for error in &response.errors {
            event.counters.note_last_error(error, limits);
        }
        event.finish(
            response,
            uncounted,
            &event.counters,
            limits,
            operation,
            true,
        );
        let seldom = self.seldom.as_deref();
        if let Some(used) = seldom.and_then(|seldom| seldom.limits_used.as_ref()) {
            self.tell_limits_used(used);
        }
    }

    /// Counts an event that was resolved once for several subscribers, as if this one had done
    /// it.
    #[cfg(feature = "shared-subscriptions")]
    pub(crate) fn finish_shared(&self, counters: &Counters) {
        self.answer().counters.count_as(counters);
        let seldom = self.seldom.as_deref();
        if let Some(used) = seldom.and_then(|seldom| seldom.limits_used.as_ref()) {
            self.tell_limits_used(used);
        }
    }

    #[cfg(feature = "incremental-delivery")]
    fn limits_used(&self) -> Option<&LimitsUsed> {
        self.seldom.as_deref()?.limits_used.as_deref()
    }

    /// For an operation that may have more than one response: told what the first one used,
    /// if there are others, or else what the operation did.
    #[cfg(feature = "incremental-delivery")]
    pub(crate) fn tell_used(&self, more_comes: bool) {
        match self.limits_used() {
            Some(used) if more_comes => {
                let extensions = &self.extensions;
                self.with_limits_used(used, |used| extensions.limits_used_so_far(used));
            }
            Some(used) => self.tell_limits_used(used),
            None => {}
        }
    }

    #[cold]
    #[inline(never)]
    fn tell_limits_used(&self, used: &LimitsUsed) {
        self.with_limits_used(used, |used| self.extensions.limits_used(used));
    }

    /// Adds what the answer used to what is known since before it ran.
    fn with_limits_used(&self, used: &LimitsUsed, tell: impl FnOnce(&LimitsUsed)) {
        let meter = self.meter();
        let values = self.values(&self.limits);
        let batch = self.0.peers.as_deref().and_then(Peers::batch);
        let batch = batch.map(Batch::document_totals);
        let (selections, items) = batch.unwrap_or_default();
        tell(&LimitsUsed {
            mode: used.mode,
            is_shared: batch.is_some(),
            costs: ValidationResult {
                selections: used.costs.selections.max(selections),
                ..used.costs
            },
            measured: used.measured,
            // Those of a document that is known are not counted for a batch.
            items: used.items.map(|own| own.max(items)),
            input_values: used.input_values.max(values.used()),
            input_reads: values.read(),
            execution_errors: meter.counters.errors() as usize,
            response_bytes: meter.counters.bytes(),
        });
    }

    pub(crate) fn create_context<'a, T>(
        &'a self,
        schema_env: &'a SchemaEnv,
        path_node: Option<QueryPathNode<'a>>,
        item: T,
        execute_data: Option<&'a Data>,
    ) -> ContextBase<'a, T> {
        ContextBase {
            path_node,
            is_for_introspection: false,
            item,
            schema_env,
            query_env: self,
            execute_data,
        }
    }
}

impl<'a, T> DataContext<'a> for ContextBase<'a, T> {
    fn data<D: Any + Send + Sync>(&self) -> Result<&'a D> {
        ContextBase::data::<D>(self)
    }

    fn data_unchecked<D: Any + Send + Sync>(&self) -> &'a D {
        ContextBase::data_unchecked::<D>(self)
    }

    fn data_opt<D: Any + Send + Sync>(&self) -> Option<&'a D> {
        ContextBase::data_opt::<D>(self)
    }
}

impl<'a, T> ContextBase<'a, T> {
    // Out of line: every field's resolver calls these two, and inlining them
    // costs more code than the calls do.
    #[inline(never)]
    pub(crate) fn with_selection_set(
        &self,
        selection_set: &'a Positioned<SelectionSet>,
    ) -> ContextBase<'a, &'a Positioned<SelectionSet>> {
        ContextBase {
            path_node: self.path_node,
            is_for_introspection: self.is_for_introspection,
            item: selection_set,
            schema_env: self.schema_env,
            query_env: self.query_env,
            execute_data: self.execute_data,
        }
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn set_error_path(&self, error: ServerError) -> ServerError {
        if let Some(node) = self.path_node {
            let mut path = Vec::with_capacity(node.parents().count() + 1);
            node.for_each(|current_node| {
                path.push(match current_node {
                    QueryPathSegment::Name(name) => PathSegment::Field((*name).to_string()),
                    QueryPathSegment::Index(idx) => PathSegment::Index(*idx),
                })
            });
            error.with_path(path)
        } else {
            error
        }
    }

    /// Gives an error the path of this place in the query, unless it comes from
    /// further down and has one.
    #[cold]
    #[inline(never)]
    pub(crate) fn complete_error_path(&self, error: ServerError) -> ServerError {
        if error.path().is_empty() {
            self.set_error_path(error)
        } else {
            error
        }
    }

    /// Report a resolver error.
    ///
    /// When implementing `OutputType`, if an error occurs, call this function
    /// to report this error and return `Value::Null`.
    pub fn add_error(&self, error: ServerError) {
        self.query_env.add_error(error);
    }

    /// Reports an error of a field that is null because of it. If that was one too
    /// many, the whole operation ends.
    #[cold]
    pub(crate) fn add_error_for_null(&self, error: ServerError) -> ServerResult<()> {
        self.add_error(error);
        self.query_env.counters().check(self.limits())
    }

    /// Gets the global data defined in the `Context` or `Schema`.
    ///
    /// If both `Schema` and `Query` have the same data type, the data in the
    /// `Query` is obtained.
    ///
    /// # Errors
    ///
    /// Returns a `Error` if the specified type data does not exist.
    pub fn data<D: Any + Send + Sync>(&self) -> Result<&'a D> {
        self.data_opt::<D>().ok_or_else(|| {
            Error::coded(
                ErrorCode::InternalServerError,
                format!("Data `{}` does not exist.", std::any::type_name::<D>()),
            )
        })
    }

    /// Gets the global data defined in the `Context` or `Schema`.
    ///
    /// # Panics
    ///
    /// It will panic if the specified data type does not exist.
    pub fn data_unchecked<D: Any + Send + Sync>(&self) -> &'a D {
        self.data_opt::<D>()
            .unwrap_or_else(|| panic!("Data `{}` does not exist.", std::any::type_name::<D>()))
    }

    /// Gets the global data defined in the `Context` or `Schema` or `None` if
    /// the specified type data does not exist.
    pub fn data_opt<D: Any + Send + Sync>(&self) -> Option<&'a D> {
        // Matches, as each closure would be one more function per type.
        let ty = TypeId::of::<D>();
        let of_field = match self.execute_data {
            Some(data) => data.get(&ty),
            None => None,
        };
        let data = match of_field {
            Some(data) => data,
            None => match self.query_env.extensions.data(&ty) {
                Some(data) => data,
                None => self.schema_env.data.get(&ty)?,
            },
        };
        data.downcast_ref()
    }

    /// Returns whether the HTTP header `key` is currently set on the response
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use ::http::header::ACCESS_CONTROL_ALLOW_ORIGIN;
    /// use graphql_turbo::*;
    ///
    /// struct Query;
    ///
    /// #[Object]
    /// impl Query {
    ///     async fn greet(&self, ctx: &Context<'_>) -> String {
    ///         let header_exists = ctx.http_header_contains("Access-Control-Allow-Origin");
    ///         assert!(!header_exists);
    ///
    ///         ctx.insert_http_header(ACCESS_CONTROL_ALLOW_ORIGIN, "*");
    ///
    ///         let header_exists = ctx.http_header_contains("Access-Control-Allow-Origin");
    ///         assert!(header_exists);
    ///
    ///         String::from("Hello world")
    ///     }
    /// }
    /// ```
    pub fn http_header_contains(&self, key: impl http::header::AsHeaderName) -> bool {
        let env = &self.query_env;
        env.found.get().is_some() && env.headers().contains_key(key)
    }

    /// Sets a HTTP header to response.
    ///
    /// If the header was not currently set on the response, then `None` is
    /// returned.
    ///
    /// If the response already contained this header then the new value is
    /// associated with this key and __all the previous values are
    /// removed__, however only a the first previous value is returned.
    ///
    /// The headers are sent with the first response. What a field sets that `@defer` or
    /// `@stream` leaves for a later part of the same answer is not sent.
    ///
    /// See [`http::HeaderMap`] for more details on the underlying
    /// implementation
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use ::http::{HeaderValue, header::ACCESS_CONTROL_ALLOW_ORIGIN};
    /// use graphql_turbo::*;
    ///
    /// struct Query;
    ///
    /// #[Object]
    /// impl Query {
    ///     async fn greet(&self, ctx: &Context<'_>) -> String {
    ///         // Headers can be inserted using the `http` constants
    ///         let was_in_headers = ctx.insert_http_header(ACCESS_CONTROL_ALLOW_ORIGIN, "*");
    ///         assert_eq!(was_in_headers, None);
    ///
    ///         // They can also be inserted using &str
    ///         let was_in_headers = ctx.insert_http_header("Custom-Header", "1234");
    ///         assert_eq!(was_in_headers, None);
    ///
    ///         // If multiple headers with the same key are `inserted` then the most recent
    ///         // one overwrites the previous. If you want multiple headers for the same key, use
    ///         // `append_http_header` for subsequent headers
    ///         let was_in_headers = ctx.insert_http_header("Custom-Header", "Hello World");
    ///         assert_eq!(was_in_headers, Some(HeaderValue::from_static("1234")));
    ///
    ///         String::from("Hello world")
    ///     }
    /// }
    /// ```
    pub fn insert_http_header(
        &self,
        name: impl http::header::IntoHeaderName,
        value: impl TryInto<http::HeaderValue>,
    ) -> Option<http::HeaderValue> {
        if let Ok(value) = value.try_into() {
            self.query_env.headers().insert(name, value)
        } else {
            None
        }
    }

    /// Sets a HTTP header to response.
    ///
    /// If the header was not currently set on the response, then `false` is
    /// returned.
    ///
    /// If the response did have this header then the new value is appended to
    /// the end of the list of values currently associated with the key,
    /// however the key is not updated _(which is important for types that
    /// can be `==` without being identical)_.
    ///
    /// The headers are sent with the first response. What a field sets that `@defer` or
    /// `@stream` leaves for a later part of the same answer is not sent.
    ///
    /// See [`http::HeaderMap`] for more details on the underlying
    /// implementation
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use ::http::header::SET_COOKIE;
    /// use graphql_turbo::*;
    ///
    /// struct Query;
    ///
    /// #[Object]
    /// impl Query {
    ///     async fn greet(&self, ctx: &Context<'_>) -> String {
    ///         // Insert the first instance of the header
    ///         ctx.insert_http_header(SET_COOKIE, "Chocolate Chip");
    ///
    ///         // Subsequent values should be appended
    ///         let header_already_exists = ctx.append_http_header("Set-Cookie", "Macadamia");
    ///         assert!(header_already_exists);
    ///
    ///         String::from("Hello world")
    ///     }
    /// }
    /// ```
    pub fn append_http_header(
        &self,
        name: impl http::header::IntoHeaderName,
        value: impl TryInto<http::HeaderValue>,
    ) -> bool {
        if let Ok(value) = value.try_into() {
            self.query_env.headers().append(name, value)
        } else {
            false
        }
    }

    /// The limits that the request is held to. Whatever counts while it is executed asks here.
    #[inline]
    pub(crate) fn limits(&self) -> &'a Limits {
        &self.query_env.limits
    }

    /// The rules for the scalars of the values that the request gives. Whatever reads one while
    /// it is executed asks here.
    #[inline]
    pub(crate) fn input_rules(&self) -> InputRules {
        self.limits().input
    }

    /// Where the input values that the request reads count.
    #[inline]
    pub(crate) fn values(&self) -> Values<'a> {
        self.query_env.values(self.limits())
    }

    /// The value of one of the `arguments` for one who keeps it, and its position in
    /// `argument`. That is `pos` if it is left out.
    #[cfg(feature = "dynamic-schema")]
    pub(crate) fn lend_argument(
        &self,
        (arguments, pos): (&'a Arguments, Pos),
        name: &str,
        argument: &mut Argument,
    ) -> Result<(Source<'a>, Charged), Box<ServerError>> {
        let mut arguments = arguments.iter();
        let Some((_, value)) = arguments.find(|(it, _)| is_same_name(it.node.as_str(), name))
        else {
            argument.pos = pos;
            return Ok((Source::Absent, Charged::ELSEWHERE));
        };
        argument.pos = value.pos;
        let env = Some(self.query_env);
        self.query_env
            .supply_input_value(self.limits(), &value.node, value.pos, env)
    }

    pub(crate) fn resolve_input_value(
        &self,
        value: &Positioned<InputValue>,
    ) -> ServerResult<Option<Value>> {
        self.query_env
            .resolve_input_value(self.limits(), &value.node, value.pos)
            .map_err(|err| *err)
    }

    #[must_use]
    pub(crate) fn with_index(&'a self, idx: usize) -> ContextBase<'a, T>
    where
        T: Copy,
    {
        ContextBase {
            path_node: Some(QueryPathNode {
                parent: self.path_node.as_ref(),
                segment: QueryPathSegment::Index(idx),
            }),
            is_for_introspection: self.is_for_introspection,
            item: self.item,
            schema_env: self.schema_env,
            query_env: self.query_env,
            execute_data: self.execute_data,
        }
    }
}

pub(crate) type Arguments = [(Positioned<Name>, Positioned<InputValue>)];

/// What is known of an argument while its value is parsed. The value itself is
/// passed by itself: generated code asks for arguments of a lot of types, and has
/// to drop whatever it is given.
#[derive(Default)]
pub(crate) struct Argument {
    pos: Pos,
    /// Whether the query, or the variable it names, leaves it out.
    is_absent: bool,
    /// The rules that were those of this thread before the value was found.
    before: Option<InputRules>,
}

impl Drop for Argument {
    #[inline]
    fn drop(&mut self) {
        if let Some(before) = self.before {
            before.enter();
        }
    }
}

impl Argument {
    pub(crate) fn new(pos: Pos) -> Self {
        Self {
            pos,
            ..Self::default()
        }
    }

    /// Makes the rules of the schema those of this thread, until this is dropped.
    /// The default ones are there already, and asking for them takes less than the
    /// variable of a thread.
    #[inline]
    pub(crate) fn enter(&mut self, rules: InputRules) {
        if rules != InputRules::DEFAULT {
            self.before = Some(rules.enter());
        }
    }

    /// The value that a query gives for an argument, `None` if it leaves it out. With an
    /// `env` that has its variables, what is written in the query is read there.
    #[inline]
    pub(crate) fn find<'v>(
        &mut self,
        value: Option<&'v Positioned<InputValue>>,
        env: Option<&'v QueryEnv>,
        variable: &FindVariable<'_, 'v>,
        values: &'v Values<'v>,
        rules: InputRules,
    ) -> Result<Supplied<'v>, Box<ServerError>> {
        self.enter(rules);
        let mut supplied = Supplied::absent(values);
        match self.find_into(value, env, variable, &mut supplied) {
            None => Ok(supplied),
            Some(err) => Err(err),
        }
    }

    /// The same, but the value is put where it is read, into one that is absent. To hand it
    /// over takes about as much as to read a number. The rules are those of the schema
    /// already: they are the same for all arguments.
    // For what reads the arguments of a lot of objects. It is in there as a whole.
    #[inline(always)]
    fn find_into<'v>(
        &mut self,
        value: Option<&'v Positioned<InputValue>>,
        env: Option<&'v QueryEnv>,
        variable: &FindVariable<'_, 'v>,
        into: &mut Supplied<'v>,
    ) -> Option<Box<ServerError>> {
        let Some(value) = value else {
            // An error of it is where it is missing.
            self.is_absent = true;
            return None;
        };
        self.pos = value.pos;
        let values = into.values();
        let read = read_input_value(
            &value.node,
            value.pos,
            env,
            values,
            variable,
            &mut into.from,
        );
        match read {
            Ok(charged) => {
                into.charge(charged);
                self.is_absent = matches!(into.from, Source::Absent);
                None
            }
            Err(err) => Some(err),
        }
    }

    #[inline]
    pub(crate) const fn is_absent(&self) -> bool {
        self.is_absent
    }

    /// The value is not one of the type.
    #[cold]
    #[inline(never)]
    #[expect(
        clippy::boxed_local,
        reason = "the callers hand over the box they hold, which keeps them small"
    )]
    pub(crate) fn refused(&self, parts: Box<InputErrorParts>) -> Box<ServerError> {
        Box::new(input_server_error(*parts, self.pos))
    }

    /// Parses a value that was found for this.
    pub(crate) fn parse<T: InputType>(
        &self,
        value: Result<Supplied<'_>, Box<ServerError>>,
        default: Option<fn() -> T>,
    ) -> ServerResult<(Pos, T)> {
        match value {
            Ok(mut value) => {
                if self.is_absent
                    && let Some(default) = default
                {
                    // It takes as much room as one that is given.
                    return match value.spend_room(size_of::<T>(), 1) {
                        Some(err) => Err(*self.refused(err)),
                        None => Ok((self.pos, default())),
                    };
                }
                if let Some(err) = value.spend_argument(size_of::<T>()) {
                    return Err(*self.refused(err));
                }
                match T::read_value(&mut value) {
                    Ok(value) => Ok((self.pos, value)),
                    Err(err) => Err(*self.refused(err)),
                }
            }
            Err(err) => Err(*err),
        }
    }
}

/// `limits` are those of the schema.
impl QueryEnv {
    /// The value that a query gives for an argument, `None` if it leaves it out.
    #[inline]
    fn argument<'v>(
        &'v self,
        values: &'v Values<'v>,
        arguments: &'v Arguments,
        name: &str,
        rules: InputRules,
        argument: &mut Argument,
    ) -> Result<Supplied<'v>, Box<ServerError>> {
        argument.enter(rules);
        let mut supplied = Supplied::absent(values);
        match self.argument_into(arguments, name, argument, &mut supplied) {
            None => Ok(supplied),
            Some(err) => Err(err),
        }
    }

    /// See [`Argument::find_into`].
    #[inline(always)]
    fn argument_into<'v>(
        &'v self,
        arguments: &'v Arguments,
        name: &str,
        argument: &mut Argument,
        into: &mut Supplied<'v>,
    ) -> Option<Box<ServerError>> {
        // Not `find`, which the compiler makes a function of its own.
        let mut value = None;
        for (it, written) in arguments {
            if is_same_name(it.node.as_str(), name) {
                value = Some(written);
                break;
            }
        }
        let values = into.values();
        let variable: &FindVariable<'_, '_> =
            &|name, pos, into| self.var_value(values, name, pos, into);
        argument.find_into(value, Some(self), variable, into)
    }

    /// Counts the default of an argument that the query leaves out, before it is made. It
    /// has this `weight` if that is more than one. The error is at `pos`.
    #[cfg(feature = "resolvers")]
    #[inline]
    fn spend_default(
        values: &Values<'_>,
        weight: Option<usize>,
        pos: Pos,
    ) -> Option<Box<ServerError>> {
        match values.add(weight?) {
            Some(_) => None,
            None => Some(Box::new(values.error(Some(pos)))),
        }
    }

    /// The value of a variable, without looking whether there is to be one.
    #[inline]
    pub(crate) fn value_of(&self, name: &str) -> Option<Node<'_>> {
        let def = &self.prepared.variable(name)?.node;
        self.variables
            .lent(&def.name.node)
            .or_else(|| Some(Node::from(&def.default_value.as_ref()?.node)))
    }

    /// The same for one who keeps to where the value is, and needs a [`Value`]. If it is none
    /// yet, the map of the variables is made for it.
    pub(crate) fn whole_value_of(&self, name: &str) -> Option<&Value> {
        let value = self.value_of(name)?.as_value();
        value.or_else(|| {
            let def = &self.prepared.variable(name)?.node;
            self.variables.get(&def.name.node)
        })
    }

    fn is_given(&self, arguments: &Arguments, name: &str) -> bool {
        let mut arguments = arguments.iter();
        match arguments.find(|(it, _)| is_same_name(it.node.as_str(), name)) {
            Some((_, value)) => self.has_value(&value.node),
            None => false,
        }
    }

    /// Whether it is no variable that is left out.
    #[inline]
    fn has_value(&self, value: &InputValue) -> bool {
        match value {
            InputValue::Variable(name) => self.value_of(name).is_some(),
            _ => true,
        }
    }

    /// See [`FindVariable`].
    fn var_value<'v>(
        &'v self,
        values: &Values<'_>,
        name: &str,
        pos: Pos,
        into: &mut Source<'v>,
    ) -> Result<Charged, Box<ServerError>> {
        let Some(def) = self.prepared.variable(name) else {
            return Err(Box::new(ServerError::coded(
                ErrorCode::BadUserInput,
                format!("Variable {} is not defined.", crate::echo(&name)),
                Some(pos),
            )));
        };

        // Preserve omitted variables as `None`; only explicit variable defaults become
        // values.
        let value = self
            .variables
            .lent(&def.node.name.node)
            .or_else(|| Some(Node::from(&def.node.default_value.as_ref()?.node)));
        match value {
            Some(value) => values.lend(value, pos, into),
            // There is nothing to count.
            None => Ok(Charged::ELSEWHERE),
        }
    }

    #[inline]
    pub(crate) fn values(&self, limits: &Limits) -> Values<'_> {
        let requested = &self.0.requested;
        let counters = self.own_counters();
        let batch = self.0.peers.as_deref().and_then(Peers::batch);
        let meter = match batch {
            Some(batch) => batch.value_meter(counters),
            None => ValueMeter::new(counters, requested),
        };
        meter
            .values(limits.input_values, &self.variables)
            .reading(limits.input_reads)
    }

    fn resolve_input_value(
        &self,
        limits: &Limits,
        value: &InputValue,
        pos: Pos,
    ) -> Result<Option<Value>, Box<ServerError>> {
        self.supply_input_value(limits, value, pos, None)
            .map(|(value, charged)| value.into_value(charged))
    }

    /// The value of a variable is lent. What is written is copied, unless there is an `env`,
    /// as for [`read_input_value`].
    fn supply_input_value<'v>(
        &'v self,
        limits: &Limits,
        value: &'v InputValue,
        pos: Pos,
        env: Option<&'v Self>,
    ) -> Result<(Source<'v>, Charged), Box<ServerError>> {
        let values = self.values(limits);
        let variable: &FindVariable<'_, '_> =
            &|name, pos, into| self.var_value(&values, name, pos, into);
        let mut from = Source::Absent;
        let charged = read_input_value(value, pos, env, &values, variable, &mut from)?;
        Ok((from, charged))
    }
}

/// Finds the value of a variable, counts it and puts it where it is read. One that is left out
/// stays absent there.
pub(crate) type FindVariable<'a, 'v> =
    dyn Fn(&str, Pos, &mut Source<'v>) -> Result<Charged, Box<ServerError>> + 'a;

/// Counts what is written in a value, and copies it, `into` one that is absent. A variable
/// is lent, and with an `env` a list or an object is not copied either.
// Most arguments are one of those in here, and are read for each of a lot of objects. So
// it is part of whoever reads them, which the compiler leaves out if it is not told, and
// looks once at what the value is.
#[inline(always)]
fn read_input_value<'v>(
    value: &'v InputValue,
    pos: Pos,
    env: Option<&'v QueryEnv>,
    values: &Values<'v>,
    variable: &FindVariable<'_, 'v>,
    into: &mut Source<'v>,
) -> Result<Charged, Box<ServerError>> {
    let counted = |weight| match values.add(weight) {
        Some(charged) => Ok(charged),
        None => Err(Box::new(values.error(Some(pos)))),
    };
    match value {
        // It counts what it reads.
        InputValue::Variable(name) => variable(name, pos, into),
        InputValue::Number(number) => {
            let charged = counted(1)?;
            into.put(Source::Owned(Value::Number(*number)));
            Ok(charged)
        }
        InputValue::Boolean(value) => {
            let charged = counted(1)?;
            into.put(Source::Owned(Value::Boolean(*value)));
            Ok(charged)
        }
        InputValue::String(text) => {
            let charged = counted(text_weight(text))?;
            into.put(Source::Owned(Value::String(text.clone())));
            Ok(charged)
        }
        _ => read_other_value(value, pos, env, values, variable, into),
    }
}

/// The same for the other kinds of values.
#[inline(never)]
fn read_other_value<'v>(
    value: &'v InputValue,
    pos: Pos,
    env: Option<&'v QueryEnv>,
    values: &Values<'v>,
    variable: &FindVariable<'_, 'v>,
    into: &mut Source<'v>,
) -> Result<Charged, Box<ServerError>> {
    let Some(charged) = values.spend_literal(value) else {
        return Err(Box::new(values.error(Some(pos))));
    };
    if let InputValue::List(_) | InputValue::Object(_) = value
        && let Some(env) = env
    {
        check_variables(value, pos, variable)?;
        into.put(Source::written(value, env));
    } else {
        into.put(Source::from(resolve_input_value(
            value,
            pos,
            variable,
            charged.part(),
        )?));
    }
    Ok(charged)
}

/// Counts the variables in a value, each as often as it is there. It is an error if
/// there is no such variable.
fn check_variables(
    value: &InputValue,
    pos: Pos,
    variable: &FindVariable<'_, '_>,
) -> Result<(), Box<ServerError>> {
    match value {
        InputValue::Variable(name) => variable(name, pos, &mut Source::Absent).map(drop),
        InputValue::List(items) => items
            .iter()
            .try_for_each(|item| check_variables(item, pos, variable)),
        InputValue::Object(fields) => fields
            .values()
            .try_for_each(|value| check_variables(value, pos, variable)),
        _ => Ok(()),
    }
}

/// A copy of what is written in the query, `None` for a variable that is left out. Its
/// variables were counted with it.
pub(crate) fn copy_of_written(
    value: &InputValue,
    env: &QueryEnv,
    charged: Charged,
) -> Option<Value> {
    let variable: &FindVariable<'_, '_> = &|name, _, into| {
        if let Some(value) = env.value_of(name) {
            into.put(Source::of_node(value));
        }
        Ok(charged.part())
    };
    resolve_input_value(value, Pos::default(), variable, charged.part())
        .ok()
        .flatten()
}

/// A copy of the value, with those of the variables in it.
pub(crate) fn resolve_input_value(
    value: &InputValue,
    pos: Pos,
    variable: &FindVariable<'_, '_>,
    charged: Charged,
) -> Result<Option<Value>, Box<ServerError>> {
    Ok(Some(match value {
        InputValue::Variable(name) => return copy_of_variable(name, pos, variable),
        InputValue::Null => Value::Null,
        InputValue::Number(value) => Value::Number(*value),
        InputValue::String(value) => Value::String(value.clone()),
        InputValue::Boolean(value) => Value::Boolean(*value),
        InputValue::Binary(value) => Value::Binary(value.clone()),
        InputValue::Enum(value) => Value::Enum(value.clone()),
        InputValue::List(items) => resolve_input_list(items, pos, variable, charged)?,
        InputValue::Object(fields) => resolve_input_object(fields, pos, variable, charged)?,
    }))
}

#[inline(never)]
fn copy_of_variable(
    name: &str,
    pos: Pos,
    variable: &FindVariable<'_, '_>,
) -> Result<Option<Value>, Box<ServerError>> {
    let mut from = Source::Absent;
    let charged = variable(name, pos, &mut from)?;
    Ok(from.into_value(charged))
}

// These are apart from the scalars, which need no room for what they hold.
#[inline(never)]
fn resolve_input_list(
    items: &[InputValue],
    pos: Pos,
    variable: &FindVariable<'_, '_>,
    charged: Charged,
) -> Result<Value, Box<ServerError>> {
    let mut values = Vec::with_capacity(items.len());
    for item in items {
        // Lists still need a concrete slot value, so omitted entries become `null`.
        values.push(resolve_input_value(item, pos, variable, charged.part())?.unwrap_or_default());
    }
    Ok(Value::List(values))
}

#[inline(never)]
fn resolve_input_object(
    fields: &IndexMap<Name, InputValue>,
    pos: Pos,
    variable: &FindVariable<'_, '_>,
    charged: Charged,
) -> Result<Value, Box<ServerError>> {
    let mut values = IndexMap::with_capacity_and_hasher(fields.len(), Default::default());
    for (name, value) in fields {
        // Omit object fields whose variables were not provided.
        if let Some(value) = resolve_input_value(value, pos, variable, charged.part())? {
            values.insert(name.clone(), value);
        }
    }
    Ok(Value::Object(values))
}

impl<'a> ContextBase<'a, &'a Positioned<Field>> {
    /// The `values` are those of [`Self::values`].
    pub(crate) fn argument<'v>(
        &'v self,
        values: &'v Values<'v>,
        name: &str,
        argument: &mut Argument,
    ) -> Result<Supplied<'v>, Box<ServerError>> {
        let rules = self.input_rules();
        let arguments = &self.item.node.arguments;
        let value = self
            .query_env
            .argument(values, arguments, name, rules, argument)?;
        if argument.is_absent()
            && let Some(err) = self.spend_default(values, name)
        {
            return Err(err);
        }
        Ok(value)
    }

    /// Counts the default of an argument that is left out. There is an error if there may not
    /// be as many values. One that has no default counts for nothing here.
    #[inline]
    pub(crate) fn spend_default(
        &self,
        values: &Values<'_>,
        name: &str,
    ) -> Option<Box<ServerError>> {
        let field = self.item.node.name.node.as_str();
        let weight = self.schema_env.defaults.of_field(field, name);
        QueryEnv::spend_default(values, weight, self.item.pos)
    }

    /// The same, but the value is put into one that is absent. The `argument` has entered
    /// the rules of the schema, and can be used for one after the other.
    // Only for code that is there once.
    #[inline(always)]
    pub(crate) fn argument_into<'v>(
        &'v self,
        name: &str,
        argument: &mut Argument,
        into: &mut Supplied<'v>,
    ) -> Option<Box<ServerError>> {
        let arguments = &self.item.node.arguments;
        self.query_env
            .argument_into(arguments, name, argument, into)
    }

    /// The arguments, for one that has them as the fields of an input object.
    pub(crate) fn flat_arguments(&self) -> FlatArguments<'_> {
        FlatArguments::new(self.query_env, &self.item.node.arguments)
    }

    /// What is wrong with the value of an argument.
    #[doc(hidden)]
    pub fn arg_error<T: InputType>(&self, name: &str, err: InputValueError<T>) -> ServerError {
        let arguments = &self.item.node.arguments;
        let argument = arguments
            .iter()
            .find(|(it, _)| is_same_name(it.node.as_str(), name));
        err.into_server_error(argument.map_or(self.item.pos, |(_, value)| value.pos))
    }

    /// Whether the request has a value for an argument, which may be `null`. One that names
    /// a variable without a value does not.
    #[doc(hidden)]
    #[must_use]
    pub fn is_given(&self, name: &str) -> bool {
        self.query_env.is_given(&self.item.node.arguments, name)
    }

    #[doc(hidden)]
    pub fn param_value<T: InputType>(
        &self,
        name: &str,
        default: Option<fn() -> T>,
    ) -> ServerResult<(Pos, T)> {
        let values = self.values();
        let mut argument = Argument::new(self.item.pos);
        let value = self.argument(&values, name, &mut argument);
        argument.parse(value, default)
    }

    /// Creates a uniform interface to inspect the forthcoming selections.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use graphql_turbo::*;
    ///
    /// #[derive(SimpleObject)]
    /// struct Detail {
    ///     c: i32,
    ///     d: i32,
    /// }
    ///
    /// #[derive(SimpleObject)]
    /// struct MyObj {
    ///     a: i32,
    ///     b: i32,
    ///     detail: Detail,
    /// }
    ///
    /// struct Query;
    ///
    /// #[Object]
    /// impl Query {
    ///     async fn obj(&self, ctx: &Context<'_>) -> MyObj {
    ///         if ctx.look_ahead().field("a").exists() {
    ///             // This is a query like `obj { a }`
    ///         } else if ctx.look_ahead().field("detail").field("c").exists() {
    ///             // This is a query like `obj { detail { c } }`
    ///         } else {
    ///             // This query doesn't have `a`
    ///         }
    ///         unimplemented!()
    ///     }
    /// }
    /// ```
    pub fn look_ahead(&self) -> Lookahead<'_> {
        Lookahead::new(&self.query_env.prepared.fragments, &self.item.node, self)
    }

    /// Get the current field.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use graphql_turbo::*;
    ///
    /// #[derive(SimpleObject)]
    /// struct MyObj {
    ///     a: i32,
    ///     b: i32,
    ///     c: i32,
    /// }
    ///
    /// pub struct Query;
    ///
    /// #[Object]
    /// impl Query {
    ///     async fn obj(&self, ctx: &Context<'_>) -> MyObj {
    ///         let fields = ctx
    ///             .field()
    ///             .selection_set()
    ///             .map(|field| field.name())
    ///             .collect::<Vec<_>>();
    ///         assert_eq!(fields, vec!["a", "b", "c"]);
    ///         MyObj { a: 1, b: 2, c: 3 }
    ///     }
    /// }
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
    /// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    /// assert!(schema.execute("{ obj { a b c }}").await.is_ok());
    /// assert!(schema.execute("{ obj { a ... { b c } }}").await.is_ok());
    /// assert!(
    ///     schema
    ///         .execute("{ obj { a ... BC }} fragment BC on MyObj { b c }")
    ///         .await
    ///         .is_ok()
    /// );
    /// # });
    /// ```
    pub fn field(&self) -> SelectionField<'_> {
        SelectionField {
            fragments: &self.query_env.prepared.fragments,
            field: &self.item.node,
            context: self,
            on: None,
        }
    }
}

impl<'a> ContextBase<'a, &'a Positioned<Directive>> {
    fn argument<'v>(
        &'v self,
        values: &'v Values<'v>,
        name: &str,
        argument: &mut Argument,
    ) -> Result<Supplied<'v>, Box<ServerError>> {
        let rules = self.input_rules();
        let arguments = &self.item.node.arguments;
        let value = self
            .query_env
            .argument(values, arguments, name, rules, argument)?;
        if argument.is_absent() {
            let directive = self.item.node.name.node.as_str();
            let weight = self.schema_env.defaults.of_directive(directive, name);
            if let Some(err) = QueryEnv::spend_default(values, weight, self.item.pos) {
                return Err(err);
            }
        }
        Ok(value)
    }

    /// Whether the request has a value for an argument, which may be `null`. One that names
    /// a variable without a value does not.
    #[doc(hidden)]
    #[must_use]
    pub fn is_given(&self, name: &str) -> bool {
        self.query_env.is_given(&self.item.node.arguments, name)
    }

    #[doc(hidden)]
    pub fn param_value<T: InputType>(
        &self,
        name: &str,
        default: Option<fn() -> T>,
    ) -> ServerResult<(Pos, T)> {
        let values = self.values();
        let mut argument = Argument::new(self.item.pos);
        let value = self.argument(&values, name, &mut argument);
        argument.parse(value, default)
    }
}

/// Selection field.
#[derive(Clone, Copy)]
pub struct SelectionField<'a> {
    pub(crate) fragments: &'a IndexMap<Name, Positioned<FragmentDefinition>>,
    pub(crate) field: &'a Field,
    pub(crate) context: &'a Context<'a>,
    /// The type whose selections are asked for, or all of them.
    pub(crate) on: Option<&'a str>,
}

/// The fragments that a walk over the selections of a field went into. It goes into each
/// once, as spreads can lead to one in very many ways, and all of them to the same fields.
#[derive(Default)]
pub(crate) struct SeenFragments(HashSet<usize>);

impl SeenFragments {
    /// The fragment that is spread, the first time.
    pub(crate) fn first<'a>(
        &mut self,
        fragments: &'a IndexMap<Name, Positioned<FragmentDefinition>>,
        spread: &Positioned<FragmentSpread>,
    ) -> Option<&'a FragmentDefinition> {
        let (at, _, fragment) = fragments.get_full(&spread.node.fragment_name.node)?;
        self.0.insert(at).then_some(&fragment.node)
    }
}

/// The selections in a fragment on `condition`, if these are for objects of the
/// type that is asked for.
pub(crate) fn selected_on<'a>(
    context: &Context<'_>,
    on: Option<&str>,
    condition: Option<&Positioned<TypeCondition>>,
    selection_set: &'a Positioned<SelectionSet>,
) -> &'a [Positioned<Selection>] {
    match is_about(context, on, condition) {
        true => &selection_set.node.items,
        false => &[],
    }
}

/// Whether a fragment on `condition` is for objects of the type that is asked for.
pub(crate) fn is_about(
    context: &Context<'_>,
    on: Option<&str>,
    condition: Option<&Positioned<TypeCondition>>,
) -> bool {
    match (on, condition) {
        (Some(on), Some(condition)) => context
            .schema_env
            .registry
            .covers(&condition.node.on.node, on),
        _ => true,
    }
}

impl<'a> SelectionField<'a> {
    /// Get the name of this field.
    #[inline]
    pub fn name(&self) -> &'a str {
        self.field.name.node.as_str()
    }

    /// Get the alias of this field.
    #[inline]
    pub fn alias(&self) -> Option<&'a str> {
        self.field.alias.as_ref().map(|alias| alias.node.as_str())
    }

    /// Get the directives of this field.
    pub fn directives(&self) -> ServerResult<Vec<ConstDirective>> {
        let mut directives = Vec::with_capacity(self.field.directives.len());

        for directive in &self.field.directives {
            let directive = &directive.node;

            let mut arguments = Vec::with_capacity(directive.arguments.len());
            for (name, value) in &directive.arguments {
                // Preserve omission when exposing directive arguments through the context API.
                if let Some(resolved_value) = self.context.resolve_input_value(value)? {
                    arguments.push((name.clone(), value.position_node(resolved_value)));
                }
            }

            directives.push(ConstDirective {
                name: directive.name.clone(),
                arguments,
            });
        }

        Ok(directives)
    }

    /// Get the arguments of this field.
    pub fn arguments(&self) -> ServerResult<Vec<(Name, Value)>> {
        let mut arguments = Vec::with_capacity(self.field.arguments.len());
        for (name, value) in &self.field.arguments {
            // Preserve omission when exposing field arguments through the context API.
            if let Some(value) = self.context.resolve_input_value(value)? {
                arguments.push((name.node.clone(), value));
            }
        }
        Ok(arguments)
    }

    /// The same field with only the subfields that an object of a type has.
    /// [`Lookahead::for_type`] says which these are.
    #[must_use]
    pub fn for_type(&self, type_name: &str) -> Self {
        Self {
            fragments: self.fragments,
            field: self.field,
            context: self.context,
            on: Some(self.context.schema_env.registry.known_name(type_name)),
        }
    }

    /// [`for_type`](Self::for_type) with the name of a Rust type.
    #[must_use]
    pub fn on<T: OutputType>(&self) -> Self {
        let name: Cow<'static, str> = T::type_name();
        self.for_type(&name)
    }

    /// The selections directly below this field, with the fragments as they are in
    /// the document: which type each is on, and what is in it.
    ///
    /// [`selection_set`](Self::selection_set) goes into the fragments instead and has
    /// the fields only, each once. Here a fragment is there for each of its spreads, so
    /// going into all of them can take very many steps. After
    /// [`for_type`](Self::for_type) the fragments that are not about that type are left
    /// out here too.
    ///
    /// ```
    /// use graphql_turbo::{context::Selected, *};
    ///
    /// #[derive(SimpleObject)]
    /// struct Movie {
    ///     title: String,
    ///     minutes: i32,
    /// }
    ///
    /// struct Query;
    ///
    /// #[Object]
    /// impl Query {
    ///     async fn movies(&self, ctx: &Context<'_>) -> Vec<Movie> {
    ///         for selected in ctx.field().selections() {
    ///             match selected {
    ///                 Selected::Field(field) => assert_eq!(field.name(), "title"),
    ///                 Selected::Fragment(fragment) => {
    ///                     assert_eq!(fragment.type_condition(), Some("Movie"));
    ///                     assert_eq!(fragment.selections().count(), 1);
    ///                 }
    ///             }
    ///         }
    ///         vec![]
    ///     }
    /// }
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
    /// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    /// let query = "{ movies { title ... on Movie { minutes } } }";
    /// assert!(schema.execute(query).await.is_ok());
    /// # });
    /// ```
    pub fn selections(&self) -> impl Iterator<Item = Selected<'a>> + use<'a> {
        self.in_fragment(None, &self.field.selection_set.node.items)
            .selections()
    }

    fn in_fragment(
        &self,
        condition: Option<&'a str>,
        items: &'a [Positioned<Selection>],
    ) -> SelectedFragment<'a> {
        SelectedFragment {
            fragments: self.fragments,
            context: self.context,
            on: self.on,
            condition,
            items,
        }
    }

    /// Get all subfields of the current selection set.
    ///
    /// One in a fragment is there once, however many spreads lead to it.
    ///
    /// The field may return an interface or a union. Then these are the
    /// subfields of every type, unless [`for_type`](Self::for_type) named one.
    pub fn selection_set(&self) -> impl Iterator<Item = SelectionField<'a>> {
        let mut fields = SelectionFieldsIter {
            fragments: self.fragments,
            seen: SeenFragments::default(),
            iter: Vec::new(),
            context: self.context,
            on: self.on,
        };
        fields.enter(&self.field.selection_set.node.items);
        fields
    }
}

impl Debug for SelectionField<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        struct DebugSelectionSet<'a>(Vec<SelectionField<'a>>);

        impl Debug for DebugSelectionSet<'_> {
            fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
                f.debug_list().entries(&self.0).finish()
            }
        }

        f.debug_struct(self.name())
            .field("name", &self.name())
            .field(
                "selection_set",
                &DebugSelectionSet(self.selection_set().collect()),
            )
            .finish()
    }
}

/// One of the [`selections`](SelectionField::selections) of a field, which has an
/// example.
#[derive(Clone, Copy, Debug)]
pub enum Selected<'a> {
    /// A field.
    Field(SelectionField<'a>),
    /// An inline fragment, or the fragment that a spread names.
    Fragment(SelectedFragment<'a>),
}

/// A fragment in the [`selections`](SelectionField::selections) of a field, which has
/// an example.
#[derive(Clone, Copy)]
pub struct SelectedFragment<'a> {
    fragments: &'a IndexMap<Name, Positioned<FragmentDefinition>>,
    context: &'a Context<'a>,
    on: Option<&'a str>,
    condition: Option<&'a str>,
    items: &'a [Positioned<Selection>],
}

impl<'a> SelectedFragment<'a> {
    /// The type after `on`, which can be an interface or a union. `None` for an
    /// inline fragment without one.
    ///
    /// A fragment in another one is only for objects that both are about.
    #[must_use]
    pub fn type_condition(&self) -> Option<&'a str> {
        self.condition
    }

    /// The selections directly in the fragment.
    pub fn selections(&self) -> impl Iterator<Item = Selected<'a>> + use<'a> {
        let around = *self;
        let counters = around.context.query_env.counters();
        counters.add_looked_at(around.items.len(), around.context.limits());
        around.items.iter().filter_map(move |item| {
            let (condition, selection_set) = match &item.node {
                Selection::Field(field) => {
                    return Some(Selected::Field(SelectionField {
                        fragments: around.fragments,
                        field: &field.node,
                        context: around.context,
                        on: None,
                    }));
                }
                Selection::InlineFragment(fragment) => (
                    fragment.node.type_condition.as_ref(),
                    &fragment.node.selection_set,
                ),
                Selection::FragmentSpread(spread) => {
                    let fragment = around.fragments.get(&spread.node.fragment_name.node)?;
                    (
                        Some(&fragment.node.type_condition),
                        &fragment.node.selection_set,
                    )
                }
            };
            if !is_about(around.context, around.on, condition) {
                return None;
            }
            Some(Selected::Fragment(Self {
                condition: condition.map(|condition| condition.node.on.node.as_str()),
                items: &selection_set.node.items,
                ..around
            }))
        })
    }
}

impl Debug for SelectedFragment<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelectedFragment")
            .field("type_condition", &self.condition)
            .field("selections", &self.selections().collect::<Vec<_>>())
            .finish()
    }
}

struct SelectionFieldsIter<'a> {
    fragments: &'a IndexMap<Name, Positioned<FragmentDefinition>>,
    seen: SeenFragments,
    iter: Vec<std::slice::Iter<'a, Positioned<Selection>>>,
    context: &'a Context<'a>,
    on: Option<&'a str>,
}

impl<'a> SelectionFieldsIter<'a> {
    fn enter(&mut self, items: &'a [Positioned<Selection>]) {
        let counters = self.context.query_env.counters();
        counters.add_looked_at(items.len(), self.context.limits());
        self.iter.push(items.iter());
    }
}

impl<'a> Iterator for SelectionFieldsIter<'a> {
    type Item = SelectionField<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let it = self.iter.last_mut()?;
            let item = it.next();

            match item {
                Some(selection) => match &selection.node {
                    Selection::Field(field) => {
                        return Some(SelectionField {
                            fragments: self.fragments,
                            field: &field.node,
                            context: self.context,
                            on: None,
                        });
                    }
                    Selection::FragmentSpread(fragment_spread) => {
                        if let Some(fragment) = self.seen.first(self.fragments, fragment_spread) {
                            let selected = selected_on(
                                self.context,
                                self.on,
                                Some(&fragment.type_condition),
                                &fragment.selection_set,
                            );
                            self.enter(selected);
                        }
                    }
                    Selection::InlineFragment(inline_fragment) => {
                        let selected = selected_on(
                            self.context,
                            self.on,
                            inline_fragment.node.type_condition.as_ref(),
                            &inline_fragment.node.selection_set,
                        );
                        self.enter(selected);
                    }
                },
                None => {
                    self.iter.pop();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_same_name;

    #[test]
    fn a_name_is_the_same_only_with_all_of_its_bytes() {
        let name = "abcdefghijklmnopqrstuvwxyz";
        for len in 0..=name.len() {
            let name = &name[..len];
            assert!(is_same_name(name, &name.to_owned()), "{name}");
            for at in 0..len {
                let mut other = name.to_owned();
                other.replace_range(at..=at, "_");
                assert!(!is_same_name(name, &other), "{name} {other}");
                assert!(!is_same_name(name, &name[..at]), "{name} {at}");
                assert!(!is_same_name(&name[..at], name), "{name} {at}");
            }
        }
    }
}
