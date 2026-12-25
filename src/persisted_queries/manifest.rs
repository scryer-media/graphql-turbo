use std::{fmt, sync::Arc};

use serde_core::{Deserialize, Deserializer, de::Error as _};

use super::QueryHash;
use crate::{
    ServerError,
    document_cache::{KnownDocument, Passed},
    hash::HashMap,
    members::read_members,
    parser::parse_query,
    registry::Registry,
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
#[derive(Clone, Debug, Default)]
pub struct PersistedQueryManifest {
    /// The queries.
    pub operations: Vec<PersistedOperation>,
}

/// One query of a [`PersistedQueryManifest`].
#[derive(Clone, Debug)]
pub struct PersistedOperation {
    /// The SHA-256 hash of the body, as hexadecimal digits.
    pub id: String,
    /// What errors about it call it.
    pub name: Option<String>,
    /// The text of the query.
    pub body: String,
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
    documents: HashMap<QueryHash, Arc<KnownDocument>>,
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
                errors.push(ManifestError {
                    id: operation.id,
                    name: operation.name,
                    cause,
                });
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
        let hash: QueryHash = operation
            .id
            .parse()
            .map_err(|_| ManifestErrorCause::InvalidId)?;
        if hash != QueryHash::of(&operation.body) {
            return Err(ManifestErrorCause::HashMismatch);
        }
        if self.documents.contains_key(&hash) {
            return Err(ManifestErrorCause::Duplicate);
        }
        let document = parse_query(&operation.body)
            .map_err(|error| ManifestErrorCause::Syntax(error.into()))?;
        let misfits =
            check_document(registry, &document, checks).map_err(ManifestErrorCause::Invalid)?;
        self.longest = self.longest.max(operation.body.len());
        let known = KnownDocument::new(Passed {
            document: Arc::new(document),
            misfits,
        });
        self.documents.insert(hash, Arc::new(known));
        Ok(())
    }

    pub(super) fn get(&self, hash: &QueryHash) -> Option<Arc<KnownDocument>> {
        self.documents.get(hash).cloned()
    }
}
