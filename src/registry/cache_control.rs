// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::borrow::Cow;

/// How long something may be cached, and by whom.
///
/// Objects and fields say this with the attribute `cache_control`, and a response
/// has the result for its query, which the integrations send as the header
/// `Cache-Control`:
///
/// - The lowest max age wins, with `no_cache` below any number of seconds.
/// - A field that has an object, an interface or a union needs a max age, its own
///   or that of the object. A field of a root object that has a scalar or an enum
///   needs one too, its own or that of the root object.
/// - If one of them has none, the default of the schema holds, which is
///   [`SchemaBuilder::default_max_age`](crate::SchemaBuilder::default_max_age).
///   If there is no default, the response is not to be stored.
/// - Every other field with a scalar or an enum is cached as the object it is in.
/// - The field `_entities` has the max age of the entities that are asked for.
/// - A field that is selected on an interface has the strictest of what the objects say
///   that implement it, for themselves and for the field. So has `__typename` on an
///   interface or a union.
/// - The response is private if anything in it is.
///
/// There is no header if nothing in the schema says anything about caches.
///
/// # Examples
///
/// ```rust
/// use graphql_turbo::*;
///
/// struct Query;
///
/// #[Object(cache_control(max_age = 60))]
/// impl Query {
///     #[graphql(cache_control(max_age = 30))]
///     async fn value1(&self) -> i32 {
///         0
///     }
///
///     #[graphql(cache_control(private))]
///     async fn value2(&self) -> i32 {
///         0
///     }
///
///     #[graphql(cache_control(no_cache))]
///     async fn value3(&self) -> i32 {
///         0
///     }
///
///     async fn object(&self) -> MyObject {
///         MyObject { value: 0 }
///     }
/// }
///
/// #[derive(SimpleObject)]
/// struct MyObject {
///     value: i32,
/// }
///
/// # tokio::runtime::Runtime::new().unwrap().block_on(async {
/// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
/// assert_eq!(
///     schema
///         .execute("{ value1 }")
///         .await
///         .into_result()
///         .unwrap()
///         .cache_control,
///     CacheControl {
///         public: true,
///         max_age: 30
///     }
/// );
///
/// assert_eq!(
///     schema
///         .execute("{ value2 }")
///         .await
///         .into_result()
///         .unwrap()
///         .cache_control,
///     CacheControl {
///         public: false,
///         max_age: 60
///     }
/// );
///
/// assert_eq!(
///     schema
///         .execute("{ value1 value2 }")
///         .await
///         .into_result()
///         .unwrap()
///         .cache_control,
///     CacheControl {
///         public: false,
///         max_age: 30
///     }
/// );
///
/// assert_eq!(
///     schema
///         .execute("{ value1 value2 value3 }")
///         .await
///         .into_result()
///         .unwrap()
///         .cache_control,
///     CacheControl {
///         public: false,
///         max_age: CacheControl::NO_CACHE
///     }
/// );
///
/// assert_eq!(
///     schema
///         .execute("{ value1 object { value } }")
///         .await
///         .into_result()
///         .unwrap()
///         .cache_control
///         .value()
///         .unwrap(),
///     "no-store"
/// );
/// # });
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CacheControl {
    /// Scope is public, default is true.
    pub public: bool,

    /// The seconds, [`Self::NO_CACHE`], [`Self::NO_STORE`], or 0 if it is unset,
    /// which is the default.
    pub max_age: i32,
}

impl Default for CacheControl {
    fn default() -> Self {
        Self {
            public: true,
            max_age: 0,
        }
    }
}

impl CacheControl {
    /// A max age for what may be stored, but not used again without asking
    /// whether it is still valid.
    pub const NO_CACHE: i32 = -1;

    /// A max age for what may not be stored.
    pub const NO_STORE: i32 = -2;

    /// Get 'Cache-Control' header value.
    #[must_use]
    pub fn value(&self) -> Option<String> {
        self.header().map(Cow::into_owned)
    }

    pub(crate) fn header(&self) -> Option<Cow<'static, str>> {
        Some(match (self.max_age, self.public) {
            (Self::NO_STORE, _) => Cow::Borrowed("no-store"),
            (Self::NO_CACHE, true) => Cow::Borrowed("no-cache"),
            (Self::NO_CACHE, false) => Cow::Borrowed("no-cache, private"),
            (max_age @ 1.., true) => Cow::Owned(format!("max-age={max_age}")),
            (max_age @ 1.., false) => Cow::Owned(format!("max-age={max_age}, private")),
            (_, true) => return None,
            (_, false) => Cow::Borrowed("private"),
        })
    }

    pub(crate) fn has_max_age(&self) -> bool {
        self.max_age != 0
    }

    /// What holds for both of these. One that is unset does not change the other.
    #[must_use]
    pub(crate) fn merge(self, other: &CacheControl) -> CacheControl {
        CacheControl {
            public: self.public && other.public,
            max_age: match (self.max_age, other.max_age) {
                (a, 0) => a,
                (0, b) => b,
                // The constants are ordered: what allows less is lower.
                (a, b) => a.min(b),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_value() {
        assert_eq!(
            CacheControl {
                public: true,
                max_age: 0,
            }
            .value(),
            None
        );

        assert_eq!(
            CacheControl {
                public: false,
                max_age: 0,
            }
            .value(),
            Some("private".to_string())
        );

        assert_eq!(
            CacheControl {
                public: false,
                max_age: 10,
            }
            .value(),
            Some("max-age=10, private".to_string())
        );

        assert_eq!(
            CacheControl {
                public: true,
                max_age: 10,
            }
            .value(),
            Some("max-age=10".to_string())
        );

        assert_eq!(
            CacheControl {
                public: true,
                max_age: -1,
            }
            .value(),
            Some("no-cache".to_string())
        );

        assert_eq!(
            CacheControl {
                public: false,
                max_age: -1,
            }
            .value(),
            Some("no-cache, private".to_string())
        );
    }
}
