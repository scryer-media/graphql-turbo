// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{fmt, io, sync::Arc};

use serde_core::{
    Deserialize, Deserializer, Serialize, Serializer, de::Error as _, ser::SerializeStruct,
};

use super::QueryHash;
use crate::{
    ServerError,
    document_cache::{KnownDocument, Passed},
    hash::HashMap,
    json,
    members::read_members,
    registry::Registry,
    request::parse_document,
    schema::Checks,
    validation::check_document,
};

/// A list of queries, for
/// [`Schema::load_persisted_queries`](crate::Schema::load_persisted_queries).
///
/// It is read from JSON of this shape. Other members are ignored, and `hash` and
/// `name` may be left out:
///
/// ```json
/// {
///   "version": 1,
///   "hash": "sha256",
///   "operations": [
///     { "id": "<64 hexadecimal digits>", "name": "Hero", "body": "query Hero { hero { name } }" }
///   ]
/// }
/// ```
///
/// [`to_json`](Self::to_json) writes the same. [`into_list`](Self::into_list) finds an
/// operation by its hash.
///
/// ```
/// use graphql_turbo::persisted_queries::{PersistedOperation, PersistedQueryManifest};
///
/// let manifest = PersistedQueryManifest {
///     operations: vec![PersistedOperation::new("Hero", "query Hero { hero { name } }")],
/// };
/// let file = manifest.to_json()?;
/// # let read: PersistedQueryManifest = graphql_turbo::json::from_slice(&file)?;
/// # assert_eq!(read, manifest);
/// # Ok::<(), graphql_turbo::json::Error>(())
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PersistedQueryManifest {
    /// The queries.
    pub operations: Vec<PersistedOperation>,
}

impl PersistedQueryManifest {
    /// The manifest as JSON, with the operations sorted by their id: the same
    /// operations are the same bytes, in whatever order they were found.
    ///
    /// # Errors
    ///
    /// Fails with [`json::ErrorKind::TooLong`] if it is longer than
    /// [`json::MAX_LEN`], as it could not be read again.
    pub fn to_json(&self) -> json::Result<Vec<u8>> {
        let json = json::to_vec(self)?;
        json::check_len(json.len())?;
        Ok(json)
    }

    /// Writes what [`to_json`](Self::to_json) returns, one operation after the other,
    /// so that no more than one is in memory as JSON. `out` is flushed at the end.
    ///
    /// ```
    /// use graphql_turbo::persisted_queries::{PersistedOperation, PersistedQueryManifest};
    ///
    /// let manifest = PersistedQueryManifest {
    ///     operations: vec![PersistedOperation::new("Hero", "query Hero { hero { name } }")],
    /// };
    /// let mut file = Vec::new();
    /// manifest.write_json(&mut file)?;
    /// assert_eq!(file, manifest.to_json()?);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Fails if `out` does, or with the [`json::Error`] that `to_json` has as the inner
    /// error. What is in `out` then is not the whole manifest.
    pub fn write_json(&self, out: impl io::Write) -> io::Result<()> {
        self.write_checked(out, json::check_len)
    }

    fn write_checked(
        &self,
        mut out: impl io::Write,
        check_len: fn(usize) -> json::Result<()>,
    ) -> io::Result<()> {
        const START: &[u8] = br#"{"version":1,"hash":"sha256","operations":["#;
        const END: &[u8] = b"]}";
        out.write_all(START)?;
        let mut len = START.len() + END.len();
        let mut buffer = Vec::new();
        for (at, operation) in self.sorted().into_iter().enumerate() {
            buffer.clear();
            if at > 0 {
                buffer.push(b',');
            }
            json::append(&mut buffer, operation).map_err(io::Error::other)?;
            len = len.saturating_add(buffer.len());
            check_len(len).map_err(io::Error::other)?;
            out.write_all(&buffer)?;
        }
        out.write_all(END)?;
        out.flush()
    }

    /// The operations by their hash.
    ///
    /// # Errors
    ///
    /// Returns every operation whose id is not the hash of its body, or that is there
    /// twice. Whether the bodies fit a schema is not looked at.
    pub fn into_list(self) -> Result<PersistedQueryList, Vec<ManifestError>> {
        let mut errors = Vec::new();
        let mut list: Vec<(QueryHash, PersistedOperation)> =
            Vec::with_capacity(self.operations.len());
        for operation in self.operations {
            match operation.checked_hash() {
                Ok(hash) => list.push((hash, operation)),
                Err(cause) => errors.push(operation.wrong(cause)),
            }
        }
        // In the order of the manifest where two are the same.
        list.sort_by(|(a, _), (b, _)| a.as_bytes().cmp(b.as_bytes()));
        for [(before, _), (hash, operation)] in list.array_windows() {
            if before == hash {
                errors.push(operation.clone().wrong(ManifestErrorCause::Duplicate));
            }
        }
        match errors.is_empty() {
            true => Ok(PersistedQueryList(list.into())),
            false => Err(errors),
        }
    }

    fn sorted(&self) -> Vec<&PersistedOperation> {
        let mut operations: Vec<_> = self.operations.iter().collect();
        operations.sort_by(|a, b| a.id.cmp(&b.id));
        operations
    }
}

/// The operations of a [`PersistedQueryManifest`], to look them up by their hash.
///
/// A schema does not give out the texts it was given in
/// [`load_persisted_queries`](crate::Schema::load_persisted_queries), as it does not
/// keep them. Who needs them, or the names, keeps this beside the schema. A clone
/// shares the operations.
///
/// ```
/// use graphql_turbo::persisted_queries::{
///     PersistedOperation, PersistedQueryManifest, QueryHash,
/// };
///
/// let text = "query Hero { hero { name } }";
/// let manifest = PersistedQueryManifest {
///     operations: vec![PersistedOperation::new("Hero", text)],
/// };
/// let list = manifest.into_list().unwrap();
/// assert_eq!(list.get(&QueryHash::of(text)).unwrap().body, text);
/// assert!(list.get(&QueryHash::of("{ hero }")).is_none());
/// ```
#[derive(Clone, Debug, Default)]
pub struct PersistedQueryList(Arc<[(QueryHash, PersistedOperation)]>);

impl PersistedQueryList {
    /// The operation with this hash.
    #[must_use]
    pub fn get(&self, hash: &QueryHash) -> Option<&PersistedOperation> {
        let at = self
            .0
            .binary_search_by(|(other, _)| other.as_bytes().cmp(hash.as_bytes()))
            .ok()?;
        Some(&self.0[at].1)
    }

    /// The operations with their hashes, in the order of these.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&QueryHash, &PersistedOperation)> {
        self.0.iter().map(|(hash, operation)| (hash, operation))
    }

    /// How many there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// One query of a [`PersistedQueryManifest`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersistedOperation {
    /// The SHA-256 hash of the body, as hexadecimal digits.
    pub id: String,
    /// What errors about it call it.
    pub name: Option<String>,
    /// The text of the query.
    pub body: String,
}

impl PersistedOperation {
    /// An operation with the id that its body has.
    #[must_use]
    pub fn new(name: impl Into<String>, body: impl Into<String>) -> Self {
        let body = body.into();
        Self {
            id: QueryHash::of(&body).to_string(),
            name: Some(name.into()),
            body,
        }
    }

    fn checked_hash(&self) -> Result<QueryHash, ManifestErrorCause> {
        let hash: QueryHash = self.id.parse().map_err(|_| ManifestErrorCause::InvalidId)?;
        match hash == QueryHash::of(&self.body) {
            true => Ok(hash),
            false => Err(ManifestErrorCause::HashMismatch),
        }
    }

    fn wrong(self, cause: ManifestErrorCause) -> ManifestError {
        ManifestError {
            id: self.id,
            name: self.name,
            cause,
        }
    }
}

impl Serialize for PersistedQueryManifest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut manifest = serializer.serialize_struct("PersistedQueryManifest", 3)?;
        manifest.serialize_field("version", &1)?;
        manifest.serialize_field("hash", "sha256")?;
        manifest.serialize_field("operations", &self.sorted())?;
        manifest.end()
    }
}

impl Serialize for PersistedOperation {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let fields = 2 + usize::from(self.name.is_some());
        let mut operation = serializer.serialize_struct("PersistedOperation", fields)?;
        operation.serialize_field("id", &self.id)?;
        if let Some(name) = &self.name {
            operation.serialize_field("name", name)?;
        }
        operation.serialize_field("body", &self.body)?;
        operation.end()
    }
}

impl<'de> Deserialize<'de> for PersistedQueryManifest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let fields = read_members!(deserializer, "a manifest", {
            version = "version": u32,
            hash = "hash": String,
            operations = "operations": Vec<PersistedOperation>,
        })?;
        match fields.version {
            Some(1) => {}
            Some(_) => return Err(D::Error::custom("the version of the manifest is not 1")),
            None => return Err(D::Error::missing_field("version")),
        }
        if fields.hash.is_some_and(|hash| hash != "sha256") {
            return Err(D::Error::custom("the hash of the manifest is not sha256"));
        }
        let Some(operations) = fields.operations else {
            return Err(D::Error::missing_field("operations"));
        };
        Ok(Self { operations })
    }
}

impl<'de> Deserialize<'de> for PersistedOperation {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let fields = read_members!(deserializer, "an operation of a manifest", {
            id = "id": String,
            name = "name": Option<String>,
            body = "body": String,
        })?;
        let Some(id) = fields.id else {
            return Err(D::Error::missing_field("id"));
        };
        let Some(body) = fields.body else {
            return Err(D::Error::missing_field("body"));
        };
        let name = fields.name.flatten();
        Ok(Self { id, name, body })
    }
}

/// Why a list of queries was not loaded. The one before it stays in place.
#[derive(Clone, Debug, PartialEq)]
pub enum LoadError {
    /// The schema does not run with
    /// [`PersistedQueries::Allowlist`](super::PersistedQueries::Allowlist).
    NotAnAllowlist,
    /// What is wrong with each of these operations.
    Operations(Vec<ManifestError>),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAnAllowlist => f.write_str("the schema does not take its queries from a list"),
            Self::Operations(errors) => {
                for (at, error) in errors.iter().enumerate() {
                    if at > 0 {
                        f.write_str("\n")?;
                    }
                    error.fmt(f)?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for LoadError {}

/// What is wrong with one operation of a [`PersistedQueryManifest`].
#[derive(Clone, Debug, PartialEq)]
pub struct ManifestError {
    /// The id in the manifest.
    pub id: String,
    /// The name in the manifest.
    pub name: Option<String>,
    /// What is wrong with it.
    pub cause: ManifestErrorCause,
}

/// The cause of a [`ManifestError`].
#[derive(Clone, Debug, PartialEq)]
pub enum ManifestErrorCause {
    /// The id is not 64 hexadecimal digits.
    InvalidId,
    /// The id is not the hash of the body.
    HashMismatch,
    /// An operation before it has the same id.
    Duplicate,
    /// The body is no GraphQL document.
    Syntax(ServerError),
    /// The body does not fit the schema, or it is beyond one of its limits. The
    /// limit of the complexity is checked with each request, as it may depend on
    /// the variables.
    Invalid(Vec<ServerError>),
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.name {
            Some(name) => write!(f, "operation `{name}` ({}): ", self.id)?,
            None => write!(f, "operation {}: ", self.id)?,
        }
        match &self.cause {
            ManifestErrorCause::InvalidId => f.write_str("the id is not 64 hexadecimal digits"),
            ManifestErrorCause::HashMismatch => f.write_str("the id is not the hash of the body"),
            ManifestErrorCause::Duplicate => f.write_str("the id is there twice"),
            ManifestErrorCause::Syntax(error) => error.fmt(f),
            ManifestErrorCause::Invalid(errors) => {
                for (at, error) in errors.iter().enumerate() {
                    if at > 0 {
                        f.write_str("; ")?;
                    }
                    error.fmt(f)?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for ManifestError {}

/// The queries of a manifest, ready to run.
pub(super) struct List {
    /// With the length of its text.
    documents: HashMap<QueryHash, (Arc<KnownDocument>, usize)>,
    /// The length of the longest text. A longer one is not in the list.
    pub(super) longest: usize,
}

impl List {
    pub(super) fn new(
        manifest: PersistedQueryManifest,
        registry: &Registry,
        checks: &Checks,
    ) -> Result<Self, LoadError> {
        let mut list = Self {
            documents: HashMap::with_capacity_and_hasher(
                manifest.operations.len(),
                Default::default(),
            ),
            longest: 0,
        };
        let mut errors = Vec::new();
        for operation in manifest.operations {
            if let Err(cause) = list.add(&operation, registry, checks) {
                errors.push(operation.wrong(cause));
            }
        }
        if errors.is_empty() {
            Ok(list)
        } else {
            Err(LoadError::Operations(errors))
        }
    }

    fn add(
        &mut self,
        operation: &PersistedOperation,
        registry: &Registry,
        checks: &Checks,
    ) -> Result<(), ManifestErrorCause> {
        let hash = operation.checked_hash()?;
        if self.documents.contains_key(&hash) {
            return Err(ManifestErrorCause::Duplicate);
        }
        let in_force = checks.in_force();
        let (document, items) = parse_document(&operation.body, in_force.limits, None)
            .map_err(ManifestErrorCause::Syntax)?;
        let misfits =
            check_document(registry, &document, checks).map_err(ManifestErrorCause::Invalid)?;
        self.longest = self.longest.max(operation.body.len());
        let known = KnownDocument::new(Passed {
            document: Arc::new(document),
            misfits,
            mode: in_force.mode,
            items,
        });
        let query_len = operation.body.len();
        self.documents.insert(hash, (Arc::new(known), query_len));
        Ok(())
    }

    /// The document of a query, and the length of its text.
    pub(super) fn get(&self, hash: &QueryHash) -> Option<(Arc<KnownDocument>, usize)> {
        self.documents.get(hash).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As if it were 200 bytes that can be read at most.
    fn check_200(len: usize) -> json::Result<()> {
        json::check_len(match len {
            ..=200 => len,
            _ => json::MAX_LEN + 1,
        })
    }

    #[test]
    fn what_could_not_be_read_again_is_not_written() {
        let of_length = |len: usize| {
            let mut manifest = PersistedQueryManifest {
                operations: vec![PersistedOperation::new("A", "")],
            };
            let missing = len - manifest.to_json().unwrap().len();
            manifest.operations[0].body = "a".repeat(missing);
            assert_eq!(manifest.to_json().unwrap().len(), len);
            manifest
        };
        let mut out = Vec::new();
        of_length(200).write_checked(&mut out, check_200).unwrap();
        assert_eq!(out.len(), 200);
        let err = of_length(201)
            .write_checked(io::sink(), check_200)
            .unwrap_err();
        let err = err.get_ref().unwrap().downcast_ref::<json::Error>();
        assert_eq!(err.unwrap().kind(), json::ErrorKind::TooLong);
    }
}
