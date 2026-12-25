//! `304 Not Modified` for a client that has the response already.

#[cfg(not(all(feature = "persisted-queries", feature = "resolvers")))]
pub(crate) use off::Condition;
#[cfg(all(feature = "persisted-queries", feature = "resolvers"))]
pub(crate) use on::Condition;

#[cfg(all(feature = "persisted-queries", feature = "resolvers"))]
mod on {
    use std::{
        borrow::Cow,
        fmt::Write,
        hash::{BuildHasher, RandomState},
        sync::LazyLock,
    };

    use http::{HeaderMap, HeaderValue, StatusCode, header};

    use crate::{CacheControl, hash, http::RequestOptions};

    /// The seed of a server that has none set.
    static SEED: LazyLock<u64> = LazyLock::new(|| RandomState::new().hash_one(()));

    /// What decides whether the client has the response already, if the request
    /// asked for that.
    #[derive(Debug, Default, PartialEq)]
    pub(crate) struct Condition(Option<Box<Asked>>);

    #[derive(Debug, PartialEq)]
    struct Asked {
        /// The values of `If-None-Match`, with a comma between them.
        tags: Vec<u8>,
        /// Whether the client says who it is.
        credentials: bool,
        /// The value of `Vary`.
        vary: Cow<'static, str>,
        /// Of the hash in a tag.
        seed: u64,
    }

    impl Condition {
        pub(crate) fn new(
            headers: &mut dyn Iterator<Item = (&str, &[u8])>,
            options: &RequestOptions,
        ) -> Self {
            if !options.conditional_get {
                return Self::default();
            }
            let mut tags = Vec::new();
            let mut credentials = false;
            for (name, value) in headers {
                if name.eq_ignore_ascii_case("if-none-match") {
                    if !tags.is_empty() {
                        tags.push(b',');
                    }
                    tags.extend_from_slice(value);
                }
                credentials |= options
                    .credential_headers
                    .iter()
                    .any(|header| header.eq_ignore_ascii_case(name));
            }
            let vary = match &*options.credential_headers {
                [one, two] if one == "authorization" && two == "cookie" => {
                    Cow::Borrowed("accept, authorization, cookie")
                }
                names => names
                    .iter()
                    .fold("accept".to_string(), |mut vary, name| {
                        let _ = write!(vary, ", {name}");
                        vary
                    })
                    .into(),
            };
            Self(Some(Box::new(Asked {
                tags,
                credentials,
                vary,
                seed: options.etag_seed.map_or_else(|| *SEED, |seed| seed.0),
            })))
        }

        /// Restricts who may keep a response without errors.
        pub(crate) fn restrict(&self, cache_control: &mut CacheControl) {
            let Some(asked) = &self.0 else {
                return;
            };
            cache_control.public &= !asked.credentials;
            if !cache_control.has_max_age() {
                cache_control.max_age = CacheControl::NO_CACHE;
            }
        }

        /// The same for what a resolver set, which knows nothing of the client.
        pub(crate) fn restrict_headers(&self, headers: &mut HeaderMap) {
            if !self.0.as_ref().is_some_and(|asked| asked.credentials) {
                return;
            }
            let values = headers.get_all(header::CACHE_CONTROL).iter();
            let directives = values.flat_map(|value| value.as_bytes().split(|byte| *byte == b','));
            let mut control = Vec::new();
            for directive in directives.map(<[u8]>::trim_ascii) {
                if !["", "public", "private"]
                    .iter()
                    .any(|name| directive.eq_ignore_ascii_case(name.as_bytes()))
                {
                    control.extend_from_slice(directive);
                    control.extend_from_slice(b", ");
                }
            }
            control.extend_from_slice(b"private");
            let control = HeaderValue::from_bytes(&control);
            let control = control.unwrap_or_else(|_| HeaderValue::from_static("no-store"));
            headers.insert(header::CACHE_CONTROL, control);
        }

        /// What `Vary` has to say.
        pub(crate) fn vary(&self) -> Option<HeaderValue> {
            Some(match &self.0.as_ref()?.vary {
                Cow::Borrowed(vary) => HeaderValue::from_static(vary),
                Cow::Owned(vary) => {
                    HeaderValue::from_str(vary).unwrap_or_else(|_| HeaderValue::from_static("*"))
                }
            })
        }

        /// Adds the tag of a response that may be kept, and leaves out its body if
        /// the client has it.
        pub(crate) fn check(&self, response: &mut http::Response<Vec<u8>>) {
            let Some(asked) = &self.0 else {
                return;
            };
            if is_never_kept(response.headers()) {
                return;
            }
            let own = response.headers().get(header::ETAG);
            let tag = own
                .cloned()
                .unwrap_or_else(|| tag_of(asked.seed, response.body()));
            if matches(&asked.tags, tag.as_bytes()) {
                *response.status_mut() = StatusCode::NOT_MODIFIED;
                response.headers_mut().remove(header::CONTENT_TYPE);
                *response.body_mut() = Vec::new();
            }
            response.headers_mut().insert(header::ETAG, tag);
        }
    }

    /// A resolver may have set the header.
    fn is_never_kept(headers: &HeaderMap) -> bool {
        headers
            .get_all(header::CACHE_CONTROL)
            .iter()
            .flat_map(|value| value.as_bytes().split(|byte| *byte == b','))
            .any(|directive| directive.trim_ascii().eq_ignore_ascii_case(b"no-store"))
    }

    /// The hash and the length of the body. The tag is a weak one, as a layer may
    /// compress the body after this.
    fn tag_of(seed: u64, body: &[u8]) -> HeaderValue {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let mut tag = *b"W/\"________________________________\"";
        let parts = [hash::seeded(seed, body), body.len() as u64];
        let bytes = parts.into_iter().flat_map(u64::to_be_bytes);
        for (digits, byte) in tag[3..35].as_chunks_mut::<2>().0.iter_mut().zip(bytes) {
            *digits = [byte >> 4, byte & 15].map(|digit| DIGITS[usize::from(digit)]);
        }
        HeaderValue::from_bytes(&tag).unwrap_or_else(|_| HeaderValue::from_static("\"\""))
    }

    /// Whether a tag is in the value of `If-None-Match`. Whether they are weak does
    /// not matter for that header.
    fn matches(tags: &[u8], tag: &[u8]) -> bool {
        let tag = tag.strip_prefix(b"W/").unwrap_or(tag);
        let mut rest = tags.trim_ascii();
        if rest == b"*" {
            return true;
        }
        // A comma may be in a tag, so they end where their quotes do.
        while let Some(start) = rest.iter().position(|byte| *byte == b'"') {
            rest = &rest[start..];
            let Some(len) = rest[1..].iter().position(|byte| *byte == b'"') else {
                return false;
            };
            let (one, others) = rest.split_at(len + 2);
            if one == tag {
                return true;
            }
            rest = others;
        }
        false
    }
}

#[cfg(not(all(feature = "persisted-queries", feature = "resolvers")))]
mod off {
    /// Nothing asks whether the client has the response without the feature.
    #[derive(Debug, Default, PartialEq)]
    pub(crate) struct Condition;

    impl Condition {
        #[cfg(feature = "resolvers")]
        pub(crate) fn new(
            _headers: &mut dyn Iterator<Item = (&str, &[u8])>,
            _options: &crate::http::RequestOptions,
        ) -> Self {
            Self
        }

        pub(crate) fn restrict(&self, _cache_control: &mut crate::CacheControl) {}

        pub(crate) fn restrict_headers(&self, _headers: &mut http::HeaderMap) {}

        pub(crate) fn vary(&self) -> Option<http::HeaderValue> {
            None
        }

        pub(crate) fn check(&self, _response: &mut http::Response<Vec<u8>>) {}
    }
}
