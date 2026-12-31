// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{borrow::Cow, collections::BTreeMap};

use graphql_turbo_value::{JsonPieces, json};
use http::{
    HeaderMap, HeaderValue,
    header::{
        CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, LINK, PROXY_AUTHENTICATE, SET_COOKIE, VARY,
        WARNING, WWW_AUTHENTICATE,
    },
};
use serde_core::{Deserialize, Deserializer, Serialize, Serializer, ser::SerializeStruct};

#[cfg(feature = "incremental-delivery")]
use crate::delivery::Delivery;
use crate::{
    CacheControl, ErrorCode, Result, ServerError, Value,
    budget::length_of,
    error_code::{status_for, status_of},
    http::{Condition, ResponseFormat, Statuses},
    members::read_members,
};

/// Room for what is around the data of a response without errors.
const AROUND_DATA: usize = 64;

/// Query response
#[non_exhaustive]
#[derive(Debug, Default, PartialEq)]
pub struct Response {
    /// Errors
    pub errors: Vec<ServerError>,

    /// Data of query result
    pub data: Value,

    /// Extensions result
    pub extensions: BTreeMap<String, Value>,

    /// Cache control value
    pub cache_control: CacheControl,

    /// HTTP headers
    pub http_headers: http::HeaderMap,

    outcome: Outcome,
    pub(crate) format: ResponseFormat,
    pub(crate) statuses: Statuses,
    /// The one of the request.
    #[cfg(not(feature = "incremental-delivery"))]
    condition: Condition,
    #[cfg(feature = "incremental-delivery")]
    seldom: Option<Box<Apart>>,
}

/// What few responses have, behind the one pointer that a [`Condition`] is without this. So a
/// response without parts, as each event of a subscription is, is not larger for them, and
/// has nothing else to drop.
#[cfg(feature = "incremental-delivery")]
#[derive(Debug, Default, PartialEq)]
struct Seldom {
    /// The one of the request.
    condition: Condition,
    /// What there is to say of parts. `None` if it is the only response to the operation.
    placed: Option<Placed>,
}

#[cfg(feature = "incremental-delivery")]
impl Seldom {
    /// Whether no part has an error.
    fn is_ok(&self) -> bool {
        let mut parts = self.placed.iter();
        parts.all(|placed| placed.delivery.errors().next().is_none())
    }
}

/// A [`Seldom`]. Each crate that drops a [`Response`] compiles how, for all that it can have.
/// Behind this, how parts are dropped is compiled here alone.
#[cfg(feature = "incremental-delivery")]
#[derive(Debug)]
struct Apart(Box<dyn IsSeldom>);

#[cfg(feature = "incremental-delivery")]
impl Default for Apart {
    fn default() -> Self {
        Self(Box::<Seldom>::default())
    }
}

#[cfg(feature = "incremental-delivery")]
impl PartialEq for Apart {
    fn eq(&self, other: &Self) -> bool {
        self.0.get() == other.0.get()
    }
}

#[cfg(feature = "incremental-delivery")]
trait IsSeldom: std::fmt::Debug + Send + Sync {
    fn get(&self) -> &Seldom;
    fn get_mut(&mut self) -> &mut Seldom;
}

#[cfg(feature = "incremental-delivery")]
impl IsSeldom for Seldom {
    fn get(&self) -> &Seldom {
        self
    }

    fn get_mut(&mut self) -> &mut Seldom {
        self
    }
}

/// What a request is refused for with these errors. They are of one kind, as each
/// step only runs if the one before it had none.
fn refusal_code(errors: &[ServerError]) -> Option<ErrorCode> {
    errors.first().and_then(|err| err.code)
}

/// The value of `Cache-Control` for what no cache is to keep.
const NO_STORE: &str = "no-store";

/// The headers of an HTTP response. `own` are those that the resolvers set. What
/// they say of caches holds for a response without errors only.
fn http_head(
    content_type: &'static str,
    cache_control: Option<Cow<'static, str>>,
    own: HeaderMap,
    is_ok: bool,
    condition: &Condition,
) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    let cache_control = cache_control.and_then(|value| match value {
        Cow::Borrowed(value) => Some(HeaderValue::from_static(value)),
        Cow::Owned(value) => HeaderValue::from_str(&value).ok(),
    });
    if let Some(value) = &cache_control {
        headers.insert(CACHE_CONTROL, value.clone());
    }
    headers.extend(own);
    if is_ok {
        condition.restrict_headers(&mut headers);
    } else if let Some(value) = cache_control {
        // It is as strict as can be, for a client with credentials as well.
        headers.insert(CACHE_CONTROL, value);
    }
    // A cache is not to give it to a client that wants another type. What a
    // resolver depends on stays there.
    if headers.contains_key(CACHE_CONTROL) {
        let vary = condition.vary();
        let vary = vary.unwrap_or_else(|| HeaderValue::from_static("accept"));
        add_vary(&mut headers, &vary);
    }
    headers
}

/// Adds the headers of one more response of a batch.
fn add_headers(all: &mut HeaderMap, own: &HeaderMap) {
    for name in own.keys() {
        let values = own.get_all(name).iter();
        if name == VARY {
            values.for_each(|value| add_vary(all, value));
        } else if name == CACHE_CONTROL {
            // A cache obeys all of them, so none may hide a stricter one.
            for value in values {
                if !all.get_all(name).iter().any(|other| other == value) {
                    all.append(name.clone(), value.clone());
                }
            }
        } else {
            let is_list = [
                SET_COOKIE,
                LINK,
                WWW_AUTHENTICATE,
                PROXY_AUTHENTICATE,
                WARNING,
            ]
            .contains(name);
            if !is_list {
                all.remove(name);
            }
            for value in values {
                all.append(name.clone(), value.clone());
            }
        }
    }
}

/// Adds the names in a value of `Vary` that are not there yet.
fn add_vary(all: &mut HeaderMap, value: &HeaderValue) {
    fn names(value: &HeaderValue) -> impl Iterator<Item = &[u8]> {
        let names = value.as_bytes().split(|byte| *byte == b',');
        names
            .map(<[u8]>::trim_ascii)
            .filter(|name| !name.is_empty())
    }
    let is_new = |name: &&[u8]| {
        let mut there = all.get_all(VARY).iter().flat_map(names);
        !there.any(|other| other.eq_ignore_ascii_case(name))
    };
    let new = names(value).filter(is_new).collect::<Vec<_>>();
    if new.is_empty() {
        return;
    }
    // They are parts of a valid value.
    if let Ok(value) = HeaderValue::from_bytes(&new.join(&b", "[..])) {
        all.append(VARY, value);
    }
}

/// How far a request came.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// It was executed, also if that ended with an error.
    #[default]
    Executed,
    /// It was a GraphQL request, and was refused before that.
    Refused(Option<ErrorCode>),
    /// It was not one that HTTP lets the server take.
    NotTaken(Option<ErrorCode>),
}

/// What one of several responses to an operation says of its parts.
#[cfg(feature = "incremental-delivery")]
#[derive(Debug, PartialEq)]
struct Placed {
    place: Place,
    /// Whether there is another one after it. An extension that changes the delivery does
    /// not change this, as the parts come all the same.
    has_next: bool,
    delivery: Delivery,
}

/// Which of several responses to one operation it is.
#[cfg(feature = "incremental-delivery")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// It has the data, but for some parts.
    First,
    /// It has some of the parts, and an earlier one has the data.
    Later,
}

impl Serialize for Response {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (errors, data) = (!self.errors.is_empty(), self.has_data());
        let extensions = !self.extensions.is_empty();
        let fields = usize::from(errors) + usize::from(data) + usize::from(extensions);
        #[cfg(feature = "incremental-delivery")]
        let fields = fields + self.delivery().map_or(0, Delivery::members);
        let mut response = serializer.serialize_struct("Response", fields)?;
        if errors {
            response.serialize_field("errors", &self.errors)?;
        }
        if data {
            response.serialize_field("data", &self.data)?;
        }
        #[cfg(feature = "incremental-delivery")]
        if let Some(delivery) = self.delivery() {
            delivery.serialize_members(self.has_next(), &mut response)?;
        }
        if extensions {
            response.serialize_field("extensions", &self.extensions)?;
        }
        response.end()
    }
}

impl<'de> Deserialize<'de> for Response {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let fields = read_members!(deserializer, "a response", {
            errors = "errors": Vec<ServerError>,
            data = "data": Value,
            extensions = "extensions": BTreeMap<String, Value>,
        })?;
        let errors = fields.errors.unwrap_or_default();
        Ok(Self {
            // The data of an operation that ran is there, even if it is `null`.
            outcome: if fields.data.is_none() && !errors.is_empty() {
                Outcome::Refused(refusal_code(&errors))
            } else {
                Outcome::Executed
            },
            errors,
            data: fields.data.unwrap_or_default(),
            extensions: fields.extensions.unwrap_or_default(),
            ..Default::default()
        })
    }
}

impl Response {
    /// Create a new successful response with the data.
    #[must_use]
    pub fn new(data: impl Into<Value>) -> Self {
        Self {
            data: data.into(),
            ..Default::default()
        }
    }

    /// Create a response from the errors of an execution that has no data
    /// because of them. Its `data` is `null`.
    #[must_use]
    pub fn from_errors(errors: Vec<ServerError>) -> Self {
        Self {
            errors,
            ..Default::default()
        }
    }

    /// Create a response from the errors that a request was refused with before
    /// it was executed, such as those of parsing and validation. It has no
    /// `data`, as the [specification](https://spec.graphql.org/September2026/#sec-Response-Format)
    /// wants it.
    #[must_use]
    pub fn from_request_errors(errors: Vec<ServerError>) -> Self {
        Self {
            outcome: Outcome::Refused(refusal_code(&errors)),
            errors,
            ..Default::default()
        }
    }

    /// Create a response after the first one to an operation. It has no `data`, but what
    /// came of the parts of the operation since the response before it. `has_next` is
    /// whether there is another one after it.
    #[cfg(feature = "incremental-delivery")]
    #[cfg_attr(docsrs, doc(cfg(feature = "incremental-delivery")))]
    #[must_use]
    pub fn from_delivery(delivery: Delivery, has_next: bool) -> Self {
        Self {
            seldom: Some(Box::new(Apart(Box::new(Seldom {
                condition: Condition::default(),
                placed: Some(Placed {
                    place: Place::Later,
                    has_next,
                    delivery,
                }),
            })))),
            ..Default::default()
        }
    }

    /// Makes it the first response to an operation with parts that come later, which are
    /// the `pending` ones of the delivery. `has_next` is whether there is another response
    /// after it. This is for an [`Executor`](crate::Executor) of your own: a schema does so
    /// itself.
    ///
    /// ```
    /// use graphql_turbo::{delivery::*, *};
    ///
    /// let part = PartId::new(0);
    /// let mut delivery = Delivery::default();
    /// delivery.pending.push(PendingPart::new(part, Vec::new()));
    /// let first = Response::new(value!({ "name": "Ada" })).with_delivery(delivery, true);
    ///
    /// let mut delivery = Delivery::default();
    /// let works = PartContent::data(value!({ "works": 3 }));
    /// delivery.incremental.push(DeliveredPart::new(part, works));
    /// delivery.completed.push(CompletedPart::new(part));
    /// let last = Response::from_delivery(delivery, false);
    ///
    /// assert_eq!(
    ///     first.to_json(),
    ///     br#"{"data":{"name":"Ada"},"pending":[{"id":"0","path":[]}],"hasNext":true}"#
    /// );
    /// assert!(first.has_next() && !last.has_next());
    /// ```
    #[cfg(feature = "incremental-delivery")]
    #[cfg_attr(docsrs, doc(cfg(feature = "incremental-delivery")))]
    #[must_use]
    pub fn with_delivery(mut self, delivery: Delivery, has_next: bool) -> Self {
        self.seldom_mut().placed = Some(Placed {
            place: Place::First,
            has_next,
            delivery,
        });
        self
    }

    /// Whether the operation has another response after this one, with what `@defer` and
    /// `@stream` left for later. The events of a subscription do not say whether there is
    /// another one.
    #[cfg(feature = "incremental-delivery")]
    #[cfg_attr(docsrs, doc(cfg(feature = "incremental-delivery")))]
    #[must_use]
    pub fn has_next(&self) -> bool {
        self.placed().is_some_and(|placed| placed.has_next)
    }

    #[cfg(feature = "incremental-delivery")]
    #[inline]
    fn placed(&self) -> Option<&Placed> {
        self.seldom.as_ref()?.0.get().placed.as_ref()
    }

    #[cfg(feature = "incremental-delivery")]
    fn placed_mut(&mut self) -> Option<&mut Placed> {
        self.seldom.as_mut()?.0.get_mut().placed.as_mut()
    }

    #[cfg(feature = "incremental-delivery")]
    fn seldom_mut(&mut self) -> &mut Seldom {
        self.seldom.get_or_insert_default().0.get_mut()
    }

    /// Takes something of what few responses have. If that was all, it is a response like
    /// most.
    #[cfg(feature = "incremental-delivery")]
    fn take_seldom<R>(&mut self, take: impl FnOnce(&mut Seldom) -> R) -> Option<R> {
        let seldom = self.seldom.as_mut()?.0.get_mut();
        let taken = take(seldom);
        if !seldom.condition.is_asked() && seldom.placed.is_none() {
            self.seldom = None;
        }
        Some(taken)
    }

    /// The same for the first response, once the extensions are done with it. If there is
    /// nothing for parts to be in, or if none `are_left`, it is the only one.
    #[cfg(feature = "incremental-delivery")]
    pub(crate) fn keeps_parts(&mut self, are_left: bool) -> bool {
        let goes_on = self.has_next();
        if self.data.is_null() || goes_on && !are_left {
            self.take_seldom(|seldom| seldom.placed.take());
            return false;
        }
        goes_on
    }

    /// What it says of the parts of the operation that `@defer` and `@stream` leave for
    /// later. `None` if this is the only response to the operation, which an extension can
    /// also tell in [`execute`](crate::extensions::Extension::execute).
    ///
    /// It is written, and left out when a response is deserialized.
    #[cfg(feature = "incremental-delivery")]
    #[cfg_attr(docsrs, doc(cfg(feature = "incremental-delivery")))]
    #[must_use]
    pub fn delivery(&self) -> Option<&Delivery> {
        self.placed().map(|placed| &placed.delivery)
    }

    /// The same, to change it.
    #[cfg(feature = "incremental-delivery")]
    #[cfg_attr(docsrs, doc(cfg(feature = "incremental-delivery")))]
    #[must_use]
    pub fn delivery_mut(&mut self) -> Option<&mut Delivery> {
        self.placed_mut().map(|placed| &mut placed.delivery)
    }

    /// All errors in it. With the feature `incremental-delivery` these are those of `errors`,
    /// and then those of the parts that it has.
    pub fn all_errors(&self) -> impl Iterator<Item = &ServerError> {
        #[cfg(feature = "incremental-delivery")]
        let parts = self.delivery().into_iter().flat_map(Delivery::errors);
        #[cfg(not(feature = "incremental-delivery"))]
        let parts = std::iter::empty();
        self.errors.iter().chain(parts)
    }

    /// Refuses a request that was executed, for the first of the errors.
    pub(crate) fn refuse_executed(&mut self) {
        self.data = Value::Null;
        self.outcome = Outcome::Refused(refusal_code(&self.errors));
    }

    /// The response to what HTTP does not let the server take. Its status is that of
    /// the code of the error, whatever format the response has.
    pub(crate) fn refused_with(error: ServerError) -> Self {
        let mut response = Self::from_request_errors(vec![error]);
        response.outcome = Outcome::NotTaken(response.errors[0].code);
        response
    }

    /// The response to a mutation or a subscription that came with `GET`.
    pub(crate) fn needs_post() -> Self {
        let mut response = Self::refused_with(ServerError::coded(
            ErrorCode::MethodNotAllowed,
            "Only queries can be sent with the HTTP method GET.",
            None,
        ));
        response
            .http_headers
            .insert(http::header::ALLOW, http::HeaderValue::from_static("POST"));
        response
    }

    /// Whether the request was refused before it was executed. Such a response
    /// has no `data`, not even `null`.
    #[must_use]
    pub fn is_request_error(&self) -> bool {
        match self.outcome {
            Outcome::Executed => false,
            Outcome::Refused(_) | Outcome::NotTaken(_) => {
                !self.errors.is_empty() && self.data.is_null()
            }
        }
    }

    /// Whether it has `data`, which may be `null`.
    #[inline]
    fn has_data(&self) -> bool {
        #[cfg(feature = "incremental-delivery")]
        if let Some(placed) = self.placed()
            && placed.place == Place::Later
        {
            return false;
        }
        !self.is_request_error()
    }

    /// The status of the HTTP response to send this with.
    ///
    /// It is 200 for a request that was executed, also if fields of it failed.
    /// One that was refused before that has 400 if its document cannot be parsed,
    /// and 422 if the document, the variables or the name of the operation do not
    /// fit. A mutation that came with `GET` has 405. The status is 500 if the code
    /// of the first error says that the server is at fault, and 400 if that error
    /// has no code, as one of an extension may.
    ///
    /// A persisted query that the server does not know, or persisted queries that
    /// it does not have, are no failure but the start of an exchange: the client
    /// sends the request again with its query. These have 200 as well.
    ///
    /// Only [`ResponseFormat::LegacyJson`] has 200 instead of 400, 422 and 500, for a
    /// GraphQL request that was read. What is no such request, is past a limit of the
    /// transport or came with the wrong method has its status in each format.
    ///
    /// Two options of the server have other statuses instead of some of these 200, if the
    /// request was read with them:
    /// [`partial_success_status`](crate::http::RequestOptions::partial_success_status) and
    /// [`persisted_query_status`](crate::http::RequestOptions::persisted_query_status).
    #[must_use]
    pub fn http_status(&self) -> http::StatusCode {
        match self.outcome {
            Outcome::NotTaken(code) => status_of(code),
            Outcome::Refused(code) if self.is_request_error() => {
                status_for(code, self.format, self.statuses)
            }
            Outcome::Refused(_) | Outcome::Executed => self.status_with_data(),
        }
    }

    /// The status of a response with `data`.
    fn status_with_data(&self) -> http::StatusCode {
        if self.statuses.partial_success
            && self.format == ResponseFormat::GraphqlResponse
            && !self.errors.is_empty()
            && self.has_data()
        {
            // The crate has no name for it, as it is not registered.
            return http::StatusCode::from_u16(294).unwrap_or(http::StatusCode::OK);
        }
        http::StatusCode::OK
    }

    /// The value of the header `Cache-Control` of the HTTP response to send this
    /// with, if it has one.
    ///
    /// For a request that was executed without an error it is that of
    /// [`cache_control`](Response#structfield.cache_control), and what depends on
    /// the header `Accept` needs `Vary: accept` with it. A response with errors has
    /// `no-store`: the next one may have none, and what was refused may be taken by
    /// another server, or by this one with another schema. The two answers that ask
    /// for the query of a persisted query have `private, no-cache, must-revalidate`,
    /// as the next request may find it.
    #[must_use]
    pub fn cache_control_header(&self) -> Option<Cow<'static, str>> {
        if self.is_ok() {
            return self.cache_control.header();
        }
        match self.outcome {
            Outcome::Refused(Some(code)) if code.is_protocol_reply() => {
                Some(Cow::Borrowed("private, no-cache, must-revalidate"))
            }
            _ => Some(Cow::Borrowed(NO_STORE)),
        }
    }

    /// The content type of the HTTP response to send this with, which also depends
    /// on the [status](Response::http_status). The schema takes the format from [`Request::response_format`](crate::Request#structfield.response_format).
    #[must_use]
    pub fn content_type(&self) -> &'static str {
        self.format.content_type(self.http_status())
    }

    /// Set which content type the response has.
    #[must_use]
    pub fn format(self, format: ResponseFormat) -> Self {
        Self { format, ..self }
    }

    /// Set the extension result of the response.
    #[must_use]
    pub fn extension(mut self, name: impl Into<String>, value: Value) -> Self {
        self.extensions.insert(name.into(), value);
        self
    }

    /// Set the http headers of the response.
    #[must_use]
    pub fn http_headers(self, http_headers: http::HeaderMap) -> Self {
        Self {
            http_headers,
            ..self
        }
    }

    /// Set the cache control of the response.
    #[must_use]
    pub fn cache_control(self, cache_control: CacheControl) -> Self {
        Self {
            cache_control,
            ..self
        }
    }

    /// Sets what decides whether the client has the response already.
    #[inline]
    pub(crate) fn set_condition(&mut self, condition: Condition) {
        #[cfg(not(feature = "incremental-delivery"))]
        {
            self.condition = condition;
        }
        // Few requests have one.
        #[cfg(feature = "incremental-delivery")]
        if condition.is_asked() {
            self.seldom_mut().condition = condition;
        } else if self.seldom.is_some() {
            self.take_condition();
        }
    }

    fn take_condition(&mut self) -> Condition {
        #[cfg(not(feature = "incremental-delivery"))]
        return std::mem::take(&mut self.condition);
        #[cfg(feature = "incremental-delivery")]
        self.take_seldom(|seldom| std::mem::take(&mut seldom.condition))
            .unwrap_or_default()
    }

    /// The headers that the resolvers set, and the condition of the request, which
    /// restricts who may keep the response.
    fn take_head(&mut self) -> (HeaderMap, Condition) {
        let condition = self.take_condition();
        if self.is_ok() {
            condition.restrict(&mut self.cache_control);
        }
        (std::mem::take(&mut self.http_headers), condition)
    }

    /// Takes the headers of an HTTP response that has this one in a body of another
    /// type than JSON, such as the only part of a `multipart/mixed` one.
    ///
    /// They are those of [`BatchResponse::into_http`], also `Cache-Control` and
    /// `Vary`, without `Content-Type` and `Content-Length`, which are about the body.
    /// The response has none of the headers of the resolvers after this.
    #[must_use]
    pub fn take_headers_beside_body(&mut self) -> HeaderMap {
        let (own, condition) = self.take_head();
        let mut headers = http_head(
            self.content_type(),
            self.cache_control_header(),
            own,
            self.is_ok(),
            &condition,
        );
        headers.remove(CONTENT_TYPE);
        headers.remove(CONTENT_LENGTH);
        headers
    }

    /// The response as JSON.
    ///
    /// The same text as serializing it gives, but faster: what the resolvers
    /// wrote is copied as it is.
    #[must_use]
    pub fn to_json(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.data.json_size_hint() + AROUND_DATA);
        self.append_json(&mut out);
        out
    }

    /// Writes the response after what `out` has already.
    pub(crate) fn append_json(&self, out: &mut Vec<u8>) {
        self.start_json(out, self.data.json_size_hint());
        if self.has_data() {
            self.data.write_json(out);
        }
        self.end_json(out);
    }

    /// The response as JSON, the same text as [`Response::to_json`] gives. When
    /// the answer is long, this does not copy it.
    #[must_use]
    pub fn into_json_text(self) -> Vec<u8> {
        self.into_json_between(Vec::new(), b"")
    }

    /// The response as an event of the multipart protocol for subscriptions: it is the
    /// `payload`. What says that the request was not taken at all is an error of the
    /// transport, and there is no payload then.
    pub(crate) fn into_event_text(self) -> Vec<u8> {
        if self.is_transport_error() {
            let mut out = b"{\"payload\":null,\"errors\":".to_vec();
            json::write_list(&mut out, &self.errors, |out, error| error.write_json(out));
            self.end_json(&mut out);
            return out;
        }
        self.into_json_between(b"{\"payload\":".to_vec(), b"}")
    }

    /// Whether the request was refused by its transport, and not by GraphQL.
    pub(crate) fn is_transport_error(&self) -> bool {
        matches!(self.outcome, Outcome::NotTaken(_)) && self.is_request_error()
    }

    /// The same between `before` and `end`.
    pub(crate) fn into_json_between(mut self, mut before: Vec<u8>, end: &[u8]) -> Vec<u8> {
        if !self.has_data() {
            self.append_json(&mut before);
            before.extend_from_slice(end);
            return before;
        }
        let data = std::mem::take(&mut self.data);
        // Most have nothing else in them, and then there is one text.
        let ends_with_data = self.ends_with_data();
        if before.is_empty() && end.is_empty() && self.is_ok() && ends_with_data {
            return data.into_json_between(Cow::Borrowed(b"{\"data\":"), b"}");
        }
        self.start_json(&mut before, 0);
        let mut after = Vec::new();
        let after = match (ends_with_data, end) {
            (true, b"") => &b"}"[..],
            (true, b"}") => b"}}",
            _ => {
                self.end_json(&mut after);
                after.extend_from_slice(end);
                &after
            }
        };
        data.into_json_between(Cow::Owned(before), after)
    }

    /// Writes the response as JSON, the same text as [`Response::to_json`]
    /// gives, without putting all of it in memory first. For a compressor,
    /// which only needs to read it once.
    ///
    /// # Errors
    ///
    /// When `out` returns one.
    pub fn write_json(&self, out: &mut dyn std::io::Write) -> std::io::Result<()> {
        let mut pieces = JsonPieces::new(out);
        self.write_pieces(&mut pieces);
        pieces.finish()
    }

    fn write_pieces(&self, pieces: &mut JsonPieces<'_>) {
        // Most have nothing but data, whose text is there already.
        pieces.reserve(self.data.json_size_hint() + AROUND_DATA);
        self.start_json(pieces.text(), 0);
        if self.has_data() {
            pieces.value(&self.data);
        }
        self.end_json(pieces.text());
    }

    /// About how long the JSON is, without writing it. Never much longer than
    /// it is.
    #[must_use]
    pub fn json_size_hint(&self) -> usize {
        let size = self.data.json_size_hint();
        #[cfg(feature = "incremental-delivery")]
        let size = size + self.delivery().map_or(0, Delivery::json_size_hint);
        size
    }

    /// Whether nothing comes after the data as JSON.
    #[inline]
    fn ends_with_data(&self) -> bool {
        #[cfg(feature = "incremental-delivery")]
        if self.delivery().is_some() {
            return false;
        }
        self.extensions.is_empty()
    }

    /// Writes what comes before the data, if there is any. With errors, it makes room for
    /// them and for `more` bytes after them.
    fn start_json(&self, out: &mut Vec<u8>, more: usize) {
        out.push(b'{');
        if !self.errors.is_empty() {
            let errors: usize = self.errors.iter().map(room_for).sum();
            out.reserve(errors + more + 64);
            out.extend_from_slice(b"\"errors\":");
            json::write_list(out, &self.errors, |out, error| error.write_json(out));
            if self.is_request_error() {
                return;
            }
            out.push(b',');
        }
        #[cfg(feature = "incremental-delivery")]
        if !self.has_data() {
            return;
        }
        out.extend_from_slice(b"\"data\":");
    }

    /// Writes what comes after the data.
    fn end_json(&self, out: &mut Vec<u8>) {
        #[cfg(feature = "incremental-delivery")]
        if let Some(delivery) = self.delivery() {
            // Other errors have a comma after them already.
            if self.has_data() || self.is_request_error() {
                out.push(b',');
            }
            delivery.write_members(self.has_next(), out);
        }
        if !self.extensions.is_empty() {
            out.extend_from_slice(b",\"extensions\":");
            json::write_object(out, &self.extensions);
        }
        out.push(b'}');
    }

    /// Returns `true` if the response is ok: there is none of [`Self::all_errors`].
    #[inline]
    pub fn is_ok(&self) -> bool {
        #[cfg(feature = "incremental-delivery")]
        if let Some(seldom) = &self.seldom
            && !seldom.0.get().is_ok()
        {
            return false;
        }
        self.errors.is_empty()
    }

    /// Returns `true` if the response is error.
    #[inline]
    pub fn is_err(&self) -> bool {
        !self.is_ok()
    }

    /// Extract the error from the response. Only if there is none of
    /// [`Self::all_errors`] will this return `Ok`.
    #[inline]
    pub fn into_result(
        #[cfg_attr(not(feature = "incremental-delivery"), expect(unused_mut))] mut self,
    ) -> Result<Self, Vec<ServerError>> {
        if self.is_err() {
            #[cfg(feature = "incremental-delivery")]
            if let Some(seldom) = &mut self.seldom
                && let Some(placed) = &mut seldom.0.get_mut().placed
            {
                let parts = placed.delivery.error_lists();
                parts.for_each(|errors| self.errors.append(errors));
            }
            Err(self.errors)
        } else {
            Ok(self)
        }
    }
}

/// How much room to make for an error as JSON: the numbers in it may have a few digits. More
/// is made if that is not enough.
fn room_for(error: &ServerError) -> usize {
    const CODE: usize = r#","extensions":{"code":""}"#.len();
    let code = error.code.map_or(0, |code| CODE + code.as_str().len());
    length_of(error) + code + 4 * (error.locations().len() + error.path().len())
}

/// Response for batchable queries
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum BatchResponse {
    /// Response for single queries
    Single(Response),

    /// Response for batch queries
    Batch(Vec<Response>),
}

impl Serialize for BatchResponse {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Single(response) => response.serialize(serializer),
            Self::Batch(responses) => responses.serialize(serializer),
        }
    }
}

impl BatchResponse {
    /// The response as JSON. See [`Response::to_json`].
    #[must_use]
    pub fn to_json(&self) -> Vec<u8> {
        match self {
            BatchResponse::Single(response) => response.to_json(),
            BatchResponse::Batch(responses) => {
                let mut out = Vec::with_capacity(self.json_size_hint() + 64 * responses.len());
                json::write_list(&mut out, responses, |out, response| {
                    response.append_json(out);
                });
                out
            }
        }
    }

    /// The response as JSON, without copying a long one. See
    /// [`Response::into_json_text`].
    #[must_use]
    pub fn into_json_text(self) -> Vec<u8> {
        match self {
            BatchResponse::Single(response) => response.into_json_text(),
            batch @ BatchResponse::Batch(_) => batch.to_json(),
        }
    }

    /// Writes the response as JSON. See [`Response::write_json`].
    ///
    /// # Errors
    ///
    /// When `out` returns one.
    pub fn write_json(&self, out: &mut dyn std::io::Write) -> std::io::Result<()> {
        let mut pieces = JsonPieces::new(out);
        match self {
            BatchResponse::Single(response) => response.write_pieces(&mut pieces),
            BatchResponse::Batch(responses) => {
                pieces.raw(b"[");
                for (idx, response) in responses.iter().enumerate() {
                    if idx > 0 {
                        pieces.raw(b",");
                    }
                    response.write_pieces(&mut pieces);
                }
                pieces.raw(b"]");
            }
        }
        pieces.finish()
    }

    /// About how long the JSON is. See [`Response::json_size_hint`].
    #[must_use]
    pub fn json_size_hint(&self) -> usize {
        match self {
            BatchResponse::Single(response) => response.json_size_hint(),
            BatchResponse::Batch(responses) => responses.iter().map(Response::json_size_hint).sum(),
        }
    }

    /// The status of the HTTP response. See [`Response::http_status`].
    #[must_use]
    pub fn http_status(&self) -> http::StatusCode {
        match self {
            BatchResponse::Single(response) => response.http_status(),
            // Each of them has its own outcome, and there is only one status.
            BatchResponse::Batch(_) => http::StatusCode::OK,
        }
    }

    /// The content type of the HTTP response. See [`Response::content_type`].
    #[must_use]
    pub fn content_type(&self) -> &'static str {
        match self {
            BatchResponse::Single(response) => response.content_type(),
            BatchResponse::Batch(responses) => responses
                .first()
                .map_or(ResponseFormat::default(), |response| response.format)
                .content_type(self.http_status()),
        }
    }

    /// The HTTP response to send this with: the status, the headers and the body.
    ///
    /// It has the content type, `Cache-Control` and `Vary`. The headers that the
    /// resolvers set take the place of the first two, and add to the third. A
    /// response with errors keeps its own `Cache-Control` in any case. If the
    /// request was a [conditional](crate::Request#method.conditional) one, it can
    /// be `304 Not Modified`.
    #[must_use]
    pub fn into_http(mut self) -> http::Response<Vec<u8>> {
        let is_ok = self.is_ok();
        let status = self.http_status();
        let content_type = self.content_type();
        let (own, condition) = match &mut self {
            BatchResponse::Single(response) => response.take_head(),
            #[allow(
                clippy::default_constructed_unit_structs,
                reason = "it has a field with the feature `persisted-queries`"
            )]
            batch @ BatchResponse::Batch(_) => (batch.http_headers(), Condition::default()),
        };
        let cache_control = self.cache_control_header();

        let mut response = http::Response::new(self.into_json_text());
        *response.status_mut() = status;
        *response.headers_mut() = http_head(content_type, cache_control, own, is_ok, &condition);
        if is_ok {
            condition.check(&mut response);
        }
        response
    }

    /// Gets cache control value
    pub fn cache_control(&self) -> CacheControl {
        match self {
            BatchResponse::Single(resp) => resp.cache_control,
            BatchResponse::Batch(resp) => resp.iter().fold(CacheControl::default(), |acc, item| {
                acc.merge(&item.cache_control)
            }),
        }
    }

    /// The value of the header `Cache-Control`, if there is one. See
    /// [`Response::cache_control_header`].
    ///
    /// A list with an error has `no-store`.
    #[must_use]
    pub fn cache_control_header(&self) -> Option<Cow<'static, str>> {
        match self {
            BatchResponse::Single(response) => response.cache_control_header(),
            batch if batch.is_ok() => batch.cache_control().header(),
            BatchResponse::Batch(_) => Some(Cow::Borrowed(NO_STORE)),
        }
    }

    /// Returns `true` if all responses are ok.
    pub fn is_ok(&self) -> bool {
        match self {
            BatchResponse::Single(resp) => resp.is_ok(),
            BatchResponse::Batch(resp) => resp.iter().all(Response::is_ok),
        }
    }

    /// Returns HTTP headers map.
    ///
    /// A batch has every value that its responses have of `Set-Cookie`, `Link`,
    /// `WWW-Authenticate`, `Proxy-Authenticate` and `Warning`, and each different one
    /// of `Vary` and `Cache-Control`. Of any other header it has what the last
    /// response with that header has.
    pub fn http_headers(&self) -> http::HeaderMap {
        match self {
            BatchResponse::Single(resp) => resp.http_headers.clone(),
            BatchResponse::Batch(resp) => {
                let mut all = HeaderMap::new();
                for response in resp {
                    add_headers(&mut all, &response.http_headers);
                }
                all
            }
        }
    }

    /// Returns HTTP headers iterator.
    pub fn http_headers_iter(
        &self,
    ) -> impl Iterator<Item = (http::HeaderName, http::HeaderValue)> + use<> {
        let headers = self.http_headers();

        let mut current_name = None;
        headers.into_iter().filter_map(move |(name, value)| {
            if let Some(name) = name {
                current_name = Some(name);
            }
            current_name
                .clone()
                .map(|current_name| (current_name, value))
        })
    }
}

impl From<Response> for BatchResponse {
    fn from(response: Response) -> Self {
        Self::Single(response)
    }
}

impl From<Vec<Response>> for BatchResponse {
    fn from(responses: Vec<Response>) -> Self {
        Self::Batch(responses)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ErrorExtensionValues, PathSegment, Pos};

    /// A response that was refused is JSON too if it says something of parts.
    #[cfg(feature = "incremental-delivery")]
    #[test]
    fn a_refusal_that_says_something_of_parts() {
        let error = || vec![ServerError::new("no", None)];
        let mut first = Response::from_request_errors(error());
        first = first.with_delivery(Delivery::default(), false);
        let mut later = Response::from_delivery(Delivery::default(), false);
        later.errors = error();
        for response in [first, later] {
            let text = String::from_utf8(response.to_json()).unwrap();
            assert_eq!(text, r#"{"errors":[{"message":"no"}],"hasNext":false}"#);
            assert_eq!(serde_json::to_string(&response).unwrap(), text);
        }
    }

    /// It has nothing for what few responses have: neither a larger response, nor anything
    /// left once that is taken away.
    #[cfg(feature = "incremental-delivery")]
    #[test]
    fn most_responses_have_nothing_of_parts() {
        assert_eq!(size_of::<Option<Box<Apart>>>(), size_of::<Condition>());

        let plain = || Response::new(Value::Boolean(true));
        let options = crate::http::RequestOptions::default().conditional_get(true);
        let asked = || Condition::new(&mut std::iter::empty(), &options);
        assert!(asked().is_asked());

        let mut response = plain();
        response.set_condition(Condition::default());
        assert!(response.seldom.is_none());

        // One does not take the other with it.
        response.set_condition(asked());
        response = response.with_delivery(Delivery::default(), true);
        assert!(!response.keeps_parts(false));
        assert!(response.delivery().is_none() && response != plain());
        assert!(response.take_condition().is_asked());
        assert_eq!(response, plain());
        assert!(response.seldom.is_none());

        response = response.with_delivery(Delivery::default(), true);
        response.set_condition(Condition::default());
        assert!(response.has_next());
        assert!(!response.keeps_parts(false));
        assert!(response.seldom.is_none());
    }

    /// Nor does an event have any of it.
    #[cfg(feature = "incremental-delivery")]
    #[test]
    fn an_event_has_nothing_of_parts() {
        use futures_util::{FutureExt, StreamExt};

        struct Query;

        #[crate::Object(internal)]
        impl Query {
            async fn value(&self) -> i32 {
                1
            }
        }

        struct Events;

        #[crate::Subscription(internal)]
        impl Events {
            async fn values(&self) -> impl futures_util::Stream<Item = i32> {
                futures_util::stream::iter(0..3)
            }
        }

        let schema = crate::Schema::new(Query, crate::EmptyMutation, Events).unwrap();
        let events = schema.execute_stream("subscription { values }");
        let events = events.collect::<Vec<_>>().now_or_never().unwrap();
        assert_eq!(events.len(), 3);
        assert!(
            events
                .iter()
                .all(|event| event.is_ok() && event.seldom.is_none())
        );
        let response = schema.execute("{ value }").now_or_never().unwrap();
        assert!(response.is_ok() && response.seldom.is_none());
    }

    #[test]
    fn test_batch_response_single() {
        let resp = BatchResponse::Single(Response::new(Value::Boolean(true)));
        assert_eq!(serde_json::to_string(&resp).unwrap(), r#"{"data":true}"#);
    }

    #[test]
    fn test_batch_response_batch() {
        let resp = BatchResponse::Batch(vec![
            Response::new(Value::Boolean(true)),
            Response::new(Value::String("1".to_string())),
        ]);
        assert_eq!(
            serde_json::to_string(&resp).unwrap(),
            r#"[{"data":true},{"data":"1"}]"#
        );
    }

    #[test]
    fn test_to_json_is_what_serializing_gives() {
        let mut full = Response::new(crate::value!({"a": [1, 2.5, null, "x\"y"]}))
            .extension("cost", Value::from(3))
            .extension("a \"name\"", Value::Null);
        full.errors.push(ServerError::new("Test error", None));
        let error = ServerError::new("a \"message\"", None)
            .with_locations(vec![
                Pos { line: 1, column: 2 },
                Pos {
                    line: 30,
                    column: 4,
                },
            ])
            .with_path(vec![
                PathSegment::Field("list".to_string()),
                PathSegment::Index(5),
            ]);
        let mut extensions = ErrorExtensionValues::default();
        extensions.set("code", "BAD\n");
        extensions.set("a \"name\"", crate::value!({"b": [1.5, -1, null]}));
        extensions.set("bytes", Value::Binary(vec![0, 255].into()));
        full.errors.push(error.with_extensions(extensions));
        let mut error = ServerError::new("", None);
        error.extensions_mut().unset("nothing");
        full.errors.push(error);
        let plain = Response::new(Value::Boolean(true));

        let refused = Response::from_request_errors(vec![ServerError::new("no", None)])
            .extension("cost", Value::from(3));

        for response in [&full, &plain, &refused] {
            assert_eq!(
                String::from_utf8(response.to_json()).unwrap(),
                serde_json::to_string(response).unwrap()
            );
        }
        let batch = BatchResponse::Batch(vec![full, plain, refused]);
        assert_eq!(
            String::from_utf8(batch.to_json()).unwrap(),
            serde_json::to_string(&batch).unwrap()
        );
    }

    #[test]
    fn test_only_request_errors_have_no_data() {
        let error = || vec![ServerError::new("no", None)];
        for (response, json) in [
            (
                Response::from_errors(error()),
                r#"{"errors":[{"message":"no"}],"data":null}"#,
            ),
            (
                Response::from_request_errors(error()),
                r#"{"errors":[{"message":"no"}]}"#,
            ),
            (
                Response::from_request_errors(error()).extension("a", Value::from(1)),
                r#"{"errors":[{"message":"no"}],"extensions":{"a":1}}"#,
            ),
            (
                Response::from_request_errors(Vec::new()),
                r#"{"data":null}"#,
            ),
        ] {
            assert_eq!(String::from_utf8(response.to_json()).unwrap(), json);
            let mut written = Vec::new();
            response.write_json(&mut written).unwrap();
            assert_eq!(String::from_utf8(written).unwrap(), json);
            let read: Response = serde_json::from_str(json).unwrap();
            assert_eq!(read.is_request_error(), response.is_request_error());
            assert_eq!(serde_json::to_string(&read).unwrap(), json);
            assert_eq!(String::from_utf8(response.into_json_text()).unwrap(), json);
        }
    }

    #[test]
    fn a_small_response_is_written_at_once() {
        /// Has each piece for itself.
        struct Pieces(Vec<String>);

        impl std::io::Write for Pieces {
            fn write(&mut self, piece: &[u8]) -> std::io::Result<usize> {
                self.0.push(String::from_utf8(piece.to_vec()).unwrap());
                Ok(piece.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let text = |json: &str| Value::from(crate::Rendered::from_json(json).unwrap());
        let written = |response: &BatchResponse| {
            let mut out = Pieces(Vec::new());
            response.write_json(&mut out).unwrap();
            out.0
        };
        let small = || Response::new(text(r#"{"a":1}"#));
        assert_eq!(written(&small().into()), [r#"{"data":{"a":1}}"#]);
        let more = small().extension("cost", Value::from(3));
        let batch = BatchResponse::Batch(vec![small(), more]);
        assert_eq!(
            written(&batch),
            [r#"[{"data":{"a":1}},{"data":{"a":1},"extensions":{"cost":3}}]"#]
        );
        // A long text is not copied to be one with what is around it.
        let long = format!(r#""{}""#, "a".repeat(20_000));
        assert_eq!(
            written(&Response::new(text(&long)).into()),
            [r#"{"data":"#, &*long, "}"]
        );
    }

    #[test]
    fn test_response_errors_serialized_before_data() {
        let mut resp = Response::new(Value::Boolean(true));
        resp.errors.push(ServerError::new("Test error", None));

        assert_eq!(
            serde_json::to_string(&resp).unwrap(),
            r#"{"errors":[{"message":"Test error"}],"data":true}"#
        );
    }
}
