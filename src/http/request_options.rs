use std::borrow::Cow;

use mime::Mime;

use super::MultipartOptions;
use crate::ParseRequestError;

static PREFLIGHT_HEADERS: [Cow<'static, str>; 2] = [
    Cow::Borrowed("x-graphql-turbo-preflight"),
    Cow::Borrowed("apollo-require-preflight"),
];

/// What a server accepts as a GraphQL request over HTTP.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RequestOptions {
    /// The limits of a multipart request.
    pub multipart: MultipartOptions,
    /// Whether several requests can come in one body, as a list. They can by
    /// default.
    pub allow_batch: bool,
    /// The maximum number of requests in one body, 1,000 by default.
    pub max_batch_size: usize,
    /// Whether to refuse the requests that any web page can make a browser send
    /// to this server, with the cookies of its user. They are refused by
    /// default.
    ///
    /// A browser asks the server first, with what is called a preflight
    /// request, unless a request has nothing in it that a form could not send. A
    /// multipart request and a `GET` request do not have to have anything like
    /// that, so one of the
    /// [`preflight_headers`](RequestOptions::preflight_headers) has to be there.
    /// For a `GET` request a JSON content type does as well.
    pub preflight_check: bool,
    /// The headers of which a request needs one that is not empty.
    /// `x-graphql-turbo-preflight` and `apollo-require-preflight` by default.
    pub preflight_headers: Cow<'static, [Cow<'static, str>]>,
    /// Whether to refuse a client that accepts none of the content types of a
    /// GraphQL response, before anything is executed. Such a client is refused
    /// by default. Turn this off for a handler that answers with something else,
    /// such as `text/event-stream`.
    pub accept_check: bool,
    /// Whether a GraphQL request that is refused before it is executed is answered
    /// with the status 200 if the response is `application/json`. It is not by
    /// default.
    ///
    /// Turn this on for clients that do not read the body of a response with
    /// another status, and so would not show the errors of a request that does not
    /// parse or validate. It changes nothing for what is no GraphQL request, such as
    /// a body that is not JSON, nor for a mutation that came with `GET`, nor for
    /// clients that prefer `application/graphql-response+json`.
    pub legacy_status: bool,
}

impl Default for RequestOptions {
    fn default() -> Self {
        Self {
            multipart: MultipartOptions::default(),
            allow_batch: true,
            max_batch_size: 1_000,
            preflight_check: true,
            preflight_headers: Cow::Borrowed(&PREFLIGHT_HEADERS),
            accept_check: true,
            legacy_status: false,
        }
    }
}

impl RequestOptions {
    /// Set the limits of a multipart request.
    #[must_use]
    pub fn multipart(self, multipart: MultipartOptions) -> Self {
        Self { multipart, ..self }
    }

    /// Set whether several requests can come in one body.
    #[must_use]
    pub fn allow_batch(self, allow_batch: bool) -> Self {
        Self {
            allow_batch,
            ..self
        }
    }

    /// Set the maximum number of requests in one body.
    #[must_use]
    pub fn max_batch_size(self, n: usize) -> Self {
        Self {
            max_batch_size: n,
            ..self
        }
    }

    /// Set whether to refuse the requests that any web page can make a browser
    /// send.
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

    /// Set the headers of which a request needs one that is not empty.
    ///
    /// A header that browsers send by themselves protects from nothing.
    #[must_use]
    pub fn preflight_headers<H: Into<Cow<'static, str>>>(
        self,
        headers: impl IntoIterator<Item = H>,
    ) -> Self {
        Self {
            preflight_headers: headers.into_iter().map(Into::into).collect(),
            ..self
        }
    }

    /// Set whether to refuse a client that accepts none of the content types of
    /// a GraphQL response.
    #[must_use]
    pub fn accept_check(self, accept_check: bool) -> Self {
        Self {
            accept_check,
            ..self
        }
    }

    /// Set whether a refused request is answered with the status 200 if the
    /// response is `application/json`.
    #[must_use]
    pub fn legacy_status(self, legacy_status: bool) -> Self {
        Self {
            legacy_status,
            ..self
        }
    }
}

/// Where the GraphQL request of an HTTP request is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestSource {
    /// In the query of the URL, for
    /// [`parse_query_string`](super::parse_query_string).
    QueryString,
    /// In the body, for [`receive_batch_body`](super::receive_batch_body).
    Body,
}

/// Decides from what comes before the body whether an HTTP request is one that a
/// server should read, and where the GraphQL request is.
///
/// `has_header` tells whether the request has a header with this name that is
/// not empty.
///
/// # Errors
///
/// What to answer with is [`ParseRequestError::to_response`].
pub fn check_request(
    method: &str,
    content_type: Option<&str>,
    has_header: &dyn Fn(&str) -> bool,
    opts: &RequestOptions,
) -> Result<RequestSource, ParseRequestError> {
    let (source, preflighted) = match method {
        "GET" => (
            RequestSource::QueryString,
            matches!(BodyType::parse(content_type), Ok(BodyType::Json)),
        ),
        "POST" => (
            RequestSource::Body,
            match BodyType::parse(content_type)? {
                BodyType::Json => true,
                BodyType::Multipart(_) => false,
            },
        ),
        _ => return Err(ParseRequestError::UnsupportedMethod),
    };
    if preflighted
        || !opts.preflight_check
        || opts.preflight_headers.iter().any(|name| has_header(name))
    {
        Ok(source)
    } else {
        Err(ParseRequestError::MissingPreflightHeader)
    }
}

/// The types of the bodies that can have a GraphQL request.
pub(super) enum BodyType {
    Json,
    /// With its parameters.
    #[cfg_attr(not(feature = "multipart"), allow(dead_code))]
    Multipart(Mime),
}

impl BodyType {
    pub(super) fn parse(content_type: Option<&str>) -> Result<Self, ParseRequestError> {
        let mime = content_type
            .and_then(|content_type| content_type.parse::<Mime>().ok())
            .ok_or(ParseRequestError::UnsupportedContentType)?;
        match mime.essence_str() {
            "application/json" | "application/graphql-response+json" => Ok(Self::Json),
            "multipart/form-data" if cfg!(feature = "multipart") => Ok(Self::Multipart(mime)),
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
        check_request(method, content_type, &|name| name == header, opts)
            .map_err(|err| err.http_status().as_u16())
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
                Ok(RequestSource::Body)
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

        let own = RequestOptions::default().preflight_headers(["x-own"]);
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
            [Err(400), Ok(RequestSource::Body), Ok(RequestSource::Body)]
        } else {
            [Err(415); 3]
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
