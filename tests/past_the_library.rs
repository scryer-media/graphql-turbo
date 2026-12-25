// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! More skipped fields, and more arguments, than the library has something for at once.

#![cfg(feature = "resolvers")]

use graphql_turbo::*;

macro_rules! skipping {
    ($name:ident: $($field:ident)*) => {
        #[derive(InputObject)]
        struct $name {
            #[graphql(skip)]
            first: String,
            shown: String,
            $(#[graphql(skip)] $field: Option<String>,)*
            last: Vec<i32>,
        }
        impl $name {
            fn text(&self) -> String {
                assert!(self.first.is_empty());
                $(assert_eq!(self.$field, None);)*
                format!("{} {:?}", self.shown, self.last)
            }
        }
    };
}
skipping!(Four: a b c);
skipping!(Five: a b c d);
skipping!(Nine: a b c d e f g h);

struct Query;

#[Object]
impl Query {
    async fn skipped(&self, four: Four, five: Five, nine: Nine) -> [String; 3] {
        [four.text(), five.text(), nine.text()]
    }
    async fn plain(&self, a: i32, b: String, c: bool, d: Option<i32>, e: Vec<i32>) -> String {
        format!("{a} {b} {c} {d:?} {e:?}")
    }
    #[allow(clippy::too_many_arguments)]
    async fn eight(
        &self,
        a: i32,
        b: i32,
        c: i32,
        d: i32,
        e: i32,
        f: i32,
        g: i32,
        h: String,
    ) -> Result<String> {
        if h.is_empty() {
            return Err("empty".into());
        }
        Ok(format!("{a}{b}{c}{d}{e}{f}{g}{h}"))
    }
    async fn waits(&self, a: String, b: String, c: String, d: String, e: String) -> Result<String> {
        tokio::task::yield_now().await;
        Ok([a, b, c, d, e].concat())
    }
}

#[tokio::test]
async fn nothing_is_lost() {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .finish()
        .unwrap();
    let query = r#"{
        skipped(four: { shown: "4", last: [1] }, five: { last: [2], shown: "5" }, nine: { shown: "9", last: [3] })
        plain(e: [1, 2], a: 1, b: "b", c: true)
        eight(a: 1, b: 2, c: 3, d: 4, e: 5, f: 6, g: 7, h: "8")
        waits(a: "a", b: "b", c: "c", d: "d", e: "e")
    }"#;
    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({
            "skipped": ["4 [1]", "5 [2]", "9 [3]"],
            "plain": "1 b true None [1, 2]",
            "eight": "12345678",
            "waits": "abcde",
        })
    );
    for query in [
        r#"{ skipped(four: { shown: "4", last: [1] }, five: { shown: "5", last: [2] }, nine: { shown: "9", last: ["x"] }) }"#,
        r#"{ plain(a: 1, b: "b", c: true, e: ["x"]) }"#,
        r#"{ eight(a: 1, b: 2, c: 3, d: 4, e: 5, f: 6, g: 7, h: "") }"#,
        r#"{ waits(a: "a", b: "b", c: "c", d: "d") }"#,
    ] {
        assert_eq!(schema.execute(query).await.errors.len(), 1, "{query}");
    }
}
