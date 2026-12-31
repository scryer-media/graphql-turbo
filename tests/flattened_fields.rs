// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A field of a flattened object asks the guard of that one and calls its resolver, and
//! has nothing to do with the other flattened objects of the type.

#![cfg(feature = "resolvers")]

use std::sync::{Arc, Mutex};

use graphql_turbo::*;

/// The guards that were asked and the resolvers that ran, in order.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<&'static str>>>);

fn note(ctx: &Context<'_>, name: &'static str) {
    ctx.data_unchecked::<Log>().0.lock().unwrap().push(name);
}

struct Allow(&'static str);

impl Guard for Allow {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        note(ctx, self.0);
        Ok(())
    }
}

struct Refuse(&'static str);

impl Guard for Refuse {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        note(ctx, self.0);
        Err("Refused".into())
    }
}

macro_rules! part {
    ($name:ident, $field:ident) => {
        #[derive(SimpleObject, Default, Clone)]
        struct $name {
            $field: Option<i32>,
        }

        impl $name {
            fn new() -> Self {
                Self { $field: Some(1) }
            }
        }
    };
}

part!(Guarded, guarded);
part!(Fails, fails);
part!(Other, other);
part!(Quick, quick);
part!(Allowed, allowed);
part!(Deep, deep);
part!(Closed, closed);

/// Has flattened objects itself.
struct Middle;

#[Object]
impl Middle {
    #[graphql(flatten, guard = "Refuse(\"closed guard\")")]
    async fn closed(&self, ctx: &Context<'_>) -> Closed {
        note(ctx, "closed");
        Closed::new()
    }

    async fn middle(&self) -> i32 {
        2
    }

    #[graphql(flatten)]
    async fn deep(&self, ctx: &Context<'_>) -> Deep {
        note(ctx, "deep");
        Deep::new()
    }
}

#[derive(SimpleObject)]
#[graphql(complex)]
struct Complex {
    own: i32,
}

/// The same resolvers in both kinds of impl.
macro_rules! resolvers {
    ($(#[$attribute:meta])* $name:ty) => {
        $(#[$attribute])*
        impl $name {
            #[graphql(flatten, guard = "Refuse(\"guard\")")]
            async fn guarded_part(&self, ctx: &Context<'_>) -> Guarded {
                note(ctx, "guarded");
                Guarded::new()
            }

            #[graphql(flatten)]
            async fn failing_part(&self, ctx: &Context<'_>) -> Result<Fails> {
                note(ctx, "fails");
                Err("Failed".into())
            }

            #[graphql(flatten)]
            async fn other_part(&self, ctx: &Context<'_>) -> Result<Other> {
                note(ctx, "other");
                Ok(Other::new())
            }

            #[graphql(flatten)]
            fn quick_part(&self, ctx: &Context<'_>) -> Quick {
                note(ctx, "quick");
                Quick::new()
            }

            #[graphql(flatten, guard = "Allow(\"allow\")")]
            fn allowed_part(&self, ctx: &Context<'_>) -> Result<Allowed> {
                note(ctx, "allowed");
                Ok(Allowed::new())
            }

            #[graphql(flatten)]
            async fn middle_part(&self, ctx: &Context<'_>) -> Middle {
                note(ctx, "middle");
                Middle
            }
        }
    };
}

resolvers!(
    #[ComplexObject]
    Complex
);

struct Plain;

resolvers!(
    #[Object]
    Plain
);

/// Some of what it holds has a guard before it, and some has none.
#[derive(SimpleObject)]
#[graphql(complex)]
struct Holds {
    #[graphql(flatten)]
    first: Guarded,
    #[graphql(flatten, guard = "Refuse(\"guard\")")]
    second: Fails,
    #[graphql(flatten)]
    third: Other,
    #[graphql(flatten, guard = "Allow(\"allow\")")]
    fourth: Allowed,
}

#[ComplexObject]
impl Holds {
    #[graphql(flatten)]
    async fn quick_part(&self, ctx: &Context<'_>) -> Quick {
        note(ctx, "quick");
        Quick::new()
    }

    #[graphql(flatten)]
    async fn deep_part(&self, ctx: &Context<'_>) -> Deep {
        note(ctx, "deep");
        Deep::new()
    }
}

/// None of what it holds has a guard.
#[derive(SimpleObject)]
#[graphql(complex)]
struct Open {
    #[graphql(flatten)]
    first: Other,
}

#[ComplexObject]
impl Open {
    #[graphql(flatten)]
    async fn guarded_part(&self, ctx: &Context<'_>) -> Result<Guarded> {
        note(ctx, "guarded");
        Err("Failed".into())
    }

    #[graphql(flatten)]
    async fn quick_part(&self, ctx: &Context<'_>) -> Quick {
        note(ctx, "quick");
        Quick::new()
    }
}

struct One;

#[Object]
impl One {
    #[graphql(flatten, guard = "Refuse(\"guard\")")]
    async fn part(&self) -> Guarded {
        Guarded::new()
    }
}

struct Two;

#[Object]
impl Two {
    #[graphql(flatten)]
    async fn part(&self, ctx: &Context<'_>) -> Quick {
        note(ctx, "quick");
        Quick::new()
    }
}

#[derive(MergedObject)]
struct Merged(One, Two);

struct Query;

#[Object]
impl Query {
    async fn complex(&self) -> Complex {
        Complex { own: 0 }
    }

    async fn many(&self) -> Vec<Complex> {
        vec![Complex { own: 0 }, Complex { own: 1 }]
    }

    async fn plain(&self) -> Plain {
        Plain
    }

    async fn holds(&self) -> Holds {
        Holds {
            first: Guarded::new(),
            second: Fails::new(),
            third: Other::new(),
            fourth: Allowed::new(),
        }
    }

    async fn open(&self) -> Open {
        Open {
            first: Other::new(),
        }
    }

    async fn merged(&self) -> Merged {
        Merged(One, Two)
    }
}

/// What came of a query: the data, the messages of the errors and the log.
async fn run(query: &str) -> (Value, Vec<String>, Vec<&'static str>) {
    let log = Log::default();
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let response = schema.execute(Request::new(query).data(log.clone())).await;
    let errors = response.errors.iter().map(|err| err.message.clone());
    let errors = errors.collect();
    let log = log.0.lock().unwrap().clone();
    (response.data.into_tree().unwrap(), errors, log)
}

type Case = (
    &'static str,
    Option<i32>,
    &'static [&'static str],
    &'static [&'static str],
);

async fn check(object: &str, cases: &[Case]) {
    for (field, value, errors, log) in cases {
        let (data, found, asked) = run(&format!("{{ {object} {{ {field} }} }}")).await;
        let value = value.map_or("null".to_owned(), |value| value.to_string());
        let expected = format!("{{{object}: {{{field}: {value}}}}}");
        assert_eq!(data.to_string(), expected, "{object}.{field}");
        assert_eq!(found, *errors, "{object}.{field}");
        assert_eq!(asked, *log, "{object}.{field}");
    }
}

/// The guard that refuses and the resolver that fails come before the others.
#[tokio::test]
async fn only_the_owner_of_a_field_is_asked() {
    let cases: &[Case] = &[
        ("guarded", None, &["Refused"], &["guard"]),
        ("fails", None, &["Failed"], &["fails"]),
        ("other", Some(1), &[], &["other"]),
        ("quick", Some(1), &[], &["quick"]),
        ("allowed", Some(1), &[], &["allow", "allowed"]),
        ("middle", Some(2), &[], &["middle"]),
        ("deep", Some(1), &[], &["middle", "deep"]),
        ("closed", None, &["Refused"], &["middle", "closed guard"]),
    ];
    check("complex", cases).await;
    check("plain", cases).await;
    check("complex", &[("own", Some(0), &[], &[])]).await;
}

#[tokio::test]
async fn only_the_guard_of_what_has_the_field_in_a_struct() {
    check(
        "holds",
        &[
            ("guarded", Some(1), &[], &[]),
            ("fails", None, &["Refused"], &["guard"]),
            ("other", Some(1), &[], &[]),
            ("allowed", Some(1), &[], &["allow"]),
            ("quick", Some(1), &[], &["quick"]),
            ("deep", Some(1), &[], &["deep"]),
        ],
    )
    .await;
    check(
        "open",
        &[
            ("other", Some(1), &[], &[]),
            ("guarded", None, &["Failed"], &["guarded"]),
            ("quick", Some(1), &[], &["quick"]),
        ],
    )
    .await;
}

#[tokio::test]
async fn only_that_of_the_merged_object_with_the_field() {
    check(
        "merged",
        &[
            ("guarded", None, &["Refused"], &["guard"]),
            ("quick", Some(1), &[], &["quick"]),
        ],
    )
    .await;
}

#[tokio::test]
async fn fragments_and_directives() {
    let (data, errors, log) = run("query($no: Boolean = false) {
            many { ...Some guarded @include(if: $no) fails @skip(if: true) }
        }
        fragment Some on Complex { a: quick ... on Complex { deep } }")
    .await;
    assert_eq!(errors, [""; 0]);
    assert_eq!(
        data,
        value!({ "many": [{ "a": 1, "deep": 1 }, { "a": 1, "deep": 1 }] })
    );
    let count = |name| log.iter().filter(|it| **it == name).count();
    assert_eq!([count("quick"), count("middle"), count("deep")], [2; 3]);
    assert_eq!(log.len(), 6);
}

/// The fields of the schema are those of the first of two types with one name, so that
/// they do not tell which resolver of the other has one.
#[tokio::test]
async fn two_types_that_may_have_one_name() {
    #[derive(SimpleObject)]
    #[graphql(complex, name = "Same")]
    struct Here {
        id: i32,
    }

    #[ComplexObject]
    impl Here {
        #[graphql(flatten)]
        async fn one(&self) -> Quick {
            Quick { quick: Some(1) }
        }

        #[graphql(flatten)]
        async fn two(&self) -> Deep {
            Deep { deep: Some(2) }
        }
    }

    #[derive(SimpleObject)]
    #[graphql(complex, name = "Same")]
    struct There {
        id: i32,
    }

    #[ComplexObject]
    impl There {
        #[graphql(flatten)]
        async fn two(&self) -> Deep {
            Deep { deep: Some(4) }
        }

        #[graphql(flatten)]
        async fn one(&self) -> Quick {
            Quick { quick: Some(3) }
        }
    }

    #[derive(SimpleObject)]
    struct Query {
        here: Here,
        there: There,
    }

    let query = Query {
        here: Here { id: 0 },
        there: There { id: 0 },
    };
    let schema =
        Schema::build_with_ignore_name_conflicts(query, EmptyMutation, EmptySubscription, ["Same"])
            .finish()
            .unwrap();
    let response = schema
        .execute("{ here { quick deep } there { quick deep } }")
        .await;
    assert_eq!(response.errors, []);
    assert_eq!(
        response.data,
        value!({ "here": { "quick": 1, "deep": 2 }, "there": { "quick": 3, "deep": 4 } })
    );
}
