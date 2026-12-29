// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! From an HTTP request to its response, for all integrations.

use std::{future::Future, io};

use bytes::Bytes;
use futures_util::{
    StreamExt, TryStreamExt, future,
    stream::{self, BoxStream, Fuse},
};
use http::{
    HeaderMap, HeaderValue, Version,
    header::{CACHE_CONTROL, CONTENT_TYPE, VARY},
};

use super::{
    HttpResponse, JsonBody, RequestOptions, RequestRefusal, RequestSource, ResponseFormat,
    accept::{Form, form},
    body::receive_multipart,
    check_request,
    multipart_response::InParts,
    multipart_subscribe::{Format, MIXED_CONTENT_TYPE, Parts, shutting_down},
    parse_query_string,
    request_options::{BodyType, text},
    response_format,
    rest_of_body::{RefusedBody, limit},
    shutdown::Watch,
};
use crate::{
    AnyExecutor, BatchRequest, BatchResponse, Data, Executor, ParseRequestError, Request, Response,
    runtime::Runtime,
};

/// What an HTTP request has before its body, in the types of no server.
///
/// ```
/// use graphql_turbo::http::{RequestHead, Version};
///
/// let headers = [("content-type", "application/json")];
/// let head = RequestHead::new("POST", "", headers)
///     .authority(Some("api.example"))
///     .version(Version::HTTP_2);
/// ```
#[derive(Clone, Debug)]
pub struct RequestHead<'a, H> {
    pub(super) method: &'a str,
    pub(super) query: &'a str,
    pub(super) authority: Option<&'a str>,
    pub(super) version: Version,
    pub(super) refused_body: Option<RefusedBody>,
    pub(super) headers: H,
}

impl<'a, H: RequestHeaders> RequestHead<'a, H> {
    /// Has the method, like `POST`, what the URI has after the `?`, or nothing, and all
    /// headers.
    pub fn new(method: &'a str, query: &'a str, headers: H) -> Self {
        Self {
            method,
            query,
            authority: None,
            version: Version::HTTP_11,
            refused_body: None,
            headers,
        }
    }

    /// Sets the host and the port of the URI, if it has them. A request with HTTP/2 does, and
    /// often has no `Host`, so [`OriginPolicy`](super::OriginPolicy) needs them.
    #[must_use]
    pub fn authority(self, authority: Option<&'a str>) -> Self {
        Self { authority, ..self }
    }

    /// Sets the version of HTTP, which is 1.1 without this. It decides what is done with the
    /// rest of a body that a client still sends when its request is refused.
    #[must_use]
    pub fn version(self, version: Version) -> Self {
        Self { version, ..self }
    }

    /// Sets what is done with that rest, for a server that does something for it itself.
    #[must_use]
    pub fn refused_body(self, refused_body: RefusedBody) -> Self {
        Self {
            refused_body: Some(refused_body),
            ..self
        }
    }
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
///
/// An integration has to send each kind, so a new one would be a breaking change on purpose:
/// a `match` on all of them says at compile time that something is missing.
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
/// 1. Make a [`RequestHead`], and call [`new`](Self::new) with it, the [`RequestOptions`] and
///    the [`Runtime`] of the server.
/// 2. For an extractor, answer with what [`single`](Self::single) or [`batch`](Self::batch)
///    returns. For a handler, send what [`respond`](Self::respond) returns.
/// 3. A [`RequestRefusal`] is an answer as well: see [`RequestRefusal::to_http`].
///
/// A client with HTTP/1 that still sends its body when the request is refused gets the
/// answer: a task reads the rest and keeps nothing of it. That ends after 10 seconds, or
/// after as many bytes as a body may have. A server that does this itself says so with
/// [`RequestHead::refused_body`].
///
/// ```
/// use futures_util::{StreamExt, stream};
/// use graphql_turbo::{
///     EmptyMutation, EmptySubscription, Object, Schema,
///     http::{IncomingRequest, RequestHead, RequestOptions, ResponseBody},
///     runtime::Runtime,
/// };
/// # struct Query;
/// # #[Object]
/// # impl Query {
/// #     async fn value(&self) -> i32 { 1 }
/// # }
/// # tokio::runtime::Runtime::new().unwrap().block_on(async {
/// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
/// let head = RequestHead::new("POST", "", [("content-type", "application/json")]);
/// let body = || stream::iter([Ok(r#"{"query":"{ value }"}"#.into())]).boxed();
/// let (options, runtime) = (RequestOptions::default(), Runtime::tokio());
/// let request = IncomingRequest::new(&head, options, &runtime, body).unwrap();
/// let response = request.respond(schema, |_data| {}).await.unwrap();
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
    runtime: Runtime,
    refused_body: RefusedBody,
}

enum Source {
    QueryString(BatchRequest),
    Json(Fuse<RequestBody>),
    Multipart {
        boundary: String,
        body: Fuse<RequestBody>,
        /// Whether the client waits to be asked for it.
        waits: bool,
    },
}

/// Where the GraphQL request is. Takes `body` if it should be read.
fn source(
    head: &RequestHead<'_, impl RequestHeaders>,
    options: &RequestOptions,
    body: &mut Option<impl FnOnce() -> Fuse<RequestBody>>,
) -> Result<(ResponseFormat, Source), RequestRefusal> {
    let headers = || head.headers.iter();
    let format = response_format(values(headers(), "accept"), options)?;
    let refuse = |error| RequestRefusal { error, format };
    let from = check_request(head.method, headers(), options).map_err(refuse)?;
    let mut body = || match body.take() {
        Some(body) => body(),
        None => stream::empty().boxed().fuse(),
    };
    let source = match from {
        RequestSource::QueryString => {
            let request = parse_query_string(head.query, options).map_err(refuse)?;
            Source::QueryString(request.conditional(headers(), options).into())
        }
        RequestSource::Json => Source::Json(body()),
        RequestSource::Multipart { boundary } => Source::Multipart {
            boundary,
            body: body(),
            waits: waits(&head.headers),
        },
    };
    Ok((format, source))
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
    /// `Content-Encoding`. It is also called to read what is left of a body that is refused,
    /// but not for a client that waits to be asked for it, as with `Expect: 100-continue`.
    ///
    /// # Errors
    ///
    /// If this is no request that the server takes.
    pub fn new(
        head: &RequestHead<'_, impl RequestHeaders>,
        options: RequestOptions,
        runtime: &Runtime,
        body: impl FnOnce() -> RequestBody,
    ) -> Result<Self, RequestRefusal> {
        let mut body = Some(|| body().fuse());
        let refused_body = head.refused_body.unwrap_or(RefusedBody::of(head.version));
        match source(head, &options, &mut body) {
            Ok((format, source)) => Ok(Self {
                format,
                form: form(values(head.headers.iter(), "accept")),
                options,
                source,
                runtime: runtime.clone(),
                refused_body,
            }),
            Err(refusal) => {
                if let Some(body) = body
                    && let RefusedBody::Discard = refused_body
                    && !waits(&head.headers)
                {
                    let mut types = values(head.headers.iter(), "content-type");
                    let limit = limit(&options, types.any(is_multipart));
                    refused_body.handle(body(), limit, runtime);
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
            runtime,
            refused_body,
            ..
        } = self;
        let limit = limit(&options, matches!(source, Source::Multipart { .. }));
        let (request, body) = match source {
            Source::QueryString(request) => (Ok(request), None),
            Source::Json(mut body) => (read_json(&mut body, &options).await, Some(body)),
            Source::Multipart {
                boundary,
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
                let request = receive_multipart(&boundary, pieces, &options).await;
                (request, is_asked.then_some(body))
            }
        };
        match request {
            Ok(request) => Ok(request.response_format(format)),
            Err(error) => {
                if let Some(body) = body {
                    refused_body.handle(body, limit, &runtime);
                }
                Err(RequestRefusal { error, format })
            }
        }
    }

    /// Reads the request and executes it, which is all that a handler does. `set_data` puts
    /// data of the server into each GraphQL request.
    ///
    /// # Errors
    ///
    /// As with [`exchange`](Self::exchange).
    pub async fn respond(
        self,
        executor: impl Executor,
        set_data: impl FnMut(&mut Data),
    ) -> Result<HttpResponse<ResponseBody>, RequestRefusal> {
        let mut exchange = self.exchange().await?;
        exchange.data_mut().for_each(set_data);
        Ok(exchange.execute(executor).await)
    }

    /// Reads what there is to execute.
    ///
    /// # Errors
    ///
    /// As with [`batch`](Self::batch). A list is refused also if the client wants its
    /// responses as the events of a subscription.
    pub async fn exchange(mut self) -> Result<Exchange, RequestRefusal> {
        let in_parts = InParts {
            options: self.options.multipart_response,
            shutdown: self.options.shutdown.take(),
            runtime: self.runtime.clone(),
        };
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
        Ok(Exchange { kind, in_parts })
    }
}

async fn read_json(
    body: &mut Fuse<RequestBody>,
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
    in_parts: InParts,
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
            Kind::Mixed(request) => (None, Some(&mut **request)),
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
    /// The [`write_timeout`] of a body that comes in parts goes by when the server asks for
    /// more of the body, so a server has to do that only when it has place for more.
    ///
    /// [`write_timeout`]: crate::http::MultipartResponseOptions::write_timeout
    pub fn execute(
        self,
        executor: impl Executor,
    ) -> impl Future<Output = HttpResponse<ResponseBody>> + Send + 'static {
        execute(self.kind, executor.into_any(), self.in_parts)
    }
}

async fn execute(
    request: Kind,
    executor: AnyExecutor,
    in_parts: InParts,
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
                None,
                in_parts,
            )
        }
        #[cfg(feature = "incremental-delivery")]
        Kind::Parts { request, events } => {
            // It is large, and all other requests would have the place for it.
            let answer = super::incremental::answer(*request, events, executor, in_parts);
            Box::pin(answer).await
        }
        Kind::Mixed(mut request) => {
            let Ok(watch) = in_parts.watch() else {
                return whole(shutting_down(request.response_format).into());
            };
            // The protocol is that of subscriptions, whose events have a form of their own.
            request.take_one_response();
            as_events(executor.execute_stream(*request, None), watch, in_parts)
        }
    }
}

/// The responses to a subscription as the events of a body.
pub(super) fn as_events(
    responses: BoxStream<'static, Response>,
    watch: Option<Watch>,
    in_parts: InParts,
) -> HttpResponse<ResponseBody> {
    // The headers are sent before the first response is there. So those that the resolvers set
    // are not among them, nor what the fields say of `Cache-Control`.
    let headers = HeaderMap::from_iter([
        (CACHE_CONTROL, HeaderValue::from_static("no-store")),
        (VARY, HeaderValue::from_static("accept")),
    ]);
    mixed(responses, headers, watch, in_parts)
}

pub(super) fn whole(response: BatchResponse) -> HttpResponse<ResponseBody> {
    response.into_http().map(ResponseBody::Full)
}

fn mixed(
    responses: BoxStream<'static, Response>,
    mut headers: HeaderMap,
    watch: Option<Watch>,
    in_parts: InParts,
) -> HttpResponse<ResponseBody> {
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(MIXED_CONTENT_TYPE));
    let parts = Parts::new(responses, Format::Events, in_parts.heartbeat());
    let mut response = HttpResponse::new(in_parts.body(parts, watch));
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
