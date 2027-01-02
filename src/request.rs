// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    any::{Any, TypeId},
    fmt::{self, Debug, Formatter},
    sync::Arc,
};

use graphql_turbo_value::json::DocumentSeed;
use serde_core::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{DeserializeSeed, Error, IgnoredAny, MapAccess, SeqAccess, Visitor},
    ser::SerializeStruct,
};

use crate::http::RequestOptions;
#[cfg(feature = "incremental-delivery")]
use crate::http::Subscribed;
#[cfg(feature = "persisted-queries")]
use crate::persisted_queries::QueryHash;
use crate::{
    Data, ErrorCode, Extensions, ParseRequestError, ServerError, ServerResult, UploadValue, Value,
    Variables,
    budget::{Batch, Peers},
    error_code::wire_names,
    http::{Condition, ResponseFormat, Statuses},
    parser::{self, ItemBudget, parse_query_within, types::ExecutableDocument},
    persisted_queries::{Received, Sent},
    schema::IntrospectionMode,
    types::FileMarker,
    validation::{LimitMode, Limits, PerMode, too_many_nested_selections},
};

/// GraphQL request.
///
/// This can be deserialized from a structure of the query string, the operation
/// name and the variables. The names are all in `camelCase` (e.g.
/// `operationName`). Other names are left out. The query has to be there, unless
/// there are `extensions` that can tell which one it is.
#[non_exhaustive]
pub struct Request {
    /// The query source of the request.
    pub query: String,

    /// The operation name of the request.
    pub operation_name: Option<String>,

    /// The variables of the request.
    pub variables: Variables,

    /// Uploads sent with the request, one for each variable that is set to a
    /// file.
    pub uploads: Vec<Arc<UploadValue>>,

    /// The data of the request that can be accessed through `Context::data`.
    ///
    /// **This data is only valid for this request**
    pub data: Data,

    /// The extensions config of the request.
    ///
    /// With the feature `persisted-queries`, the hash of a persisted query is not
    /// among them: it is in `persisted_query`.
    pub extensions: Extensions,

    /// The hash that the request names its query by. It is what a client sends as
    /// the extension `persistedQuery`, if that has the right form.
    #[cfg(feature = "persisted-queries")]
    #[cfg_attr(docsrs, doc(cfg(feature = "persisted-queries")))]
    pub persisted_query: Option<QueryHash>,

    /// Boxed, as hardly any request has it.
    pub(crate) parsed_query: Option<Box<ParsedAhead>>,

    /// Sets the introspection mode for this request (defaults to
    /// [IntrospectionMode::Enabled]).
    pub introspection_mode: IntrospectionMode,

    /// Whether a mutation or a subscription is refused, as it has to be for a
    /// request that came with the HTTP method `GET`.
    /// [`parse_query_string`](crate::http::parse_query_string) sets this.
    pub queries_only: bool,

    /// Whether the client takes more than one response to a query or a mutation. Without it,
    /// what `@defer` and `@stream` leave for later is in the only one. Off by default.
    ///
    /// A subscription has events, and no parts. With this it is refused, with
    /// [`OperationNotSupported`](crate::ErrorCode::OperationNotSupported).
    ///
    /// It is for `execute_stream`. [`Schema::execute`](crate::Schema::execute) and its like
    /// give one response to each request.
    #[cfg(feature = "incremental-delivery")]
    #[cfg_attr(docsrs, doc(cfg(feature = "incremental-delivery")))]
    pub accept_parts: bool,

    /// The content type that the client accepts for the response, which the
    /// [`Response`](crate::Response) takes over.
    /// [`response_format`](crate::http::response_format) tells it.
    pub response_format: ResponseFormat,

    /// What the options of the server say of the status of the response.
    pub(crate) statuses: Statuses,

    /// What decides whether the client has the response already.
    pub(crate) condition: Condition,

    /// The others that it uses up the limits with.
    pub(crate) peers: Option<Arc<Peers>>,

    /// Hears of a subscription that came with `accept_parts`, which is not refused then.
    #[cfg(feature = "incremental-delivery")]
    pub(crate) subscribed: Option<Arc<Subscribed>>,
}

/// The document of a request that was there before a schema has the request.
#[derive(Debug)]
pub(crate) struct ParsedAhead {
    pub(crate) document: Arc<ExecutableDocument>,
    /// How many items it has.
    pub(crate) items: usize,
    /// Whether it was given to the request, which is not held to `limit_document_items` then.
    pub(crate) is_from_server: bool,
}

impl Serialize for Request {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut request = serializer.serialize_struct("Request", 4)?;
        request.serialize_field("query", &self.query)?;
        request.serialize_field("operationName", &self.operation_name)?;
        request.serialize_field("variables", &self.variables)?;
        request.serialize_field("extensions", &Sent(self))?;
        request.end()
    }
}

impl<'de> Deserialize<'de> for Request {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ReadRequest(ReadVariables::IntoMap).deserialize(deserializer)
    }
}

wire_names! {
    /// What a request is made of.
    Member;
    Query = "query",
    OperationName = "operationName",
    Variables = "variables",
    Extensions = "extensions",
}

/// Reads the variables of a request.
#[derive(Clone, Copy)]
pub(crate) enum ReadVariables<'a> {
    /// Into a map, from a deserializer of any kind.
    IntoMap,
    /// From a text of JSON, for which the seed is made. They stay as they are read.
    AsTheyAre(DocumentSeed<'a>),
}

impl ReadVariables<'_> {
    /// How to read those that come after `name`, which is where it is in the text. To keep
    /// none takes allocations, and to read them into an empty map takes none.
    #[inline]
    fn after(self, name: Option<&str>) -> Self {
        match (self, name) {
            (Self::AsTheyAre(seed), Some(name)) => {
                seed.after(name).map_or(Self::IntoMap, Self::AsTheyAre)
            }
            _ => self,
        }
    }
}

impl<'de> DeserializeSeed<'de> for ReadVariables<'_> {
    type Value = Variables;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Variables, D::Error> {
        match self {
            Self::IntoMap => Variables::deserialize(deserializer),
            Self::AsTheyAre(seed) => Variables::from_document(seed.deserialize(deserializer)?)
                .ok_or_else(|| D::Error::custom("the variables are no object")),
        }
    }
}

/// Reads the name of a member. With it comes where the name is in the text, if it is there
/// as it is.
struct ReadMember;

impl<'de> DeserializeSeed<'de> for ReadMember {
    type Value = (Option<Member>, Option<&'de str>);

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_identifier(self)
    }
}

impl<'de> Visitor<'de> for ReadMember {
    type Value = (Option<Member>, Option<&'de str>);

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("a name")
    }

    fn visit_str<E>(self, name: &str) -> Result<Self::Value, E> {
        Ok((Member::from_wire(name), None))
    }

    fn visit_borrowed_str<E>(self, name: &'de str) -> Result<Self::Value, E> {
        Ok((Member::from_wire(name), Some(name)))
    }
}

/// Reads a request.
#[derive(Clone, Copy)]
pub(crate) struct ReadRequest<'a>(pub(crate) ReadVariables<'a>);

impl ReadRequest<'_> {
    /// For each of a list of requests.
    fn of_many(self) -> Self {
        Self(match self.0 {
            ReadVariables::IntoMap => ReadVariables::IntoMap,
            ReadVariables::AsTheyAre(seed) => ReadVariables::AsTheyAre(seed.of_many()),
        })
    }

    /// Before anything of the same text is read that may be deep and is not the variables. See
    /// [`DocumentSeed::check_depth`].
    #[inline]
    pub(crate) fn check_depth<E: Error>(&self) -> Result<(), E> {
        match self.0 {
            // That is up to what reads it.
            ReadVariables::IntoMap => Ok(()),
            ReadVariables::AsTheyAre(seed) => seed.check_depth(),
        }
    }
}

impl<'de> DeserializeSeed<'de> for ReadRequest<'_> {
    type Value = Request;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Request, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for ReadRequest<'_> {
    type Value = Request;

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("a request")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Request, A::Error> {
        let mut query = None::<Option<String>>;
        let mut operation_name = None::<Option<String>>;
        let mut variables = None;
        let mut extensions = None::<Received>;
        while let Some((member, name)) = map.next_key_seed(ReadMember)? {
            match member {
                Some(Member::Query) if query.is_none() => query = Some(map.next_value()?),
                Some(Member::OperationName) if operation_name.is_none() => {
                    operation_name = Some(map.next_value()?);
                }
                Some(Member::Variables) if variables.is_none() => {
                    variables = Some(map.next_value_seed(self.0.after(name))?);
                }
                Some(Member::Extensions) if extensions.is_none() => {
                    self.check_depth()?;
                    extensions = Some(map.next_value()?);
                }
                Some(twice) => return Err(A::Error::duplicate_field(twice.as_str())),
                None => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        let query = query.flatten();
        let extensions = extensions.unwrap_or_default();
        // An extension of the schema may know the query by something else, such as
        // its hash.
        if query.is_none() && extensions.is_empty() {
            return Err(A::Error::missing_field("query"));
        }
        let mut request = Request::new(query.unwrap_or_default());
        request.operation_name = operation_name.flatten();
        request.variables = variables.unwrap_or_default();
        extensions.put_into(&mut request);
        Ok(request)
    }
}

impl Request {
    /// Create a request object with query source.
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            operation_name: None,
            variables: Variables::default(),
            uploads: Vec::default(),
            data: Data::default(),
            extensions: Default::default(),
            #[cfg(feature = "persisted-queries")]
            persisted_query: None,
            parsed_query: None,
            introspection_mode: IntrospectionMode::Enabled,
            queries_only: false,
            #[cfg(feature = "incremental-delivery")]
            accept_parts: false,
            response_format: ResponseFormat::default(),
            statuses: Statuses::default(),
            condition: Condition::default(),
            peers: None,
            #[cfg(feature = "incremental-delivery")]
            subscribed: None,
        }
    }

    /// Refuse a mutation or a subscription. See
    /// [`queries_only`](Request#structfield.queries_only).
    #[must_use]
    pub fn queries_only(mut self) -> Self {
        self.queries_only = true;
        self
    }

    /// Take what `@defer` and `@stream` leave for later in responses of its own. See
    /// [`accept_parts`](Request#structfield.accept_parts).
    #[cfg(feature = "incremental-delivery")]
    #[cfg_attr(docsrs, doc(cfg(feature = "incremental-delivery")))]
    #[must_use]
    pub fn accept_parts(mut self) -> Self {
        self.accept_parts = true;
        self
    }

    /// For whoever has room for one response only: `@defer` and `@stream` leave nothing for
    /// later then.
    #[inline]
    pub(crate) const fn take_one_response(&mut self) {
        #[cfg(feature = "incremental-delivery")]
        {
            self.accept_parts = false;
        }
    }

    /// Set the content type of the response. See
    /// [`response_format`](Request#structfield.response_format).
    #[must_use]
    pub fn response_format(self, response_format: ResponseFormat) -> Self {
        Self {
            response_format,
            ..self
        }
    }

    /// Answer with `304 Not Modified` where the client has the response already,
    /// if [`RequestOptions::conditional_get`](crate::http::RequestOptions::conditional_get)
    /// is on. This is for a request that came with the HTTP method `GET`.
    ///
    /// `headers` has the names and the values of all headers of the request, a name
    /// once for each of its values.
    #[must_use]
    pub fn conditional<'a>(
        self,
        headers: impl IntoIterator<Item = (&'a str, &'a [u8])>,
        options: &RequestOptions,
    ) -> Self {
        Self {
            condition: Condition::new(&mut headers.into_iter(), options),
            ..self
        }
    }

    /// Specify the operation name of the request.
    #[must_use]
    pub fn operation_name<T: Into<String>>(self, name: T) -> Self {
        Self {
            operation_name: Some(name.into()),
            ..self
        }
    }

    /// Name the query by its hash, as a client does that sends no text. See
    /// [`persisted_query`](Request#structfield.persisted_query).
    ///
    /// ```
    /// use graphql_turbo::{
    ///     persisted_queries::{PersistedQueries, QueryHash},
    ///     *,
    /// };
    /// # struct Query;
    /// # #[Object]
    /// # impl Query {
    /// #     async fn value(&self) -> i32 { 1 }
    /// # }
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
    /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
    ///     .persisted_queries(PersistedQueries::Automatic { store: None })
    ///     .finish()
    ///     .unwrap();
    /// let hash = QueryHash::of("{ value }");
    /// // The first request has the text too.
    /// let request = Request::new("{ value }").persisted_query(hash);
    /// assert!(schema.execute(request).await.is_ok());
    /// let request = Request::new("").persisted_query(hash);
    /// assert_eq!(schema.execute(request).await.data, value!({ "value": 1 }));
    /// # });
    /// ```
    #[cfg(feature = "persisted-queries")]
    #[cfg_attr(docsrs, doc(cfg(feature = "persisted-queries")))]
    #[must_use]
    pub fn persisted_query(self, hash: QueryHash) -> Self {
        Self {
            persisted_query: Some(hash),
            ..self
        }
    }

    /// Specify the variables.
    #[must_use]
    pub fn variables(self, variables: Variables) -> Self {
        Self { variables, ..self }
    }

    /// Insert some data for this request.
    #[must_use]
    pub fn data<D: Any + Send + Sync>(mut self, data: D) -> Self {
        self.data.insert(data);
        self
    }

    /// Disable introspection queries for this request.
    #[must_use]
    pub fn disable_introspection(mut self) -> Self {
        self.introspection_mode = IntrospectionMode::Disabled;
        self
    }

    /// Only allow introspection queries for this request.
    #[must_use]
    pub fn introspection_only(mut self) -> Self {
        self.introspection_mode = IntrospectionMode::IntrospectionOnly;
        self
    }

    /// Set which limits of the schema this request is held to. Without it the
    /// [`LimitMode`] in the data of its session counts, and then the schema's own.
    ///
    /// This is the same as a [`LimitMode`] in its [data](Request#structfield.data), so of
    /// the two the last one counts. Nothing that a client sends sets it.
    #[must_use]
    pub fn limit_mode(self, limit_mode: LimitMode) -> Self {
        self.data(limit_mode)
    }

    /// The limits that it is marked with.
    fn own_limit_mode(&self) -> Option<LimitMode> {
        let data = self.data.get(&TypeId::of::<LimitMode>())?;
        data.downcast_ref().copied()
    }

    /// Performs parsing of query ahead of execution.
    ///
    /// This effectively allows to inspect query information, before passing
    /// request to schema for execution as long as query is valid.
    ///
    /// No schema is known here, so the document can have at most as many items, and be
    /// nested as deep, as one allows that says nothing about it. A schema that allows less
    /// refuses the request once it has it. For one that allows more, parse the query with
    /// [`parse_query`](crate::parser::parse_query), and give it to
    /// [`set_parsed_query`](Request::set_parsed_query).
    pub fn parsed_query(&mut self) -> Result<&ExecutableDocument, ServerError> {
        static LIMITS: PerMode<Limits> = Limits::DEFAULT.by_mode();
        let parsed = match self.parsed_query.take() {
            Some(parsed) => parsed,
            None => {
                let limits = LIMITS.of(self.own_limit_mode().unwrap_or_default());
                let (document, items) = parse_document(&self.query, limits, None)?;
                Box::new(ParsedAhead {
                    document: Arc::new(document),
                    items,
                    is_from_server: false,
                })
            }
        };
        Ok(&self.parsed_query.insert(parsed).document)
    }

    /// Sets the parsed query into the request.
    ///
    /// This is useful special with dynamic schema when the query has been
    /// parsed ahead of time. It can reduce performance overhead of parsing
    /// the query again.
    ///
    /// It may have more items than
    /// [`limit_document_items`](crate::SchemaBuilder::limit_document_items) allows, so what
    /// parses it has to have a limit for them. They are counted here, once, as
    /// [`limit_input_values`](crate::SchemaBuilder::limit_input_values) goes by them.
    pub fn set_parsed_query(&mut self, doc: ExecutableDocument) {
        self.parsed_query = Some(Box::new(ParsedAhead {
            items: doc.count_items(),
            document: Arc::new(doc),
            is_from_server: true,
        }));
    }

    /// Set a variable to an upload value.
    ///
    /// `var_path` is a dot-separated path to the item that begins with
    /// `variables`, for example `variables.files.2.content` is equivalent
    /// to the Rust code `request.variables["files"][2]["content"]`. Several
    /// variables can share an upload.
    ///
    /// Returns whether there is a variable at the path. Without one, the upload is
    /// not in the request.
    #[must_use]
    pub fn set_upload(&mut self, var_path: &str, upload: impl Into<Arc<UploadValue>>) -> bool {
        fn variable_path<'a>(variables: &'a mut Variables, path: &str) -> Option<&'a mut Value> {
            let mut parts = path.strip_prefix("variables.")?.split('.');

            let initial = variables.get_mut(parts.next()?)?;

            parts.try_fold(initial, |current, part| match current {
                Value::List(list) => part
                    .parse::<u32>()
                    .ok()
                    .and_then(|idx| usize::try_from(idx).ok())
                    .and_then(move |idx| list.get_mut(idx)),
                Value::Object(obj) => obj.get_mut(part),
                _ => None,
            })
        }

        let variable = match variable_path(&mut self.variables, var_path) {
            Some(variable) => variable,
            None => return false,
        };
        let marker = FileMarker(self.uploads.len());
        self.uploads.push(upload.into());
        *variable = marker.to_value();
        true
    }
}

impl<T: Into<String>> From<T> for Request {
    fn from(query: T) -> Self {
        Self::new(query)
    }
}

impl Debug for Request {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        let mut request = f.debug_struct("Request");
        request
            .field("query", &self.query)
            .field("operation_name", &self.operation_name)
            .field("variables", &self.variables)
            .field("extensions", &self.extensions);
        #[cfg(feature = "persisted-queries")]
        request.field("persisted_query", &self.persisted_query);
        request.finish()
    }
}

/// Parses the document of a request, and says how many items it has. All that are parsed
/// for a batch have no more together than one may have.
pub(crate) fn parse_document(
    query: &str,
    limits: &Limits,
    batch: Option<&Batch>,
) -> ServerResult<(ExecutableDocument, usize)> {
    let read = read_document(query, limits, batch)?;
    Ok((read.document, read.items))
}

/// What there is to know of a document once it is parsed.
pub(crate) struct Read {
    pub(crate) document: ExecutableDocument,
    pub(crate) items: usize,
    /// Whether it has a `@defer` or a `@stream` somewhere.
    #[cfg(feature = "incremental-delivery")]
    pub(crate) has_later: bool,
}

/// [`parse_document`] for who asks for more of it.
pub(crate) fn read_document(
    query: &str,
    limits: &Limits,
    batch: Option<&Batch>,
) -> ServerResult<Read> {
    let limit = limits.document_items;
    let allowed = batch.map_or(limit, |batch| batch.items_left(limit));
    let mut budget = ItemBudget::new(allowed);
    let document = parse_query_within(query, &mut budget, limits.parsed_nesting());
    if let Some(batch) = batch {
        batch.add_items(allowed - budget.left());
    }
    let items = allowed - budget.left();
    match document {
        Ok(document) => Ok(Read {
            document,
            items,
            #[cfg(feature = "incremental-delivery")]
            has_later: budget.has_later(),
        }),
        Err(err @ parser::Error::TooManyItems { pos, .. }) => {
            let code = ErrorCode::TooManyDocumentItems;
            Err(limits.refuse(code, err.to_string(), Some(pos), None))
        }
        Err(parser::Error::TooManyNestedSelections { pos }) => {
            Err(too_many_nested_selections(limits, pos))
        }
        Err(err) => Err(err.into()),
    }
}

/// The document of a request that was parsed with other limits, if its `items` are no more
/// than these allow. `text` is what it was parsed from, if that is there. Only a request
/// that is refused parses it again, up to where there are too many: that is the position
/// of the error.
#[inline]
pub(crate) fn parsed_before(
    document: &Arc<ExecutableDocument>,
    items: usize,
    limits: &Limits,
    text: Option<&str>,
) -> ServerResult<Arc<ExecutableDocument>> {
    #[cold]
    fn refused(limits: &Limits, text: Option<&str>) -> ServerError {
        if let Some(Err(err)) = text.map(|text| parse_document(text, limits, None)) {
            return err;
        }
        let message = "the document has too many items";
        limits.refuse(ErrorCode::TooManyDocumentItems, message, None, None)
    }

    if items > limits.document_items {
        return Err(refused(limits, text));
    }
    Ok(document.clone())
}

/// Batch support for GraphQL requests, which is either a single query, or an
/// array of queries
///
/// **Reference:** <https://www.apollographql.com/blog/batching-client-graphql-queries-a685f5bcd41b/>
#[derive(Debug)]
#[allow(clippy::large_enum_variant)] // Request is at fault
pub enum BatchRequest {
    /// Single query
    Single(Request),

    /// Non-empty array of queries
    Batch(Vec<Request>),
}

/// Has the requests of a batch use up the limits of a schema together, as they come
/// in one body. So they are held to the same ones as well.
pub(crate) fn share_limits(requests: Vec<Request>) -> impl Iterator<Item = Request> {
    let peers = Arc::new(Peers::Batch(Batch::new(shared_limit_mode(&requests))));
    requests.into_iter().map(move |request| Request {
        peers: Some(peers.clone()),
        ..request
    })
}

/// The one mark of a batch: [`LimitMode::Strict`] if a request has it, and
/// [`LimitMode::SafeMax`] if all have it. Otherwise it is up to the schema: a request
/// without a mark is held to that one's limits, and the others with it.
fn shared_limit_mode(requests: &[Request]) -> Option<LimitMode> {
    let mut all_marked = true;
    for request in requests {
        match request.own_limit_mode() {
            Some(LimitMode::Strict) => return Some(LimitMode::Strict),
            Some(LimitMode::SafeMax) => {}
            None => all_marked = false,
        }
    }
    (all_marked && !requests.is_empty()).then_some(LimitMode::SafeMax)
}

impl BatchRequest {
    /// Attempt to convert the batch request into a single request.
    ///
    /// # Errors
    ///
    /// Fails if the batch request is a list of requests with a message saying
    /// that batch requests aren't supported.
    pub fn into_single(self) -> Result<Request, ParseRequestError> {
        match self {
            Self::Single(req) => Ok(req),
            Self::Batch(_) => Err(ParseRequestError::UnsupportedBatch),
        }
    }

    /// Returns an iterator over the requests.
    pub fn iter(&self) -> impl Iterator<Item = &Request> {
        match self {
            BatchRequest::Single(request) => {
                Box::new(std::iter::once(request)) as Box<dyn Iterator<Item = &Request>>
            }
            BatchRequest::Batch(requests) => Box::new(requests.iter()),
        }
    }

    /// Returns an iterator that allows modifying each request.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Request> {
        match self {
            BatchRequest::Single(request) => {
                Box::new(std::iter::once(request)) as Box<dyn Iterator<Item = &mut Request>>
            }
            BatchRequest::Batch(requests) => Box::new(requests.iter_mut()),
        }
    }

    /// Set the content type of the response. See
    /// [`Request::response_format`](Request#structfield.response_format).
    #[must_use]
    pub fn response_format(mut self, response_format: ResponseFormat) -> Self {
        match &mut self {
            BatchRequest::Single(request) => request.response_format = response_format,
            BatchRequest::Batch(requests) => {
                for request in requests {
                    request.response_format = response_format;
                }
            }
        }
        self
    }

    /// Specify the variables for each requests.
    #[must_use]
    pub fn variables(mut self, variables: Variables) -> Self {
        for request in self.iter_mut() {
            request.variables = variables.clone();
        }
        self
    }

    /// Insert some data for each request.
    #[must_use]
    pub fn data<D: Any + Clone + Send + Sync>(mut self, data: D) -> Self {
        for request in self.iter_mut() {
            request.data.insert(data.clone());
        }
        self
    }

    /// Set which limits of the schema each request is held to. See
    /// [`Request::limit_mode`].
    #[must_use]
    pub fn limit_mode(self, limit_mode: LimitMode) -> Self {
        self.data(limit_mode)
    }

    /// Disable introspection queries for each request.
    #[must_use]
    pub fn disable_introspection(mut self) -> Self {
        for request in self.iter_mut() {
            request.introspection_mode = IntrospectionMode::Disabled;
        }
        self
    }

    /// Only allow introspection queries for each request.
    #[must_use]
    pub fn introspection_only(mut self) -> Self {
        for request in self.iter_mut() {
            request.introspection_mode = IntrospectionMode::IntrospectionOnly;
        }
        self
    }
}

impl<'de> Deserialize<'de> for BatchRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(BatchVisitor {
            max: Some(usize::MAX),
            refusal: &mut None,
            request: ReadRequest(ReadVariables::IntoMap),
        })
    }
}

/// Reads a request or a list of them, and stops where the list is too long.
pub(crate) struct BatchVisitor<'a> {
    /// The most requests that a list can have. `None` refuses any list.
    pub(crate) max: Option<usize>,
    /// Why the list was refused. The error of a visitor is one of the JSON
    /// library, which has no place for it.
    pub(crate) refusal: &'a mut Option<ParseRequestError>,
    pub(crate) request: ReadRequest<'a>,
}

impl<'de> Visitor<'de> for BatchVisitor<'_> {
    type Value = BatchRequest;

    fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("a request or a list of requests")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<BatchRequest, A::Error> {
        self.request.visit_map(map).map(BatchRequest::Single)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<BatchRequest, A::Error> {
        let Some(max) = self.max else {
            *self.refusal = Some(ParseRequestError::UnsupportedBatch);
            return Err(A::Error::custom(""));
        };
        let one = self.request.of_many();
        let mut requests = Vec::new();
        while let Some(request) = list.next_element_seed(one)? {
            if requests.len() == max {
                *self.refusal = Some(ParseRequestError::BatchTooLarge(max));
                return Err(A::Error::custom(""));
            }
            requests.push(request);
        }
        if requests.is_empty() {
            return Err(A::Error::invalid_length(0, &"a list that is not empty"));
        }
        Ok(BatchRequest::Batch(requests))
    }
}

impl From<Request> for BatchRequest {
    fn from(r: Request) -> Self {
        BatchRequest::Single(r)
    }
}

impl From<Vec<Request>> for BatchRequest {
    fn from(r: Vec<Request>) -> Self {
        BatchRequest::Batch(r)
    }
}

#[cfg(test)]
mod tests {
    use crate::*;

    #[test]
    fn test_request() {
        let request: Request = from_value(value! ({
            "query": "{ a b c }"
        }))
        .unwrap();
        assert!(request.variables.is_empty());
        assert!(request.operation_name.is_none());
        assert_eq!(request.query, "{ a b c }");
    }

    #[test]
    fn test_request_with_operation_name() {
        let request: Request = from_value(value! ({
            "query": "{ a b c }",
            "operationName": "a"
        }))
        .unwrap();
        assert!(request.variables.is_empty());
        assert_eq!(request.operation_name.as_deref(), Some("a"));
        assert_eq!(request.query, "{ a b c }");
    }

    #[test]
    fn test_request_with_variables() {
        let request: Request = from_value(value! ({
            "query": "{ a b c }",
            "variables": {
                "v1": 100,
                "v2": [1, 2, 3],
                "v3": "str",
            }
        }))
        .unwrap();
        assert_eq!(
            request.variables.into_value(),
            value!({
                "v1": 100,
                "v2": [1, 2, 3],
                "v3": "str",
            })
        );
        assert!(request.operation_name.is_none());
        assert_eq!(request.query, "{ a b c }");
    }

    #[test]
    fn test_deserialize_request_with_empty_object_variables() {
        let request: Request = from_value(value! ({
            "query": "{ a b c }",
            "variables": {}
        }))
        .unwrap();
        assert!(request.operation_name.is_none());
        assert!(request.variables.is_empty());
    }

    #[test]
    fn test_deserialize_request_with_empty_array_variables() {
        let error: DeserializerError = from_value::<Request>(value! ({
            "query": "{ a b c }",
            "variables": []
        }))
        .unwrap_err();
        assert_eq!(error.to_string(), "invalid type: sequence, expected a map");
    }

    #[test]
    fn test_deserialize_request_with_null_variables() {
        let request: Request = from_value(value! ({
            "query": "{ a b c }",
            "variables": null
        }))
        .unwrap();
        assert!(request.operation_name.is_none());
        assert!(request.variables.is_empty());
    }

    #[test]
    fn test_batch_request_single() {
        let request: BatchRequest = from_value(value! ({
            "query": "{ a b c }"
        }))
        .unwrap();

        if let BatchRequest::Single(request) = request {
            assert!(request.variables.is_empty());
            assert!(request.operation_name.is_none());
            assert_eq!(request.query, "{ a b c }");
        } else {
            unreachable!()
        }
    }

    #[test]
    fn test_batch_request_batch() {
        let request: BatchRequest = from_value(value!([
            {
                "query": "{ a b c }"
            },
            {
                "query": "{ d e }"
            }
        ]))
        .unwrap();

        if let BatchRequest::Batch(requests) = request {
            assert!(requests[0].variables.is_empty());
            assert!(requests[0].operation_name.is_none());
            assert_eq!(requests[0].query, "{ a b c }");

            assert!(requests[1].variables.is_empty());
            assert!(requests[1].operation_name.is_none());
            assert_eq!(requests[1].query, "{ d e }");
        } else {
            unreachable!()
        }
    }
}
