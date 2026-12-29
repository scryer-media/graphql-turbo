// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Which web pages may open a WebSocket.
//!
//! A browser sends the cookies of a site with a connection that a page of any other
//! site opens, and asks nobody first. All that the server gets to know of the page is
//! the header `Origin`.

use std::fmt::{self, Display, Formatter};

/// Which web pages may open a WebSocket.
///
/// A client that is no browser sends no header `Origin`, and is accepted by each of
/// these.
///
/// ```
/// use graphql_turbo::http::OriginPolicy;
///
/// let policy = OriginPolicy::listed(["https://example.com", "http://localhost:5173"]).unwrap();
/// let from = |origin: &'static str| {
///     let headers = [("host", "api.example.com"), ("origin", origin)];
///     policy.check(headers.map(|(name, value)| (name, value.as_bytes())), None)
/// };
/// assert!(from("https://example.com").is_ok());
/// assert!(from("https://api.example.com").is_err());
/// ```
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct OriginPolicy(Accepted);

#[derive(Debug, Default, Clone, PartialEq, Eq)]
enum Accepted {
    #[default]
    SameHost,
    Listed(Vec<Origin>),
    Any,
}

impl OriginPolicy {
    /// The pages of the host and the port that the request is for, which its header `Host`
    /// says. This is the default.
    ///
    /// Headers such as `X-Forwarded-Host` do not count. A proxy in front of the server
    /// has to leave `Host` as it is, or the origins have to be [`listed`](Self::listed).
    #[must_use]
    pub const fn same_host() -> Self {
        Self(Accepted::SameHost)
    }

    /// All pages, also those that have no origin to name, which send `null`.
    ///
    /// This is for a server that does not go by cookies, or by anything else that a
    /// browser sends on its own.
    #[must_use]
    pub const fn any() -> Self {
        Self(Accepted::Any)
    }

    /// The pages of these origins, such as `https://example.com`, and of no others: the
    /// one of the server has to be in the list as well if it has pages.
    ///
    /// An origin is a scheme, a host and maybe a port. The scheme and the host are the same
    /// in any case, and a port that is left out is the one of the scheme.
    ///
    /// # Errors
    ///
    /// If one of them is no origin. The error says which.
    pub fn listed<T: AsRef<str>>(
        origins: impl IntoIterator<Item = T>,
    ) -> Result<Self, InvalidOrigin> {
        let origins = origins.into_iter().enumerate();
        let origins = origins
            .map(|(index, origin)| Origin::read(origin.as_ref()).ok_or(InvalidOrigin { index }));
        Ok(Self(Accepted::Listed(origins.collect::<Result<_, _>>()?)))
    }

    /// Checks the headers of a request for a connection.
    ///
    /// `authority` is that of the URI, for a request that has no header `Host`, as with
    /// HTTP/2. The integrations call this before they accept a connection. A handler of
    /// your own that upgrades the connection itself has to do the same.
    ///
    /// # Errors
    ///
    /// If the page may not open one. The answer to that is `403 Forbidden`.
    pub fn check<'a>(
        &self,
        headers: impl IntoIterator<Item = (&'a str, &'a [u8])>,
        authority: Option<&str>,
    ) -> Result<(), OriginRefused> {
        if self.accepts(&mut headers.into_iter(), authority) {
            Ok(())
        } else {
            Err(OriginRefused)
        }
    }

    fn accepts(
        &self,
        headers: &mut dyn Iterator<Item = (&str, &[u8])>,
        authority: Option<&str>,
    ) -> bool {
        if self.0 == Accepted::Any {
            return true;
        }
        let mut origin = Header::Missing;
        let mut host = Header::Missing;
        for (name, value) in headers {
            if name.eq_ignore_ascii_case("origin") {
                origin.read(value);
            } else if name.eq_ignore_ascii_case("host") {
                host.read(value);
            }
        }
        let origin = match origin {
            Header::Missing => return true,
            Header::One(origin) => origin,
            Header::Several => return false,
        };
        let Some(origin) = text(origin).and_then(Parts::read) else {
            return false;
        };
        match &self.0 {
            Accepted::Any => true,
            Accepted::Listed(listed) => listed.iter().any(|listed| origin.is(listed)),
            Accepted::SameHost => {
                let host = match host {
                    Header::Missing => authority,
                    Header::One(host) => text(host),
                    Header::Several => None,
                };
                // Which port a host without one means depends on the scheme, and the
                // page has the same one, as far as the server can tell.
                host.and_then(host_and_port).is_some_and(|(host, port)| {
                    let default = default_port(origin.scheme);
                    default.is_some()
                        && host.eq_ignore_ascii_case(origin.host)
                        && port.or(default) == origin.port
                })
            }
        }
    }
}

/// A header that a request can have once.
enum Header<'a> {
    Missing,
    One(&'a [u8]),
    Several,
}

impl<'a> Header<'a> {
    fn read(&mut self, value: &'a [u8]) {
        *self = match self {
            Self::Missing => Self::One(value),
            Self::One(_) | Self::Several => Self::Several,
        };
    }
}

/// The scheme, the host and the port that a web page is from, such as
/// `https://example.com`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Origin {
    scheme: String,
    host: String,
    port: Option<u16>,
}

impl Origin {
    fn read(text: &str) -> Option<Self> {
        let origin = Parts::read(text)?;
        Some(Self {
            scheme: origin.scheme.to_ascii_lowercase(),
            host: origin.host.to_ascii_lowercase(),
            port: origin.port,
        })
    }
}

/// What an origin has.
struct Parts<'a> {
    scheme: &'a str,
    host: &'a str,
    /// `None` for a scheme without a port of its own.
    port: Option<u16>,
}

impl<'a> Parts<'a> {
    fn read(text: &'a str) -> Option<Self> {
        let (scheme, authority) = text.split_once("://")?;
        let is_scheme = |byte: u8| byte.is_ascii_alphanumeric() || b"+-.".contains(&byte);
        if scheme.is_empty() || !scheme.bytes().all(is_scheme) {
            return None;
        }
        let (host, port) = host_and_port(authority)?;
        Some(Self {
            scheme,
            host,
            port: port.or(default_port(scheme)),
        })
    }

    fn is(&self, origin: &Origin) -> bool {
        self.scheme.eq_ignore_ascii_case(&origin.scheme)
            && self.host.eq_ignore_ascii_case(&origin.host)
            && self.port == origin.port
    }
}

fn text(value: &[u8]) -> Option<&str> {
    std::str::from_utf8(value).ok()
}

fn default_port(scheme: &str) -> Option<u16> {
    let is = |name: &str| scheme.eq_ignore_ascii_case(name);
    if is("https") || is("wss") {
        Some(443)
    } else if is("http") || is("ws") {
        Some(80)
    } else {
        None
    }
}

/// Reads text such as `example.com:8080` or `[::1]:8080`. `None` if it is something
/// else, or has more than that.
fn host_and_port(text: &str) -> Option<(&str, Option<u16>)> {
    let (host, port) = if text.starts_with('[') {
        let (host, rest) = text.split_at(text.find(']')? + 1);
        match rest {
            "" => (host, ""),
            _ => (host, rest.strip_prefix(':')?),
        }
    } else {
        text.split_once(':').unwrap_or((text, ""))
    };
    let is_host = |byte: u8| byte.is_ascii_graphic() && !b"/?#@\\,".contains(&byte);
    if host.is_empty() || !host.bytes().all(is_host) {
        return None;
    }
    if port.is_empty() {
        return Some((host, None));
    }
    if !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((host, Some(port.parse().ok()?)))
}

/// One of the texts that [`OriginPolicy::listed`] was given is no origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidOrigin {
    index: usize,
}

impl InvalidOrigin {
    /// Which of them it is, counted from 0.
    #[must_use]
    pub const fn index(&self) -> usize {
        self.index
    }
}

impl Display for InvalidOrigin {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the origin at index {} is not a scheme, a host and maybe a port, such as \
             `https://example.com:8443`",
            self.index
        )
    }
}

impl std::error::Error for InvalidOrigin {}

/// The [`OriginPolicy`] has no place for the page that asks for a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OriginRefused;

impl Display for OriginRefused {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("a page of this origin may not open a connection")
    }
}

impl std::error::Error for OriginRefused {}

#[cfg(test)]
mod tests {
    use super::*;

    fn accepts(policy: &OriginPolicy, headers: &[(&str, &str)], authority: Option<&str>) -> bool {
        let headers = headers
            .iter()
            .map(|(name, value)| (*name, value.as_bytes()));
        policy.check(headers, authority).is_ok()
    }

    #[test]
    fn a_page_of_the_same_host_is_accepted() {
        for (origin, host, expected) in [
            ("https://example.com", "example.com", true),
            ("http://example.com", "example.com", true),
            ("https://Example.com", "example.COM", true),
            ("https://example.com", "example.com:443", true),
            ("https://example.com:443", "example.com", true),
            ("http://localhost:8000", "localhost:8000", true),
            ("http://[::1]:8000", "[::1]:8000", true),
            ("http://[::1]", "[::1]", true),
            // Another host.
            ("https://other.com", "example.com", false),
            ("https://a.example.com", "example.com", false),
            ("https://example.com.other.com", "example.com", false),
            ("https://example.com@other.com", "example.com", false),
            ("https://other.com/example.com", "example.com", false),
            // Another port.
            ("http://localhost:5173", "localhost:8000", false),
            ("https://example.com:8443", "example.com", false),
            ("https://example.com", "example.com:8443", false),
            ("http://example.com", "example.com:443", false),
            // No origin of a page of this server.
            ("null", "null", false),
            ("", "example.com", false),
            ("example.com", "example.com", false),
            ("https://", "", false),
            ("extension://example.com", "example.com", false),
            ("https://example.com:x", "example.com", false),
            ("https://example.com:+443", "example.com", false),
            ("https://example.com:65979", "example.com", false),
            ("https://[::1", "[::1", false),
            ("https://[::1]443", "[::1]", false),
            (
                "https://example.com https://example.com",
                "example.com",
                false,
            ),
            ("https://example.com", "", false),
            ("https://example.com", "u@example.com", false),
        ] {
            let headers = [("Host", host), ("Origin", origin)];
            let found = accepts(&OriginPolicy::same_host(), &headers, Some("other.com"));
            assert_eq!(found, expected, "{origin} {host}");
        }
    }

    #[test]
    fn the_host_is_that_of_the_request() {
        let policy = OriginPolicy::default();
        assert_eq!(policy, OriginPolicy::same_host());
        let origin = ("origin", "https://example.com");
        for (headers, authority, expected) in [
            // No browser.
            (&[][..], None, true),
            (&[("host", "example.com")], None, true),
            // HTTP/2 has no such header.
            (&[origin], Some("example.com"), true),
            (&[origin], Some("other.com"), false),
            (&[origin], None, false),
            // What a proxy adds can come from the client.
            (
                &[
                    origin,
                    ("host", "other.com"),
                    ("x-forwarded-host", "example.com"),
                    ("forwarded", "host=example.com"),
                ],
                None,
                false,
            ),
            // Which one counts is not known.
            (
                &[origin, ("host", "example.com"), ("host", "example.com")],
                None,
                false,
            ),
            (&[origin, origin, ("host", "example.com")], None, false),
        ] {
            assert_eq!(
                accepts(&policy, headers, authority),
                expected,
                "{headers:?}"
            );
        }
    }

    #[test]
    fn only_what_is_listed_is_accepted() {
        let listed = ["https://Example.com", "http://localhost:5173", "app://main"];
        let policy = OriginPolicy::listed(listed).unwrap();
        for (origin, expected) in [
            ("https://example.com", true),
            ("https://EXAMPLE.com:443", true),
            ("http://localhost:5173", true),
            ("app://main", true),
            ("http://example.com", false),
            ("https://example.com:8443", false),
            ("https://a.example.com", false),
            ("http://localhost", false),
            // The host of the server is no exception.
            ("https://api.example.com", false),
            ("null", false),
        ] {
            let headers = [("host", "api.example.com"), ("origin", origin)];
            assert_eq!(accepts(&policy, &headers, None), expected, "{origin}");
        }
        assert!(accepts(&policy, &[], None));

        for text in [
            "null",
            "*",
            "example.com",
            "https://example.com/",
            "https://*:x",
        ] {
            let refused = OriginPolicy::listed(["https://example.com", text, "null"]).unwrap_err();
            assert_eq!(refused.index(), 1, "{text}");
            assert_eq!(
                refused.to_string(),
                "the origin at index 1 is not a scheme, a host and maybe a port, such as \
                 `https://example.com:8443`"
            );
        }
    }

    #[test]
    fn all_pages_can_be_accepted() {
        for origin in ["https://other.com", "null", ""] {
            let headers = [("host", "example.com"), ("origin", origin)];
            assert!(accepts(&OriginPolicy::any(), &headers, None), "{origin}");
        }
    }
}
