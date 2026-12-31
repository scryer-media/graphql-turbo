// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::time::Duration;

use super::*;
use crate::{
    Variables,
    parser::parse_query,
    validation::{LimitMode, Misfits},
};

fn cache(options: DocumentCacheOptions) -> DocumentCache {
    DocumentCache::new(options)
}

fn document(query: &str) -> Passed {
    Passed {
        document: Arc::new(parse_query(query).unwrap()),
        misfits: Misfits::None,
        mode: LimitMode::Strict,
        items: 0,
        compared: 0,
    }
}

fn insert(cache: &DocumentCache, query: &str) -> Arc<KnownDocument> {
    cache.insert(query.to_string(), document(query))
}

fn counted(cache: &DocumentCache) -> usize {
    lock(&cache.tables).texts.bytes()
}

#[test]
fn the_one_used_longest_ago_goes_first() {
    let cache = cache(DocumentCacheOptions {
        entries: 2,
        ..Default::default()
    });
    insert(&cache, "{ a }");
    insert(&cache, "{ b }");
    assert!(cache.get("{ a }").is_some());
    insert(&cache, "{ c }");
    let kept = ["{ a }", "{ b }", "{ c }"].map(|query| cache.get(query).is_some());
    assert_eq!(kept, [true, false, true]);
}

#[test]
fn what_is_kept_is_counted() {
    let cache = cache(DocumentCacheOptions::default());
    assert_eq!(counted(&cache), 0);
    let first = insert(&cache, "{ a }");
    let one = counted(&cache);
    assert_eq!(one, first.base_size);
    assert!((300..3000).contains(&one), "{one}");

    // The same text again takes the place of the first one.
    insert(&cache, "{ a }");
    assert_eq!(counted(&cache), one);

    insert(&cache, &format!("{{ a{} }}", " b".repeat(1000)));
    let field = (counted(&cache) - one) / 1000;
    assert!((100..400).contains(&field), "{field} bytes for a field");

    // The first one is in no table any more.
    first.trim();
    let before = counted(&cache);
    let known = cache.get("{ a }").unwrap();
    let prepared = known.clone().prepare(None, &Variables::default()).unwrap();
    prepared.grew(5000);
    let plan = prepared.size();
    assert!(plan >= 5000);
    drop(prepared);
    assert_eq!(counted(&cache), before + plan);

    while lock(&cache.tables).texts.shrink() {}
    assert_eq!(counted(&cache), 0);
    known.trim();
    assert_eq!(counted(&cache), 0);
}

#[test]
fn plans_that_grow_push_others_out() {
    let cache = cache(DocumentCacheOptions {
        bytes: 100_000,
        ..Default::default()
    });
    insert(&cache, "{ a }");
    let known = insert(&cache, "{ b }");
    let prepared = known.prepare(None, &Variables::default()).unwrap();
    // One byte too much for both.
    prepared.grew(100_001 - counted(&cache) - prepared.size());
    drop(prepared);
    assert!(cache.get("{ b }").is_some());
    assert!(cache.get("{ a }").is_none());
    assert!(counted(&cache) <= 100_000);
}

/// Another request may still add to a plan while the first one is done with it.
#[test]
fn a_plan_grows_while_it_is_counted() {
    let cache = cache(DocumentCacheOptions::default());
    let known = insert(&cache, "{ a }");
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..5_000 {
                    let prepared = known.clone().prepare(None, &Variables::default()).unwrap();
                    prepared.grew(super::super::MAX_PREPARED_SIZE);
                    for _ in 0..100 {
                        prepared.grew(1);
                    }
                }
            });
        }
    });
    known.trim();
    assert_eq!(counted(&cache), known.base_size);
}

#[test]
fn what_is_too_large_is_not_kept() {
    let options = DocumentCacheOptions {
        bytes: 40_000,
        query_bytes: 1000,
        ..Default::default()
    };
    let cache = cache(options);
    let padded = |length: usize| format!("{:length$}", "{ a }");
    insert(&cache, &padded(1000));
    insert(&cache, &padded(1001));
    assert!(cache.get(&padded(1000)).is_some());
    assert!(cache.get(&padded(1001)).is_none());

    let many = format!("{{ {} }}", "a ".repeat(300));
    insert(&cache, &many);
    assert!(cache.get(&many).is_none());
    assert!(cache.get(&padded(1000)).is_some());
}

#[test]
fn nothing_is_kept_without_room() {
    for options in [
        DocumentCacheOptions {
            entries: 0,
            ..Default::default()
        },
        DocumentCacheOptions {
            bytes: 0,
            ..Default::default()
        },
    ] {
        let cache = cache(options);
        insert(&cache, "{ a }");
        assert!(cache.get("{ a }").is_none());
        assert_eq!(counted(&cache), 0);
    }
}

#[test]
fn an_old_document_is_forgotten() {
    let cache = cache(DocumentCacheOptions {
        time_to_live: Some(Duration::from_secs(60)),
        ..Default::default()
    });
    let start = Instant::now();
    let at = |seconds| move || start + Duration::from_secs(seconds);
    cache.insert_at("{ a }".to_string(), document("{ a }"), at(0));
    assert!(cache.get_at("{ a }", at(59)).is_some());
    // Reading it does not make it younger.
    assert!(cache.get_at("{ a }", at(60)).is_none());
    assert_eq!(counted(&cache), 0);
}

#[cfg(feature = "persisted-queries")]
#[test]
fn a_flood_of_one_kind_leaves_half_to_the_other() {
    let cache = cache(DocumentCacheOptions {
        entries: 8,
        ..Default::default()
    });
    let query = |kind: &str, n: usize| format!("{{ {kind}{n} }}");
    let register = |n| {
        let query = query("hash", n);
        cache.insert_hash(QueryHash::of(&query), query.len(), document(&query))
    };
    let texts = || {
        (0..100)
            .filter(|n| cache.get(&query("text", *n)).is_some())
            .collect::<Vec<_>>()
    };
    let hashes = || {
        (0..100)
            .filter(|n| cache.get_hash(&QueryHash::of(&query("hash", *n))).is_some())
            .collect::<Vec<_>>()
    };

    // Alone, a kind has all of it.
    for n in 0..8 {
        register(n);
    }
    assert_eq!(hashes(), [0, 1, 2, 3, 4, 5, 6, 7]);
    for n in 0..100 {
        insert(&cache, &query("text", n));
    }
    assert_eq!(hashes(), [4, 5, 6, 7]);
    assert_eq!(texts(), [96, 97, 98, 99]);
    for n in 0..100 {
        register(n);
    }
    assert_eq!(hashes(), [96, 97, 98, 99]);
    assert_eq!(texts(), [96, 97, 98, 99]);
}

/// Whichever limit it is that the texts run into.
#[cfg(feature = "persisted-queries")]
#[test]
fn texts_do_not_push_out_a_registered_query_below_its_half() {
    let query = |kind: &str, n: usize| format!("{{ {kind}{n} }}");
    let one = {
        let cache = cache(DocumentCacheOptions::default());
        insert(&cache, &query("text", 1000));
        counted(&cache)
    };
    for options in [
        DocumentCacheOptions {
            entries: 8,
            ..Default::default()
        },
        DocumentCacheOptions {
            bytes: 8 * one,
            ..Default::default()
        },
    ] {
        let cache = cache(options);
        for n in 0..3 {
            let query = query("hash", n);
            cache.insert_hash(QueryHash::of(&query), query.len(), document(&query));
        }
        for n in 1000..2000 {
            insert(&cache, &query("text", n));
        }
        for n in 0..3 {
            let hash = QueryHash::of(&query("hash", n));
            assert!(cache.get_hash(&hash).is_some(), "{options:?}");
        }
    }
}

/// An operation is only prepared again for conditions that it has.
#[test]
fn what_others_skip_does_not_prepare_an_operation_again() {
    let cache = cache(DocumentCacheOptions::default());
    let known = insert(
        &cache,
        "query A { a } query B($no: Boolean!) { ...F } query C { a @skip(if: false) } \
         fragment F on Query { a @skip(if: $no) }",
    );
    let prepare = |name, no: bool| {
        let variables = Variables::from_value(crate::value!({ "no": no }));
        let prepared = known.clone().prepare(Some(name), &variables).unwrap();
        std::ptr::from_ref(&*prepared)
    };
    for name in ["A", "C"] {
        assert_eq!(prepare(name, true), prepare(name, false), "{name}");
    }
    assert_ne!(prepare("B", true), prepare("B", false));
    assert_eq!(lock(&known.prepared).len(), 4);
}

/// The events of a subscription plan the selections of its fields where they are, and that is
/// to go with the operation, which is counted.
#[test]
fn a_subscription_has_the_lists_of_its_root() {
    let cache = cache(DocumentCacheOptions::default());
    let query = "subscription { ... on S { ...F } } fragment F on S { ...G } \
                 fragment G on S { a { b ...G } }";
    let known = insert(&cache, query);
    let prepared = known.clone().prepare(None, &Variables::default()).unwrap();
    let items =
        |set: &crate::parser::types::SelectionSet| std::ptr::from_ref(&*set.items).cast::<()>();
    let of_document = document(query).document;
    assert_eq!(of_document.fragments.len(), 2);
    let own = &prepared.operation.operation.node.selection_set.node;
    let first = &known.document.operations.iter().next().unwrap().1.node;
    assert_ne!(items(own), items(&first.selection_set.node));
    for (name, fragment) in &known.document.fragments {
        let own = &prepared.operation.fragments[name].node.selection_set.node;
        assert_ne!(
            items(own),
            items(&fragment.node.selection_set.node),
            "{name}"
        );
    }
    // A query has none of its own: its plans begin at its root.
    let known = insert(&cache, "{ a { b } }");
    let prepared = known.clone().prepare(None, &Variables::default()).unwrap();
    let first = &known.document.operations.iter().next().unwrap().1.node;
    let own = &prepared.operation.operation.node.selection_set.node;
    assert_eq!(items(own), items(&first.selection_set.node));
}
