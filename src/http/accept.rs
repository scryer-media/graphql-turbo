use std::fmt;

use super::{RequestOptions, is_accept_multipart_mixed};
use crate::{ParseRequestError, Response};

const GRAPHQL_RESPONSE: &str = "application/graphql-response+json; charset=utf-8";
const JSON: &str = "application/json; charset=utf-8";

/// Which content type a GraphQL response has.
///
/// The one of a response with a status from 200 to 299 is what the client prefers.
/// For any other status it is `application/graphql-response+json` if the client
/// accepts that at all, as the
/// [specification](https://graphql.github.io/graphql-over-http/draft/) wants it: with
/// `application/json` such a response could be one of a proxy that knows nothing
/// of GraphQL.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ResponseFormat {
    /// `application/graphql-response+json`, whatever the status is.
    GraphqlResponse,
    /// `application/json`, but `application/graphql-response+json` if the status
    /// is that of an error. This is for a client that accepts both and does not
    /// prefer the second one.
    #[default]
    Json,
    /// `application/json`, whatever the status is, for a client that does not
    /// accept the other type.
    JsonOnly,
    /// `application/json`, and status 200 for every GraphQL request that could be
    /// read, also if it was refused. See
    /// [`RequestOptions::legacy_status`](super::RequestOptions::legacy_status).
    LegacyJson,
}

impl ResponseFormat {
    /// The value of the header `Content-Type` for a response with this status.
    #[must_use]
    pub fn content_type(self, status: http::StatusCode) -> &'static str {
        match self {
            Self::Json if status.is_success() => JSON,
            Self::Json | Self::GraphqlResponse => GRAPHQL_RESPONSE,
            Self::JsonOnly | Self::LegacyJson => JSON,
        }
    }
}

/// Decides from the header `Accept` which content type the response has.
///
/// `accept` has the values of the header, one for each time that it is there. A
/// type with a more specific range takes its weight from that range, and one with
/// the weight 0 is not accepted. The type with the higher weight is taken. If both
/// have the same one, it is `application/graphql-response+json` if the client
/// names that type, and otherwise `application/json`: a client that takes
/// anything does not say that it knows the newer type. That is also what a request
/// without the header gets. [`ResponseFormat`] says what is different for errors.
///
/// # Errors
///
/// [`ParseRequestError::NotAcceptable`] if the client accepts neither type. If it
/// accepts the parts of a `multipart/mixed` response, or if
/// [`RequestOptions::accept_check`] is off, then what is not such a response is
/// sent as `application/graphql-response+json`.
pub fn response_format<'a>(
    accept: impl IntoIterator<Item = &'a str>,
    opts: &RequestOptions,
) -> Result<ResponseFormat, ParseRequestError> {
    decide(&mut accept.into_iter(), opts)
}

fn decide(
    accept: &mut dyn Iterator<Item = &str>,
    opts: &RequestOptions,
) -> Result<ResponseFormat, ParseRequestError> {
    let mut graphql = Weight::default();
    let mut json = Weight::default();
    let mut any = false;
    let mut mixed = false;
    for value in accept {
        mixed |= is_accept_multipart_mixed(value);
        for range in split(value, ',') {
            any = true;
            if let Some((range, weight)) = parse_range(range) {
                graphql.read(range, "application", "graphql-response+json", weight);
                json.read(range, "application", "json", weight);
            }
        }
    }
    if !any {
        graphql.weight = 1;
        json.weight = 1;
    }
    if graphql.weight == 0 && json.weight == 0 {
        return if mixed || !opts.accept_check {
            Ok(ResponseFormat::GraphqlResponse)
        } else {
            Err(ParseRequestError::NotAcceptable)
        };
    }
    let named = graphql.specificity == Specificity::Named;
    Ok(
        if graphql.weight > json.weight || (graphql.weight == json.weight && named) {
            ResponseFormat::GraphqlResponse
        } else if opts.legacy_status {
            ResponseFormat::LegacyJson
        } else if graphql.weight == 0 {
            ResponseFormat::JsonOnly
        } else {
            ResponseFormat::Json
        },
    )
}

/// How exactly a range names a type. A later one goes before an earlier one.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Specificity {
    #[default]
    None,
    AnyType,
    AnySubtype,
    Named,
}

/// How much a client wants a type.
#[derive(Debug, Default)]
struct Weight {
    specificity: Specificity,
    /// In thousandths.
    weight: u16,
}

impl Weight {
    fn read(&mut self, range: (&str, &str), kind: &str, subtype: &str, weight: u16) {
        let specificity = match range {
            ("*", "*") => Specificity::AnyType,
            (range, "*") if range.eq_ignore_ascii_case(kind) => Specificity::AnySubtype,
            (range, sub)
                if range.eq_ignore_ascii_case(kind) && sub.eq_ignore_ascii_case(subtype) =>
            {
                Specificity::Named
            }
            _ => return,
        };
        if specificity > self.specificity {
            *self = Self {
                specificity,
                weight,
            };
        } else if specificity == self.specificity {
            self.weight = self.weight.max(weight);
        }
    }
}

/// Reads a range such as `application/*;q=0.5`. `None` if it is malformed or asks
/// for another charset than UTF-8.
fn parse_range(range: &str) -> Option<((&str, &str), u16)> {
    let mut parts = split(range, ';');
    let (kind, subtype) = parts.next()?.split_once('/')?;
    let mut weight = 1_000;
    for parameter in parts {
        let (name, value) = parameter.split_once('=')?;
        let value = value.trim_matches('"');
        if name.eq_ignore_ascii_case("q") {
            weight = parse_weight(value)?;
        } else if name.eq_ignore_ascii_case("charset") && !value.eq_ignore_ascii_case("utf-8") {
            return None;
        }
    }
    Some(((kind, subtype), weight))
}

/// Reads a weight from 0 to 1 with up to three decimals.
fn parse_weight(value: &str) -> Option<u16> {
    let (whole, decimals) = value.split_once('.').unwrap_or((value, ""));
    if decimals.len() > 3 || !decimals.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let thousandths = format!("{decimals:0<3}").parse::<u16>().ok()?;
    match whole {
        "0" => Some(thousandths),
        "1" if thousandths == 0 => Some(1_000),
        _ => None,
    }
}

/// The trimmed parts between the separators that are not in quotes, without the
/// empty ones.
fn split(text: &str, separator: char) -> impl Iterator<Item = &str> {
    let mut quoted = false;
    let mut escaped = false;
    text.split(move |c: char| {
        if escaped {
            escaped = false;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        } else {
            return !quoted && c == separator;
        }
        false
    })
    .map(str::trim)
    .filter(|part| !part.is_empty())
}

/// Why an HTTP request is refused, and the content type to say so in.
#[derive(Debug)]
pub struct RequestRefusal {
    /// What is wrong with the request.
    pub error: ParseRequestError,
    /// The content type of the response.
    pub format: ResponseFormat,
}

impl RequestRefusal {
    /// The response to the request. See [`ParseRequestError::to_response`].
    #[must_use]
    pub fn to_response(&self) -> Response {
        self.error.to_response(self.format)
    }
}

impl fmt::Display for RequestRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for RequestRefusal {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.error.source()
    }
}

/// The client is one that takes `application/graphql-response+json`.
impl From<ParseRequestError> for RequestRefusal {
    fn from(error: ParseRequestError) -> Self {
        Self {
            error,
            format: ResponseFormat::GraphqlResponse,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRAPHQL: Option<ResponseFormat> = Some(ResponseFormat::GraphqlResponse);
    const JSON: Option<ResponseFormat> = Some(ResponseFormat::Json);
    const JSON_ONLY: Option<ResponseFormat> = Some(ResponseFormat::JsonOnly);

    fn format(accept: &[&str]) -> Option<ResponseFormat> {
        match response_format(accept.iter().copied(), &RequestOptions::default()) {
            Ok(format) => Some(format),
            Err(ParseRequestError::NotAcceptable) => None,
            Err(err) => panic!("{err}"),
        }
    }

    #[test]
    fn the_client_decides_on_the_content_type() {
        for (accept, expected) in [
            ("", JSON),
            (" , ", JSON),
            ("application/json", JSON_ONLY),
            ("application/graphql-response+json", GRAPHQL),
            ("Application/GraphQL-Response+JSON", GRAPHQL),
            ("application/graphql-response+json; charset=utf-8", GRAPHQL),
            (
                r#"application/graphql-response+json;charset="UTF-8""#,
                GRAPHQL,
            ),
            (
                "application/graphql-response+json; charset=iso-8859-1",
                None,
            ),
            // The same weight.
            (
                "application/json, application/graphql-response+json",
                GRAPHQL,
            ),
            ("application/graphql-response+json, */*", GRAPHQL),
            // The weights decide.
            (
                "application/graphql-response+json, application/json;q=0.9",
                GRAPHQL,
            ),
            (
                "application/graphql-response+json;q=0.9, application/json",
                JSON,
            ),
            ("application/graphql-response+json;q=0.1, */*", JSON),
            ("application/json;q=0.1, */*;q=0.2", GRAPHQL),
            ("application/json;q=0.001", JSON_ONLY),
            // Wildcards.
            ("*/*", JSON),
            ("application/*", JSON),
            ("text/html,application/xml;q=0.9,*/*;q=0.8", JSON),
            ("*/*, application/json;q=0", GRAPHQL),
            ("application/*;q=0, application/json", JSON_ONLY),
            ("*/*, application/graphql-response+json;q=0", JSON_ONLY),
            // Neither is accepted.
            ("text/html", None),
            ("text/*", None),
            ("application/json;q=0", None),
            ("application/json;q=0.000, text/html", None),
            ("*/*;q=0", None),
            // Quotes.
            (r#"text/html;a=", application/json""#, None),
            (r#"text/html;a="\", application/json", */*"#, JSON),
            // Malformed parts are left out.
            ("json", None),
            ("application/json;q=2", None),
            ("application/json;q=nan", None),
            ("application/json;q", None),
            ("application/json;q=0.1234, */*", JSON),
        ] {
            assert_eq!(format(&[accept]), expected, "{accept}");
        }
        assert_eq!(format(&[]), JSON);
        assert_eq!(
            format(&["text/html", "application/graphql-response+json"]),
            GRAPHQL
        );
    }

    #[test]
    fn a_client_can_ask_for_what_is_not_a_response_of_json() {
        let mixed = "multipart/mixed; boundary=graphql; subscriptionSpec=1.0";
        assert_eq!(format(&[mixed]), GRAPHQL);
        let off = RequestOptions::default().accept_check(false);
        assert_eq!(
            response_format(["text/event-stream"], &off).ok(),
            Some(ResponseFormat::GraphqlResponse)
        );
        assert_eq!(response_format(["application/json"], &off).ok(), JSON_ONLY);
    }

    #[test]
    fn a_server_can_keep_the_old_status() {
        let legacy = RequestOptions::default().legacy_status(true);
        for (accept, expected) in [
            ("application/json", Some(ResponseFormat::LegacyJson)),
            ("*/*", Some(ResponseFormat::LegacyJson)),
            ("", Some(ResponseFormat::LegacyJson)),
            ("application/graphql-response+json", GRAPHQL),
            ("text/html", None),
        ] {
            assert_eq!(
                response_format([accept], &legacy).ok(),
                expected,
                "{accept}"
            );
        }
    }

    #[test]
    fn the_type_of_an_error_is_the_newer_one_where_it_is_accepted() {
        for (format, ok, error) in [
            (
                ResponseFormat::GraphqlResponse,
                GRAPHQL_RESPONSE,
                GRAPHQL_RESPONSE,
            ),
            (ResponseFormat::Json, super::JSON, GRAPHQL_RESPONSE),
            (ResponseFormat::JsonOnly, super::JSON, super::JSON),
            (ResponseFormat::LegacyJson, super::JSON, super::JSON),
        ] {
            assert_eq!(format.content_type(http::StatusCode::OK), ok);
            for status in [
                http::StatusCode::BAD_REQUEST,
                http::StatusCode::UNPROCESSABLE_ENTITY,
                http::StatusCode::INTERNAL_SERVER_ERROR,
            ] {
                assert_eq!(format.content_type(status), error, "{format:?}");
            }
        }
    }
}
