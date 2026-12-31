// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    any::Any,
    borrow::Cow,
    collections::BTreeMap,
    fmt::{self, Debug, Display, Formatter, Write},
    marker::PhantomData,
    ops::Range,
    sync::Arc,
};

#[cfg(feature = "resolvers")]
use graphql_turbo_value::json;
use serde_core::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{Error as DeError, Unexpected, Visitor},
    ser::SerializeStruct,
};

#[cfg(feature = "resolvers")]
use crate::members::read_members;
use crate::{
    DeserializerError, ErrorCode, InputType, Pos, UploadError, Value, members::transparent,
    misfit::Misfit, parser,
};

#[cfg(feature = "resolvers")]
mod request;

#[cfg(all(feature = "resolvers", feature = "multipart"))]
pub use request::MultipartError;
#[cfg(feature = "resolvers")]
pub use request::ParseRequestError;

/// Extensions to the error.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ErrorExtensionValues(BTreeMap<String, Value>);

transparent!(ErrorExtensionValues);

impl ErrorExtensionValues {
    /// Whether there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Set an extension value.
    pub fn set(&mut self, name: impl AsRef<str>, value: impl Into<Value>) {
        self.0.insert(name.as_ref().to_string(), value.into());
    }

    /// Unset an extension value.
    pub fn unset(&mut self, name: impl AsRef<str>) {
        self.0.remove(name.as_ref());
    }

    /// Get an extension value.
    pub fn get(&self, name: impl AsRef<str>) -> Option<&Value> {
        self.0.get(name.as_ref())
    }

    /// Iterate over the extension values.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &Value)> {
        self.0.iter()
    }
}

impl<K: Into<String>, V: Into<Value>> FromIterator<(K, V)> for ErrorExtensionValues {
    fn from_iter<T: IntoIterator<Item = (K, V)>>(iter: T) -> Self {
        Self(
            iter.into_iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
        )
    }
}

impl IntoIterator for ErrorExtensionValues {
    type Item = (String, Value);
    type IntoIter = std::collections::btree_map::IntoIter<String, Value>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

/// What most errors have little of. It is behind one pointer, because the results
/// that errors are in are returned from every resolver.
#[derive(Clone, Default)]
struct Detail {
    source: Option<Arc<dyn Any + Send + Sync>>,
    locations: Locations,
    path: Box<[PathSegment]>,
    extensions: Option<Box<ErrorExtensionValues>>,
    shown: Option<Box<Range<usize>>>,
}

// A response may have 100,000 errors.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<Detail>() == 64);

/// The source of [`Error::unwanted_null`].
#[cfg(feature = "dynamic-schema")]
struct UnwantedNull;

/// Where an error is. Nearly every one is at one place, which takes no memory of its own.
#[derive(Clone)]
enum Locations {
    One(Pos),
    Any(Box<[Pos]>),
}

impl Default for Locations {
    fn default() -> Self {
        Self::Any(Box::default())
    }
}

impl Locations {
    fn as_slice(&self) -> &[Pos] {
        match self {
            Self::One(pos) => std::slice::from_ref(pos),
            Self::Any(all) => all,
        }
    }
}

/// The bytes of a message that show a value of the request, if it does. For a
/// value that turns out to be secret.
pub(crate) type Shown = Option<Range<usize>>;

/// Why a value was refused.
pub(crate) struct Reason {
    pub(crate) text: String,
    pub(crate) shown: Shown,
}

/// What stands for a value that is secret.
pub(crate) const SECRET: &str = "<secret>";

/// Takes the value out of an error about it. The message is not changed if it is
/// another one by now.
pub(crate) fn hide_value(
    message: &mut String,
    shown: &mut Shown,
    extensions: &mut ErrorExtensionValues,
) {
    if let Some(range) = shown.take()
        && message.get(range.clone()).is_some()
    {
        message.replace_range(range, SECRET);
    }
    extensions.unset("actual");
}

/// The [`Detail`] of an error, if it has any.
#[derive(Clone, Default)]
struct Details(Option<Box<Detail>>);

impl Details {
    fn get(&self) -> Option<&Detail> {
        self.0.as_deref()
    }

    fn extensions(&self) -> &ErrorExtensionValues {
        static NONE: ErrorExtensionValues = ErrorExtensionValues(BTreeMap::new());
        let extensions = self.get().and_then(|detail| detail.extensions.as_deref());
        extensions.unwrap_or(&NONE)
    }

    fn extensions_mut(&mut self) -> &mut ErrorExtensionValues {
        self.get_mut().extensions.get_or_insert_default()
    }

    /// Sets all of them, in place of those it has.
    fn set_extensions(&mut self, extensions: ErrorExtensionValues) {
        if !extensions.is_empty() {
            self.get_mut().extensions = Some(Box::new(extensions));
        } else if let Some(detail) = &mut self.0 {
            detail.extensions = None;
        }
    }

    fn get_mut(&mut self) -> &mut Detail {
        self.0.get_or_insert_default()
    }

    fn source<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.any_source()?.downcast_ref()
    }

    /// The source as it was given.
    fn any_source(&self) -> Option<&(dyn Any + Send + Sync)> {
        let source = self.get()?.source.as_deref()?;
        Some(match source.downcast_ref::<StdSource>() {
            Some(source) => &*source.value,
            None => source,
        })
    }

    /// The source as an error of the standard library, if it is known to be one.
    fn std_source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        let source = self.get()?.source.as_deref()?;
        if let Some(source) = source.downcast_ref::<StdSource>() {
            return (source.as_error)(&*source.value);
        }
        if let Some(source) = source.downcast_ref::<Box<dyn std::error::Error + Send + Sync>>() {
            return Some(&**source);
        }
        let source = source.downcast_ref::<Arc<dyn std::error::Error + Send + Sync>>()?;
        Some(&**source)
    }
}

/// How a source is seen as an error of the standard library.
type AsStd = fn(&(dyn Any + Send + Sync)) -> Option<&(dyn std::error::Error + 'static)>;

/// A source that is known to be an error of the standard library.
struct StdSource {
    value: Arc<dyn Any + Send + Sync>,
    as_error: AsStd,
}

fn as_std<E: std::error::Error + Send + Sync + 'static>(
    source: &(dyn Any + Send + Sync),
) -> Option<&(dyn std::error::Error + 'static)> {
    source.downcast_ref::<E>().map(|source| source as _)
}

/// What is written for the extensions of an error: its code, unless they have
/// one already, and then all of them.
fn written_extensions(
    code: Option<ErrorCode>,
    extensions: &ErrorExtensionValues,
) -> impl Iterator<Item = (&str, Cow<'_, Value>)> {
    code.filter(|_| !extensions.0.contains_key("code"))
        .map(|code| ("code", Cow::Owned(code.into())))
        .into_iter()
        .chain(
            extensions
                .iter()
                .map(|(name, value)| (name.as_str(), Cow::Borrowed(value))),
        )
}

fn sent_extensions(
    code: Option<ErrorCode>,
    extensions: &ErrorExtensionValues,
) -> ErrorExtensionValues {
    let mut sent = extensions.clone();
    if let Some(code) = code.filter(|_| !sent.0.contains_key("code")) {
        sent.0.insert("code".to_string(), code.into());
    }
    sent
}

/// The extensions of an error, as they are written.
struct Extensions<'a>(Option<ErrorCode>, &'a ErrorExtensionValues);

impl Serialize for Extensions<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(written_extensions(self.0, self.1))
    }
}

/// Takes the code of this library out of the extensions, if they have one.
fn take_code(extensions: &mut ErrorExtensionValues) -> Option<ErrorCode> {
    let code = match extensions.get("code") {
        Some(Value::String(code)) => ErrorCode::from_wire(code)?,
        _ => return None,
    };
    extensions.unset("code");
    Some(code)
}

/// The `code` that is sent.
fn sent_code(code: Option<ErrorCode>, extensions: &ErrorExtensionValues) -> Option<&str> {
    match extensions.get("code") {
        Some(Value::String(code)) => Some(code),
        Some(_) => None,
        None => code.map(ErrorCode::as_str),
    }
}

/// An error in a GraphQL server.
#[derive(Clone)]
pub struct ServerError {
    /// An explanatory message of the error.
    pub message: String,
    /// What went wrong, for a client to decide on. It is written as `code` into
    /// the extensions, unless they have a `code` of their own.
    pub code: Option<ErrorCode>,
    details: Details,
}

impl Serialize for ServerError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut error = serializer.serialize_struct("ServerError", 4)?;
        error.serialize_field("message", &self.message)?;
        if !self.locations().is_empty() {
            error.serialize_field("locations", self.locations())?;
        }
        if !self.path().is_empty() {
            error.serialize_field("path", self.path())?;
        }
        if has_extensions(self.code, self.extensions()) {
            error.serialize_field("extensions", &Extensions(self.code, self.extensions()))?;
        }
        error.end()
    }
}

#[cfg(feature = "resolvers")]
impl<'de> Deserialize<'de> for ServerError {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let fields = read_members!(deserializer, "an error", {
            message = "message": String,
            locations = "locations": Vec<Pos>,
            path = "path": Vec<PathSegment>,
            extensions = "extensions": Option<ErrorExtensionValues>,
        })?;
        let Some(message) = fields.message else {
            return Err(DeError::missing_field("message"));
        };
        let mut extensions = fields.extensions.flatten().unwrap_or_default();
        let mut err = Self::new(message, None);
        err.code = take_code(&mut extensions);
        Ok(err
            .with_locations(fields.locations.unwrap_or_default())
            .with_path(fields.path.unwrap_or_default())
            .with_extensions(extensions))
    }
}

fn has_extensions(code: Option<ErrorCode>, extensions: &ErrorExtensionValues) -> bool {
    code.is_some() || !extensions.is_empty()
}

impl Debug for ServerError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerError")
            .field("message", &self.message)
            .field("code", &self.code)
            .field("locations", &self.locations())
            .field("path", &self.path())
            .field("extensions", self.extensions())
            .finish()
    }
}

impl PartialEq for ServerError {
    fn eq(&self, other: &Self) -> bool {
        self.message.eq(&other.message)
            && self.code == other.code
            && self.locations().eq(other.locations())
            && self.path().eq(other.path())
            && self.extensions().eq(other.extensions())
    }
}

impl ServerError {
    /// Writes the error as JSON, the same text as serializing it gives.
    #[cfg(feature = "resolvers")]
    pub(crate) fn write_json(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(b"{\"message\":");
        json::write_str(out, &self.message);
        if !self.locations().is_empty() {
            out.extend_from_slice(b",\"locations\":");
            json::write_list(out, self.locations(), |out, pos| {
                out.extend_from_slice(b"{\"line\":");
                json::write_uint(out, pos.line as u64);
                out.extend_from_slice(b",\"column\":");
                json::write_uint(out, pos.column as u64);
                out.push(b'}');
            });
        }
        if !self.path().is_empty() {
            out.extend_from_slice(b",\"path\":");
            json::write_list(out, self.path(), |out, segment| match segment {
                PathSegment::Field(name) => json::write_str(out, name),
                PathSegment::Index(idx) => json::write_uint(out, *idx as u64),
            });
        }
        if has_extensions(self.code, self.extensions()) {
            out.extend_from_slice(b",\"extensions\":{");
            for (idx, (name, value)) in written_extensions(self.code, self.extensions()).enumerate()
            {
                if idx > 0 {
                    out.push(b',');
                }
                json::write_str(out, name);
                out.push(b':');
                value.write_json(out);
            }
            out.push(b'}');
        }
        out.push(b'}');
    }

    /// How long [`write_json`](Self::write_json) makes it.
    #[cfg(feature = "resolvers")]
    pub(crate) fn json_len(&self) -> usize {
        // With a comma after each item, which the last one has not.
        const LOCATION: usize = r#"{"line":,"column":},"#.len();
        let mut len = r#"{"message":}"#.len() + json::str_len(&self.message);
        if !self.locations().is_empty() {
            let digits = |pos: &Pos| {
                json::uint_len(pos.line as u64) + json::uint_len(pos.column as u64) + LOCATION
            };
            let locations = self.locations().iter().map(digits);
            len += r#","locations":[]"#.len() - 1 + locations.sum::<usize>();
        }
        if !self.path().is_empty() {
            let path = self.path().iter().map(|segment| match segment {
                PathSegment::Field(name) => json::str_len(name) + 1,
                PathSegment::Index(idx) => json::uint_len(*idx as u64) + 1,
            });
            len += r#","path":[]"#.len() - 1 + path.sum::<usize>();
        }
        if has_extensions(self.code, self.extensions()) {
            // With a colon as well.
            let code = self.code;
            let code = code.filter(|_| !self.extensions().0.contains_key("code"));
            let code = code.map_or(0, |code| r#""code":,"#.len() + json::str_len(code.as_str()));
            let others = self.extensions().iter();
            let others = others.map(|(name, value)| json::str_len(name) + value.json_len() + 2);
            len += r#","extensions":{}"#.len() - 1 + code + others.sum::<usize>();
        }
        len
    }

    /// Create a new server error with the message, and without a code.
    pub fn new(message: impl Into<String>, pos: Option<Pos>) -> Self {
        let mut details = Details::default();
        if let Some(pos) = pos {
            details.get_mut().locations = Locations::One(pos);
        }
        Self {
            message: message.into(),
            code: None,
            details,
        }
    }

    /// Create a new server error with a code and the message.
    pub fn coded(code: ErrorCode, message: impl Into<String>, pos: Option<Pos>) -> Self {
        Self {
            code: Some(code),
            ..Self::new(message, pos)
        }
    }

    /// The `code` that is sent in the extensions: the one that is set there, or
    /// else [`ServerError::code`].
    ///
    /// This is how a server reads the code of an error. The field
    /// [`code`](Self::code) has only codes of this library, and
    /// [`extensions`](Self::extensions) only what was set there.
    #[must_use]
    pub fn sent_code(&self) -> Option<&str> {
        sent_code(self.code, self.extensions())
    }

    /// All extensions as they are sent, with the `code` that
    /// [`sent_code`](Self::sent_code) returns. A server that passes an error on
    /// in a format of its own reads these.
    #[must_use]
    pub fn sent_extensions(&self) -> ErrorExtensionValues {
        sent_extensions(self.code, self.extensions())
    }

    /// Where the error occurred in the document.
    #[must_use]
    pub fn locations(&self) -> &[Pos] {
        let detail = self.details.get();
        detail.map_or(&[], |detail| detail.locations.as_slice())
    }

    /// The path to the field that the error is about, if a resolver caused it or
    /// what it returned.
    #[must_use]
    pub fn path(&self) -> &[PathSegment] {
        self.details.get().map_or(&[], |detail| &detail.path)
    }

    /// The [`path`](Self::path) as text, with a dot between two segments, or none if the
    /// error is about no field.
    #[must_use]
    pub fn path_text(&self) -> Option<String> {
        let (first, rest) = self.path().split_first()?;
        let mut text = first.to_string();
        for segment in rest {
            text.push('.');
            text.push_str(&segment.to_string());
        }
        Some(text)
    }

    /// The extensions of the error, without the [`code`](Self::code).
    #[must_use]
    pub fn extensions(&self) -> &ErrorExtensionValues {
        self.details.extensions()
    }

    /// The extensions of the error, to change them.
    pub fn extensions_mut(&mut self) -> &mut ErrorExtensionValues {
        self.details.extensions_mut()
    }

    /// Sets the code.
    #[must_use]
    pub fn with_code(mut self, code: ErrorCode) -> Self {
        self.code = Some(code);
        self
    }

    /// Sets the source, which [`source`](Self::source) returns. It is not sent.
    #[must_use]
    pub fn with_source(mut self, source: impl Any + Send + Sync) -> Self {
        self.details.get_mut().source = Some(Arc::new(source));
        self
    }

    /// Sets all of the extensions, in place of those it has.
    #[must_use]
    pub fn with_extensions(mut self, extensions: ErrorExtensionValues) -> Self {
        self.details.set_extensions(extensions);
        self
    }

    /// Sets where the error occurred.
    #[must_use]
    pub fn with_locations(mut self, locations: Vec<Pos>) -> Self {
        if !locations.is_empty() || !self.locations().is_empty() {
            self.details.get_mut().locations = match *locations {
                [pos] => Locations::One(pos),
                _ => Locations::Any(locations.into()),
            };
        }
        self
    }

    /// Sets the path to the field that the error is about.
    #[must_use]
    pub fn with_path(mut self, path: Vec<PathSegment>) -> Self {
        if !path.is_empty() || !self.path().is_empty() {
            self.details.get_mut().path = path.into();
        }
        self
    }

    /// Set an extension value.
    #[must_use]
    pub fn with_extension(mut self, name: impl AsRef<str>, value: impl Into<Value>) -> Self {
        self.extensions_mut().set(name, value);
        self
    }

    /// Whether it only says that a value is `null` which may not be.
    #[cfg(feature = "dynamic-schema")]
    pub(crate) fn is_unwanted_null(&self) -> bool {
        self.source::<UnwantedNull>().is_some()
    }

    /// Takes the value of an argument that is secret out of the error about it.
    #[doc(hidden)]
    pub fn hide_value(&mut self) {
        let Some(detail) = &mut self.details.0 else {
            return;
        };
        let mut shown = detail.shown.take().map(|shown| *shown);
        let extensions = detail.extensions.as_deref_mut();
        let none = &mut ErrorExtensionValues::default();
        hide_value(&mut self.message, &mut shown, extensions.unwrap_or(none));
    }

    /// The error for something that is past a `limit`, with the `actual` value if all of it
    /// was counted. What stops at the limit does not know it.
    #[cold]
    pub(crate) fn past_limit(
        code: ErrorCode,
        message: impl Into<String>,
        pos: Option<Pos>,
        limit: Option<usize>,
        actual: Option<usize>,
    ) -> Self {
        let mut err = Self::coded(code, message, pos);
        for (name, number) in [("limit", limit), ("actual", actual)] {
            if let Some(number) = number {
                err = err.with_extension(name, number);
            }
        }
        err
    }

    /// Get the source of the error.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use std::io::ErrorKind;
    ///
    /// use graphql_turbo::*;
    ///
    /// struct Query;
    ///
    /// #[Object]
    /// impl Query {
    ///     async fn value(&self) -> Result<i32> {
    ///         Err(Error::new_with_source(std::io::Error::other("my error")))
    ///     }
    /// }
    ///
    /// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
    /// let err = schema
    ///     .execute("{ value }")
    ///     .await
    ///     .into_result()
    ///     .unwrap_err()
    ///     .remove(0);
    /// assert!(err.source::<std::io::Error>().is_some());
    /// # });
    /// ```
    pub fn source<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.details.source()
    }
}

impl Display for ServerError {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ServerError {}

impl From<ServerError> for Vec<ServerError> {
    fn from(single: ServerError) -> Self {
        vec![single]
    }
}

impl From<parser::Error> for ServerError {
    fn from(e: parser::Error) -> Self {
        let code = match e {
            parser::Error::TooManyItems { .. } => ErrorCode::TooManyDocumentItems,
            parser::Error::TooManyNestedSelections { .. } => ErrorCode::TooManyNestedSelections,
            parser::Error::RecursionLimitExceeded { .. } => ErrorCode::RecursionLimitExceeded,
            _ => ErrorCode::ParseFailed,
        };
        Self::coded(code, e.to_string(), None).with_locations(e.positions().collect())
    }
}

/// A segment of path to a resolver.
///
/// This is like [`QueryPathSegment`](enum.QueryPathSegment.html), but owned and
/// used as a part of errors instead of during execution.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PathSegment {
    /// A field in an object.
    Field(String),
    /// An index in a list.
    Index(usize),
}

impl Display for PathSegment {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Field(name) => f.write_str(name),
            Self::Index(index) => Display::fmt(index, f),
        }
    }
}

impl Serialize for PathSegment {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Field(name) => serializer.serialize_str(name),
            Self::Index(index) => index.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for PathSegment {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Segment;

        impl Visitor<'_> for Segment {
            type Value = PathSegment;

            fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
                f.write_str("a name or an index")
            }

            fn visit_str<E: DeError>(self, name: &str) -> Result<PathSegment, E> {
                Ok(PathSegment::Field(name.to_string()))
            }

            fn visit_string<E: DeError>(self, name: String) -> Result<PathSegment, E> {
                Ok(PathSegment::Field(name))
            }

            fn visit_u64<E: DeError>(self, index: u64) -> Result<PathSegment, E> {
                let index = usize::try_from(index)
                    .map_err(|_| E::invalid_value(Unexpected::Unsigned(index), &self))?;
                Ok(PathSegment::Index(index))
            }

            fn visit_i64<E: DeError>(self, index: i64) -> Result<PathSegment, E> {
                let index = usize::try_from(index)
                    .map_err(|_| E::invalid_value(Unexpected::Signed(index), &self))?;
                Ok(PathSegment::Index(index))
            }
        }

        deserializer.deserialize_any(Segment)
    }
}

/// Alias for `Result<T, ServerError>`.
pub type ServerResult<T> = std::result::Result<T, ServerError>;

/// An error parsing an input value.
///
/// This type is generic over T as it uses T's type name when converting to a
/// regular error.
#[derive(Debug)]
pub struct InputValueError<T> {
    pub(crate) parts: Box<InputErrorParts>,
    phantom: PhantomData<T>,
}

/// What an [`InputValueError`] is about.
#[derive(Debug, Clone, Copy)]
enum Refused {
    /// Something is wrong with the value.
    Value(ErrorCode),
    /// The request read too many of them, and the last one is no more to blame than the
    /// others.
    TooManyValues(ErrorCode),
}

impl Refused {
    const fn code(self) -> ErrorCode {
        match self {
            Self::Value(code) | Self::TooManyValues(code) => code,
        }
    }
}

/// What an [`InputValueError`] holds. Behind one pointer, because results with
/// such an error are passed along in code that is compiled for every type.
#[derive(Debug)]
pub struct InputErrorParts {
    message: String,
    /// Where in the message it says why. From there to the end, unless it says
    /// no more than which type was expected.
    reason: Option<usize>,
    refused: Refused,
    extensions: ErrorExtensionValues,
    shown: Shown,
    /// The way to the wrong part of the value, which begins with the last step.
    path: Vec<PathSegment>,
}

impl InputErrorParts {
    pub(crate) fn new(message: String, reason: Option<usize>) -> Box<Self> {
        Box::new(Self {
            message,
            reason,
            refused: Refused::Value(ErrorCode::BadUserInput),
            extensions: ErrorExtensionValues::default(),
            shown: None,
            path: Vec::new(),
        })
    }

    /// The error of a request that reads more values than the `limit`.
    pub(crate) fn too_many_values(code: ErrorCode, message: String, limit: usize) -> Box<Self> {
        let mut parts = Self::new(message, None);
        parts.refused = Refused::TooManyValues(code);
        parts.set_extension("limit", limit.into());
        parts
    }

    /// Adds the step before those that are in the path.
    pub(crate) fn push_step(&mut self, step: PathSegment) {
        if self.is_about_value() {
            self.path.push(step);
        }
    }

    /// Takes the first step out of the path.
    #[cfg(feature = "resolvers")]
    pub(crate) fn pop_step(&mut self) -> Option<PathSegment> {
        self.path.pop()
    }

    fn is_about_value(&self) -> bool {
        match self.refused {
            Refused::Value(_) => true,
            Refused::TooManyValues(_) => false,
        }
    }

    pub(crate) fn hide_value(&mut self) {
        hide_value(&mut self.message, &mut self.shown, &mut self.extensions);
    }

    pub(crate) fn expected_type(type_name: fn() -> Cow<'static, str>, actual: Value) -> Box<Self> {
        expected_type(&type_name(), actual)
    }

    pub(crate) fn expected(type_name: Cow<'static, str>, actual: Value) -> Box<Self> {
        expected_type(&type_name, actual)
    }

    #[cfg(feature = "regex")]
    pub(crate) fn custom(
        type_name: &dyn Fn() -> Cow<'static, str>,
        msg: &dyn Display,
    ) -> Box<Self> {
        custom(type_name, msg)
    }

    /// Like [`custom`](Self::custom), for a message with `value` in the middle.
    pub(crate) fn about(
        type_name: &dyn Fn() -> Cow<'static, str>,
        before: &dyn Display,
        value: &dyn Display,
        after: &dyn Display,
    ) -> Box<Self> {
        let mut parts = custom(type_name, before);
        parts.show(value, after);
        parts
    }

    /// That it is a value of the right kind, and not one of the type.
    #[cold]
    pub(crate) fn misfit(
        type_name: &dyn Fn() -> Cow<'static, str>,
        misfit: &Misfit<'_>,
    ) -> Box<Self> {
        let mut parts = custom(type_name, &"");
        let start = parts.message.len();
        let (text, shown) = misfit.text();
        parts.message.push_str(&text);
        parts.shown = shown.map(|shown| start + shown.start..start + shown.end);
        parts
    }

    /// An error of what `err` says after `before`. If other code wrote that, it
    /// may have put the value in it, which is taken for all of it.
    pub(crate) fn unreadable(
        type_name: fn() -> Cow<'static, str>,
        before: &str,
        err: &DeserializerError,
    ) -> Box<Self> {
        match err.may_quote() {
            true => Self::about(&type_name, &before, &crate::echo::echo_path(err), &""),
            false => custom(&type_name, &format_args!("{before}{err}")),
        }
    }

    /// Goes on with the message.
    fn show(&mut self, value: &dyn Display, after: &dyn Display) {
        let start = self.message.len();
        // A `Display` that fails leaves the message short.
        let _ = write!(self.message, "{value}");
        self.shown = Some(start..self.message.len());
        let _ = write!(self.message, "{after}");
    }

    /// Says what is wrong with the value.
    pub(crate) fn set_code(&mut self, code: ErrorCode) {
        self.refused = Refused::Value(code);
    }

    pub(crate) fn set_extension(&mut self, name: &str, value: Value) {
        self.extensions.set(name, value);
    }

    /// Why the value was refused, if it says that, and the extensions.
    pub(crate) fn into_reason(self) -> (Option<Reason>, ErrorExtensionValues) {
        let reason = self.reason.and_then(|at| {
            let text = self.message.get(at..)?.to_owned();
            let shown = self
                .shown
                .and_then(|shown| Some(shown.start.checked_sub(at)?..shown.end.checked_sub(at)?));
            Some(Reason { text, shown })
        });
        (reason, self.extensions)
    }

    /// The error of an item, as that of the `list`. A value that stands for a list of one
    /// has no `index`.
    #[cold]
    pub(crate) fn in_list(
        self: Box<Self>,
        index: Option<usize>,
        item: Cow<'static, str>,
        list: Cow<'static, str>,
    ) -> Box<Self> {
        let mut parts = self.propagated(item, list);
        if let Some(index) = index {
            parts.push_step(PathSegment::Index(index));
        }
        parts
    }

    /// The error of a field of the type `from`, as that of the input object. One that has all
    /// fields of the object has no `name`.
    #[cold]
    pub(crate) fn in_object(
        mut self: Box<Self>,
        name: Option<&str>,
        from: Cow<'static, str>,
        object: Cow<'static, str>,
    ) -> Box<Self> {
        if let Some(name) = name {
            self.push_step(PathSegment::Field(name.to_owned()));
        }
        self.propagated(from, object)
    }

    /// The error of a scalar that is not known where it is refused. If it only says why, this
    /// adds of which type.
    #[cfg(feature = "dynamic-schema")]
    pub(crate) fn of_type(mut self: Box<Self>, type_name: &str) -> Box<Self> {
        if self.reason == Some(0) {
            let start = failed(type_name);
            let by = start.len();
            self.reason = Some(by);
            self.shown = self
                .shown
                .map(|shown| shown.start.saturating_add(by)..shown.end.saturating_add(by));
            self.message.insert_str(0, &start);
        }
        self
    }

    /// The error of one of its types without that type, which [`of_type`](Self::of_type)
    /// adds as the schema has it.
    #[cfg(feature = "dynamic-schema")]
    pub(crate) fn without_type(mut self: Box<Self>, type_name: &str) -> Box<Self> {
        let start = failed(type_name);
        if self.reason == Some(start.len()) && self.message.starts_with(&start) {
            let by = start.len();
            self.reason = Some(0);
            self.shown = self
                .shown
                .map(|shown| shown.start.saturating_sub(by)..shown.end.saturating_sub(by));
            self.message.drain(..by);
        }
        self
    }

    pub(crate) fn propagated(
        self: Box<Self>,
        from: Cow<'static, str>,
        to: Cow<'static, str>,
    ) -> Box<Self> {
        propagated(self, from, to)
    }
}

/// Adds the type `to` to the message of an error of the type `from`. Not
/// generic, so it is compiled once rather than once per pair of types.
#[inline(never)]
fn propagated(
    mut parts: Box<InputErrorParts>,
    from: Cow<'static, str>,
    to: Cow<'static, str>,
) -> Box<InputErrorParts> {
    if from != to && parts.is_about_value() {
        parts.message = format!(r#"{} (occurred while parsing "{}")"#, parts.message, to);
    }
    parts
}

impl<T> InputValueError<T> {
    pub(crate) fn from_parts(parts: Box<InputErrorParts>) -> Self {
        Self {
            parts,
            phantom: PhantomData,
        }
    }

    /// An error that says why, and not of which type.
    pub(crate) fn refused(reason: &dyn Display) -> Self {
        Self::from_parts(InputErrorParts::new(reason.to_string(), Some(0)))
    }

    /// The same error for a type with the same name.
    pub(crate) fn retyped<U>(self) -> InputValueError<U> {
        InputValueError::from_parts(self.parts)
    }
}

impl<T: InputType> InputValueError<T> {
    /// The expected input type did not match the actual input type.
    #[must_use]
    pub fn expected_type(actual: Value) -> Self {
        Self::from_parts(InputErrorParts::expected_type(T::type_name, actual))
    }

    /// A custom error message.
    ///
    /// Any type that implements `Display` is automatically converted to this if
    /// you use the `?` operator.
    #[must_use]
    pub fn custom(msg: impl Display) -> Self {
        Self::from_parts(custom(&T::type_name, &msg))
    }

    /// The value could not be deserialized.
    #[doc(hidden)]
    #[must_use]
    pub fn unreadable(err: DeserializerError) -> Self {
        Self::from_parts(InputErrorParts::unreadable(T::type_name, "", &err))
    }

    /// Propagate the error message to a different type.
    pub fn propagate<U: InputType>(self) -> InputValueError<U> {
        InputValueError::from_parts(propagated(self.parts, T::type_name(), U::type_name()))
    }

    /// Set an extension value.
    pub fn with_extension(mut self, name: impl AsRef<str>, value: impl Into<Value>) -> Self {
        self.parts.extensions.set(name, value);
        self
    }

    /// Convert the error into a server error.
    pub fn into_server_error(self, pos: Pos) -> ServerError {
        input_server_error(*self.parts, pos)
    }

    /// Says which item of `list` it is about.
    #[doc(hidden)]
    #[must_use]
    pub fn at_item<L: InputType>(mut self, _list: &L, index: usize) -> Self {
        if L::HAS_ORDER {
            self.parts.set_extension("index", index.into());
            self.parts.push_step(PathSegment::Index(index));
        }
        self
    }

    /// Says which field of an input object it is about.
    #[doc(hidden)]
    #[must_use]
    pub fn at_field(mut self, name: &str) -> Self {
        self.parts.push_step(PathSegment::Field(name.to_owned()));
        self
    }

    /// Takes the value out of the error, which is about one that is secret.
    #[doc(hidden)]
    #[must_use]
    pub fn hide_value(mut self) -> Self {
        self.parts.hide_value();
        self
    }

    /// The same, if the type of the value says that it is secret.
    #[doc(hidden)]
    #[must_use]
    pub fn hide_if_secret<V: InputType>(self, _value: &V) -> Self {
        if V::TYPE_REF.is_secret() {
            self.hide_value()
        } else {
            self
        }
    }
}

// The bodies of `InputValueError`'s constructors, outside the generic impl so
// they are compiled once rather than once per input type (and per message type).

#[inline(never)]
fn expected_type(type_name: &str, actual: Value) -> Box<InputErrorParts> {
    let message = format!(r#"Expected input type "{}", found "#, type_name);
    let mut parts = InputErrorParts::new(message, None);
    parts.show(&crate::echo(&actual), &".");
    parts
}

fn failed(type_name: &str) -> String {
    format!(r#"Failed to parse "{type_name}": "#)
}

#[inline(never)]
fn custom(type_name: &dyn Fn() -> Cow<'static, str>, msg: &dyn Display) -> Box<InputErrorParts> {
    let mut message = failed(&type_name());
    let reason = message.len();
    // A `Display` that fails leaves the message short.
    let _ = write!(message, "{msg}");
    InputErrorParts::new(message, Some(reason))
}

#[inline(never)]
pub(crate) fn input_server_error(parts: InputErrorParts, pos: Pos) -> ServerError {
    let InputErrorParts {
        message,
        refused,
        mut extensions,
        shown,
        path,
        ..
    } = parts;
    if !path.is_empty() && extensions.get("path").is_none() {
        let steps = path.into_iter().rev().map(|step| match step {
            PathSegment::Field(name) => Value::from(name),
            PathSegment::Index(index) => Value::from(index),
        });
        extensions.set("path", Value::List(steps.collect()));
    }
    let mut err =
        ServerError::coded(refused.code(), message, Some(pos)).with_extensions(extensions);
    if let Some(shown) = shown {
        err.details.get_mut().shown = Some(Box::new(shown));
    }
    err
}

impl<T: InputType, E: Display> From<E> for InputValueError<T> {
    fn from(error: E) -> Self {
        Self::custom(error)
    }
}

/// An error parsing a value of type `T`.
pub type InputValueResult<T> = Result<T, InputValueError<T>>;

/// An error with a message and optional extensions.
///
/// Everything that implements `Display` becomes one with `?`. For this reason it
/// does not implement `Display` itself: the text is in
/// [`message`](Self::message).
#[derive(Clone)]
pub struct Error {
    /// The error message.
    pub message: String,
    /// What went wrong, for a client to decide on. It is written as `code` into
    /// the extensions, unless they have a `code` of their own.
    pub code: Option<ErrorCode>,
    details: Details,
}

impl Serialize for Error {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut error = serializer.serialize_struct("Error", 2)?;
        error.serialize_field("message", &self.message)?;
        if has_extensions(self.code, self.extensions()) {
            error.serialize_field("extensions", &Extensions(self.code, self.extensions()))?;
        }
        error.end()
    }
}

impl Debug for Error {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("Error")
            .field("message", &self.message)
            .field("code", &self.code)
            .field("extensions", self.extensions())
            .finish()
    }
}

impl PartialEq for Error {
    fn eq(&self, other: &Self) -> bool {
        self.message.eq(&other.message)
            && self.code == other.code
            && self.extensions().eq(other.extensions())
    }
}

impl Error {
    /// Create an error from the given error message.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: None,
            details: Details::default(),
        }
    }

    /// Create an error with a code and the given error message.
    pub fn coded(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code: Some(code),
            ..Self::new(message)
        }
    }

    /// The error for a `null` where none may be, from a resolver that did not fail. It is
    /// not sent if the resolver reported an error of its own there, see
    /// [`ServerError::is_unwanted_null`].
    #[cfg(feature = "dynamic-schema")]
    #[cold]
    pub(crate) fn unwanted_null() -> Self {
        let message = "internal: non-null types require a return value";
        Self::coded(ErrorCode::InternalServerError, message).with_source(UnwantedNull)
    }

    /// The error of a source, compiled once for all of them.
    fn of_source(message: String, source: Arc<dyn Any + Send + Sync>) -> Self {
        // One that was made a standard error is again what it was.
        if let Some(err) = source.downcast_ref::<StdError>() {
            return err.error.clone();
        }
        let mut err = Self::new(message);
        err.code = source.downcast_ref().map(UploadError::code);
        err.details.get_mut().source = Some(source);
        err
    }

    /// The `code` that is sent in the extensions: the one that is set there, or
    /// else [`Error::code`].
    ///
    /// This is how a server reads the code of an error. The field
    /// [`code`](Self::code) has only codes of this library, and
    /// [`extensions`](Self::extensions) only what was set there.
    #[must_use]
    pub fn sent_code(&self) -> Option<&str> {
        sent_code(self.code, self.extensions())
    }

    /// All extensions as they are sent, with the `code` that
    /// [`sent_code`](Self::sent_code) returns. A server that passes an error on
    /// in a format of its own reads these.
    #[must_use]
    pub fn sent_extensions(&self) -> ErrorExtensionValues {
        sent_extensions(self.code, self.extensions())
    }

    /// The source of the error, if it has one of this type.
    #[must_use]
    pub fn source<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.details.source()
    }

    /// The extensions of the error, without the [`code`](Self::code).
    #[must_use]
    pub fn extensions(&self) -> &ErrorExtensionValues {
        self.details.extensions()
    }

    /// The extensions of the error, to change them.
    pub fn extensions_mut(&mut self) -> &mut ErrorExtensionValues {
        self.details.extensions_mut()
    }

    /// Sets the code.
    #[must_use]
    pub fn with_code(mut self, code: ErrorCode) -> Self {
        self.code = Some(code);
        self
    }

    /// Sets the source, which [`source`](Self::source) returns. It is not sent.
    #[must_use]
    pub fn with_source(mut self, source: impl Any + Send + Sync) -> Self {
        self.details.get_mut().source = Some(Arc::new(source));
        self
    }

    /// Sets all of the extensions, in place of those it has.
    #[must_use]
    pub fn with_extensions(mut self, extensions: ErrorExtensionValues) -> Self {
        self.details.set_extensions(extensions);
        self
    }

    /// Create an error with a type that implements `Display`, and it will also
    /// set the `source` of the error to this value.
    pub fn new_with_source(source: impl Display + Send + Sync + 'static) -> Self {
        Self::of_source(source.to_string(), Arc::new(source))
    }

    /// Create an error from one of the standard library, which is its `source`.
    ///
    /// `?` does the same, but it only knows that the source can be written. With this the
    /// error also knows it as a [`std::error::Error`], and [`into_std`](Self::into_std)
    /// gives one that has the source and all that are behind it.
    pub fn from_std<E: std::error::Error + Send + Sync + 'static>(source: E) -> Self {
        Self::of_std(source.to_string(), Arc::new(source), as_std::<E>)
    }

    /// The error of such a source, compiled once for all of them.
    fn of_std(message: String, value: Arc<dyn Any + Send + Sync>, as_error: AsStd) -> Self {
        let is_std = value.is::<StdError>();
        let mut err = Self::of_source(message, value.clone());
        if !is_std {
            err.details.get_mut().source = Some(Arc::new(StdSource { value, as_error }));
        }
        err
    }

    /// The error as one that implements [`std::error::Error`], for code that takes any of
    /// those, such as a function that returns `Box<dyn std::error::Error + Send + Sync>`.
    ///
    /// `Error` cannot implement the trait itself, because everything that implements
    /// `Display` becomes an `Error` with `?`.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use graphql_turbo::{Error, ErrorCode, StdError};
    ///
    /// fn load() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    ///     let err = Error::from_std(std::io::Error::other("no disk"));
    ///     Err(err.with_code(ErrorCode::InternalServerError).into_std())?
    /// }
    ///
    /// let err = load().unwrap_err();
    /// assert_eq!(err.to_string(), "no disk");
    /// assert!(err.source().unwrap().is::<std::io::Error>());
    /// let err = err.downcast_ref::<StdError>().unwrap();
    /// assert_eq!(err.error().code, Some(ErrorCode::InternalServerError));
    /// ```
    #[must_use]
    pub fn into_std(self) -> StdError {
        StdError {
            error: self,
            as_error: None,
        }
    }

    /// Set an extension value.
    #[must_use]
    pub fn with_extension(mut self, name: impl AsRef<str>, value: impl Into<Value>) -> Self {
        self.extensions_mut().set(name, value);
        self
    }

    /// Convert the error to a server error at a place in the document.
    #[must_use]
    pub fn into_server_error(self, pos: Pos) -> ServerError {
        self.into_server_error_without_position()
            .with_locations(vec![pos])
    }

    /// Convert the error to a server error that is about no place in the
    /// document, such as that a user is not signed in.
    #[must_use]
    pub fn into_server_error_without_position(self) -> ServerError {
        ServerError {
            message: self.message,
            code: self.code,
            details: self.details,
        }
    }
}

impl<T: Display + Send + Sync + 'static> From<T> for Error {
    fn from(e: T) -> Self {
        Self::of_source(e.to_string(), Arc::new(e))
    }
}

/// An [`Error`] that implements [`std::error::Error`], from [`Error::into_std`].
///
/// With `?` in a function that returns an [`Error`] it is the same error again, with its
/// code, its extensions and its source.
///
/// Its [`source`](std::error::Error::source) is that of the error if this is known to be a
/// standard error: from [`Error::from_std`], or from a `Box` or an `Arc` of a
/// `dyn std::error::Error + Send + Sync`. For any other, [`with_source_as`](Self::with_source_as)
/// says of which type it is.
#[derive(Clone)]
pub struct StdError {
    error: Error,
    as_error: Option<AsStd>,
}

impl StdError {
    /// The error that it is made of, with the code and the extensions.
    #[must_use]
    pub fn error(&self) -> &Error {
        &self.error
    }

    /// Takes the error out.
    #[must_use]
    pub fn into_error(self) -> Error {
        self.error
    }

    /// Makes the source of the error the [`source`](std::error::Error::source) of this one, if
    /// it has the type `E`. For an error that comes from `?`.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use std::error::Error as _;
    ///
    /// let err = graphql_turbo::Error::from(std::io::Error::other("no disk")).into_std();
    /// assert!(err.source().is_none());
    /// assert!(err.with_source_as::<std::io::Error>().source().is_some());
    /// ```
    #[must_use]
    pub fn with_source_as<E: std::error::Error + Send + Sync + 'static>(mut self) -> Self {
        if self.error.source::<E>().is_some() {
            self.as_error = Some(as_std::<E>);
        }
        self
    }
}

impl Debug for StdError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl Display for StdError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(&self.error.message)
    }
}

impl std::error::Error for StdError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self.as_error {
            Some(as_error) => as_error(self.error.details.any_source()?),
            None => self.error.details.std_source(),
        }
    }
}

/// An alias for `Result<T, Error>`.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// An error which can be extended into a `Error`.
pub trait ErrorExtensions: Sized {
    /// Convert the error to a `Error`.
    fn extend(&self) -> Error;

    /// Add extensions to the error, using a callback to make the extensions.
    fn extend_with<C>(self, cb: C) -> Error
    where
        C: FnOnce(&Self, &mut ErrorExtensionValues),
    {
        let mut new_extensions = Default::default();
        cb(&self, &mut new_extensions);

        let mut err = self.extend();
        err.extensions_mut().0.extend(new_extensions.0);
        err
    }
}

impl ErrorExtensions for Error {
    fn extend(&self) -> Error {
        self.clone()
    }
}

// implementing for &E instead of E gives the user the possibility to implement
// for E which does not conflict with this implementation acting as a fallback.
impl<E: Display> ErrorExtensions for &E {
    fn extend(&self) -> Error {
        Error::new(self.to_string())
    }
}

/// Extend a `Result`'s error value with
/// [`ErrorExtensions`](trait.ErrorExtensions.html).
pub trait ResultExt<T, E>: Sized {
    /// Extend the error value of the result with the callback.
    fn extend_err<C>(self, cb: C) -> Result<T>
    where
        C: FnOnce(&E, &mut ErrorExtensionValues);

    /// Extend the result to a `Result`.
    fn extend(self) -> Result<T>;
}

// This is implemented on E and not &E which means it cannot be used on foreign
// types. (see example).
impl<T, E> ResultExt<T, E> for std::result::Result<T, E>
where
    E: ErrorExtensions + Send + Sync + 'static,
{
    fn extend_err<C>(self, cb: C) -> Result<T>
    where
        C: FnOnce(&E, &mut ErrorExtensionValues),
    {
        match self {
            Err(err) => Err(err.extend_with(|e, ee| cb(e, ee))),
            Ok(value) => Ok(value),
        }
    }

    fn extend(self) -> Result<T> {
        match self {
            Err(err) => Err(err.extend()),
            Ok(value) => Ok(value),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "resolvers")]
    #[test]
    fn the_length_of_an_error_is_that_of_its_json() {
        let pos = |line, column| Pos { line, column };
        let plain = || ServerError::new("message", None);
        let coded = || ServerError::coded(ErrorCode::ResponseTooLarge, "a\"\0\n", Some(pos(1, 1)));
        let index = |idx| PathSegment::Index(idx);
        for error in [
            plain(),
            coded(),
            coded().with_extension("code", "\u{1}OWN"),
            coded().with_extension("other\"", Value::from(vec![1, 2])),
            plain().with_extension("code", 7).with_extension("b", "\\"),
            plain().with_locations(vec![pos(9, 10), pos(99, 100), pos(12345, 1)]),
            coded().with_path(vec![PathSegment::Field("a\0b".into())]),
            plain().with_path([0, 9, 10, 99, 100, 999, 1000].map(index).to_vec()),
        ] {
            let mut json = Vec::new();
            error.write_json(&mut json);
            assert_eq!(error.json_len(), json.len(), "{error:?}");
        }
    }

    #[test]
    fn an_error_has_no_more_memory_than_its_places() {
        let pos = |line| Pos { line, column: 1 };
        for (locations, is_one) in [(0, false), (1, true), (2, false), (5, false)] {
            let mut places = Vec::with_capacity(8);
            places.extend((0..locations).map(pos));
            let mut path = Vec::with_capacity(8);
            path.extend((0..3).map(PathSegment::Index));
            let error = ServerError::new("message", Some(pos(9)))
                .with_locations(places.clone())
                .with_path(path.clone());
            assert_eq!(error.locations(), places);
            assert_eq!(error.path(), path);
            let detail = error.details.get().unwrap();
            assert_eq!(matches!(detail.locations, Locations::One(_)), is_one);
            // Setting none takes away what there was, and no memory.
            let error = error
                .with_extension("a", 1)
                .with_extensions([("b", 2)].into_iter().collect());
            assert_eq!(error.extensions().iter().count(), 1);
            let error = error.with_extensions(ErrorExtensionValues::default());
            assert!(error.details.get().unwrap().extensions.is_none());
        }
        assert_eq!(ServerError::new("", Some(pos(9))).locations(), [pos(9)]);
        assert!(ServerError::new("", None).details.0.is_none());
    }
}
