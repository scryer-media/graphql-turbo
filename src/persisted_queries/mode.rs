// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    any::TypeId,
    sync::{Arc, PoisonError, RwLock},
};

use super::{
    EXTENSION, LoadError, Lookup, Origin, PersistedQueryError, PersistedQueryEvent,
    PersistedQueryManifest, QueryHash, manifest::List, only_hash,
};
use crate::{
    Request, Value,
    document_cache::{DocumentCache, KnownDocument, Passed, size_of_text},
    extensions::{BoxFuture, Extensions},
    http::Room,
    schema::SchemaEnv,
    validation::InForce,
};

/// Which queries a schema runs, and whether a request may name one by its hash.
///
/// Set it with
/// [`SchemaBuilder::persisted_queries`](crate::SchemaBuilder::persisted_queries).
#[derive(Clone, Default)]
pub enum PersistedQueries {
    /// Every query, from its text. A request that only has a hash is refused
    /// with [`PersistedQueryError::NotSupported`].
    #[default]
    Off,
    /// Every query. One that comes with its hash is registered once it passed
    /// the validation, and runs from the hash alone after that.
    ///
    /// The registered queries are kept in the document cache, whose
    /// [`DocumentCacheOptions`](crate::DocumentCacheOptions) bound them.
    /// Without any options, it has the default ones.
    Automatic {
        /// Where to look for a query that the document cache does not have, and
        /// where to put a new one. Several servers can share it.
        store: Option<Arc<dyn QueryStore>>,
    },
    /// Only the queries that
    /// [`Schema::load_persisted_queries`](crate::Schema::load_persisted_queries)
    /// was given last, by hash or by text. Before that, none.
    ///
    /// They are all kept, whatever the options of the document cache say.
    Allowlist {
        /// Run the text of any other query as well, as is handy to develop with.
        /// An unknown hash is then answered with
        /// [`PersistedQueryError::NotFound`], so that the client sends the text.
        ad_hoc: bool,
    },
}

/// Keeps the text of registered queries outside of the process.
///
/// The schema waits for it, so it has to give up on its own when it takes too
/// long. A failure is `None` to `get`, and nothing to `set`.
pub trait QueryStore: Send + Sync + 'static {
    /// The text that has this hash.
    ///
    /// The text is checked like one from a client, also against its hash. Wrong
    /// text counts as none.
    fn get<'a>(&'a self, hash: &'a QueryHash) -> BoxFuture<'a, Option<String>>;

    /// Keeps a text, which passed the validation, under its hash.
    ///
    /// Any client can register queries, so what is kept here needs a limit too.
    fn set(&self, hash: QueryHash, query: Arc<str>) -> BoxFuture<'_, ()>;
}

/// The persisted queries of a schema.
#[derive(Default)]
pub(crate) struct Persisted {
    mode: PersistedQueries,
    /// What [`PersistedQueries::Allowlist`] allows.
    list: RwLock<Option<Arc<List>>>,
}

impl Persisted {
    /// What a schema has that was given no mode.
    pub(crate) fn off() -> Self {
        Self::default()
    }

    pub(crate) fn new(mode: PersistedQueries) -> Self {
        Self {
            mode,
            list: RwLock::default(),
        }
    }

    pub(crate) fn needs_cache(&self) -> bool {
        matches!(self.mode, PersistedQueries::Automatic { .. })
    }

    pub(crate) fn load(
        &self,
        manifest: PersistedQueryManifest,
        env: &SchemaEnv,
        in_force: InForce<'_>,
    ) -> Result<(), LoadError> {
        if !matches!(self.mode, PersistedQueries::Allowlist { .. }) {
            return Err(LoadError::NotAnAllowlist);
        }
        let list = Arc::new(List::new(manifest, env, in_force)?);
        let before = self
            .list
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(list);
        // Freeing the one before may take a while, which nobody waits for.
        drop(before);
        Ok(())
    }

    /// Finds out where the document of a request comes from.
    pub(crate) fn origin<'a>(
        &'a self,
        request: &'a mut Request,
        documents: Option<&'a DocumentCache>,
        extensions: &'a Extensions,
    ) -> Lookup<'a> {
        let (hash, store) = match self.find(request, documents) {
            Ok(Found::Origin(origin)) => return Lookup::Done(told(Ok(origin), extensions)),
            Ok(Found::ByHash(known, query_len)) => {
                return Lookup::Done(match has_room(request, query_len) {
                    true => told(Ok(Origin::Known(known)), extensions),
                    false => Err(NO_ROOM),
                });
            }
            Ok(Found::OnlyHash(hash, Some(store))) => (hash, &**store),
            Ok(Found::OnlyHash(_, None)) => {
                return Lookup::Done(told(Err(PersistedQueryError::NotFound), extensions));
            }
            Err(error) => return Lookup::Done(told(Err(error), extensions)),
        };
        Lookup::Store(Box::pin(async move {
            let origin = match fetch(store, &hash, documents).await {
                Some(query) => {
                    if !has_room(request, query.len()) {
                        return Err(NO_ROOM);
                    }
                    request.query = query;
                    Ok(Origin::New {
                        hash,
                        fetched: true,
                    })
                }
                None => Err(PersistedQueryError::NotFound),
            };
            told(origin, extensions)
        }))
    }

    fn find(
        &self,
        request: &Request,
        documents: Option<&DocumentCache>,
    ) -> Result<Found<'_>, PersistedQueryError> {
        let origin = match &self.mode {
            PersistedQueries::Off if only_hash(request) => {
                return Err(PersistedQueryError::NotSupported);
            }
            PersistedQueries::Off => Origin::Text,
            PersistedQueries::Automatic { store } => {
                let Some(hash) = asked_for(request)? else {
                    return Ok(Found::Origin(Origin::Text));
                };
                let only_hash = only_hash(request);
                if !only_hash && QueryHash::of(&request.query) != hash {
                    return Err(PersistedQueryError::HashMismatch);
                }
                match documents.and_then(|documents| documents.get_hash(&hash)) {
                    Some((known, query_len)) if only_hash => {
                        return Ok(Found::ByHash(known, query_len));
                    }
                    Some((known, _)) => Origin::Known(known),
                    None if only_hash => return Ok(Found::OnlyHash(hash, store.as_ref())),
                    None => Origin::New {
                        hash,
                        fetched: false,
                    },
                }
            }
            PersistedQueries::Allowlist { ad_hoc } => return self.listed(request, *ad_hoc),
        };
        Ok(Found::Origin(origin))
    }

    fn listed(&self, request: &Request, ad_hoc: bool) -> Result<Found<'_>, PersistedQueryError> {
        let hash = asked_for(request)?;
        let list = self
            .list
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let known = |hash| list.as_ref().and_then(|list| list.get(&hash));
        let found = if let Some(hash) = hash
            && only_hash(request)
        {
            match known(hash) {
                Some((known, query_len)) => return Ok(Found::ByHash(known, query_len)),
                None if ad_hoc => return Err(PersistedQueryError::NotFound),
                None => None,
            }
        } else if request.parsed_query.is_some() {
            None
        } else {
            // A text that is too long to be listed does not have to be hashed.
            let longest = list.as_ref().map_or(0, |list| list.longest);
            if request.query.len() <= longest || (ad_hoc && hash.is_some()) {
                let actual = QueryHash::of(&request.query);
                if hash.is_some_and(|hash| hash != actual) {
                    return Err(PersistedQueryError::HashMismatch);
                }
                known(actual)
            } else {
                None
            }
        };
        match found {
            Some((known, _)) => Ok(Found::Origin(Origin::Known(known))),
            None if ad_hoc => Ok(Found::Origin(Origin::Text)),
            None => Err(PersistedQueryError::NotInList),
        }
    }

    /// Keeps the document of a request, which passed the validation. The future, if
    /// there is one, puts it in the store.
    pub(crate) fn remember(
        &self,
        origin: Origin,
        query: String,
        document: Passed,
        documents: &DocumentCache,
        extensions: &Extensions,
    ) -> (Arc<KnownDocument>, Option<BoxFuture<'_, ()>>) {
        match origin {
            Origin::Text => (documents.insert(query, document), None),
            Origin::Known(known) => (known, None),
            Origin::New { hash, fetched } => {
                let (known, kept) = documents.insert_hash(hash, query.len(), document);
                let mut keep = None;
                if kept && !fetched {
                    extensions.persisted_query(PersistedQueryEvent::Registered);
                    if let PersistedQueries::Automatic { store: Some(store) } = &self.mode {
                        keep = Some(store.set(hash, query.into()));
                    }
                }
                (known, keep)
            }
        }
    }
}

/// What [`Persisted::find`] finds without the store.
enum Found<'a> {
    Origin(Origin),
    /// The document of a request that has no text, and how long the text is.
    ByHash(Arc<KnownDocument>, usize),
    /// No text, and nothing in the document cache.
    OnlyHash(QueryHash, Option<&'a Arc<dyn QueryStore>>),
}

/// What a request is refused with whose operation has no room for its document. The
/// client gets another error from the connection, which sees that in its [`Room`].
const NO_ROOM: PersistedQueryError = PersistedQueryError::NotFound;

/// Takes the room for a document that a request over a WebSocket names by its hash. Its
/// text would have been counted when the request came.
fn has_room(request: &Request, query_len: usize) -> bool {
    let room = request.data.get(&TypeId::of::<Arc<Room>>());
    let room = room.and_then(|room| room.downcast_ref::<Arc<Room>>());
    room.is_none_or(|room| room.take(size_of_text(query_len)))
}

/// Tells the extensions what became of the request.
fn told(
    origin: Result<Origin, PersistedQueryError>,
    extensions: &Extensions,
) -> Result<Origin, PersistedQueryError> {
    let event = match &origin {
        Ok(Origin::Text | Origin::New { fetched: false, .. }) => return origin,
        Ok(Origin::Known(_) | Origin::New { fetched: true, .. }) => PersistedQueryEvent::Hit,
        Err(PersistedQueryError::NotFound) => PersistedQueryEvent::Miss,
        Err(error) => PersistedQueryEvent::Refused(*error),
    };
    extensions.persisted_query(event);
    origin
}

/// The hash in the extensions of a request. A document that is there already
/// needs none.
fn asked_for(request: &Request) -> Result<Option<QueryHash>, PersistedQueryError> {
    if request.parsed_query.is_some() {
        return Ok(None);
    }
    if request.persisted_query.is_some() {
        return Ok(request.persisted_query);
    }
    let Some(extension) = request.extensions.get(EXTENSION) else {
        return Ok(None);
    };
    let Value::Object(fields) = extension else {
        return Err(PersistedQueryError::Invalid);
    };
    match fields.get("version") {
        Some(Value::Number(version)) if version.as_i64() == Some(1) => {}
        _ => return Err(PersistedQueryError::Invalid),
    }
    match fields.get("sha256Hash") {
        Some(Value::String(hash)) => hash.parse().map(Some),
        _ => Err(PersistedQueryError::Invalid),
    }
}

/// The text of a query from the store, if it is the right one.
async fn fetch(
    store: &dyn QueryStore,
    hash: &QueryHash,
    documents: Option<&DocumentCache>,
) -> Option<String> {
    let query = store.get(hash).await?;
    let fits = documents.is_none_or(|documents| documents.takes(query.len()));
    (fits && QueryHash::of(&query) == *hash).then_some(query)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        EmptyMutation, EmptySubscription, Object, Schema, persisted_queries::hash::HASHED, value,
    };

    struct Query;

    #[Object(internal)]
    impl Query {
        async fn name(&self) -> &str {
            "query"
        }
    }

    #[tokio::test]
    async fn texts_are_hashed_only_where_it_decides() {
        let listed = "{ name }";
        let as_long = "{name  }";
        let longer = "{  name  }";
        let allowlist = |ad_hoc| PersistedQueries::Allowlist { ad_hoc };
        let automatic = || PersistedQueries::Automatic { store: None };
        // The text, whether its hash comes with it, whether it runs and how many
        // texts are hashed for that.
        for (mode, text, hash_of, runs, hashed) in [
            (allowlist(false), listed, None, true, 1),
            (allowlist(false), as_long, None, false, 1),
            (allowlist(false), longer, None, false, 0),
            (allowlist(false), longer, Some(longer), false, 0),
            (allowlist(false), "", Some(listed), true, 0),
            (allowlist(false), "", Some(longer), false, 0),
            (allowlist(true), longer, None, true, 0),
            (allowlist(true), longer, Some(longer), true, 1),
            (automatic(), listed, None, true, 0),
            (automatic(), listed, Some(listed), true, 1),
            (automatic(), "", Some(listed), false, 0),
            (PersistedQueries::Off, listed, Some(listed), true, 0),
        ] {
            let list = matches!(mode, PersistedQueries::Allowlist { .. });
            let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                .persisted_queries(mode)
                .finish()
                .unwrap();
            if list {
                let manifest = format!(
                    r#"{{"version":1,"operations":[{{"id":"{}","body":"{listed}"}}]}}"#,
                    QueryHash::of(listed)
                );
                let manifest = crate::json::from_slice(manifest.as_bytes()).unwrap();
                schema.load_persisted_queries(manifest).unwrap();
            }
            let mut request = Request::new(text);
            if let Some(query) = hash_of {
                let hash = QueryHash::of(query).to_string();
                request.extensions.insert(
                    EXTENSION.to_string(),
                    value!({ "version": 1, "sha256Hash": hash }),
                );
            }
            HASHED.set(0);
            let response = schema.execute(request).await;
            assert_eq!(
                (response.is_ok(), HASHED.get()),
                (runs, hashed),
                "{text:?} with {hash_of:?}"
            );
        }
    }
}
