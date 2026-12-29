// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The futures of an object have one proof that they are `Send`. These are the shapes
//! that methods come in, and what they return has to come out.
#![cfg(feature = "resolvers")]

use std::{
    borrow::Cow,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use futures_util::stream::{self, Stream, StreamExt};
use graphql_turbo::*;

/// Is dropped with the arguments and futures that have one.
#[derive(Clone)]
struct Counted(Arc<AtomicUsize>);

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

struct Yes;

impl Guard for Yes {
    async fn check(&self, _: &Context<'_>) -> Result<()> {
        tokio::task::yield_now().await;
        Ok(())
    }
}

#[derive(InputObject)]
struct Point {
    x: i32,
    y: Option<i32>,
}

/// With a lifetime and a type of its own.
struct Borrows<'a, T> {
    text: &'a str,
    value: T,
}

#[Object(name = "Borrows")]
impl<'a, T: Clone + Send + Sync + ToString> Borrows<'a, T> {
    async fn text(&self) -> &str {
        tokio::task::yield_now().await;
        self.text
    }

    async fn whole(&self) -> &'a str {
        tokio::task::yield_now().await;
        self.text
    }

    async fn value(&self, times: usize) -> String {
        let value = self.value.clone();
        tokio::task::yield_now().await;
        value.to_string().repeat(times)
    }

    async fn from_context<'ctx>(&self, ctx: &Context<'ctx>, or: Option<i32>) -> Result<&'ctx str> {
        tokio::task::yield_now().await;
        match or {
            Some(_) => Err("not this time".into()),
            None => ctx.data::<String>().map(String::as_str),
        }
    }

    async fn cow(&self) -> Cow<'_, str> {
        Cow::Borrowed(self.text)
    }
}

#[derive(SimpleObject)]
#[graphql(complex)]
struct Held {
    id: i32,
}

#[ComplexObject]
impl Held {
    async fn twice(&self) -> i32 {
        tokio::task::yield_now().await;
        self.id * 2
    }

    async fn times(&self, by: i32, plus: Option<i32>) -> Result<i32> {
        tokio::task::yield_now().await;
        Ok(self.id * by + plus.unwrap_or_default())
    }
}

struct Query {
    text: String,
    dropped: Arc<AtomicUsize>,
}

#[Object]
impl Query {
    async fn borrows(&self) -> Borrows<'_, i32> {
        Borrows {
            text: &self.text,
            value: 7,
        }
    }

    async fn held(&self, ids: Vec<i32>) -> Vec<Held> {
        ids.into_iter().map(|id| Held { id }).collect()
    }

    fn at_once(&self, a: i32, b: String) -> String {
        format!("{a}{b}")
    }

    fn at_once_or_not(&self, fails: bool) -> Result<i32> {
        if fails {
            Err("on purpose".into())
        } else {
            Ok(1)
        }
    }

    async fn borrowed(&self, a: &str, b: Option<&str>, c: i32) -> String {
        tokio::task::yield_now().await;
        format!("{a}{b:?}{c}")
    }

    /// As many as there is a function in the library for, and more.
    #[allow(clippy::too_many_arguments)]
    async fn eight(
        &self,
        a: i32,
        b: String,
        c: Option<bool>,
        d: Vec<i32>,
        e: Point,
        f: f64,
        g: Option<String>,
        h: ID,
    ) -> String {
        tokio::task::yield_now().await;
        format!("{a}{b}{c:?}{d:?}{}{:?}{f}{g:?}{}", e.x, e.y, h.0)
    }

    #[allow(clippy::too_many_arguments)]
    async fn fourteen(
        &self,
        a: i32,
        b: i32,
        c: i32,
        d: i32,
        e: i32,
        f: i32,
        g: i32,
        h: i32,
        i: i32,
        j: i32,
        k: i32,
        l: i32,
        m: String,
        n: String,
    ) -> String {
        tokio::task::yield_now().await;
        format!("{}{m}{n}", a + b + c + d + e + f + g + h + i + j + k + l)
    }

    /// Some have code of their own.
    async fn mixed(
        &self,
        a: String,
        #[graphql(default = 5)] b: i32,
        #[graphql(validator(maximum = 10))] c: i32,
        d: i32,
        #[graphql(process_with = "double")] e: i32,
        #[graphql(secret)] f: String,
    ) -> String {
        tokio::task::yield_now().await;
        format!("{a} {b} {c} {d} {e} {f}")
    }

    #[graphql(guard = "Yes")]
    async fn guarded(&self, a: i32) -> i32 {
        tokio::task::yield_now().await;
        a
    }

    #[cfg(all())]
    async fn with_cfg(&self, a: i32) -> i32 {
        tokio::task::yield_now().await;
        a + 1
    }

    #[cfg(any())]
    async fn with_cfg(&self) -> Nothing {}

    async fn counts(&self, wait: bool) -> i32 {
        let _counted = Counted(self.dropped.clone());
        if wait {
            std::future::pending::<()>().await;
        }
        1
    }
}

fn double(value: &mut i32) {
    *value *= 2;
}

struct Subscription;

#[Subscription]
impl Subscription {
    async fn numbers(&self, from: i32, to: i32) -> impl Stream<Item = i32> + use<> {
        tokio::task::yield_now().await;
        stream::iter(from..to).then(|it| async move {
            tokio::task::yield_now().await;
            it
        })
    }

    async fn may_fail(&self, fails: bool) -> Result<impl Stream<Item = Result<i32>> + use<>> {
        if fails {
            return Err("on purpose".into());
        }
        Ok(stream::iter([Ok(1), Err("the last".into()), Ok(2)]))
    }

    #[graphql(guard = "Yes")]
    async fn guarded(&self, #[graphql(default = 3)] to: i32) -> impl Stream<Item = i32> + use<> {
        stream::iter(0..to)
    }

    #[cfg(all())]
    async fn with_cfg(&self) -> impl Stream<Item = i32> + use<> {
        stream::iter([4])
    }

    #[cfg(any())]
    async fn with_cfg(&self) -> Nothing {}
}

fn schema() -> (Schema<Query, EmptyMutation, Subscription>, Arc<AtomicUsize>) {
    let dropped = Arc::new(AtomicUsize::new(0));
    let query = Query {
        text: "text".into(),
        dropped: dropped.clone(),
    };
    let schema = Schema::build(query, EmptyMutation, Subscription)
        .data("data".to_owned())
        .finish();
    (schema.unwrap(), dropped)
}

async fn check(query: &str, expected: Value) {
    let response = schema().0.execute(query).await;
    assert_eq!(response.errors, [], "{query}");
    assert_eq!(response.data, expected, "{query}");
}

async fn check_errors(query: &str, expected: &[&str]) {
    let response = schema().0.execute(query).await;
    let errors: Vec<_> = response.errors.iter().map(|it| &*it.message).collect();
    assert_eq!(errors, expected, "{query}");
}

#[tokio::test]
async fn what_methods_return() {
    check(
        "{ borrows { text whole value(times: 2) fromContext cow } }",
        value!({"borrows": {
            "text": "text", "whole": "text", "value": "77", "fromContext": "data", "cow": "text",
        }}),
    )
    .await;
    check(
        "{ held(ids: [1, 2]) { id twice times(by: 3) more: times(by: 3, plus: 1) } }",
        value!({"held": [
            {"id": 1, "twice": 2, "times": 3, "more": 4},
            {"id": 2, "twice": 4, "times": 6, "more": 7},
        ]}),
    )
    .await;
    check(
        r#"{ atOnce(a: 1, b: "b") atOnceOrNot(fails: false) borrowed(a: "a", c: 3)
            guarded(a: 4) withCfg(a: 5) counts(wait: false) }"#,
        value!({
            "atOnce": "1b", "atOnceOrNot": 1, "borrowed": "aNone3",
            "guarded": 4, "withCfg": 6, "counts": 1,
        }),
    )
    .await;
}

#[tokio::test]
async fn many_arguments() {
    check(
        r#"{ eight(a: 1, b: "b", d: [2, 3], e: {x: 4}, f: 1.5, g: "g", h: "h")
            fourteen(a: 1, b: 1, c: 1, d: 1, e: 1, f: 1, g: 1, h: 1, i: 1, j: 1, k: 1, l: 1,
                m: "m", n: "n")
            mixed(a: "a", c: 1, d: 2, e: 3, f: "f") }"#,
        value!({
            "eight": r#"1bNone[2, 3]4None1.5Some("g")h"#,
            "fourteen": "12mn",
            "mixed": "a 5 1 2 6 f",
        }),
    )
    .await;
}

#[tokio::test]
async fn errors() {
    check_errors(
        "{ atOnceOrNot(fails: true) borrows { fromContext(or: 1) } }",
        &["on purpose"],
    )
    .await;
    check_errors("{ borrows { fromContext(or: 1) } }", &["not this time"]).await;
    // The first one in the order of the method.
    check_errors(
        r#"query($d: Int, $c: Int) { mixed(a: "a", c: $c, d: $d, e: 3, f: "f") }"#,
        &[
            "Variable \"c\" of type \"Int\" used in position expecting type \"Int!\"",
            "Variable \"d\" of type \"Int\" used in position expecting type \"Int!\"",
        ],
    )
    .await;
}

#[tokio::test]
async fn a_future_that_is_dropped_early() {
    let (schema, dropped) = schema();
    {
        let mut execution = Box::pin(schema.execute("{ counts(wait: true) }"));
        assert!(futures_util::poll!(&mut execution).is_pending());
        assert_eq!(dropped.load(Ordering::Relaxed), 0);
    }
    assert_eq!(dropped.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn subscriptions() {
    let (schema, _) = schema();
    for (query, expected) in [
        (
            "subscription { numbers(from: 1, to: 3) }",
            value!([{"numbers": 1}, {"numbers": 2}]),
        ),
        (
            "subscription { guarded }",
            value!([{"guarded": 0}, {"guarded": 1}, {"guarded": 2}]),
        ),
        ("subscription { withCfg }", value!([{"withCfg": 4}])),
        (
            "subscription { mayFail(fails: false) }",
            value!([{"mayFail": 1}, null]),
        ),
        ("subscription { mayFail(fails: true) }", value!([null])),
    ] {
        // On another thread, as they are `Send`.
        let schema = schema.clone();
        let responses =
            tokio::spawn(async move { schema.execute_stream(query).collect::<Vec<_>>().await });
        let data: Vec<_> = responses
            .await
            .unwrap()
            .into_iter()
            .map(|it| it.data)
            .collect();
        assert_eq!(Value::List(data), expected, "{query}");
    }
}

/// More than one tuple has room for, and more than there are tuples in one.
#[tokio::test]
async fn many_methods() {
    macro_rules! many {
        ($($name:ident)*) => {
            struct Many;

            #[Object(rename_fields = "snake_case")]
            impl Many {
                $(async fn $name(&self) -> &'static str {
                    tokio::task::yield_now().await;
                    stringify!($name)
                })*
            }

            const NAMES: &[&str] = &[$(stringify!($name)),*];
        };
    }
    many! {
        a0 a1 a2 a3 a4 a5 a6 a7 a8 a9 a10 a11 a12 a13 a14 a15 a16 a17 a18 a19
        b0 b1 b2 b3 b4 b5 b6 b7 b8 b9 b10 b11 b12 b13 b14 b15 b16 b17 b18 b19
        c0 c1 c2 c3 c4 c5 c6 c7 c8 c9 c10 c11 c12 c13 c14 c15 c16 c17 c18 c19
        d0 d1 d2 d3 d4 d5 d6 d7 d8 d9 d10 d11 d12 d13 d14 d15 d16 d17 d18 d19
        e0 e1 e2 e3 e4 e5 e6 e7 e8 e9 e10 e11 e12 e13 e14 e15 e16 e17 e18 e19
        f0 f1 f2 f3 f4 f5 f6 f7 f8 f9 f10 f11 f12 f13 f14 f15 f16 f17 f18 f19
        g0 g1 g2 g3 g4 g5 g6 g7 g8 g9 g10 g11 g12 g13 g14 g15 g16 g17 g18 g19
        h0 h1 h2 h3 h4 h5 h6 h7 h8 h9 h10 h11 h12 h13 h14 h15 h16 h17 h18 h19
        i0 i1 i2 i3 i4 i5 i6 i7 i8 i9 i10 i11 i12 i13 i14 i15 i16 i17 i18 i19
        j0 j1 j2 j3 j4 j5 j6 j7 j8 j9 j10 j11 j12 j13 j14 j15 j16 j17 j18 j19
        k0 k1 k2 k3 k4 k5 k6 k7 k8 k9 k10 k11 k12 k13 k14 k15 k16 k17 k18 k19
        l0 l1 l2 l3 l4 l5 l6 l7 l8 l9 l10 l11 l12 l13 l14 l15 l16 l17 l18 l19
        m0 m1 m2 m3 m4 m5 m6 m7 m8 m9 m10 m11 m12 m13 m14 m15 m16 m17 m18 m19
    }
    assert_eq!(NAMES.len(), 260);
    let schema = Schema::new(Many, EmptyMutation, EmptySubscription).unwrap();
    // Every method is called in the same way. Miri has at least one of each letter.
    let names: Vec<_> = NAMES
        .iter()
        .step_by(if cfg!(miri) { 13 } else { 1 })
        .copied()
        .collect();
    let response = schema.execute(format!("{{ {} }}", names.join(" "))).await;
    assert_eq!(response.errors, []);
    let expected = names
        .iter()
        .map(|name| (Name::new(*name), Value::from(*name)))
        .collect();
    assert_eq!(response.data, Value::Object(expected));
}
