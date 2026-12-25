use super::{RequestOptions, is_accept_multipart_mixed};
use crate::{ParseRequestError, Response};

/// The content type of a GraphQL response, which also decides on its status.
///
/// See the [specification](https://graphql.github.io/graphql-over-http/draft/).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ResponseFormat {
    /// `application/graphql-response+json`. The status is 400 if the request
    /// was refused before it was executed, so the response has no `data`.
    GraphqlResponse,
    /// `application/json`, for the clients that do not know the other type. The
    /// status is 200 for every GraphQL request, also if it was refused, because
    /// such a client may not read the body of anything else.
    #[default]
    Json,
}

impl ResponseFormat {
    /// The value of the header `Content-Type`.
    #[must_use]
    pub const fn content_type(self) -> &'static str {
        match self {
            Self::GraphqlResponse => "application/graphql-response+json",
            Self::Json => "application/json",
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
/// without the header gets.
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

fn decide<'a>(
    accept: &mut dyn Iterator<Item = &'a str>,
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
        return Ok(ResponseFormat::Json);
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
            ("application/json", JSON),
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
            ("application/json;q=0.001", JSON),
            // Wildcards.
            ("*/*", JSON),
            ("application/*", JSON),
            ("text/html,application/xml;q=0.9,*/*;q=0.8", JSON),
            ("*/*, application/json;q=0", GRAPHQL),
            ("application/*;q=0, application/json", JSON),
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
        assert_eq!(
            response_format(["application/json"], &off).ok(),
            Some(ResponseFormat::Json)
        );
    }
}
