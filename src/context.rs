//! Query context.

use std::{
    any::{Any, TypeId},
    fmt::{self, Debug, Display, Formatter},
    ops::Deref,
    sync::{Arc, Mutex, OnceLock},
};

use graphql_turbo_parser::types::ConstDirective;
use graphql_turbo_value::{Value as InputValue, Variables};
use rustc_hash::{FxBuildHasher, FxHashMap};
use serde::{
    Serialize,
    ser::{SerializeSeq, Serializer},
};

use crate::{
    Error, ErrorCode, InputType, InputValueError, Lookahead, Name, OneofObjectType, PathSegment,
    Pos, Positioned, Response, Result, ServerError, ServerResult, UploadValue, Value,
    document_cache::Prepared,
    error::{InputErrorParts, input_server_error},
    extensions::Extensions,
    hash::IndexMap,
    int_width::InputRules,
    parser::types::{Directive, Field, FragmentDefinition, Selection, SelectionSet},
    schema::{IntrospectionMode, SchemaEnv},
    spent::{Answer, Spent, Values},
};

/// Data related functions of the context.
pub trait DataContext<'a> {
    /// Gets the global data defined in the `Context` or `Schema`.
    ///
    /// If both `Schema` and `Query` have the same data type, the data in the
    /// `Query` is obtained.
    ///
    /// # Errors
    ///
    /// Returns a `Error` if the specified type data does not exist.
    fn data<D: Any + Send + Sync>(&self) -> Result<&'a D>;

    /// Gets the global data defined in the `Context` or `Schema`.
    ///
    /// # Panics
    ///
    /// It will panic if the specified data type does not exist.
    fn data_unchecked<D: Any + Send + Sync>(&self) -> &'a D;

    /// Gets the global data defined in the `Context` or `Schema` or `None` if
    /// the specified type data does not exist.
    fn data_opt<D: Any + Send + Sync>(&self) -> Option<&'a D>;
}

/// Schema/Context data.
///
/// This is a type map, allowing you to store anything inside it.
#[derive(Default)]
pub struct Data(FxHashMap<TypeId, Box<dyn Any + Sync + Send>>);

impl Deref for Data {
    type Target = FxHashMap<TypeId, Box<dyn Any + Sync + Send>>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Data {
    /// Insert data.
    pub fn insert<D: Any + Send + Sync>(&mut self, data: D) {
        self.insert_boxed(TypeId::of::<D>(), Box::new(data));
    }

    /// Compiled once, whatever is inserted.
    fn insert_boxed(&mut self, ty: TypeId, data: Box<dyn Any + Sync + Send>) {
        self.0.insert(ty, data);
    }

    pub(crate) fn merge(&mut self, other: Data) {
        self.0.extend(other.0);
    }
}

impl Debug for Data {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        f.debug_tuple("Data").finish()
    }
}

/// The data of a connection or a request, for all that runs for it. Most have
/// none, which takes no memory.
#[doc(hidden)]
#[derive(Clone, Default)]
pub struct SharedData(Option<Arc<Data>>);

impl Deref for SharedData {
    type Target = Data;

    fn deref(&self) -> &Data {
        static NONE: Data = Data(FxHashMap::with_hasher(FxBuildHasher));
        self.0.as_deref().unwrap_or(&NONE)
    }
}

impl From<Data> for SharedData {
    fn from(data: Data) -> Self {
        Self((!data.is_empty()).then(|| Arc::new(data)))
    }
}

impl From<Arc<Data>> for SharedData {
    fn from(data: Arc<Data>) -> Self {
        Self((!data.is_empty()).then_some(data))
    }
}

/// Context for `SelectionSet`
pub type ContextSelectionSet<'a> = ContextBase<'a, &'a Positioned<SelectionSet>>;

/// Context object for resolve field
pub type Context<'a> = ContextBase<'a, &'a Positioned<Field>>;

/// Context object for execute directive.
pub type ContextDirective<'a> = ContextBase<'a, &'a Positioned<Directive>>;

/// A segment in the path to the current query.
///
/// This is a borrowed form of [`PathSegment`](enum.PathSegment.html) used
/// during execution instead of passed back when errors occur.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(untagged)]
pub enum QueryPathSegment<'a> {
    /// We are currently resolving an element in a list.
    Index(usize),
    /// We are currently resolving a field in an object.
    Name(&'a str),
}

/// A path to the current query.
///
/// The path is stored as a kind of reverse linked list.
#[derive(Debug, Clone, Copy)]
pub struct QueryPathNode<'a> {
    /// The parent node to this, if there is one.
    pub parent: Option<&'a QueryPathNode<'a>>,

    /// The current path segment being resolved.
    pub segment: QueryPathSegment<'a>,
}

impl serde::Serialize for QueryPathNode<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(None)?;
        self.try_for_each(|segment| seq.serialize_element(segment))?;
        seq.end()
    }
}

impl Display for QueryPathNode<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let mut first = true;
        self.try_for_each(|segment| {
            if !first {
                write!(f, ".")?;
            }
            first = false;

            match segment {
                QueryPathSegment::Index(idx) => write!(f, "{}", *idx),
                QueryPathSegment::Name(name) => write!(f, "{}", name),
            }
        })
    }
}

impl<'a> QueryPathNode<'a> {
    /// Get the current field name.
    ///
    /// This traverses all the parents of the node until it finds one that is a
    /// field name.
    pub fn field_name(&self) -> &str {
        std::iter::once(self)
            .chain(self.parents())
            .find_map(|node| match node.segment {
                QueryPathSegment::Name(name) => Some(name),
                QueryPathSegment::Index(_) => None,
            })
            .unwrap()
    }

    /// Get the path represented by `Vec<String>`; numbers will be stringified.
    #[must_use]
    pub fn to_string_vec(self) -> Vec<String> {
        let mut res = Vec::new();
        self.for_each(|s| {
            res.push(match s {
                QueryPathSegment::Name(name) => (*name).to_string(),
                QueryPathSegment::Index(idx) => idx.to_string(),
            });
        });
        res
    }

    /// Iterate over the parents of the node.
    pub fn parents(&self) -> Parents<'_> {
        Parents(self)
    }

    pub(crate) fn for_each<F: FnMut(&QueryPathSegment<'a>)>(&self, mut f: F) {
        let _ = self.try_for_each::<std::convert::Infallible, _>(|segment| {
            f(segment);
            Ok(())
        });
    }

    pub(crate) fn try_for_each<E, F: FnMut(&QueryPathSegment<'a>) -> Result<(), E>>(
        &self,
        mut f: F,
    ) -> Result<(), E> {
        self.try_for_each_ref(&mut f)
    }

    fn try_for_each_ref<E, F: FnMut(&QueryPathSegment<'a>) -> Result<(), E>>(
        &self,
        f: &mut F,
    ) -> Result<(), E> {
        if let Some(parent) = &self.parent {
            parent.try_for_each_ref(f)?;
        }
        f(&self.segment)
    }
}

/// An iterator over the parents of a
/// [`QueryPathNode`](struct.QueryPathNode.html).
#[derive(Debug, Clone)]
pub struct Parents<'a>(&'a QueryPathNode<'a>);

impl<'a> Parents<'a> {
    /// Get the current query path node, which the next call to `next` will get
    /// the parents of.
    #[must_use]
    pub fn current(&self) -> &'a QueryPathNode<'a> {
        self.0
    }
}

impl<'a> Iterator for Parents<'a> {
    type Item = &'a QueryPathNode<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let parent = self.0.parent;
        if let Some(parent) = parent {
            self.0 = parent;
        }
        parent
    }
}

impl std::iter::FusedIterator for Parents<'_> {}

/// Query context.
///
/// **This type is not stable and should not be used directly.**
#[derive(Clone)]
pub struct ContextBase<'a, T> {
    /// The current path node being resolved.
    pub path_node: Option<QueryPathNode<'a>>,
    /// If `true` means the current field is for introspection.
    pub(crate) is_for_introspection: bool,
    #[doc(hidden)]
    pub item: T,
    #[doc(hidden)]
    pub schema_env: &'a SchemaEnv,
    #[doc(hidden)]
    pub query_env: &'a QueryEnv,
    #[doc(hidden)]
    pub execute_data: Option<&'a Data>,
}

#[doc(hidden)]
pub struct QueryEnvInner {
    pub extensions: Extensions,
    pub variables: Variables,
    pub prepared: Prepared,
    pub uploads: Vec<Arc<UploadValue>>,
    /// Most requests set none, and then there is nothing to lock.
    pub http_headers: OnceLock<Box<Mutex<http::HeaderMap>>>,
    pub introspection_mode: IntrospectionMode,
    /// How many errors of fields there may be.
    pub(crate) max_errors: usize,
    /// See [`Values`].
    pub(crate) max_values: usize,
    pub(crate) answer: Answer,
    /// What the other requests of the same batch use up as well.
    pub(crate) batch: Option<Arc<Spent>>,
}

#[doc(hidden)]
#[derive(Clone)]
pub struct QueryEnv(Arc<QueryEnvInner>, Option<Arc<Answer>>);

impl Deref for QueryEnv {
    type Target = QueryEnvInner;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl QueryEnvInner {
    /// The headers that the resolvers set, which are the ones of the response.
    pub(crate) fn take_http_headers(&self) -> http::HeaderMap {
        self.http_headers
            .get()
            .map(|headers| std::mem::take(&mut *headers.lock().unwrap()))
            .unwrap_or_default()
    }
}

impl QueryEnv {
    #[doc(hidden)]
    pub fn new(inner: QueryEnvInner) -> QueryEnv {
        QueryEnv(Arc::new(inner), None)
    }

    // Share request metadata/uploads, but never another event's completion errors,
    // or what it used up.
    pub(crate) fn with_fresh_answer(&self) -> Self {
        let answer = Answer::for_event(&self.0.answer);
        Self(self.0.clone(), Some(Arc::new(answer)))
    }

    /// Has the same environment for the next event. Nothing of the last one is there
    /// any more: its context was borrowed from here.
    pub(crate) fn restart_answer(&self) {
        self.answer().restart();
    }

    fn answer(&self) -> &Answer {
        self.1.as_deref().unwrap_or(&self.0.answer)
    }

    /// Where it is counted what is used up.
    fn spent(&self) -> &Spent {
        match (&self.1, &self.0.batch) {
            (Some(answer), _) => &answer.spent,
            (None, Some(batch)) => batch,
            (None, None) => &self.0.answer.spent,
        }
    }

    pub(crate) fn add_error(&self, error: ServerError) {
        let limit = self.0.max_errors;
        self.answer().add_error(self.spent(), limit, error);
    }

    /// Moves the errors of the fields to the response.
    pub(crate) fn finish(&self, response: &mut Response) {
        let limit = self.0.max_errors;
        self.answer().finish(response, limit, &self.0.prepared);
    }

    #[doc(hidden)]
    pub fn create_context<'a, T>(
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
    #[doc(hidden)]
    pub fn with_field(
        &'a self,
        field: &'a Positioned<Field>,
    ) -> ContextBase<'a, &'a Positioned<Field>> {
        ContextBase {
            path_node: Some(QueryPathNode {
                parent: self.path_node.as_ref(),
                segment: QueryPathSegment::Name(&field.node.response_key().node),
            }),
            is_for_introspection: self.is_for_introspection,
            item: field,
            schema_env: self.schema_env,
            query_env: self.query_env,
            execute_data: self.execute_data,
        }
    }

    // Out of line: every field's resolver calls these two, and inlining them
    // costs more code than the calls do.
    #[doc(hidden)]
    #[inline(never)]
    pub fn with_selection_set(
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

    #[doc(hidden)]
    #[cold]
    #[inline(never)]
    pub fn set_error_path(&self, error: ServerError) -> ServerError {
        if let Some(node) = self.path_node {
            let mut path = Vec::new();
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
                None => self.schema_env.data.0.get(&ty)?,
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
        self.query_env
            .http_headers
            .get()
            .is_some_and(|headers| headers.lock().unwrap().contains_key(key))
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
            self.query_env
                .http_headers
                .get_or_init(Default::default)
                .lock()
                .unwrap()
                .insert(name, value)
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
            self.query_env
                .http_headers
                .get_or_init(Default::default)
                .lock()
                .unwrap()
                .append(name, value)
        } else {
            false
        }
    }

    pub(crate) fn resolve_input_value(
        &self,
        value: &Positioned<InputValue>,
    ) -> ServerResult<Option<Value>> {
        self.query_env.resolve_input_value(value)
    }

    #[doc(hidden)]
    #[must_use]
    pub fn with_index(&'a self, idx: usize) -> ContextBase<'a, T>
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

type Arguments = [(Positioned<Name>, Positioned<InputValue>)];

/// An argument that is not parsed yet. Generated code asks for arguments of a lot
/// of types, and only [`arg`](crate::resolver_utils::arg) is compiled for each. It is long if it
/// moves something out of `self`, as the compiler then notes what is left to drop.
pub(crate) struct Argument {
    pos: Pos,
    /// `None` if the query, or the variable it names, leaves it out.
    value: Option<Value>,
    /// Whether the default of the argument stands for it.
    is_absent: bool,
    /// Why there is no value.
    err: Option<Box<ServerError>>,
    rules: InputRules,
    /// The rules that were those of this thread before the value was parsed.
    before: Option<InputRules>,
}

impl Drop for Argument {
    fn drop(&mut self) {
        if let Some(before) = self.before {
            before.enter();
        }
    }
}

impl Argument {
    pub(crate) fn new(pos: Pos, value: ServerResult<Option<Value>>, rules: InputRules) -> Self {
        let (value, err) = match value {
            Ok(value) => (value, None),
            Err(err) => (None, Some(Box::new(err))),
        };
        Self {
            pos,
            value,
            is_absent: false,
            err,
            rules,
            before: None,
        }
    }

    /// The value to parse. The rules of the schema are those of this thread until
    /// this is dropped. The default ones are there already, and asking for them
    /// takes less than the variable of a thread.
    pub(crate) fn take(&mut self) -> Option<Value> {
        if self.rules != InputRules::DEFAULT {
            self.before = Some(self.rules.enter());
        }
        self.value.take()
    }

    pub(crate) const fn is_absent(&self) -> bool {
        self.is_absent
    }

    /// Why there is no value to parse.
    #[inline]
    pub(crate) fn failed(&mut self) -> Option<Box<ServerError>> {
        self.err.take()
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

    /// The value that a query gives for an argument, if it names the argument.
    pub(crate) fn find<'v>(
        value: Option<&Positioned<InputValue>>,
        variable: &FindVariable<'_>,
        values: impl FnOnce() -> Values<'v>,
        rules: InputRules,
    ) -> Self {
        let mut argument = match value {
            Some(value) => {
                // As in `read_input_value`, which would be one more call.
                let read = if is_one_value(&value.node) {
                    resolve_input_value(value.node.clone(), value.pos, variable)
                } else {
                    let values = values();
                    if values.spend_literal(&value.node) {
                        resolve_input_value(value.node.clone(), value.pos, variable)
                    } else {
                        Err(values.error(Some(value.pos)))
                    }
                };
                Self::new(value.pos, read, rules)
            }
            None => Self::new(Pos::default(), Ok(None), rules),
        };
        argument.is_absent = argument.value.is_none() && argument.err.is_none();
        argument
    }

    pub(crate) fn parse<T: InputType>(
        mut self,
        default: Option<fn() -> T>,
    ) -> ServerResult<(Pos, T)> {
        if self.is_absent
            && let Some(default) = default
        {
            return Ok((self.pos, default()));
        }
        if let Some(err) = self.failed() {
            return Err(*err);
        }
        match T::parse(self.take()) {
            Ok(value) => Ok((self.pos, value)),
            Err(err) => Err(*self.refused(err.parts)),
        }
    }
}

impl QueryEnv {
    fn argument(&self, arguments: &Arguments, name: &str, rules: InputRules) -> Argument {
        let value = arguments
            .iter()
            .find(|(it, _)| it.node.as_str() == name)
            .map(|(_, value)| value);
        let variable = |name: &str, pos| self.var_value(name, pos);
        Argument::find(value, &variable, || self.values(), rules)
    }

    /// All arguments as one object.
    fn arguments_as_object(&self, arguments: &Arguments) -> ServerResult<Option<Value>> {
        let mut object = IndexMap::default();
        for (name, value) in arguments {
            // Skip omitted variable-backed arguments so input objects can observe
            // `Undefined`.
            if let Some(value) = self.resolve_input_value(value)? {
                object.insert(name.node.clone(), value);
            }
        }
        Ok(Some(Value::Object(object)))
    }

    fn var_value(&self, name: &str, pos: Pos) -> ServerResult<Option<Value>> {
        let def = self.prepared.variable(name).ok_or_else(|| {
            ServerError::coded(
                ErrorCode::BadUserInput,
                format!("Variable {} is not defined.", crate::echo(&name)),
                Some(pos),
            )
        })?;

        // Preserve omitted variables as `None`; only explicit variable defaults become
        // values.
        let value = self
            .variables
            .get(&def.node.name.node)
            .or_else(|| def.node.default_value.as_ref().map(|value| &value.node));
        if let Some(value) = value {
            let values = self.values();
            if !values.spend(value) {
                return Err(values.error(Some(pos)));
            }
        }
        Ok(value.cloned())
    }

    #[inline]
    fn values(&self) -> Values<'_> {
        // Those of a batch are counted when it starts.
        let variables = (self.1.is_some() || self.0.batch.is_none()).then_some(&self.variables);
        Values::new(self.spent(), self.0.max_values, variables)
    }

    fn resolve_input_value(&self, value: &Positioned<InputValue>) -> ServerResult<Option<Value>> {
        read_input_value(value, self.values(), &|name, pos| self.var_value(name, pos))
    }
}

/// Gives the value of a variable, `None` if the request leaves it out.
type FindVariable<'a> = dyn Fn(&str, Pos) -> ServerResult<Option<Value>> + 'a;

/// Whether it is not worth counting whatever it is, without its variables.
fn is_one_value(value: &InputValue) -> bool {
    !matches!(
        value,
        InputValue::String(_) | InputValue::List(_) | InputValue::Object(_)
    )
}

fn read_input_value(
    value: &Positioned<InputValue>,
    values: Values<'_>,
    variable: &FindVariable<'_>,
) -> ServerResult<Option<Value>> {
    if !values.spend_literal(&value.node) {
        return Err(values.error(Some(value.pos)));
    }
    resolve_input_value(value.node.clone(), value.pos, variable)
}

fn resolve_input_value(
    value: InputValue,
    pos: Pos,
    variable: &FindVariable<'_>,
) -> ServerResult<Option<Value>> {
    Ok(match value {
        InputValue::Variable(name) => variable(&name, pos)?,
        InputValue::Null => Some(Value::Null),
        InputValue::Number(num) => Some(Value::Number(num)),
        InputValue::String(value) => Some(Value::String(value)),
        InputValue::Boolean(value) => Some(Value::Boolean(value)),
        InputValue::Binary(value) => Some(Value::Binary(value)),
        InputValue::Enum(value) => Some(Value::Enum(value)),
        InputValue::List(items) => {
            let mut resolved_items = Vec::with_capacity(items.len());
            for item in items {
                // Lists still need a concrete slot value, so omitted entries become `null`.
                resolved_items
                    .push(resolve_input_value(item, pos, variable)?.unwrap_or(Value::Null));
            }
            Some(Value::List(resolved_items))
        }
        InputValue::Object(object) => {
            let mut resolved_object =
                IndexMap::with_capacity_and_hasher(object.len(), Default::default());
            for (name, value) in object {
                // Omit object fields whose variables were not provided.
                if let Some(value) = resolve_input_value(value, pos, variable)? {
                    resolved_object.insert(name, value);
                }
            }
            Some(Value::Object(resolved_object))
        }
    })
}

impl<'a> ContextBase<'a, &'a Positioned<Field>> {
    pub(crate) fn argument(&self, name: &str) -> Argument {
        let rules = self.schema_env.registry.input;
        self.query_env
            .argument(&self.item.node.arguments, name, rules)
    }

    /// What is wrong with the value of an argument.
    #[doc(hidden)]
    pub fn arg_error<T: InputType>(&self, name: &str, err: InputValueError<T>) -> ServerError {
        let arguments = &self.item.node.arguments;
        let argument = arguments.iter().find(|(it, _)| it.node.as_str() == name);
        err.into_server_error(argument.map(|(_, value)| value.pos).unwrap_or_default())
    }

    #[doc(hidden)]
    pub fn param_value<T: InputType>(
        &self,
        name: &str,
        default: Option<fn() -> T>,
    ) -> ServerResult<(Pos, T)> {
        self.argument(name).parse(default)
    }

    #[doc(hidden)]
    pub fn oneof_param_value<T: OneofObjectType>(&self) -> ServerResult<(Pos, T)> {
        let object = self
            .query_env
            .arguments_as_object(&self.item.node.arguments);
        Argument::new(self.item.pos, object, self.schema_env.registry.input).parse(None)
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
        }
    }
}

impl<'a> ContextBase<'a, &'a Positioned<Directive>> {
    fn argument(&self, name: &str) -> Argument {
        let rules = self.schema_env.registry.input;
        self.query_env
            .argument(&self.item.node.arguments, name, rules)
    }

    #[doc(hidden)]
    pub fn param_value<T: InputType>(
        &self,
        name: &str,
        default: Option<fn() -> T>,
    ) -> ServerResult<(Pos, T)> {
        self.argument(name).parse(default)
    }
}

/// Selection field.
#[derive(Clone, Copy)]
pub struct SelectionField<'a> {
    pub(crate) fragments: &'a IndexMap<Name, Positioned<FragmentDefinition>>,
    pub(crate) field: &'a Field,
    pub(crate) context: &'a Context<'a>,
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

    /// Get all subfields of the current selection set.
    pub fn selection_set(&self) -> impl Iterator<Item = SelectionField<'a>> {
        SelectionFieldsIter {
            fragments: self.fragments,
            iter: vec![self.field.selection_set.node.items.iter()],
            context: self.context,
        }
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

struct SelectionFieldsIter<'a> {
    fragments: &'a IndexMap<Name, Positioned<FragmentDefinition>>,
    iter: Vec<std::slice::Iter<'a, Positioned<Selection>>>,
    context: &'a Context<'a>,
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
                        });
                    }
                    Selection::FragmentSpread(fragment_spread) => {
                        if let Some(fragment) =
                            self.fragments.get(&fragment_spread.node.fragment_name.node)
                        {
                            self.iter
                                .push(fragment.node.selection_set.node.items.iter());
                        }
                    }
                    Selection::InlineFragment(inline_fragment) => {
                        self.iter
                            .push(inline_fragment.node.selection_set.node.items.iter());
                    }
                },
                None => {
                    self.iter.pop();
                }
            }
        }
    }
}
