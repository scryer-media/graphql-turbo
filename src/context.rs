//! Query context.

use std::{
    any::{Any, TypeId},
    fmt::{self, Debug, Display, Formatter},
    ops::Deref,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
};

use graphql_turbo_parser::types::ConstDirective;
use graphql_turbo_value::{Value as InputValue, Variables};
use rustc_hash::{FxBuildHasher, FxHashMap};
use serde_core::{
    Serialize,
    ser::{SerializeSeq, Serializer},
};

use crate::{
    Error, ErrorCode, InputType, InputValueError, Lookahead, Name, OneofObjectType, PathSegment,
    Pos, Positioned, Result, ServerError, ServerResult, UploadValue, Value,
    document_cache::Prepared,
    error::{InputErrorParts, input_server_error},
    extensions::Extensions,
    hash::IndexMap,
    int_width::InputRules,
    introspection::KnownSchema,
    parser::types::{Directive, Field, FragmentDefinition, Selection, SelectionSet},
    schema::{IntrospectionMode, SchemaEnv},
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
        self.0.insert(TypeId::of::<D>(), Box::new(data));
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
#[derive(Debug, Clone, Copy)]
pub enum QueryPathSegment<'a> {
    /// We are currently resolving an element in a list.
    Index(usize),
    /// We are currently resolving a field in an object.
    Name(&'a str),
}

impl Serialize for QueryPathSegment<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Index(index) => index.serialize(serializer),
            Self::Name(name) => serializer.serialize_str(name),
        }
    }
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

impl Serialize for QueryPathNode<'_> {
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

/// What few requests have. The state of all others has a pointer less for each.
#[doc(hidden)]
#[derive(Default)]
pub struct Seldom {
    /// Where the `__schema` of the query is, if it is always the same.
    known_schema: Option<Arc<KnownSchema>>,
    uploads: Vec<Arc<UploadValue>>,
}

impl Seldom {
    /// `None` if the request has nothing of it.
    pub(crate) fn new(
        known_schema: Option<Arc<KnownSchema>>,
        uploads: Vec<Arc<UploadValue>>,
    ) -> Option<Box<Self>> {
        (known_schema.is_some() || !uploads.is_empty()).then(|| {
            Box::new(Self {
                known_schema,
                uploads,
            })
        })
    }
}

#[doc(hidden)]
pub struct QueryEnvInner {
    pub extensions: Extensions,
    pub variables: Variables,
    pub prepared: Prepared,
    pub seldom: Option<Box<Seldom>>,
    pub http_headers: Rare<Option<Box<http::HeaderMap>>>,
    pub introspection_mode: IntrospectionMode,
    pub errors: Rare<Vec<ServerError>>,
}

/// What most requests have nothing of. Until there is something, nobody locks it,
/// and on some systems a lock takes memory of its own.
#[doc(hidden)]
#[derive(Default)]
pub struct Rare<T>(OnceLock<Mutex<T>>);

impl<T: Default> Rare<T> {
    /// To change it.
    pub(crate) fn lock(&self) -> MutexGuard<'_, T> {
        self.0.get_or_init(Mutex::default).lock().unwrap()
    }

    /// To read it, if there ever was anything.
    pub(crate) fn get(&self) -> Option<MutexGuard<'_, T>> {
        self.0.get().map(|it| it.lock().unwrap())
    }

    pub(crate) fn take(&self) -> T {
        self.get()
            .map_or_else(T::default, |mut it| std::mem::take(&mut *it))
    }
}

#[doc(hidden)]
#[derive(Clone)]
pub struct QueryEnv(Arc<QueryEnvInner>, Option<Arc<Rare<Vec<ServerError>>>>);

impl QueryEnvInner {
    pub(crate) fn known_schema(&self) -> Option<&KnownSchema> {
        self.seldom.as_deref()?.known_schema.as_deref()
    }

    pub(crate) fn uploads(&self) -> &[Arc<UploadValue>] {
        self.seldom.as_deref().map_or(&[], |seldom| &seldom.uploads)
    }
}

impl Deref for QueryEnv {
    type Target = QueryEnvInner;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl QueryEnvInner {
    /// The headers that the resolvers set, which are the ones of the response.
    pub(crate) fn take_http_headers(&self) -> http::HeaderMap {
        let headers = self.http_headers.take();
        headers.map_or_else(Default::default, |headers| *headers)
    }
}

impl QueryEnv {
    #[doc(hidden)]
    pub fn new(inner: QueryEnvInner) -> QueryEnv {
        QueryEnv(Arc::new(inner), None)
    }

    // Share request metadata/uploads, but never another event's completion errors.
    pub(crate) fn with_fresh_errors(&self) -> Self {
        Self(self.0.clone(), Some(Arc::default()))
    }

    pub(crate) fn errors(&self) -> &Rare<Vec<ServerError>> {
        self.1.as_deref().unwrap_or(&self.0.errors)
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
        self.query_env.errors().lock().push(error);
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
            .as_ref()
            .and_then(|headers| headers.as_ref())
            .is_some_and(|headers| headers.contains_key(key))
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
                .lock()
                .get_or_insert_default()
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
                .lock()
                .get_or_insert_default()
                .append(name, value)
        } else {
            false
        }
    }

    pub(crate) fn resolve_input_value(
        &self,
        value: &Positioned<InputValue>,
    ) -> ServerResult<Option<Value>> {
        self.query_env
            .resolve_input_value(&value.node, value.pos)
            .map_err(|err| *err)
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

/// Whether two names are the same. Most are short, and a call to compare them takes
/// longer than that does. Two parts of a name that has 4 to 16 bytes are all of it,
/// though some of it may be in both.
#[inline]
pub(crate) fn is_same_name(name: &str, other: &str) -> bool {
    let (name, other) = (name.as_bytes(), other.as_bytes());
    if name.len() != other.len() {
        return false;
    }
    match name.len() {
        0..4 => name.iter().zip(other).all(|(one, two)| one == two),
        4..8 => {
            name.first_chunk::<4>() == other.first_chunk()
                && name.last_chunk::<4>() == other.last_chunk()
        }
        8..=16 => {
            name.first_chunk::<8>() == other.first_chunk()
                && name.last_chunk::<8>() == other.last_chunk()
        }
        _ => name == other,
    }
}

/// Up to how many fields of an input object are found sooner one after the other
/// than by a hash of the name.
const FEW_FIELDS: usize = 8;

/// Where the field of an input object is.
#[inline]
pub(crate) fn position_of_field<V>(fields: &IndexMap<Name, V>, name: &str) -> Option<usize> {
    if fields.len() > FEW_FIELDS {
        return fields.get_index_of(name);
    }
    fields.keys().position(|key| is_same_name(key, name))
}

/// The field of an input object.
#[inline]
pub(crate) fn find_field<'f, V>(fields: &'f IndexMap<Name, V>, name: &str) -> Option<&'f V> {
    let (_, value) = fields.get_index(position_of_field(fields, name)?)?;
    Some(value)
}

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
    pub(crate) fn enter(&mut self, rules: InputRules) {
        if rules != InputRules::DEFAULT {
            self.before = Some(rules.enter());
        }
    }

    /// The value that a query gives for an argument, `None` if it leaves it out.
    #[inline]
    pub(crate) fn find(
        &mut self,
        value: Option<&Positioned<InputValue>>,
        variable: &FindVariable<'_>,
        rules: InputRules,
    ) -> Result<Option<Value>, Box<ServerError>> {
        self.enter(rules);
        let Some(value) = value else {
            self.is_absent = true;
            return Ok(None);
        };
        self.pos = value.pos;
        let value = resolve_input_value(&value.node, value.pos, variable);
        self.is_absent = matches!(value, Ok(None));
        value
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
        value: Result<Option<Value>, Box<ServerError>>,
        default: Option<fn() -> T>,
    ) -> ServerResult<(Pos, T)> {
        if self.is_absent
            && let Some(default) = default
        {
            return Ok((self.pos, default()));
        }
        match value {
            Ok(value) => match T::parse(value) {
                Ok(value) => Ok((self.pos, value)),
                Err(err) => Err(*self.refused(err.parts)),
            },
            Err(err) => Err(*err),
        }
    }
}

impl QueryEnv {
    /// The value that a query gives for an argument, `None` if it leaves it out.
    fn argument(
        &self,
        arguments: &Arguments,
        name: &str,
        rules: InputRules,
        argument: &mut Argument,
    ) -> Result<Option<Value>, Box<ServerError>> {
        let value = arguments
            .iter()
            .find(|(it, _)| is_same_name(it.node.as_str(), name))
            .map(|(_, value)| value);
        argument.find(value, &|name, pos| self.var_value(name, pos), rules)
    }

    /// All arguments as one object.
    fn arguments_as_object(
        &self,
        arguments: &Arguments,
    ) -> Result<Option<Value>, Box<ServerError>> {
        let mut object = IndexMap::default();
        for (name, value) in arguments {
            // Skip omitted variable-backed arguments so input objects can observe
            // `Undefined`.
            if let Some(value) = self.resolve_input_value(&value.node, value.pos)? {
                object.insert(name.node.clone(), value);
            }
        }
        Ok(Some(Value::Object(object)))
    }

    /// The value of a variable, `None` if the request leaves it out.
    fn var_value(&self, name: &str, pos: Pos) -> Result<Option<Value>, Box<ServerError>> {
        let Some(def) = self.prepared.variable(name) else {
            return Err(Box::new(ServerError::coded(
                ErrorCode::BadUserInput,
                format!("Variable {} is not defined.", crate::echo(&name)),
                Some(pos),
            )));
        };

        // Preserve omitted variables as `None`; only explicit variable defaults become
        // values.
        Ok(self
            .variables
            .get(&def.node.name.node)
            .or_else(|| def.node.default_value.as_ref().map(|value| &value.node))
            .cloned())
    }

    fn resolve_input_value(
        &self,
        value: &InputValue,
        pos: Pos,
    ) -> Result<Option<Value>, Box<ServerError>> {
        resolve_input_value(value, pos, &|name, pos| self.var_value(name, pos))
    }
}

/// Gives the value of a variable, `None` if the request leaves it out.
type FindVariable<'a> = dyn Fn(&str, Pos) -> Result<Option<Value>, Box<ServerError>> + 'a;

/// A copy of the value, with those of the variables in it.
fn resolve_input_value(
    value: &InputValue,
    pos: Pos,
    variable: &FindVariable<'_>,
) -> Result<Option<Value>, Box<ServerError>> {
    Ok(Some(match value {
        InputValue::Variable(name) => return variable(name, pos),
        InputValue::Null => Value::Null,
        InputValue::Number(value) => Value::Number(value.clone()),
        InputValue::String(value) => Value::String(value.clone()),
        InputValue::Boolean(value) => Value::Boolean(*value),
        InputValue::Binary(value) => Value::Binary(value.clone()),
        InputValue::Enum(value) => Value::Enum(value.clone()),
        InputValue::List(items) => resolve_input_list(items, pos, variable)?,
        InputValue::Object(fields) => resolve_input_object(fields, pos, variable)?,
    }))
}

// These are apart from the scalars, which need no room for what they hold.
#[inline(never)]
fn resolve_input_list(
    items: &[InputValue],
    pos: Pos,
    variable: &FindVariable<'_>,
) -> Result<Value, Box<ServerError>> {
    let mut values = Vec::with_capacity(items.len());
    for item in items {
        // Lists still need a concrete slot value, so omitted entries become `null`.
        values.push(resolve_input_value(item, pos, variable)?.unwrap_or_default());
    }
    Ok(Value::List(values))
}

#[inline(never)]
fn resolve_input_object(
    fields: &IndexMap<Name, InputValue>,
    pos: Pos,
    variable: &FindVariable<'_>,
) -> Result<Value, Box<ServerError>> {
    let mut values = IndexMap::with_capacity_and_hasher(fields.len(), Default::default());
    for (name, value) in fields {
        // Omit object fields whose variables were not provided.
        if let Some(value) = resolve_input_value(value, pos, variable)? {
            values.insert(name.clone(), value);
        }
    }
    Ok(Value::Object(values))
}

impl<'a> ContextBase<'a, &'a Positioned<Field>> {
    pub(crate) fn argument(
        &self,
        name: &str,
        argument: &mut Argument,
    ) -> Result<Option<Value>, Box<ServerError>> {
        let rules = self.schema_env.registry.input;
        self.query_env
            .argument(&self.item.node.arguments, name, rules, argument)
    }

    /// What is wrong with the value of an argument.
    #[doc(hidden)]
    pub fn arg_error<T: InputType>(&self, name: &str, err: InputValueError<T>) -> ServerError {
        let arguments = &self.item.node.arguments;
        let argument = arguments
            .iter()
            .find(|(it, _)| is_same_name(it.node.as_str(), name));
        err.into_server_error(argument.map(|(_, value)| value.pos).unwrap_or_default())
    }

    #[doc(hidden)]
    pub fn param_value<T: InputType>(
        &self,
        name: &str,
        default: Option<fn() -> T>,
    ) -> ServerResult<(Pos, T)> {
        let mut argument = Argument::default();
        let value = self.argument(name, &mut argument);
        argument.parse(value, default)
    }

    #[doc(hidden)]
    pub fn oneof_param_value<T: OneofObjectType>(&self) -> ServerResult<(Pos, T)> {
        let object = self
            .query_env
            .arguments_as_object(&self.item.node.arguments);
        let mut argument = Argument::new(self.item.pos);
        argument.enter(self.schema_env.registry.input);
        argument.parse(object, None)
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
    fn argument(
        &self,
        name: &str,
        argument: &mut Argument,
    ) -> Result<Option<Value>, Box<ServerError>> {
        let rules = self.schema_env.registry.input;
        self.query_env
            .argument(&self.item.node.arguments, name, rules, argument)
    }

    #[doc(hidden)]
    pub fn param_value<T: InputType>(
        &self,
        name: &str,
        default: Option<fn() -> T>,
    ) -> ServerResult<(Pos, T)> {
        let mut argument = Argument::default();
        let value = self.argument(name, &mut argument);
        argument.parse(value, default)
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
