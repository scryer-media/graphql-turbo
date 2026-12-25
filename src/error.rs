use std::{
    any::Any,
    borrow::Cow,
    collections::BTreeMap,
    fmt::{self, Debug, Display, Formatter, Write},
    marker::PhantomData,
    ops::Range,
    sync::Arc,
};

use graphql_turbo_value::json;
use serde_core::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{Error as DeError, Unexpected, Visitor},
    ser::SerializeStruct,
};

use crate::{
    ErrorCode, InputType, Pos, Response, UploadError, Value,
    http::ResponseFormat,
    members::{read_members, transparent},
    parser,
};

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
    locations: Vec<Pos>,
    path: Vec<PathSegment>,
    extensions: ErrorExtensionValues,
    shown: Shown,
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
    fn get(&self) -> &Detail {
        static NONE: Detail = Detail {
            source: None,
            locations: Vec::new(),
            path: Vec::new(),
            extensions: ErrorExtensionValues(BTreeMap::new()),
            shown: None,
        };
        self.0.as_deref().unwrap_or(&NONE)
    }

    fn get_mut(&mut self) -> &mut Detail {
        self.0.get_or_insert_default()
    }

    fn source<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.get().source.as_ref()?.downcast_ref()
    }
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
    pub(crate) fn write_json(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(b"{\"message\":");
        json::write_str(out, &self.message);
        if !self.locations().is_empty() {
            out.extend_from_slice(b",\"locations\":");
            json::write_list(out, self.locations(), |out, pos| {
                out.extend_from_slice(b"{\"line\":");
                json::write_int(out, pos.line);
                out.extend_from_slice(b",\"column\":");
                json::write_int(out, pos.column);
                out.push(b'}');
            });
        }
        if !self.path().is_empty() {
            out.extend_from_slice(b",\"path\":");
            json::write_list(out, self.path(), |out, segment| match segment {
                PathSegment::Field(name) => json::write_str(out, name),
                PathSegment::Index(idx) => json::write_int(out, *idx),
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

    /// Create a new server error with the message, and without a code.
    pub fn new(message: impl Into<String>, pos: Option<Pos>) -> Self {
        Self {
            message: message.into(),
            code: None,
            details: Details::default(),
        }
        .with_locations(pos.map_or_else(Vec::new, |pos| vec![pos]))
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
        written_extensions(self.code, self.extensions())
            .map(|(name, value)| (name, value.into_owned()))
            .collect()
    }

    /// Where the error occurred in the document.
    #[must_use]
    pub fn locations(&self) -> &[Pos] {
        &self.details.get().locations
    }

    /// The path to the field that the error is about, if a resolver caused it or
    /// what it returned.
    #[must_use]
    pub fn path(&self) -> &[PathSegment] {
        &self.details.get().path
    }

    /// The extensions of the error, without the [`code`](Self::code).
    #[must_use]
    pub fn extensions(&self) -> &ErrorExtensionValues {
        &self.details.get().extensions
    }

    /// The extensions of the error, to change them.
    pub fn extensions_mut(&mut self) -> &mut ErrorExtensionValues {
        &mut self.details.get_mut().extensions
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
        if !extensions.is_empty() || !self.extensions().is_empty() {
            self.details.get_mut().extensions = extensions;
        }
        self
    }

    /// Sets where the error occurred.
    #[must_use]
    pub fn with_locations(mut self, locations: Vec<Pos>) -> Self {
        if !locations.is_empty() || !self.locations().is_empty() {
            self.details.get_mut().locations = locations;
        }
        self
    }

    /// Sets the path to the field that the error is about.
    #[must_use]
    pub fn with_path(mut self, path: Vec<PathSegment>) -> Self {
        if !path.is_empty() || !self.path().is_empty() {
            self.details.get_mut().path = path;
        }
        self
    }

    /// Set an extension value.
    #[must_use]
    pub fn with_extension(mut self, name: impl AsRef<str>, value: impl Into<Value>) -> Self {
        self.extensions_mut().set(name, value);
        self
    }

    /// Takes the value of an argument that is secret out of the error about it.
    #[doc(hidden)]
    pub fn hide_value(&mut self) {
        let detail = self.details.get_mut();
        hide_value(&mut self.message, &mut detail.shown, &mut detail.extensions);
    }

    /// Sets the `limit` that something is past, and the `actual` value where it
    /// is known.
    pub(crate) fn with_limit(self, limit: usize, actual: Option<usize>) -> Self {
        let err = self.with_extension("limit", limit);
        match actual {
            Some(actual) => err.with_extension("actual", actual),
            None => err,
        }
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
        Self::coded(ErrorCode::ParseFailed, e.to_string(), None)
            .with_locations(e.positions().collect())
    }
}

/// A segment of path to a resolver.
///
/// This is like [`QueryPathSegment`](enum.QueryPathSegment.html), but owned and
/// used as a part of errors instead of during execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathSegment {
    /// A field in an object.
    Field(String),
    /// An index in a list.
    Index(usize),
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

/// What an [`InputValueError`] holds. Behind one pointer, because results with
/// such an error are passed along in code that is compiled for every type.
#[derive(Debug)]
pub(crate) struct InputErrorParts {
    message: String,
    /// Where in the message it says why. From there to the end, unless it says
    /// no more than which type was expected.
    reason: Option<usize>,
    code: ErrorCode,
    extensions: ErrorExtensionValues,
    shown: Shown,
    /// The way to the wrong part of the value, which begins with the last step.
    path: Vec<PathSegment>,
}

impl InputErrorParts {
    fn new(message: String, reason: Option<usize>) -> Box<Self> {
        Box::new(Self {
            message,
            reason,
            code: ErrorCode::BadUserInput,
            extensions: ErrorExtensionValues::default(),
            shown: None,
            path: Vec::new(),
        })
    }

    /// Adds the step before those that are in the path.
    pub(crate) fn push_step(&mut self, step: PathSegment) {
        self.path.push(step);
    }

    pub(crate) fn hide_value(&mut self) {
        hide_value(&mut self.message, &mut self.shown, &mut self.extensions);
    }

    pub(crate) fn expected_type(type_name: fn() -> Cow<'static, str>, actual: Value) -> Box<Self> {
        expected_type(type_name, actual)
    }

    #[cfg(feature = "regex")]
    pub(crate) fn custom(type_name: fn() -> Cow<'static, str>, msg: &dyn Display) -> Box<Self> {
        custom(type_name, msg)
    }

    /// Like [`custom`](Self::custom), for a message with `value` in the middle.
    pub(crate) fn about(
        type_name: fn() -> Cow<'static, str>,
        before: &dyn Display,
        value: &dyn Display,
        after: &dyn Display,
    ) -> Box<Self> {
        let mut parts = custom(type_name, before);
        parts.show(value, after);
        parts
    }

    /// Goes on with the message.
    fn show(&mut self, value: &dyn Display, after: &dyn Display) {
        let start = self.message.len();
        // A `Display` that fails leaves the message short.
        let _ = write!(self.message, "{value}");
        self.shown = Some(start..self.message.len());
        let _ = write!(self.message, "{after}");
    }

    #[cfg(feature = "dynamic-schema")]
    pub(crate) fn message(&self) -> &str {
        &self.message
    }

    pub(crate) fn set_code(&mut self, code: ErrorCode) {
        self.code = code;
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

    pub(crate) fn propagated(
        self: Box<Self>,
        from: fn() -> Cow<'static, str>,
        to: fn() -> Cow<'static, str>,
    ) -> Box<Self> {
        propagated(self, from, to)
    }
}

/// Adds the type `to` to the message of an error of the type `from`. Not
/// generic, so it is compiled once rather than once per pair of types. The type
/// names are passed as functions so their bodies are not inlined into every
/// `propagate` instance either.
#[inline(never)]
fn propagated(
    mut parts: Box<InputErrorParts>,
    from: fn() -> Cow<'static, str>,
    to: fn() -> Cow<'static, str>,
) -> Box<InputErrorParts> {
    let (from, to) = (from(), to());
    if from != to {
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
        Self::from_parts(expected_type(T::type_name, actual))
    }

    /// A custom error message.
    ///
    /// Any type that implements `Display` is automatically converted to this if
    /// you use the `?` operator.
    #[must_use]
    pub fn custom(msg: impl Display) -> Self {
        Self::from_parts(custom(T::type_name, &msg))
    }

    /// Propagate the error message to a different type.
    pub fn propagate<U: InputType>(self) -> InputValueError<U> {
        InputValueError::from_parts(propagated(self.parts, T::type_name, U::type_name))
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
fn expected_type(type_name: fn() -> Cow<'static, str>, actual: Value) -> Box<InputErrorParts> {
    let message = format!(r#"Expected input type "{}", found "#, type_name());
    let mut parts = InputErrorParts::new(message, None);
    parts.show(&crate::echo(&actual), &".");
    parts
}

#[inline(never)]
fn custom(type_name: fn() -> Cow<'static, str>, msg: &dyn Display) -> Box<InputErrorParts> {
    let mut message = format!(r#"Failed to parse "{}": "#, type_name());
    let reason = message.len();
    // A `Display` that fails leaves the message short.
    let _ = write!(message, "{msg}");
    InputErrorParts::new(message, Some(reason))
}

#[inline(never)]
pub(crate) fn input_server_error(parts: InputErrorParts, pos: Pos) -> ServerError {
    let InputErrorParts {
        message,
        code,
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
    let mut err = ServerError::coded(code, message, Some(pos)).with_extensions(extensions);
    if shown.is_some() {
        err.details.get_mut().shown = shown;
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

    /// The error of a source, compiled once for all of them.
    fn of_source(message: String, source: Arc<dyn Any + Send + Sync>) -> Self {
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
        written_extensions(self.code, self.extensions())
            .map(|(name, value)| (name, value.into_owned()))
            .collect()
    }

    /// The source of the error, if it has one of this type.
    #[must_use]
    pub fn source<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.details.source()
    }

    /// The extensions of the error, without the [`code`](Self::code).
    #[must_use]
    pub fn extensions(&self) -> &ErrorExtensionValues {
        &self.details.get().extensions
    }

    /// The extensions of the error, to change them.
    pub fn extensions_mut(&mut self) -> &mut ErrorExtensionValues {
        &mut self.details.get_mut().extensions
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
        if !extensions.is_empty() || !self.extensions().is_empty() {
            self.details.get_mut().extensions = extensions;
        }
        self
    }

    /// Create an error with a type that implements `Display`, and it will also
    /// set the `source` of the error to this value.
    pub fn new_with_source(source: impl Display + Send + Sync + 'static) -> Self {
        Self::of_source(source.to_string(), Arc::new(source))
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

/// An alias for `Result<T, Error>`.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// What is wrong with a multipart body. Those about a limit have the limit.
#[cfg(feature = "multipart")]
#[cfg_attr(docsrs, doc(cfg(feature = "multipart")))]
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MultipartError {
    /// The content type names no boundary.
    MissingBoundary,

    /// The boundary is empty, longer than 70 characters, ends with a space or
    /// has a control character.
    InvalidBoundary,

    /// The body ends before its last boundary.
    Incomplete,

    /// The line of a boundary goes on after it.
    InvalidDelimiter,

    /// There is more before the first part than
    /// [`max_header_size`](crate::http::MultipartOptions::max_header_size)
    /// allows.
    PreambleTooLarge(usize),

    /// There are more parts than
    /// [`max_num_parts`](crate::http::MultipartOptions::max_num_parts) allows.
    TooManyParts(usize),

    /// The headers of a part are larger than
    /// [`max_header_size`](crate::http::MultipartOptions::max_header_size)
    /// allows.
    HeadersTooLarge(usize),

    /// A part has more headers than
    /// [`max_num_headers`](crate::http::MultipartOptions::max_num_headers)
    /// allows.
    TooManyHeaders(usize),

    /// The name of a part is longer than
    /// [`max_name_length`](crate::http::MultipartOptions::max_name_length)
    /// allows.
    NameTooLong(usize),

    /// A header of a part is malformed.
    InvalidHeader,

    /// A part has a second `Content-Disposition`, `Content-Type` or
    /// `Content-Transfer-Encoding`.
    DuplicateHeader,

    /// The `Content-Disposition` of a part is malformed, or is not `form-data`.
    InvalidDisposition,

    /// A part has a `Content-Transfer-Encoding` that is not `binary`, `8bit` or
    /// `7bit`. The name of the part is in here, if it has one.
    ///
    /// [RFC 7578](https://www.rfc-editor.org/rfc/rfc7578#section-4.7) deprecates the
    /// header for forms, and what it stands for is not decoded here.
    UnsupportedTransferEncoding(Option<String>),

    /// The `map` names more files than
    /// [`max_num_map_entries`](crate::http::MultipartOptions::max_num_map_entries)
    /// allows.
    TooManyMapEntries(usize),

    /// The `map` has more paths for a file than
    /// [`max_num_map_paths`](crate::http::MultipartOptions::max_num_map_paths)
    /// allows.
    TooManyMapPaths(usize),

    /// There is a second `operations`, a second `map` or a second file with the same
    /// name. The name of the part is in here.
    DuplicatePart(String),

    /// The `map` names the same file twice. The name of its part is in here.
    DuplicateMapEntry(String),

    /// There is a file that the `map` does not name. The name of its part is in
    /// here, if it has one.
    UnmappedFile(Option<String>),

    /// The `map` has a path that leads to no variable of the request.
    UnknownMapPath {
        /// The name of the part of the file.
        part: String,
        /// The path as it is in the `map`.
        path: String,
    },
}

#[cfg(feature = "multipart")]
impl Display for MultipartError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MissingBoundary => "the content type has no boundary",
            Self::InvalidBoundary => "the boundary is invalid",
            Self::Incomplete => "the body ends before the last boundary",
            Self::InvalidDelimiter => "the line of a boundary is invalid",
            Self::PreambleTooLarge(_) => "too much stands before the first part",
            Self::TooManyParts(_) => "there are too many parts",
            Self::HeadersTooLarge(_) => "the headers of a part are too large",
            Self::TooManyHeaders(_) => "a part has too many headers",
            Self::NameTooLong(_) => "the name of a part is too long",
            Self::InvalidHeader => "a header of a part is invalid",
            Self::DuplicateHeader => "a header of a part is there twice",
            Self::InvalidDisposition => "the content disposition of a part is invalid",
            Self::UnsupportedTransferEncoding(_) => {
                "a part has a content transfer encoding, which is not supported"
            }
            Self::TooManyMapEntries(_) => "the map names too many files",
            Self::TooManyMapPaths(_) => "the map has too many paths for a file",
            Self::DuplicatePart(_) => "a part is there twice",
            Self::DuplicateMapEntry(_) => "the map names a file twice",
            Self::UnmappedFile(_) => "the map does not name a file that is there",
            Self::UnknownMapPath { .. } => "the map has a path that leads to no variable",
        })
    }
}

#[cfg(feature = "multipart")]
impl std::error::Error for MultipartError {}

#[cfg(feature = "multipart")]
impl MultipartError {
    /// The limit that the body is past.
    #[must_use]
    pub fn limit(&self) -> Option<usize> {
        match self {
            Self::PreambleTooLarge(limit)
            | Self::TooManyParts(limit)
            | Self::HeadersTooLarge(limit)
            | Self::TooManyHeaders(limit)
            | Self::NameTooLong(limit)
            | Self::TooManyMapEntries(limit)
            | Self::TooManyMapPaths(limit) => Some(*limit),
            Self::MissingBoundary
            | Self::InvalidBoundary
            | Self::Incomplete
            | Self::InvalidDelimiter
            | Self::InvalidHeader
            | Self::DuplicateHeader
            | Self::InvalidDisposition
            | Self::UnsupportedTransferEncoding(_)
            | Self::DuplicatePart(_)
            | Self::DuplicateMapEntry(_)
            | Self::UnmappedFile(_)
            | Self::UnknownMapPath { .. } => None,
        }
    }

    /// The name of the part that is refused.
    #[must_use]
    pub fn part(&self) -> Option<&str> {
        match self {
            Self::UnsupportedTransferEncoding(name) | Self::UnmappedFile(name) => name.as_deref(),
            Self::DuplicatePart(name)
            | Self::DuplicateMapEntry(name)
            | Self::UnknownMapPath { part: name, .. } => Some(name),
            _ => None,
        }
    }
}

/// An error parsing the request.
#[derive(Debug)]
#[non_exhaustive]
pub enum ParseRequestError {
    /// An IO error occurred.
    Io(std::io::Error),

    /// The request's syntax was invalid.
    InvalidRequest(Box<dyn std::error::Error + Send + Sync>),

    /// The syntax is right, but it is not a GraphQL request: for example it has no
    /// `query`, or the `query` is not a string.
    NotARequest(Box<dyn std::error::Error + Send + Sync>),

    /// The request's files map was invalid.
    InvalidFilesMap(Box<dyn std::error::Error + Send + Sync>),

    /// The request's multipart data was invalid.
    #[cfg(feature = "multipart")]
    #[cfg_attr(docsrs, doc(cfg(feature = "multipart")))]
    InvalidMultipart(MultipartError),

    /// Missing "operators" part for multipart request.
    MissingOperatorsPart,

    /// Missing "map" part for multipart request.
    MissingMapPart,

    /// It's not an upload operation
    NotUpload,

    /// The `map` names a file that the request does not have. The name of its part
    /// is in here.
    MissingFile(String),

    /// The files of the request could not be written to the temporary file for them.
    /// The server is at fault. The response does not say what happened, which is
    /// for its operator: it is the source of this error.
    #[cfg(feature = "tempfile")]
    #[cfg_attr(docsrs, doc(cfg(feature = "tempfile")))]
    UploadStorage(std::io::Error),

    /// The JSON of the request is larger than
    /// [`RequestOptions::max_json_size`](crate::http::RequestOptions::max_json_size),
    /// a file is larger than
    /// [`MultipartOptions::max_file_size`](crate::http::MultipartOptions::max_file_size),
    /// or the files that are kept in memory are larger together than
    /// [`MultipartOptions::max_upload_memory`](crate::http::MultipartOptions::max_upload_memory).
    /// The limit is in here.
    PayloadTooLarge(usize),

    /// The body is larger than a limit that something in front of this library
    /// has. It sends this in the [`io::Error`](std::io::Error) of the body.
    BodyTooLarge,

    /// The body is not encoded the way its headers say. What decodes it sends this
    /// in the [`io::Error`](std::io::Error) of the body.
    InvalidBodyEncoding,

    /// There are more files than
    /// [`MultipartOptions::max_num_files`](crate::http::MultipartOptions::max_num_files),
    /// which is in here.
    TooManyFiles(usize),

    /// The request is a batch request, but the server does not support batch
    /// requests.
    UnsupportedBatch,

    /// The list of requests is longer than
    /// [`RequestOptions::max_batch_size`](crate::http::RequestOptions::max_batch_size),
    /// which is in here.
    BatchTooLarge(usize),

    /// The request is a multipart request, but the `multipart` feature is off.
    UnsupportedMultipart,

    /// The body has no content type, or not one of a GraphQL request.
    UnsupportedContentType,

    /// The body has a `Content-Encoding`, so it is compressed, and nothing in front
    /// of this library decoded it.
    UnsupportedContentEncoding,

    /// The HTTP method is neither `GET` nor `POST`.
    UnsupportedMethod,

    /// Any web page could have made a browser send this request, and none of
    /// the [`RequestOptions::preflight_headers`](crate::http::RequestOptions::preflight_headers)
    /// shows that it was not so.
    MissingPreflightHeader,

    /// The header `Accept` allows none of the content types that a GraphQL
    /// response has.
    NotAcceptable,
}

impl ParseRequestError {
    /// The status of the HTTP response to a request that is refused with this
    /// error.
    ///
    /// The response with the status 405 also needs the header `Allow` with
    /// [`ParseRequestError::ALLOWED_METHODS`].
    #[must_use]
    pub fn http_status(&self) -> http::StatusCode {
        match self {
            Self::PayloadTooLarge(_) | Self::BodyTooLarge | Self::TooManyFiles(_) => {
                http::StatusCode::PAYLOAD_TOO_LARGE
            }
            Self::NotAcceptable => http::StatusCode::NOT_ACCEPTABLE,
            Self::UnsupportedMultipart
            | Self::UnsupportedContentType
            | Self::UnsupportedContentEncoding => http::StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::UnsupportedMethod => http::StatusCode::METHOD_NOT_ALLOWED,
            // These could be read, but are nothing that the server takes.
            Self::NotARequest(_) | Self::UnsupportedBatch | Self::BatchTooLarge(_) => {
                http::StatusCode::UNPROCESSABLE_ENTITY
            }
            Self::Io(_)
            | Self::InvalidBodyEncoding
            | Self::InvalidRequest(_)
            | Self::InvalidFilesMap(_)
            | Self::MissingOperatorsPart
            | Self::MissingMapPart
            | Self::NotUpload
            | Self::MissingFile(_)
            | Self::MissingPreflightHeader => http::StatusCode::BAD_REQUEST,
            #[cfg(feature = "multipart")]
            Self::InvalidMultipart(_) => http::StatusCode::BAD_REQUEST,
            #[cfg(feature = "tempfile")]
            Self::UploadStorage(_) => http::StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// The code of this error.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Io(_) | Self::InvalidRequest(_) | Self::NotARequest(_) => ErrorCode::BadRequest,
            Self::InvalidFilesMap(_)
            | Self::MissingOperatorsPart
            | Self::MissingMapPart
            | Self::NotUpload => ErrorCode::UploadMalformed,
            #[cfg(feature = "multipart")]
            Self::InvalidMultipart(MultipartError::UnsupportedTransferEncoding(_)) => {
                ErrorCode::UploadEncodingNotSupported
            }
            #[cfg(feature = "multipart")]
            Self::InvalidMultipart(
                MultipartError::DuplicatePart(_) | MultipartError::DuplicateMapEntry(_),
            ) => ErrorCode::UploadDuplicatePart,
            #[cfg(feature = "multipart")]
            Self::InvalidMultipart(MultipartError::UnmappedFile(_)) => {
                ErrorCode::UploadUnmappedFile
            }
            #[cfg(feature = "multipart")]
            Self::InvalidMultipart(err) => match err.limit() {
                Some(_) => ErrorCode::UploadLimitExceeded,
                None => ErrorCode::UploadMalformed,
            },
            Self::MissingFile(_) => ErrorCode::UploadMissingFile,
            #[cfg(feature = "tempfile")]
            Self::UploadStorage(_) => ErrorCode::UploadStorageFailed,
            Self::InvalidBodyEncoding => ErrorCode::InvalidBodyEncoding,
            Self::PayloadTooLarge(_) | Self::BodyTooLarge => ErrorCode::PayloadTooLarge,
            Self::TooManyFiles(_) => ErrorCode::UploadLimitExceeded,
            Self::UnsupportedBatch => ErrorCode::BatchNotSupported,
            Self::BatchTooLarge(_) => ErrorCode::BatchTooLarge,
            Self::UnsupportedMultipart | Self::UnsupportedContentType => {
                ErrorCode::UnsupportedMediaType
            }
            Self::UnsupportedContentEncoding => ErrorCode::UnsupportedContentEncoding,
            Self::UnsupportedMethod => ErrorCode::MethodNotAllowed,
            Self::MissingPreflightHeader => ErrorCode::PreflightRequired,
            Self::NotAcceptable => ErrorCode::NotAcceptable,
        }
    }

    /// The limit that the request is past.
    fn limit(&self) -> Option<usize> {
        match self {
            Self::PayloadTooLarge(limit)
            | Self::TooManyFiles(limit)
            | Self::BatchTooLarge(limit) => Some(*limit),
            #[cfg(feature = "multipart")]
            Self::InvalidMultipart(err) => err.limit(),
            _ => None,
        }
    }

    /// The name of the part of a multipart request that is refused.
    fn part(&self) -> Option<&str> {
        match self {
            Self::MissingFile(name) => Some(name),
            #[cfg(feature = "multipart")]
            Self::InvalidMultipart(err) => err.part(),
            _ => None,
        }
    }

    /// Where the JSON of the request is wrong, if that is known.
    fn json_error(&self) -> Option<&json::Error> {
        let (Self::InvalidRequest(err) | Self::InvalidFilesMap(err)) = self else {
            return None;
        };
        let mut err: &(dyn std::error::Error + 'static) = &**err;
        loop {
            match err.downcast_ref::<json::Error>() {
                // The place is not known where the JSON itself is right.
                Some(err) => {
                    let known = err.line() > 0 && err.kind() != json::ErrorKind::Structure;
                    return known.then_some(err);
                }
                None => err = err.source()?,
            }
        }
    }

    /// The response to the request that is refused with this error. It has the
    /// [`code`](ParseRequestError::code), the
    /// [`http_status`](ParseRequestError::http_status) and the header `Allow`
    /// or `Accept-Encoding` where that is needed. What the client has to know is in
    /// the extensions of the error: the `limit` it is past, the `line` and `column`
    /// where its JSON is wrong, or the `part` that it refuses.
    #[must_use]
    pub fn to_response(&self, format: ResponseFormat) -> Response {
        let mut err = ServerError::coded(self.code(), self.to_string(), None);
        if let Some(limit) = self.limit() {
            err = err.with_limit(limit, None);
        }
        if let Some(json) = self.json_error() {
            err = err
                .with_extension("line", json.line())
                .with_extension("column", json.column());
        }
        if let Some(part) = self.part() {
            err = err.with_extension("part", crate::echo(&part).to_string());
        }
        let mut response = Response::refused_with(self.http_status(), err).format(format);
        let header = match self {
            Self::UnsupportedMethod => Some((http::header::ALLOW, Self::ALLOWED_METHODS)),
            Self::UnsupportedContentEncoding => Some((http::header::ACCEPT_ENCODING, "identity")),
            _ => None,
        };
        if let Some((name, value)) = header {
            response
                .http_headers
                .insert(name, http::HeaderValue::from_static(value));
        }
        response
    }

    /// The value of the header `Allow` for [`ParseRequestError::UnsupportedMethod`].
    pub const ALLOWED_METHODS: &str = "GET, POST";
}

impl Display for ParseRequestError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Io(err) => return Display::fmt(err, f),
            Self::InvalidRequest(err) | Self::NotARequest(err) => {
                return write!(f, "Invalid request: {err}");
            }
            Self::InvalidFilesMap(err) => return write!(f, "Invalid files map: {err}"),
            #[cfg(feature = "multipart")]
            Self::InvalidMultipart(err) => return write!(f, "Invalid multipart data: {err}"),
            Self::MissingOperatorsPart => "Missing \"operators\" part",
            Self::MissingMapPart => "Missing \"map\" part",
            Self::NotUpload => "It's not an upload operation",
            Self::MissingFile(_) => "A file that the map names is missing",
            #[cfg(feature = "tempfile")]
            Self::UploadStorage(_) => "The server could not store the files",
            Self::PayloadTooLarge(_) | Self::BodyTooLarge => "Payload too large",
            Self::InvalidBodyEncoding => "The body is not encoded the way its headers say",
            Self::TooManyFiles(_) => "Too many files",
            Self::UnsupportedBatch => "Batch requests are not supported",
            Self::BatchTooLarge(_) => "Too many requests in one batch",
            Self::UnsupportedMultipart => {
                "This server does not take uploads: it is built without the feature `multipart`"
            }
            Self::UnsupportedContentType => {
                "The content type has to be one of a GraphQL request, such as application/json"
            }
            Self::UnsupportedContentEncoding => {
                "The body has a content encoding, which this server does not decode"
            }
            Self::UnsupportedMethod => "GraphQL only supports GET and POST requests",
            Self::MissingPreflightHeader => {
                "This request could come from any web page. Send a header that needs a CORS \
                 preflight request, such as x-graphql-turbo-preflight or the one this server is \
                 set up with"
            }
            Self::NotAcceptable => {
                "The header Accept has to allow application/graphql-response+json or \
                 application/json"
            }
        })
    }
}

impl std::error::Error for ParseRequestError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            #[cfg(feature = "tempfile")]
            Self::UploadStorage(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for ParseRequestError {
    /// An integration can only send an [`io::Error`](std::io::Error) through the
    /// body, so one that has a [`ParseRequestError`] is that error.
    fn from(err: std::io::Error) -> Self {
        err.downcast().unwrap_or_else(Self::Io)
    }
}

#[cfg(feature = "multipart")]
impl From<MultipartError> for ParseRequestError {
    fn from(err: MultipartError) -> Self {
        Self::InvalidMultipart(err)
    }
}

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
