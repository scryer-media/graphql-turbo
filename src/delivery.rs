// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a response says of the parts of an operation that come later.

use std::{
    fmt::{self, Display, Formatter},
    sync::Arc,
};

use graphql_turbo_value::json;
use serde_core::{Serialize, Serializer, ser::SerializeStruct};

use crate::{PathSegment, ServerError, Value};

/// What a [`Response`](crate::Response) says of `@defer` and `@stream`.
///
/// The first response to an operation has the data without the parts that come later, and
/// `pending` names those. Each further one has no data of its own. It has what came of the
/// parts since the one before it. [`Response::has_next`](crate::Response::has_next) says
/// whether there is another one after it.
///
/// ```
/// use futures_util::StreamExt;
/// use graphql_turbo::{delivery::PartContent, *};
///
/// struct Query;
///
/// #[Object]
/// impl Query {
///     async fn name(&self) -> &str {
///         "Ada"
///     }
///
///     async fn works(&self) -> i32 {
///         3
///     }
/// }
///
/// # tokio::runtime::Runtime::new().unwrap().block_on(async {
/// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
/// let request = Request::new("{ name ... @defer { works } }").accept_parts();
/// let responses = schema.execute_stream(request);
/// let responses = responses.collect::<Vec<_>>().await;
///
/// assert_eq!(responses[0].data, value!({ "name": "Ada" }));
/// let first = responses[0].delivery().unwrap();
/// assert!(responses[0].has_next());
///
/// let last = responses[1].delivery().unwrap();
/// assert_eq!(last.incremental[0].id, first.pending[0].id);
/// assert_eq!(
///     last.incremental[0].content,
///     PartContent::data(value!({ "works": 3 }))
/// );
/// assert!(!responses[1].has_next());
/// # });
/// ```
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Delivery {
    /// The parts that a client is told of here for the first time.
    pub pending: Vec<PendingPart>,
    /// What parts have come to, in the order in which it is to be put into the data.
    pub incremental: Vec<DeliveredPart>,
    /// The parts of which nothing more comes.
    pub completed: Vec<CompletedPart>,
}

/// Names a part within the responses to one operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PartId(u32);

impl PartId {
    /// The part with this number. The parts of an operation are numbered from zero, in the
    /// order in which the client is told of them.
    #[must_use]
    pub const fn new(number: u32) -> Self {
        Self(number)
    }

    /// Its number. A client gets it as text.
    #[must_use]
    pub const fn number(self) -> u32 {
        self.0
    }
}

/// A part that comes later: the fields of a fragment with `@defer`, or what is left of a
/// list with `@stream`.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub struct PendingPart {
    /// What the later responses name it by.
    pub id: PartId,
    /// Where the object or the list is.
    pub path: Vec<PathSegment>,
    /// The `label` of the directive.
    pub label: Option<Arc<str>>,
}

/// Something that a part has come to.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub struct DeliveredPart {
    /// The part.
    pub id: PartId,
    /// Where to add it, from the path of the part on. Empty if it is right there.
    pub sub_path: Vec<PathSegment>,
    /// What there is to add.
    pub content: PartContent,
    /// The errors of the fields in it.
    pub errors: Vec<ServerError>,
}

/// What to add to the data that a client has.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub enum PartContent {
    /// Fields for the object at the path of the part and the
    /// [`sub_path`](DeliveredPart::sub_path) after it.
    #[non_exhaustive]
    Data {
        /// An object with the fields.
        value: Value,
    },
    /// Items to put at the end of the list at the path of the part.
    #[non_exhaustive]
    Items {
        /// A list of them.
        items: Value,
    },
}

/// A part of which nothing more comes.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub struct CompletedPart {
    /// The part.
    pub id: PartId,
    /// Why the part cannot be completed, if it cannot. What it is part of stays as it is.
    pub errors: Vec<ServerError>,
}

impl Delivery {
    /// Whether it names no part.
    pub(crate) const fn is_empty(&self) -> bool {
        self.pending.is_empty() && self.incremental.is_empty() && self.completed.is_empty()
    }

    /// All errors in it.
    pub(crate) fn errors(&self) -> impl Iterator<Item = &ServerError> {
        let delivered = self.incremental.iter().flat_map(|part| &part.errors);
        delivered.chain(self.completed.iter().flat_map(|part| &part.errors))
    }

    /// The lists of the errors in it, to change or to take them.
    pub(crate) fn error_lists(&mut self) -> impl Iterator<Item = &mut Vec<ServerError>> {
        let delivered = self.incremental.iter_mut().map(|part| &mut part.errors);
        delivered.chain(self.completed.iter_mut().map(|part| &mut part.errors))
    }

    /// Writes the members of a response that this is, with commas between them.
    pub(crate) fn write_members(&self, has_next: bool, out: &mut Vec<u8>) {
        if !self.pending.is_empty() {
            out.extend_from_slice(b"\"pending\":");
            json::write_list(out, &self.pending, |out, part| part.write_json(out));
            out.push(b',');
        }
        if !self.incremental.is_empty() {
            out.extend_from_slice(b"\"incremental\":");
            json::write_list(out, &self.incremental, |out, part| part.write_json(out));
            out.push(b',');
        }
        if !self.completed.is_empty() {
            out.extend_from_slice(b"\"completed\":");
            json::write_list(out, &self.completed, |out, part| part.write_json(out));
            out.push(b',');
        }
        out.extend_from_slice(match has_next {
            true => b"\"hasNext\":true",
            false => b"\"hasNext\":false",
        });
    }

    /// How many members it has in a response.
    pub(crate) fn members(&self) -> usize {
        1 + usize::from(!self.pending.is_empty())
            + usize::from(!self.incremental.is_empty())
            + usize::from(!self.completed.is_empty())
    }

    /// The same members for a serializer.
    pub(crate) fn serialize_members<S: SerializeStruct>(
        &self,
        has_next: bool,
        out: &mut S,
    ) -> Result<(), S::Error> {
        if !self.pending.is_empty() {
            out.serialize_field("pending", &self.pending)?;
        }
        if !self.incremental.is_empty() {
            out.serialize_field("incremental", &self.incremental)?;
        }
        if !self.completed.is_empty() {
            out.serialize_field("completed", &self.completed)?;
        }
        out.serialize_field("hasNext", &has_next)
    }

    /// About how long the content is as JSON.
    pub(crate) fn json_size_hint(&self) -> usize {
        let content = self.incremental.iter().map(|part| part.content.member().1);
        content.map(Value::json_size_hint).sum()
    }
}

impl Display for PartId {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        Display::fmt(&self.0, f)
    }
}

impl Serialize for PartId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// Begins an object with the id of a part.
fn begin(out: &mut Vec<u8>, id: PartId) {
    out.extend_from_slice(b"{\"id\":\"");
    json::write_uint(out, u64::from(id.0));
    out.push(b'"');
}

fn write_errors(out: &mut Vec<u8>, errors: &[ServerError]) {
    if !errors.is_empty() {
        out.extend_from_slice(b",\"errors\":");
        json::write_list(out, errors, |out, error| error.write_json(out));
    }
}

fn write_path(out: &mut Vec<u8>, path: &[PathSegment]) {
    json::write_list(out, path, |out, segment| match segment {
        PathSegment::Field(name) => json::write_str(out, name),
        PathSegment::Index(index) => json::write_uint(out, *index as u64),
    });
}

impl PendingPart {
    /// One without a label.
    #[must_use]
    pub const fn new(id: PartId, path: Vec<PathSegment>) -> Self {
        Self {
            id,
            path,
            label: None,
        }
    }

    fn write_json(&self, out: &mut Vec<u8>) {
        begin(out, self.id);
        out.extend_from_slice(b",\"path\":");
        write_path(out, &self.path);
        if let Some(label) = &self.label {
            out.extend_from_slice(b",\"label\":");
            json::write_str(out, label);
        }
        out.push(b'}');
    }
}

impl Serialize for PendingPart {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let members = 2 + usize::from(self.label.is_some());
        let mut out = serializer.serialize_struct("PendingPart", members)?;
        out.serialize_field("id", &self.id)?;
        out.serialize_field("path", &self.path)?;
        if let Some(label) = &self.label {
            out.serialize_field("label", &**label)?;
        }
        out.end()
    }
}

impl PartContent {
    /// Fields for the object at the path of a part.
    #[must_use]
    pub const fn data(value: Value) -> Self {
        Self::Data { value }
    }

    /// Items to put at the end of the list at the path of a part.
    #[must_use]
    pub const fn items(items: Value) -> Self {
        Self::Items { items }
    }

    /// The name that it has in a response, and its value.
    const fn member(&self) -> (&'static str, &Value) {
        match self {
            Self::Data { value } => ("data", value),
            Self::Items { items } => ("items", items),
        }
    }
}

impl DeliveredPart {
    /// One without errors, for right where the part is.
    #[must_use]
    pub const fn new(id: PartId, content: PartContent) -> Self {
        Self {
            id,
            sub_path: Vec::new(),
            content,
            errors: Vec::new(),
        }
    }

    fn write_json(&self, out: &mut Vec<u8>) {
        begin(out, self.id);
        if !self.sub_path.is_empty() {
            out.extend_from_slice(b",\"subPath\":");
            write_path(out, &self.sub_path);
        }
        let (name, value) = self.content.member();
        out.extend_from_slice(b",\"");
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(b"\":");
        value.write_json(out);
        write_errors(out, &self.errors);
        out.push(b'}');
    }
}

impl Serialize for DeliveredPart {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let members =
            2 + usize::from(!self.sub_path.is_empty()) + usize::from(!self.errors.is_empty());
        let mut out = serializer.serialize_struct("DeliveredPart", members)?;
        out.serialize_field("id", &self.id)?;
        if !self.sub_path.is_empty() {
            out.serialize_field("subPath", &self.sub_path)?;
        }
        let (name, value) = self.content.member();
        out.serialize_field(name, value)?;
        if !self.errors.is_empty() {
            out.serialize_field("errors", &self.errors)?;
        }
        out.end()
    }
}

impl CompletedPart {
    /// One that was completed without errors.
    #[must_use]
    pub const fn new(id: PartId) -> Self {
        Self {
            id,
            errors: Vec::new(),
        }
    }

    fn write_json(&self, out: &mut Vec<u8>) {
        begin(out, self.id);
        write_errors(out, &self.errors);
        out.push(b'}');
    }
}

impl Serialize for CompletedPart {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let members = 1 + usize::from(!self.errors.is_empty());
        let mut out = serializer.serialize_struct("CompletedPart", members)?;
        out.serialize_field("id", &self.id)?;
        if !self.errors.is_empty() {
            out.serialize_field("errors", &self.errors)?;
        }
        out.end()
    }
}
