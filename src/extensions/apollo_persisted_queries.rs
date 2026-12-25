//! Apollo persisted queries extension.

use std::sync::{Arc, Mutex, PoisonError};

use graphql_turbo_parser::types::ExecutableDocument;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::{
    Request, ServerError, ServerResult, ValidationResult, Variables,
    extensions::{
        BoxFuture, Extension, ExtensionContext, ExtensionFactory, NextParseQuery,
        NextPrepareRequest, NextValidation,
    },
    from_value,
};

#[derive(Deserialize)]
struct PersistedQuery {
    version: i32,
    #[serde(rename = "sha256Hash")]
    sha256_hash: String,
}

/// Cache storage for persisted queries.
pub trait CacheStorage: Send + Sync + Clone + 'static {
    /// Load the query by `key`.
    fn get(&self, key: String) -> impl Future<Output = Option<ExecutableDocument>> + Send;

    /// Save the query by `key`.
    fn set(&self, key: String, query: ExecutableDocument) -> impl Future<Output = ()> + Send;
}

/// Memory-based LRU cache.
#[derive(Clone)]
pub struct LruCacheStorage(Arc<scc::HashCache<String, ExecutableDocument>>);

impl LruCacheStorage {
    /// Creates a new LRU Cache that holds at most `cap` items.
    pub fn new(cap: usize) -> Self {
        Self(Arc::new(scc::HashCache::with_capacity(0, cap)))
    }
}

impl CacheStorage for LruCacheStorage {
    async fn get(&self, key: String) -> Option<ExecutableDocument> {
        self.0
            .get_async(&key)
            .await
            .map(|entry| entry.get().clone())
    }

    async fn set(&self, key: String, query: ExecutableDocument) {
        let _ = self.0.put_async(key, query).await;
    }
}

/// Apollo persisted queries extension.
///
/// A query is saved after it passed the validation. A request that only has the
/// hash of a query which is not saved is refused with an error that has the
/// code `PERSISTED_QUERY_NOT_FOUND` in its extensions. Without this extension
/// the code is `PERSISTED_QUERY_NOT_SUPPORTED`.
///
/// [Reference](https://www.apollographql.com/docs/react/api/link/persisted-queries/)
#[cfg_attr(docsrs, doc(cfg(feature = "apollo_persisted_queries")))]
pub struct ApolloPersistedQueries<T>(T);

impl<T: CacheStorage> ApolloPersistedQueries<T> {
    /// Creates an apollo persisted queries extension.
    pub fn new(cache_storage: T) -> ApolloPersistedQueries<T> {
        Self(cache_storage)
    }
}

impl<T: CacheStorage> ExtensionFactory for ApolloPersistedQueries<T> {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(ApolloPersistedQueriesExtension {
            storage: self.0.clone(),
            unsaved: Mutex::new(Unsaved::None),
        })
    }
}

/// The extension for one request.
struct ApolloPersistedQueriesExtension<T> {
    storage: T,
    unsaved: Mutex<Unsaved>,
}

/// The query of the request, until it is known to be valid.
enum Unsaved {
    /// There is none to save.
    None,
    /// The hash of a query that is not parsed yet.
    Hash(String),
    Document(String, Arc<ExecutableDocument>),
}

impl<T> ApolloPersistedQueriesExtension<T> {
    fn swap_unsaved(&self, unsaved: Unsaved) -> Unsaved {
        let mut current = self.unsaved.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut current, unsaved)
    }
}

impl<T: CacheStorage> Extension for ApolloPersistedQueriesExtension<T> {
    fn prepare_request<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        mut request: Request,
        next: NextPrepareRequest<'a>,
    ) -> BoxFuture<'a, ServerResult<Request>> {
        Box::pin(async move {
            let res = if let Some(value) = request.extensions.remove("persistedQuery") {
                let persisted_query: PersistedQuery = from_value(value).map_err(|_| {
                    ServerError::new("Invalid \"PersistedQuery\" extension configuration.", None)
                })?;
                if persisted_query.version != 1 {
                    return Err(ServerError::new(
                        format!(
                            "Only the \"PersistedQuery\" extension of version \"1\" is supported, and the current version is \"{}\".",
                            persisted_query.version
                        ),
                        None,
                    ));
                }

                if request.query.is_empty() {
                    if let Some(doc) = self.storage.get(persisted_query.sha256_hash).await {
                        Ok(Request {
                            parsed_query: Some(doc),
                            ..request
                        })
                    } else {
                        Err(ServerError::new("PersistedQueryNotFound", None)
                            .with_code("PERSISTED_QUERY_NOT_FOUND"))
                    }
                } else {
                    let sha256_hash = format!("{:x}", Sha256::digest(request.query.as_bytes()));

                    if persisted_query.sha256_hash != sha256_hash {
                        Err(ServerError::new("provided sha does not match query", None))
                    } else {
                        self.swap_unsaved(Unsaved::Hash(sha256_hash));
                        Ok(request)
                    }
                }
            } else {
                Ok(request)
            };
            next.run(ctx, res?).await
        })
    }

    fn parse_query<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        query: &'a str,
        variables: &'a Variables,
        next: NextParseQuery<'a>,
    ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
        Box::pin(async move {
            let document = next.run(ctx, query, variables).await?;
            if let Unsaved::Hash(hash) = self.swap_unsaved(Unsaved::None) {
                self.swap_unsaved(Unsaved::Document(hash, document.clone()));
            }
            Ok(document)
        })
    }

    fn validation<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextValidation<'a>,
    ) -> BoxFuture<'a, Result<ValidationResult, Vec<ServerError>>> {
        Box::pin(async move {
            let result = next.run(ctx).await?;
            if let Unsaved::Document(hash, document) = self.swap_unsaved(Unsaved::None) {
                self.storage.set(hash, Arc::unwrap_or_clone(document)).await;
            }
            Ok(result)
        })
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn test() {
        use super::*;
        use crate::*;

        struct Query;

        #[Object(internal)]
        impl Query {
            async fn value(&self) -> i32 {
                100
            }
        }

        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .extension(ApolloPersistedQueries::new(LruCacheStorage::new(256)))
            .finish()
            .unwrap();

        let mut request = Request::new("{ value }");
        request.extensions.insert(
            "persistedQuery".to_string(),
            value!({
                "version": 1,
                "sha256Hash": "854174ebed716fe24fd6659c30290aecd9bc1d17dc4f47939a1848a1b8ed3c6b",
            }),
        );

        assert_eq!(
            schema.execute(request).await.into_result().unwrap().data,
            value!({
                "value": 100
            })
        );

        let mut request = Request::new("");
        request.extensions.insert(
            "persistedQuery".to_string(),
            value!({
                "version": 1,
                "sha256Hash": "854174ebed716fe24fd6659c30290aecd9bc1d17dc4f47939a1848a1b8ed3c6b",
            }),
        );

        assert_eq!(
            schema.execute(request).await.into_result().unwrap().data,
            value!({
                "value": 100
            })
        );

        let mut request = Request::new("");
        request.extensions.insert(
            "persistedQuery".to_string(),
            value!({
                "version": 1,
                "sha256Hash": "def",
            }),
        );

        assert_eq!(
            schema.execute(request).await.into_result().unwrap_err(),
            vec![
                ServerError::new("PersistedQueryNotFound", None)
                    .with_code("PERSISTED_QUERY_NOT_FOUND")
            ]
        );
    }

    #[tokio::test]
    async fn only_valid_queries_are_saved() {
        use super::*;
        use crate::*;

        struct Query;

        #[Object(internal)]
        impl Query {
            async fn value(&self) -> i32 {
                100
            }
        }

        async fn errors<Q: ObjectType + 'static>(
            schema: &Schema<Q, EmptyMutation, EmptySubscription>,
            query: &str,
            hash: &str,
        ) -> Vec<ServerError> {
            let mut request = Request::new(query);
            request.extensions.insert(
                "persistedQuery".to_string(),
                value!({"version": 1, "sha256Hash": (hash)}),
            );
            schema.execute(request).await.errors
        }

        let not_found =
            [ServerError::new("PersistedQueryNotFound", None)
                .with_code("PERSISTED_QUERY_NOT_FOUND")];
        let storage = LruCacheStorage::new(256);
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .extension(ApolloPersistedQueries::new(storage.clone()))
            .limit_depth(1)
            .finish()
            .unwrap();
        for (query, valid) in [
            ("{ value }", true),
            ("{ other }", false),
            ("{ __schema { queryType { name } } }", false),
            ("{ value", false),
        ] {
            let hash = format!("{:x}", Sha256::digest(query));
            assert_eq!(errors(&schema, "", &hash).await, not_found, "{query}");
            assert_eq!(errors(&schema, query, &hash).await.is_empty(), valid);
            assert_eq!(storage.get(hash.clone()).await.is_some(), valid, "{query}");
            let again = errors(&schema, "", &hash).await;
            assert_eq!(again == not_found, !valid, "{query}");
        }

        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        let hash = format!("{:x}", Sha256::digest("{ value }"));
        assert_eq!(errors(&schema, "{ value }", &hash).await, []);
        assert_eq!(
            errors(&schema, "", &hash).await,
            [ServerError::new("PersistedQueryNotSupported", None)
                .with_code("PERSISTED_QUERY_NOT_SUPPORTED")]
        );
    }
}
