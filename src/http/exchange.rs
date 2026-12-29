// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! From an HTTP request to its response, for all integrations.

use std::{future::Future, io, sync::Arc};

use bytes::Bytes;
use futures_util::{
    StreamExt, TryStreamExt, future,
    stream::{self, BoxStream},
};
use http::{
    HeaderMap, HeaderValue,
    header::{CACHE_CONTROL, CONTENT_TYPE, VARY},
};

use super::{
    HttpResponse, JsonBody, MultipartResponseOptions, RequestOptions, RequestRefusal,
    RequestSource, ResponseFormat,
    accept::{Form, form},
    check_request,
    multipart_response::Runtime,
    multipart_subscribe::{EVENTS, MIXED_CONTENT_TYPE, events},
    parse_query_string, receive_batch_body,
    request_options::{BodyType, text},
    response_format,
    rest_of_body::{RestOfBody, limit},
};
use crate::{
    AnyExecutor, BatchRequest, BatchResponse, Data, Executor, ParseRequestError, Request, Response,
    runtime::{Spawn, Timer},
};

/// What an HTTP request has before its body, in the types of no server.
#[derive(Clone, Debug)]
pub struct RequestHead<'a, H> {
    /// The method, like `POST`.
    pub method: &'a str,
    /// What the URI has after the `?`, or nothing.
    pub query: &'a str,
    /// The host and the port of the URI, if it has them. A request with HTTP/2 does.
    pub authority: Option<&'a str>,
    /// All headers.
    pub headers: H,
}

/// The headers of an HTTP request.
pub trait RequestHeaders {
    /// The names and the values, a name once for each of its values.
    fn iter(&self) -> impl Iterator<Item = (&str, &[u8])>;
}

impl RequestHeaders for &HeaderMap {
    fn iter(&self) -> impl Iterator<Item = (&str, &[u8])> {
        let headers = HeaderMap::iter(self);
        headers.map(|(name, value)| (name.as_str(), value.as_bytes()))
    }
}

impl<const N: usize> RequestHeaders for [(&str, &str); N] {
    fn iter(&self) -> impl Iterator<Item = (&str, &[u8])> {
        let headers = self.as_slice().iter();
        headers.map(|(name, value)| (*name, value.as_bytes()))
    }
}

/// The body of an HTTP request in the pieces that it comes in. An error is the one that the
/// client gets.
pub type RequestBody = BoxStream<'static, Result<Bytes, ParseRequestError>>;

/// The body of an HTTP response.
pub enum ResponseBody {
    /// All of it.
    Full(Vec<u8>),
    /// Pieces that are to be sent when they are there.
    Stream(BoxStream<'static, Bytes>),
}

/// An HTTP request whose head was looked at and whose body is not read yet.
///
/// This is all that an integration of another server has to do for requests over HTTP. It
/// only converts the types of the server:
///
/// 1. Make a [`RequestHead`] and [`RequestOptions`], and call [`new`](Self::new).
/// 2. For an extractor, answer with what [`single`](Self::single) or [`batch`](Self::batch)
///    returns. For a handler, call [`exchange`](Self::exchange), put data of the server into
///    each of [`Exchange::data_mut`], and send what [`Exchange::execute`] returns.
/// 3. A [`RequestRefusal`] is an answer as well: see [`RequestRefusal::to_http`].
///
/// If the server closes a connection whose body was not read to its end, use
/// [`with_rest`](Self::with_rest) in place of `new`.
///
/// ```
/// use futures_util::{StreamExt, stream};
/// use graphql_turbo::{
///     EmptyMutation, EmptySubscription, Object, Schema,
///     http::{IncomingRequest, RequestHead, RequestOptions, ResponseBody},
///     runtime::{TokioSpawner, TokioTimer},
/// };
/// # struct Query;
/// # #[Object]
/// # impl Query {
/// #     async fn value(&self) -> i32 { 1 }
/// # }
/// # tokio::runtime::Runtime::new().unwrap().block_on(async {
/// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
/// let head = RequestHead {
///     method: "POST",
///     query: "",
///     authority: None,
///     headers: [("content-type", "application/json")],
/// };
/// let body = || stream::iter([Ok(r#"{"query":"{ value }"}"#.into())]).boxed();
/// let request = IncomingRequest::new(&head, RequestOptions::default(), body).unwrap();
/// let exchange = request.exchange().await.unwrap();
/// let (spawner, timer) = (TokioSpawner::default(), TokioTimer::default());
/// let response = exchange.execute(schema, spawner, timer).await;
/// assert_eq!(response.status(), 200);
/// let ResponseBody::Full(body) = response.into_body() else {
///     panic!("the client asked for no stream");
/// };
/// assert_eq!(body, br#"{"data":{"value":1}}"#);
/// # });
/// ```
pub struct IncomingRequest {
    format: ResponseFormat,
    form: Form,
    options: RequestOptions,
    source: Source,
    /// What takes the rest of a body if the request is refused.
    rest: Option<fn(RestOfBody)>,
}

enum Source {
    QueryString(BatchRequest),
    Json(RequestBody),
    Multipart {
        content_type: Option<String>,
        body: RequestBody,
        /// Whether the client waits to be asked for it.
        waits: bool,
    },
}

/// Where the GraphQL request is. Takes `body` if it should be read.
fn source(
    head: &RequestHead<'_, impl RequestHeaders>,
    options: &RequestOptions,
    body: &mut Option<impl FnOnce() -> RequestBody>,
) -> Result<(ResponseFormat, Source), RequestRefusal> {
    let headers = || head.headers.iter();
    let format = response_format(values(headers(), "accept"), options)?;
    let refuse = |error| RequestRefusal { error, format };
    let from = check_request(head.method, headers(), options).map_err(refuse)?;
    let mut body = || match body.take() {
        Some(body) => body(),
        None => stream::empty().boxed(),
    };
    let source = match from {
        RequestSource::QueryString => {
            let request = parse_query_string(head.query, options).map_err(refuse)?;
            Source::QueryString(request.conditional(headers(), options).into())
        }
        RequestSource::Json => Source::Json(body()),
        RequestSource::Multipart => Source::Multipart {
            content_type: values(headers(), "content-type").next().map(str::to_owned),
            body: body(),
            waits: waits(&head.headers),
        },
    };
    Ok((format, source))
}

/// Gives `rest` what is left of the body of a request that is refused, if anything is.
fn hand_over(body: RequestBody, limit: usize, rest: fn(RestOfBody)) {
    if let Some(left) = RestOfBody::of(body, limit) {
        rest(left);
    }
}

/// Whether the client sends its body only when it is asked for it.
fn waits(headers: &impl RequestHeaders) -> bool {
    values(headers.iter(), "expect").any(|value| value.eq_ignore_ascii_case("100-continue"))
}

fn is_multipart(content_type: &str) -> bool {
    matches!(
        BodyType::parse(Some(content_type)),
        Ok(BodyType::Multipart(_))
    )
}

/// The values of all headers of this name that are text.
fn values<'a>(
    headers: impl Iterator<Item = (&'a str, &'a [u8])>,
    name: &'static str,
) -> impl Iterator<Item = &'a str> {
    headers
        .filter(move |(found, _)| found.eq_ignore_ascii_case(name))
        .filter_map(|(_, value)| text(value))
}

impl IncomingRequest {
    /// Decides from the head of a request whether its body should be read. Only then is
    /// `body` called, which has to give the body as it is without its
    /// `Content-Encoding`.
    ///
    /// # Errors
    ///
    /// If this is no request that the server takes.
    pub fn new(
        head: &RequestHead<'_, impl RequestHeaders>,
        options: RequestOptions,
        body: impl FnOnce() -> RequestBody,
    ) -> Result<Self, RequestRefusal> {
        Self::read(head, options, body, None)
    }

    /// As [`new`](Self::new), for a server that closes the connection when the body of a
    /// request is dropped before its end. A client that still sends would lose the answer.
    ///
    /// `rest` is called if this request is refused, now or later, while the client has more
    /// of its body to send. It can call [`RestOfBody::discard`]. It is not called for a
    /// client that waits to be asked for the body, as with `Expect: 100-continue`.
    ///
    /// ```
    /// use futures_util::{StreamExt, stream};
    /// use graphql_turbo::{
    ///     http::{IncomingRequest, RequestHead, RequestOptions},
    ///     runtime::{TokioSpawner, TokioTimer},
    /// };
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
    /// let head = RequestHead {
    ///     method: "POST",
    ///     query: "",
    ///     authority: None,
    ///     headers: [("content-type", "text/plain")],
    /// };
    /// let body = || stream::pending().boxed();
    /// let request = IncomingRequest::with_rest(&head, RequestOptions::default(), body, |rest| {
    ///     rest.discard(TokioSpawner::default(), TokioTimer::default());
    /// });
    /// assert_eq!(request.err().unwrap().to_http().status(), 415);
    /// # });
    /// ```
    ///
    /// # Errors
    ///
    /// If this is no request that the server takes.
    pub fn with_rest(
        head: &RequestHead<'_, impl RequestHeaders>,
        options: RequestOptions,
        body: impl FnOnce() -> RequestBody,
        rest: fn(RestOfBody),
    ) -> Result<Self, RequestRefusal> {
        Self::read(head, options, body, Some(rest))
    }

    fn read(
        head: &RequestHead<'_, impl RequestHeaders>,
        options: RequestOptions,
        body: impl FnOnce() -> RequestBody,
        rest: Option<fn(RestOfBody)>,
    ) -> Result<Self, RequestRefusal> {
        let mut body = Some(body);
        match source(head, &options, &mut body) {
            Ok((format, source)) => Ok(Self {
                format,
                form: form(values(head.headers.iter(), "accept")),
                options,
                source,
                rest,
            }),
            Err(refusal) => {
                if let (Some(rest), Some(body)) = (rest, body)
                    && !waits(&head.headers)
                {
                    let mut types = values(head.headers.iter(), "content-type");
                    let limit = limit(&options, types.any(is_multipart));
                    hand_over(body(), limit, rest);
                }
                Err(refusal)
            }
        }
    }

    /// Reads one GraphQL request.
    ///
    /// # Errors
    ///
    /// If the body has none. A list of them is refused as well.
    pub async fn single(mut self) -> Result<Request, RequestRefusal> {
        let format = self.format;
        self.options.allow_batch = false;
        let request = self.batch().await?.into_single();
        request.map_err(|error| RequestRefusal { error, format })
    }

    /// Reads one GraphQL request or a list of them.
    ///
    /// # Errors
    ///
    /// If the body has none, or a list that the options do not allow.
    pub async fn batch(self) -> Result<BatchRequest, RequestRefusal> {
        let Self {
            format,
            options,
            source,
            rest,
            ..
        } = self;
        let limit = limit(&options, matches!(source, Source::Multipart { .. }));
        let (request, body) = match source {
            Source::QueryString(request) => (Ok(request), None),
            Source::Json(mut body) => (read_json(&mut body, &options).await, Some(body)),
            Source::Multipart {
                content_type,
                mut body,
                waits,
            } => {
                // The client is asked for the body when the first piece of it is.
                let mut is_asked = !waits;
                let pieces = stream::poll_fn(|cx| {
                    is_asked = true;
                    body.poll_next_unpin(cx)
                });
                let pieces = pieces.map_err(into_io).into_async_read();
                let request = receive_batch_body(content_type, pieces, options).await;
                (request, is_asked.then_some(body))
            }
        };
        match request {
            Ok(request) => Ok(request.response_format(format)),
            Err(error) => {
                if let (Some(rest), Some(body)) = (rest, body) {
                    hand_over(body, limit, rest);
                }
                Err(RequestRefusal { error, format })
            }
        }
    }

    /// Reads what there is to execute.
    ///
    /// # Errors
    ///
    /// As with [`batch`](Self::batch). A list is refused also if the client wants its
    /// responses as the events of a subscription.
    pub async fn exchange(self) -> Result<Exchange, RequestRefusal> {
        let options = self.options.multipart_response;
        let kind = match self.form {
            Form::Whole => Kind::Json(self.batch().await?),
            Form::Events => Kind::Mixed(Box::new(self.single().await?)),
            #[cfg(feature = "incremental-delivery")]
            Form::Parts { events } => match self.batch().await? {
                BatchRequest::Single(request) => Kind::Parts {
                    request: Box::new(request),
                    events,
                },
                batch @ BatchRequest::Batch(_) => Kind::Json(batch),
            },
        };
        Ok(Exchange { kind, options })
    }
}

async fn read_json(
    body: &mut RequestBody,
    options: &RequestOptions,
) -> Result<BatchRequest, ParseRequestError> {
    let mut json = JsonBody::default();
    while let Some(piece) = body.next().await {
        json.push(piece?, options)?;
    }
    json.parse(options)
}

/// The reverse of the conversion from an [`io::Error`].
fn into_io(error: ParseRequestError) -> io::Error {
    match error {
        ParseRequestError::Io(error) => error,
        error => io::Error::other(error),
    }
}

/// An HTTP request that was read, and that has a response once it is executed.
pub struct Exchange {
    kind: Kind,
    options: MultipartResponseOptions,
}

enum Kind {
    Json(BatchRequest),
    /// See [`Form::Events`].
    Mixed(Box<Request>),
    /// See [`Form::Parts`].
    #[cfg(feature = "incremental-delivery")]
    Parts {
        request: Box<Request>,
        /// Whether a subscription has its events.
        events: bool,
    },
}

impl Exchange {
    /// The data of each GraphQL request, for what comes from the HTTP request.
    pub fn data_mut(&mut self) -> impl Iterator<Item = &mut Data> {
        let (batch, single) = match &mut self.kind {
            Kind::Json(batch) => (Some(batch), None),
            Kind::Mixed(single) => (None, Some(&mut **single)),
            #[cfg(feature = "incremental-delivery")]
            Kind::Parts { request, .. } => (None, Some(&mut **request)),
        };
        let batch = batch.into_iter().flat_map(BatchRequest::iter_mut);
        batch.chain(single).map(|request| &mut request.data)
    }

    /// Executes it. The response has all that is to be sent: the status, the headers and
    /// the body.
    ///
    /// With the feature `incremental-delivery`, a client that prefers
    /// `multipart/mixed;incrementalSpec=v0.2` to the types of JSON gets what `@defer` and
    /// `@stream` leave for later in further parts of the body. The response is there with
    /// the first part, so its headers are those that resolvers set up to then. The body has
    /// no more than the part that is being sent, and what a later part needs is resolved
    /// when that part is asked for. Dropping the body ends the operation. A subscription has
    /// its events if the client accepts them too, whichever of both it names first.
    ///
    /// The spawner and the timer are for a body that comes in parts, which has the
    /// [`MultipartResponseOptions`]. Its [`write_timeout`] goes by when the server asks for
    /// more of the body, so a server has to do that only when it has place for more.
    ///
    /// [`write_timeout`]: MultipartResponseOptions::write_timeout
    pub fn execute(
        self,
        executor: impl Executor,
        spawner: impl Spawn + Send + 'static,
        timer: impl Timer,
    ) -> impl Future<Output = HttpResponse<ResponseBody>> + Send + 'static {
        let runtime = Runtime {
            options: self.options,
            spawner: Box::new(spawner),
            timer: Arc::new(timer),
        };
        execute(self.kind, executor.into_any(), runtime)
    }
}

async fn execute(
    request: Kind,
    executor: AnyExecutor,
    runtime: Runtime,
) -> HttpResponse<ResponseBody> {
    match request {
        Kind::Json(BatchRequest::Single(request)) => whole(executor.execute(request).await.into()),
        Kind::Json(batch) => whole(executor.execute_batch(batch).await),
        Kind::Mixed(request) if request.queries_only => {
            let mut response = executor.execute(*request).await;
            if !response.http_status().is_success() {
                return whole(response.into());
            }
            // The headers that the same response has as JSON.
            let headers = response.take_headers_beside_body();
            mixed(
                stream::once(future::ready(response)).boxed(),
                headers,
                runtime,
            )
        }
        #[cfg(feature = "incremental-delivery")]
        Kind::Parts { request, events } => {
            super::incremental::answer(*request, events, executor, runtime).await
        }
        Kind::Mixed(request) => {
            // The protocol is that of subscriptions, whose events have a form of their own.
            #[cfg(feature = "incremental-delivery")]
            let mut request = request;
            #[cfg(feature = "incremental-delivery")]
            {
                request.accept_parts = false;
            }
            as_events(executor.execute_stream(*request, None), runtime)
        }
    }
}

/// The responses to a subscription as the events of a body.
pub(super) fn as_events(
    responses: BoxStream<'static, Response>,
    runtime: Runtime,
) -> HttpResponse<ResponseBody> {
    // The headers are sent before the first response is there. So those that the resolvers set
    // are not among them, nor what the fields say of `Cache-Control`.
    let headers = HeaderMap::from_iter([
        (CACHE_CONTROL, HeaderValue::from_static("no-store")),
        (VARY, HeaderValue::from_static("accept")),
    ]);
    mixed(responses, headers, runtime)
}

pub(super) fn whole(response: BatchResponse) -> HttpResponse<ResponseBody> {
    response.into_http().map(ResponseBody::Full)
}

fn mixed(
    responses: BoxStream<'static, Response>,
    mut headers: HeaderMap,
    runtime: Runtime,
) -> HttpResponse<ResponseBody> {
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(MIXED_CONTENT_TYPE));
    let mut response = HttpResponse::new(runtime.body(events(responses), &EVENTS));
    *response.headers_mut() = headers;
    response
}

impl RequestRefusal {
    /// The HTTP response that says why the request is refused.
    #[must_use]
    pub fn to_http(&self) -> HttpResponse<ResponseBody> {
        whole(self.to_response().into())
    }
}
