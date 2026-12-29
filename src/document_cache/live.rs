// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The documents of the subscriptions that run.
//!
//! A subscription may run for days, and many clients have the same one. So those with the
//! same text have one document together, with the plans that were made for it. Nothing is
//! kept for later: it goes with the last of them.

use std::{
    collections::hash_map,
    sync::{Arc, Mutex, OnceLock, Weak},
};

use super::{KnownDocument, lock};
use crate::hash::HashMap;

/// For how many documents there is always room, once there were as many.
const KEPT: usize = 64;

/// The documents of the subscriptions of a schema that run, by their text.
///
/// The text alone says which document it is. Which of its operations runs, and what its
/// variables leave out of that, is what the document tells its plans apart by.
#[derive(Default)]
pub(crate) struct LiveDocuments(
    /// Made for the first of them.
    OnceLock<Arc<Table>>,
);

type Table = Mutex<HashMap<Arc<str>, Weak<KnownDocument>>>;

/// Where a document is among them. What takes it out is that the document goes.
pub(super) struct Entry {
    all: Arc<Table>,
    query: Arc<str>,
}

impl LiveDocuments {
    /// Whether a document is among them, or was.
    pub(crate) fn has(document: &KnownDocument) -> bool {
        document.live.get().is_some()
    }

    /// The document of a subscription that runs.
    pub(crate) fn get(&self, query: &str) -> Option<Arc<KnownDocument>> {
        let documents = lock(self.0.get()?);
        // Then the text does not have to be hashed.
        if documents.is_empty() {
            return None;
        }
        documents.get(query)?.upgrade()
    }

    /// Has the subscriptions with this text share a document that passed the validation. If
    /// another one came first, it is that one.
    pub(crate) fn share(&self, query: &str, document: Arc<KnownDocument>) -> Arc<KnownDocument> {
        let query = Arc::<str>::from(query);
        let all = self.0.get_or_init(Arc::default);
        let mut documents = lock(all);
        // What there is of a document is not to be let go of from here on, as that needs the
        // lock.
        let mut place = match documents.entry(query.clone()) {
            hash_map::Entry::Occupied(place) => {
                if let Some(first) = place.get().upgrade() {
                    drop(documents);
                    return first;
                }
                place
            }
            hash_map::Entry::Vacant(place) => place.insert_entry(Weak::new()),
        };
        let entry = Entry {
            all: all.clone(),
            query,
        };
        // It has no other place, as it is the document of only one text.
        if let Err(entry) = document.live.set(entry) {
            place.remove();
            drop(documents);
            drop(entry);
            return document;
        }
        place.insert(Arc::downgrade(&document));
        drop(documents);
        document
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.0.get().map_or(0, |all| lock(all).len())
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        let mut documents = lock(&self.all);
        // Another one may have taken its place since nobody had it any more.
        let is_gone = |document: &Weak<KnownDocument>| document.strong_count() == 0;
        if let hash_map::Entry::Occupied(place) = documents.entry(self.query.clone())
            && is_gone(place.get())
        {
            place.remove();
        }
        if documents.capacity() > KEPT && documents.len() < documents.capacity() / 8 {
            let room = documents.len() * 2;
            documents.shrink_to(room);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::task::{Context, Poll, Waker};

    use futures_util::{
        Stream, StreamExt,
        stream::{self, BoxStream},
    };

    use super::*;
    use crate::{
        EmptyMutation, LimitMode, Object, Request, Response, Schema, Subscription, Variables,
        document_cache::DocumentCacheOptions, value,
    };

    struct Query;

    #[Object(internal)]
    impl Query {
        async fn one(&self) -> i32 {
            1
        }
    }

    struct Events;

    #[Subscription(internal)]
    impl Events {
        async fn numbers(&self, #[graphql(default = 1)] of: i32) -> impl Stream<Item = i32> {
            stream::iter([of]).chain(stream::pending())
        }
    }

    type Numbers = Schema<Query, EmptyMutation, Events>;

    fn schema() -> Numbers {
        Schema::new(Query, EmptyMutation, Events).unwrap()
    }

    /// Runs one up to its first message.
    fn run(schema: &Numbers, request: Request) -> (BoxStream<'static, Response>, Response) {
        let mut responses = schema.execute_stream(request).boxed();
        let mut cx = Context::from_waker(Waker::noop());
        let Poll::Ready(Some(first)) = responses.poll_next_unpin(&mut cx) else {
            panic!("no message");
        };
        (responses, first)
    }

    fn live(schema: &Numbers) -> &LiveDocuments {
        &schema.0.checks.live
    }

    #[test]
    fn the_same_text_is_one_document_while_a_subscription_has_it() {
        let schema = schema();
        let text = "subscription A($of: Int) { numbers(of: $of) } subscription B { numbers }";
        let request = |name: &str| Request::new(text).operation_name(name);
        let (first, response) = run(
            &schema,
            request("A").variables(Variables::from_value(value!({ "of": 1 }))),
        );
        assert_eq!(response.data, value!({ "numbers": 1 }));
        let document = Arc::downgrade(&live(&schema).get(text).unwrap());
        let is_shared = || {
            let now = live(&schema).get(text).map(|it| Arc::downgrade(&it));
            now.is_some_and(|now| Weak::ptr_eq(&now, &document))
        };

        // The variables are not a part of it, and each has its own.
        let (second, response) = run(
            &schema,
            request("A").variables(Variables::from_value(value!({ "of": 2 }))),
        );
        assert_eq!(response.data, value!({ "numbers": 2 }));
        let (other, response) = run(&schema, request("B"));
        assert_eq!(response.data, value!({ "numbers": 1 }));
        assert!(is_shared());
        assert_eq!(document.upgrade().unwrap().prepared_count(), 2);

        // An operation goes with the last that runs it, and the document with the last of all.
        drop(first);
        assert_eq!(document.upgrade().unwrap().prepared_count(), 2);
        drop(second);
        assert_eq!(document.upgrade().unwrap().prepared_count(), 1);
        assert!(is_shared());
        drop(other);
        assert!(document.upgrade().is_none());
        assert_eq!(live(&schema).len(), 0);
    }

    #[test]
    fn only_subscriptions_that_run_are_there() {
        let schema = schema();
        let (query, response) = run(&schema, Request::new("{ one }"));
        assert_eq!(response.data, value!({ "one": 1 }));
        assert_eq!(live(&schema).len(), 0);
        for wrong in [
            "subscription { nothing }",
            "subscription { numbers",
            "subscription A { numbers } subscription B { numbers }",
        ] {
            let (_responses, response) = run(&schema, Request::new(wrong));
            assert_eq!(response.errors.len(), 1, "{wrong}");
            assert_eq!(live(&schema).len(), 0, "{wrong}");
        }
        drop(query);

        let many = (0..1_000).map(|i| {
            run(
                &schema,
                Request::new(format!("subscription {{ a{i}: numbers }}")),
            )
        });
        let many = many.collect::<Vec<_>>();
        assert_eq!(live(&schema).len(), 1_000);
        drop(many);
        assert_eq!(live(&schema).len(), 0);
        assert!(lock(live(&schema).0.get().unwrap()).capacity() <= 2 * KEPT);
    }

    /// Who has the document does not say which limits another one is held to.
    #[test]
    fn each_is_held_to_its_own_limits() {
        let schema = Schema::build(Query, EmptyMutation, Events)
            .limit_aliases(0)
            .finish()
            .unwrap();
        let text = "subscription { a: numbers }";
        let request = |mode| Request::new(text).limit_mode(mode);
        let (first, response) = run(&schema, request(LimitMode::SafeMax));
        assert_eq!(response.errors, []);
        for _ in 0..2 {
            let (_refused, response) = run(&schema, request(LimitMode::Strict));
            assert_eq!(response.errors.len(), 1);
        }
        let (_second, response) = run(&schema, request(LimitMode::SafeMax));
        assert_eq!(response.errors, []);
        drop(first);
        assert_eq!(live(&schema).len(), 1);
    }

    #[test]
    fn the_cache_and_the_subscriptions_have_one_document() {
        let options = DocumentCacheOptions::default();
        let schema = Schema::build(Query, EmptyMutation, Events)
            .document_cache(options)
            .finish()
            .unwrap();
        let text = "subscription { numbers }";
        let (first, _) = run(&schema, Request::new(text));
        let document = live(&schema).get(text).unwrap();
        let cached = schema
            .0
            .checks
            .documents
            .as_ref()
            .unwrap()
            .get(text)
            .unwrap();
        assert!(Arc::ptr_eq(&document, &cached));
        drop((first, document, cached));
        // The cache keeps it for the next one.
        assert_eq!(live(&schema).len(), 1);
        assert_eq!(live(&schema).get(text).unwrap().prepared_count(), 1);
    }
}
