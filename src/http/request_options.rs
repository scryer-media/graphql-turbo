// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::borrow::Cow;

use mime::Mime;

use super::{
    MultipartOptions, MultipartResponseOptions, Shutdown, Statuses, json_values::MAX_JSON_VALUES,
};
use crate::ParseRequestError;

static PREFLIGHT_HEADERS: [Cow<'static, str>; 2] = [
    Cow::Borrowed("x-graphql-turbo-preflight"),
    Cow::Borrowed("apollo-require-preflight"),
];

static CREDENTIAL_HEADERS: [Cow<'static, str>; 2] =
    [Cow::Borrowed("authorization"), Cow::Borrowed("cookie")];

/// See [`RequestOptions::etag_seed`].
#[derive(Clone, Copy)]
pub(crate) struct EtagSeed(pub(crate) u64);

impl std::fmt::Debug for EtagSeed {
    // With it, someone could look for two responses with one tag.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("..")
    }
}

/// What a server accepts as a GraphQL request over HTTP.
#[derive(Debug, Clone)]
pub struct RequestOptions {
    pub(crate) multipart: MultipartOptions,
    pub(super) multipart_response: MultipartResponseOptions,
    pub(crate) max_json_size: usize,
    pub(crate) max_json_values: usize,
    pub(super) allow_batch: bool,
    pub(super) max_batch_size: usize,
    pub(super) preflight_check: bool,
    pub(super) preflight_headers: Cow<'static, [Cow<'static, str>]>,
    pub(super) accept_check: bool,
    pub(super) legacy_status: bool,
    pub(super) statuses: Statuses,
    pub(super) allow_head: bool,
    pub(crate) conditional_get: bool,
    pub(crate) credential_headers: Cow<'static, [Cow<'static, str>]>,
    pub(crate) etag_seed: Option<EtagSeed>,
    pub(super) shutdown: Option<Shutdown>,
}

impl Default for RequestOptions {
    fn default() -> Self {
        Self {
            multipart: MultipartOptions::default(),
            multipart_response: MultipartResponseOptions::default(),
            max_json_size: 16 * 1024 * 1024,
            max_json_values: MAX_JSON_VALUES,
            allow_batch: true,
            max_batch_size: 1_000,
            preflight_check: true,
            preflight_headers: Cow::Borrowed(&PREFLIGHT_HEADERS),
            accept_check: true,
            legacy_status: false,
            statuses: Statuses::default(),
            allow_head: false,
            conditional_get: false,
            credential_headers: Cow::Borrowed(&CREDENTIAL_HEADERS),
            etag_seed: None,
            shutdown: None,
        }
    }
}

impl RequestOptions {
    /// Set the limits of a multipart request.
    #[must_use]
    pub fn multipart(self, multipart: MultipartOptions) -> Self {
        Self { multipart, ..self }
    }

    /// Set the timers of a response that the client takes in parts, as it does for a
    /// subscription.
    #[must_use]
    pub fn multipart_response(self, multipart_response: MultipartResponseOptions) -> Self {
        Self {
            multipart_response,
            ..self
        }
    }

    /// Let the server end the subscriptions that a client takes in parts when it stops, and
    /// what `@defer` and `@stream` left for later, with [`Shutdown::close`]. Without this, a server that waits for its requests waits until
    /// the last of these clients is gone.
    ///
    /// The client gets a last part with the error
    /// [`SERVER_SHUTTING_DOWN`](crate::ErrorCode::ServerShuttingDown) then, and the last
    /// boundary.
    #[must_use]
    pub fn shutdown(self, shutdown: &Shutdown) -> Self {
        Self {
            shutdown: Some(shutdown.clone()),
            ..self
        }
    }

    /// Set the maximum size of the JSON of a request, in bytes. The default is 16 MiB.
    ///
    /// It holds for a body of JSON, and for the parts `operations` and `map` of a
    /// multipart request each. It counts what is left after a layer in front of the
    /// server decoded the body, so a small body that is large when it is
    /// decompressed is refused as well. No more than this is read.
    #[must_use]
    pub fn max_json_size(self, size: usize) -> Self {
        Self {
            max_json_size: size,
            ..self
        }
    }

    /// Set the maximum number of values in the JSON of a request. The default is 250,000.
    ///
    /// It holds for what [`max_json_size`](Self::max_json_size) holds for, and counts each
    /// value, list and object. One takes up to about 180 bytes of memory, however short its
    /// text is, so this is what bounds the memory for a text of small values.
    #[must_use]
    pub fn max_json_values(self, n: usize) -> Self {
        Self {
            max_json_values: n,
            ..self
        }
    }

    /// Set whether several requests can come in one body, as a list. They can by default.
    #[must_use]
    pub fn allow_batch(self, allow_batch: bool) -> Self {
        Self {
            allow_batch,
            ..self
        }
    }

    /// Set the maximum number of requests in one body. The default is 1,000.
    #[must_use]
    pub fn max_batch_size(self, n: usize) -> Self {
        Self {
            max_batch_size: n,
            ..self
        }
    }

    /// Set whether to refuse the requests that any web page can make a browser send
    /// to this server, with the cookies of its user. They are refused by default.
    ///
    /// A browser asks the server first, with what is called a preflight
    /// request, unless a request has nothing in it that a form could not send. A
    /// multipart request and a `GET` request do not have to have anything like
    /// that, so each needs one header that is not empty:
    /// `x-graphql-turbo-preflight`, `apollo-require-preflight`, or what
    /// [`also_preflight_headers`](Self::also_preflight_headers) adds to these. For a `GET`
    /// request a JSON content type does as well.
    ///
    /// Without this check, a server that knows its users by cookies needs
    /// another protection against cross-site request forgery.
    #[must_use]
    pub fn preflight_check(self, preflight_check: bool) -> Self {
        Self {
            preflight_check,
            ..self
        }
    }

    /// Add headers to those of which a request needs one that is not empty, for the
    /// [`preflight_check`](Self::preflight_check).
    ///
    /// A header that browsers send by themselves protects from nothing.
    ///
    /// ```
    /// use graphql_turbo::http::{RequestOptions, check_request};
    ///
    /// let options = RequestOptions::default().also_preflight_headers(["x-own"]);
    /// for header in ["x-own", "x-graphql-turbo-preflight"] {
    ///     assert!(check_request("GET", [(header, &b"1"[..])], &options).is_ok());
    /// }
    /// ```
    #[must_use]
    pub fn also_preflight_headers<H: Into<Cow<'static, str>>>(
        mut self,
        headers: impl IntoIterator<Item = H>,
    ) -> Self {
        add_headers(&mut self.preflight_headers, headers);
        self
    }

    /// Replace the headers of which a request needs one that is not empty, for the
    /// [`preflight_check`](Self::preflight_check).
    ///
    /// Clients that send `x-graphql-turbo-preflight` or `apollo-require-preflight`
    /// are refused then, unless these are named here again.
    #[must_use]
    pub fn only_preflight_headers<H: Into<Cow<'static, str>>>(
        self,
        headers: impl IntoIterator<Item = H>,
    ) -> Self {
        Self {
            preflight_headers: headers.into_iter().map(Into::into).collect(),
            ..self
        }
    }

    /// Set whether to refuse a client that accepts none of the content types of a
    /// GraphQL response, before anything is executed. Such a client is refused
    /// by default. Turn this off for a handler that answers with something else,
    /// such as `text/event-stream`.
    #[must_use]
    pub fn accept_check(self, accept_check: bool) -> Self {
        Self {
            accept_check,
            ..self
        }
    }

    /// Set whether a GraphQL request that is refused before it is executed is answered
    /// with the status 200 if the response is `application/json`. It is not by
    /// default.
    ///
    /// Turn this on for clients that do not read the body of a response with
    /// another status, and so would not show the errors of a request that does not
    /// parse or validate. It changes nothing for what is no GraphQL request, such as
    /// a body that is not JSON, nor for a mutation that came with `GET`, nor for
    /// clients that prefer `application/graphql-response+json`.
    #[must_use]
    pub fn legacy_status(self, legacy_status: bool) -> Self {
        Self {
            legacy_status,
            ..self
        }
    }

    /// Set whether a response with both `data` and `errors` has the status
    /// `294 Partial Success` if it is `application/graphql-response+json`. It has 200 by
    /// default, and always has as `application/json`.
    ///
    /// The [specification](https://http-spec.graphql.org/September2026/#sec-Status-Codes)
    /// recommends 294 for these, also if `data` is `null`, so that what reads no body, as a
    /// log or a proxy, sees that something failed. The status is not registered: whatever is
    /// between the server and its clients has to pass it on, and to take it for a success.
    ///
    /// A list of requests has 200, and so has a response in parts.
    #[must_use]
    pub fn partial_success_status(mut self, partial_success: bool) -> Self {
        self.statuses.partial_success = partial_success;
        self
    }

    /// Set whether [`PersistedQueryNotFound`](crate::ErrorCode::PersistedQueryNotFound) and
    /// [`PersistedQueryNotSupported`](crate::ErrorCode::PersistedQueryNotSupported) have the
    /// status 422. They have 200 by default.
    ///
    /// The [specification](https://http-spec.graphql.org/September2026/#sec-Status-Codes)
    /// wants a status from 400 to 599 for each response without `data`. But these two are no
    /// failure: they tell the client to send the request again with its query. Turn this on
    /// only if the clients read the body of a response with such a status, and if no proxy
    /// puts another body in its place.
    ///
    /// With [`legacy_status`](Self::legacy_status) they still have 200 as `application/json`.
    #[must_use]
    pub fn persisted_query_status(mut self, persisted_query: bool) -> Self {
        self.statuses.persisted_query = persisted_query;
        self
    }

    /// Set whether a request with the method `HEAD` is taken as one with `GET`. It is refused
    /// with 405 by default. The header `Allow` of such a refusal has `HEAD` if this is on.
    ///
    /// The query is executed as with `GET`, so that the status and the headers are the same,
    /// and it has to pass the same checks. The response has its body here, as its length is a
    /// header: the server does not send it, as
    /// [RFC 9110](https://www.rfc-editor.org/rfc/rfc9110.html#name-head) says. Those of axum
    /// and actix-web do that.
    #[must_use]
    pub fn allow_head(self, allow_head: bool) -> Self {
        Self { allow_head, ..self }
    }

    /// Set whether the response to a `GET` request has an `ETag`, and is
    /// `304 Not Modified` without a body if the client sends that tag in
    /// `If-None-Match`. It is not by default.
    ///
    /// The request is executed for that in either case. The tag is a hash of the
    /// response, or what a resolver sets as the header `ETag`. Only a response
    /// without errors that may be kept has one:
    ///
    /// - A response has `Cache-Control: no-store`, and no tag, if it has errors or
    ///   if the [cache control](crate::CacheControl) of the schema says so.
    /// - It has `no-cache` if the schema says nothing, so that whoever keeps it asks
    ///   each time.
    /// - It is `private` if the request has a header that says who the client is, whatever
    ///   the schema or a resolver says. These are `authorization`, `cookie` and what
    ///   [`also_credential_headers`](Self::also_credential_headers) adds.
    /// - `Vary` names `accept` and those headers.
    ///
    /// The hash has a seed that is another one in each process. See
    /// [`etag_seed`](Self::etag_seed) for several servers, or for tags that
    /// are still good after a restart.
    ///
    /// The integrations do what this example does with the request and the response.
    ///
    /// ```
    /// use graphql_turbo::{http::RequestOptions, *};
    /// # struct Query;
    /// # #[Object]
    /// # impl Query {
    /// #     async fn value(&self) -> i32 { 1 }
    /// # }
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
    /// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    /// let options = RequestOptions::default().conditional_get(true);
    ///
    /// let request = Request::new("{ value }").conditional([], &options);
    /// let response = BatchResponse::from(schema.execute(request).await).into_http();
    /// let tag = response.headers()["etag"].as_bytes();
    ///
    /// let headers = [("if-none-match", tag)];
    /// let request = Request::new("{ value }").conditional(headers, &options);
    /// let response = BatchResponse::from(schema.execute(request).await).into_http();
    /// assert_eq!(response.status(), 304);
    /// # });
    /// ```
    #[must_use]
    pub fn conditional_get(self, conditional_get: bool) -> Self {
        Self {
            conditional_get,
            ..self
        }
    }

    /// Add headers that say who the client is, for
    /// [`conditional_get`](Self::conditional_get). `authorization` and `cookie` do by
    /// default.
    ///
    /// Every other header that a resolver reads has to be here as well, or a cache
    /// gives one client the response of another.
    ///
    /// ```
    /// use graphql_turbo::http::RequestOptions;
    ///
    /// let options = RequestOptions::default()
    ///     .conditional_get(true)
    ///     .also_credential_headers(["x-api-key"]);
    /// ```
    #[must_use]
    pub fn also_credential_headers<H: Into<Cow<'static, str>>>(
        mut self,
        headers: impl IntoIterator<Item = H>,
    ) -> Self {
        add_headers(&mut self.credential_headers, headers);
        self
    }

    /// Replace the headers that say who the client is, for
    /// [`conditional_get`](Self::conditional_get).
    ///
    /// `authorization` and `cookie` no longer make a response `private` unless they
    /// are named here again. A cache in front of the server can then give one client
    /// the response of another, if a resolver reads them.
    ///
    /// ```
    /// use graphql_turbo::http::RequestOptions;
    ///
    /// // The proxy in front of the server takes the other two out.
    /// let options = RequestOptions::default()
    ///     .conditional_get(true)
    ///     .only_credential_headers(["x-api-key"]);
    /// ```
    #[must_use]
    pub fn only_credential_headers<H: Into<Cow<'static, str>>>(
        self,
        headers: impl IntoIterator<Item = H>,
    ) -> Self {
        Self {
            credential_headers: headers.into_iter().map(Into::into).collect(),
            ..self
        }
    }

    /// Set the seed of the hash in an `ETag`, for
    /// [`conditional_get`](Self::conditional_get).
    ///
    /// Without one, each process makes up a seed when it starts. So no tag is good
    /// after a restart, and two servers have two tags for one response. Several
    /// servers behind one cache or one load balancer need the same seed.
    ///
    /// Choose a random number, and keep it to yourself: the hash is not a
    /// cryptographic one, and someone who knows the seed and has a say in the
    /// responses could make two that have one tag. The features that choose the hash
    /// function of the tables choose this one too.
    #[must_use]
    pub fn etag_seed(self, seed: u64) -> Self {
        Self {
            etag_seed: Some(EtagSeed(seed)),
            ..self
        }
    }
}

/// Adds the names that are not among the others yet.
fn add_headers<H: Into<Cow<'static, str>>>(
    names: &mut Cow<'static, [Cow<'static, str>]>,
    more: impl IntoIterator<Item = H>,
) {
    let names = names.to_mut();
    for name in more {
        let name = name.into();
        if !names.iter().any(|it| it.eq_ignore_ascii_case(&name)) {
            names.push(name);
        }
    }
}

/// Where the GraphQL request of an HTTP request is.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RequestSource {
    /// In the query of the URL, for
    /// [`parse_query_string`](super::parse_query_string).
    QueryString,
    /// In the body, which is JSON, for [`JsonBody`](super::JsonBody) or
    /// [`receive_batch_body`](super::receive_batch_body).
    Json,
    /// In the body, which has parts, for
    /// [`receive_batch_body`](super::receive_batch_body).
    Multipart {
        /// What is between the parts, from the header `Content-Type`.
        boundary: String,
    },
}

/// Decides from what comes before the body whether an HTTP request is one that a
/// server should read, and where the GraphQL request is.
///
/// `headers` has the names and the values of all headers, a name once for each of
/// its values. An integration of a server that decodes compressed bodies calls this
/// with the headers that are left after that: a body that still has a
/// `Content-Encoding` is refused, as nothing here decodes it.
///
/// # Errors
///
/// What to answer with is [`ParseRequestError::to_response`].
pub fn check_request<'a>(
    method: &str,
    headers: impl IntoIterator<Item = (&'a str, &'a [u8])>,
    opts: &RequestOptions,
) -> Result<RequestSource, ParseRequestError> {
    check(method, &mut headers.into_iter(), opts)
}

fn check(
    method: &str,
    headers: &mut dyn Iterator<Item = (&str, &[u8])>,
    opts: &RequestOptions,
) -> Result<RequestSource, ParseRequestError> {
    let mut content_type = None;
    let mut encoded = false;
    let mut preflight_header = false;
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("content-type") {
            content_type.get_or_insert(value);
        } else if name.eq_ignore_ascii_case("content-encoding") {
            encoded |= !is_identity(value);
        }
        preflight_header |= !value.is_empty()
            && opts
                .preflight_headers
                .iter()
                .any(|preflight| preflight.eq_ignore_ascii_case(name));
    }
    let content_type = content_type.and_then(text);

    let is_preflighted = preflight_header || !opts.preflight_check;
    match method {
        "HEAD" if !opts.allow_head => Err(ParseRequestError::UnsupportedMethod),
        "GET" | "HEAD" => match BodyType::parse(content_type) {
            Ok(BodyType::Json) => Ok(RequestSource::QueryString),
            _ if is_preflighted => Ok(RequestSource::QueryString),
            _ => Err(ParseRequestError::MissingPreflightHeader),
        },
        "POST" => match BodyType::parse(content_type)? {
            _ if encoded => Err(ParseRequestError::UnsupportedContentEncoding),
            BodyType::Json => Ok(RequestSource::Json),
            BodyType::Multipart(_) if !is_preflighted => {
                Err(ParseRequestError::MissingPreflightHeader)
            }
            BodyType::Multipart(boundary) => Ok(RequestSource::Multipart {
                boundary: needed(boundary)?,
            }),
        },
        _ if opts.allow_head => Err(ParseRequestError::UnsupportedMethodBesidesHead),
        _ => Err(ParseRequestError::UnsupportedMethod),
    }
}

/// The value of a header as a text. One with other characters than those of ASCII is none.
pub(super) fn text(value: &[u8]) -> Option<&str> {
    std::str::from_utf8(value)
        .ok()
        .filter(|text| text.is_ascii())
}

/// If a value of the header `Content-Encoding` leaves the body as it is.
fn is_identity(value: &[u8]) -> bool {
    value.split(|byte| *byte == b',').all(|coding| {
        let coding = coding.trim_ascii();
        coding.is_empty() || coding.eq_ignore_ascii_case(b"identity")
    })
}

/// The types of the bodies that can have a GraphQL request.
pub(super) enum BodyType {
    Json,
    /// With its boundary, if it has one.
    Multipart(Option<String>),
}

/// The boundary of a body with parts, which cannot be read without one.
pub(super) fn needed(boundary: Option<String>) -> Result<String, ParseRequestError> {
    #[cfg(feature = "multipart")]
    let missing = crate::MultipartError::MissingBoundary.into();
    #[cfg(not(feature = "multipart"))]
    let missing = ParseRequestError::UnsupportedMultipart;
    boundary.ok_or(missing)
}

impl BodyType {
    pub(super) fn parse(content_type: Option<&str>) -> Result<Self, ParseRequestError> {
        // What nearly every client sends.
        if content_type.is_some_and(|it| it.eq_ignore_ascii_case("application/json")) {
            return Ok(Self::Json);
        }
        let mime = content_type
            .and_then(|content_type| content_type.parse::<Mime>().ok())
            .ok_or(ParseRequestError::UnsupportedContentType)?;
        match mime.essence_str() {
            "application/json" | "application/graphql-response+json" => Ok(Self::Json),
            "multipart/form-data" if cfg!(feature = "multipart") => {
                let boundary = mime.get_param("boundary");
                Ok(Self::Multipart(
                    boundary.map(|name| name.as_str().to_owned()),
                ))
            }
            "multipart/form-data" => Err(ParseRequestError::UnsupportedMultipart),
            _ => Err(ParseRequestError::UnsupportedContentType),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(
        method: &str,
        content_type: Option<&str>,
        header: &str,
        opts: &RequestOptions,
    ) -> Result<RequestSource, u16> {
        let content_type = content_type.map(|value| ("content-type", value.as_bytes()));
        check_request(
            method,
            content_type.into_iter().chain([(header, &b"1"[..])]),
            opts,
        )
        .map_err(|err| err.http_status().as_u16())
    }

    #[test]
    fn the_default_limits() {
        let options = RequestOptions::default();
        assert_eq!(options.max_json_size, 16 << 20);
        assert_eq!(options.max_json_values, 250_000);
        assert_eq!(options.max_batch_size, 1_000);
        let options = options.multipart;
        assert_eq!(options.max_file_size, Some(256 << 20));
        assert_eq!(options.max_num_files, Some(64));
        assert_eq!(options.max_upload_size, Some(1 << 30));
        assert_eq!(options.max_upload_memory, Some(64 << 20));

        let options = options
            .max_file_size(None)
            .max_num_files(None)
            .max_upload_memory(None);
        assert_eq!(options.max_file_size, None);
        assert_eq!(options.max_num_files, None);
        assert_eq!(options.max_upload_memory, None);
    }

    #[test]
    fn a_body_that_is_still_compressed_is_refused() {
        let opts = RequestOptions::default();
        let check = |method, content_type: &'static str, encodings: &[&'static str]| {
            let encodings = encodings
                .iter()
                .map(|value| ("Content-Encoding", value.as_bytes()));
            let headers = [
                ("content-type", content_type.as_bytes()),
                ("x-graphql-turbo-preflight", b"1"),
            ];
            check_request(method, headers.into_iter().chain(encodings), &opts)
        };
        let mut content_types = vec!["application/json"];
        if cfg!(feature = "multipart") {
            content_types.push("multipart/form-data; boundary=b");
        }
        for content_type in content_types {
            for encodings in [
                &["gzip"][..],
                &["br"],
                &["zstd"],
                &["deflate"],
                &["GZIP"],
                &["identity, gzip"],
                &["identity", "gzip"],
                &["\u{e9}"],
            ] {
                let err = check("POST", content_type, encodings).unwrap_err();
                assert!(matches!(err, ParseRequestError::UnsupportedContentEncoding));
                assert_eq!(err.http_status(), 415, "{encodings:?}");
            }
            for encodings in [&[][..], &[""], &["identity"], &["Identity , identity"]] {
                let source = check("POST", content_type, encodings).unwrap();
                let json = content_type == "application/json";
                assert_eq!(source == RequestSource::Json, json, "{encodings:?}");
            }
        }
        // It has no body that is read.
        assert!(check("GET", "application/json", &["gzip"]).is_ok());
    }

    #[test]
    fn bodies_that_browsers_send_without_asking_are_refused() {
        let opts = RequestOptions::default();
        for content_type in [
            None,
            Some(""),
            Some("text/plain"),
            Some("text/plain; application/json"),
            Some("application/x-www-form-urlencoded"),
            Some("application/graphql"),
            Some("multipart/mixed; boundary=b"),
        ] {
            // Also with a header: these have no request that could be read.
            for header in ["", "x-graphql-turbo-preflight"] {
                assert_eq!(
                    check("POST", content_type, header, &opts),
                    Err(415),
                    "{content_type:?}"
                );
            }
        }
        for content_type in [
            "application/json",
            "Application/JSON; charset=utf-8",
            "application/graphql-response+json",
        ] {
            assert_eq!(
                check("POST", Some(content_type), "", &opts),
                Ok(RequestSource::Json)
            );
        }
    }

    #[test]
    fn a_query_string_needs_a_sign_of_a_preflight() {
        let opts = RequestOptions::default();
        for (content_type, header, expected) in [
            (None, "", Err(400)),
            (Some("text/plain"), "", Err(400)),
            (Some("application/xml"), "", Err(400)),
            (None, "x-other", Err(400)),
            (None, "x-graphql-turbo-preflight", Ok(())),
            (None, "apollo-require-preflight", Ok(())),
            (Some("application/json"), "", Ok(())),
        ] {
            assert_eq!(
                check("GET", content_type, header, &opts),
                expected.map(|()| RequestSource::QueryString),
                "{content_type:?} {header}"
            );
        }

        let also = RequestOptions::default().also_preflight_headers(["x-own", "X-Own"]);
        assert_eq!(also.preflight_headers.len(), 3);
        for header in ["x-own", "x-graphql-turbo-preflight"] {
            assert!(check("GET", None, header, &also).is_ok(), "{header}");
        }

        let own = RequestOptions::default().only_preflight_headers(["x-own"]);
        assert!(check("GET", None, "x-own", &own).is_ok());
        assert_eq!(
            check("GET", None, "x-graphql-turbo-preflight", &own),
            Err(400)
        );
        let off = RequestOptions::default().preflight_check(false);
        assert!(check("GET", None, "", &off).is_ok());
    }

    #[test]
    fn a_multipart_body_needs_a_preflight_header() {
        let content_type = Some("multipart/form-data; boundary=b");
        let opts = RequestOptions::default();
        let off = RequestOptions::default().preflight_check(false);
        let expected = if cfg!(feature = "multipart") {
            let boundary = || "b".to_owned();
            [
                Err(400),
                Ok(RequestSource::Multipart {
                    boundary: boundary(),
                }),
                Ok(RequestSource::Multipart {
                    boundary: boundary(),
                }),
            ]
        } else {
            [Err(415), Err(415), Err(415)]
        };
        assert_eq!(
            [
                check("POST", content_type, "", &opts),
                check("POST", content_type, "apollo-require-preflight", &opts),
                check("POST", content_type, "", &off),
            ],
            expected
        );
    }

    #[cfg(feature = "multipart")]
    #[test]
    fn a_multipart_body_needs_a_boundary() {
        let opts = RequestOptions::default();
        let source = |content_type: &str| {
            let headers = [
                ("content-type", content_type.as_bytes()),
                ("x-graphql-turbo-preflight", b"1"),
            ];
            check_request("POST", headers, &opts)
        };
        assert!(matches!(
            source("multipart/form-data"),
            Err(ParseRequestError::InvalidMultipart(
                crate::MultipartError::MissingBoundary
            ))
        ));
        let quoted = source("multipart/form-data; boundary=\"a b\"").unwrap();
        let boundary = "a b".to_owned();
        assert_eq!(quoted, RequestSource::Multipart { boundary });
    }

    #[test]
    fn head_is_as_get_if_it_is_allowed() {
        let head = |content_type, header, opts: &RequestOptions| {
            check("HEAD", content_type, header, opts).map(|source| {
                assert_eq!(source, RequestSource::QueryString);
            })
        };
        let options = RequestOptions::default().allow_head(true);
        assert_eq!(head(Some("application/json"), "", &options), Ok(()));
        assert_eq!(head(None, "x-graphql-turbo-preflight", &options), Ok(()));
        assert_eq!(head(None, "", &options), Err(400));
        let refused = RequestOptions::default();
        assert_eq!(head(Some("application/json"), "", &refused), Err(405));
    }

    #[test]
    fn other_methods_are_refused() {
        for method in ["PUT", "DELETE", "HEAD", "OPTIONS", "get"] {
            assert_eq!(
                check(
                    method,
                    Some("application/json"),
                    "",
                    &RequestOptions::default()
                ),
                Err(405)
            );
        }
    }
}
