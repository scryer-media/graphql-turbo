// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Shapes of structs and what is dropped of them.
#![cfg(feature = "resolvers")]
#![forbid(unsafe_code)]
use graphql_turbo::*;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

#[derive(InputObject, SimpleObject, Debug, PartialEq, Clone)]
#[graphql(input_name = "CIn")]
#[repr(C)]
struct C {
    a: bool,
    b: f64,
    c: bool,
    d: String,
}

#[derive(InputObject, SimpleObject, Debug, PartialEq, Clone)]
#[graphql(input_name = "AIn")]
#[repr(align(64))]
struct Aligned {
    a: bool,
    b: Option<Box<Aligned>>,
    c: Vec<Aligned>,
    d: C,
}

mod inner {
    use graphql_turbo::*;
    #[derive(InputObject, SimpleObject, Debug, PartialEq, Clone, Default)]
    #[graphql(input_name = "PIn")]
    pub struct Private {
        a: u8,
        b: u16,
        #[graphql(skip)]
        phantom: std::marker::PhantomPinned,
        #[graphql(skip)]
        unit: (),
    }
}

#[derive(InputObject, Debug, PartialEq)]
#[graphql(
    concrete(name = "GBool", params(bool)),
    concrete(name = "GPriv", params(inner::Private))
)]
struct Generic<T: InputType> {
    before: u8,
    value: T,
    again: Option<T>,
}

#[derive(InputObject, Debug, PartialEq)]
struct Flat {
    x: i32,
    #[graphql(flatten)]
    c: C,
    #[graphql(default = 7)]
    y: i32,
}

#[derive(OneofObject, Debug, PartialEq)]
enum One {
    A(String),
    B(Aligned),
}
#[derive(InputObject, Debug, PartialEq)]
struct Outer {
    one: One,
    more: Vec<Flat>,
}

/// Leads to itself in each way that there is, and by another.
#[derive(InputObject, SimpleObject, Debug, PartialEq, Clone, Default)]
#[graphql(input_name = "TreeIn")]
struct Tree {
    name: String,
    one: Option<Box<Tree>>,
    list: Vec<Tree>,
    some: Option<Vec<Option<Box<Tree>>>>,
    shared: Option<std::sync::Arc<Tree>>,
    other: Option<Box<Other>>,
}

#[derive(InputObject, SimpleObject, Debug, PartialEq, Clone, Default)]
#[graphql(input_name = "OtherIn")]
struct Other {
    trees: Vec<Tree>,
}

static DROPS: AtomicUsize = AtomicUsize::new(0);
#[derive(InputObject, Debug)]
struct Drops {
    a: String,
    b: Vec<String>,
    #[graphql(default_with = "boom()")]
    c: String,
}
impl Drop for Drops {
    fn drop(&mut self) {
        DROPS.fetch_add(1, Relaxed);
    }
}
fn boom() -> String {
    panic!("asked for")
}

#[derive(InputObject)]
struct Never {
    a: String,
    never: Maybe,
}
struct Maybe(#[allow(dead_code)] std::convert::Infallible);
impl InputType for Maybe {
    type RawValueType = Self;
    fn type_name() -> std::borrow::Cow<'static, str> {
        "Int".into()
    }
    fn create_type_info(r: &mut registry::Registry) -> registry::Text {
        <i32 as InputType>::create_type_info(r)
    }
    fn parse(v: Option<Value>) -> InputValueResult<Self> {
        Err(InputValueError::expected_type(v.unwrap_or_default()))
    }
    fn to_value(&self) -> Result<Value> {
        Ok(Value::Null)
    }
    fn as_raw_value(&self) -> Option<&Self> {
        None
    }
}

fn c() -> Value {
    value!({"a": true, "b": 1.5, "c": false, "d": "text"})
}
fn aligned() -> Value {
    let one = value!({"a": true, "c": [], "d": (c())});
    value!({"a": false, "b": (one.clone()), "c": [(one.clone()), (one)], "d": (c())})
}

fn round<T: InputType + PartialEq + std::fmt::Debug>(value: Value) -> T {
    let first = T::parse(Some(value)).ok().expect("read");
    let again = T::parse(Some(first.to_value().unwrap()))
        .ok()
        .expect("read again");
    assert_eq!(first, again);
    first
}

#[test]
fn shapes() {
    let a: Aligned = round(aligned());
    assert_eq!(std::ptr::from_ref(&a).addr() % 64, 0);
    let _: inner::Private = round(value!({"a": 1, "b": 2}));
    let _: Generic<bool> = round(value!({"before": 1, "value": true, "again": null}));
    let _: Generic<inner::Private> =
        round(value!({"before": 1, "value": {"a": 1, "b": 2}, "again": {"a": 1, "b": 2}}));
    let flat = value!({"x": 1, "a": true, "b": 1.5, "c": false, "d": "text"});
    let _: Flat = round(flat.clone());
    let _: Outer = round(value!({"one": {"b": (aligned())}, "more": [(flat)]}));
}

#[test]
fn a_type_in_itself() {
    let leaf = || value!({"name": "leaf", "list": []});
    let tree: Tree = round(value!({
        "name": "root",
        "one": (leaf()),
        "list": [(leaf()), {"name": "deep", "list": [(leaf())]}],
        "some": [null, (leaf())],
        "shared": (leaf()),
        "other": {"trees": [(leaf())]},
    }));
    assert_eq!(tree.list[1].list[0].name, "leaf");
    assert_eq!(
        tree.some.as_ref().unwrap()[1].as_ref().unwrap().name,
        "leaf"
    );
    assert_eq!(tree.shared.as_ref().unwrap().name, "leaf");
    assert_eq!(tree.other.as_ref().unwrap().trees[0].name, "leaf");
    // What is wrong far inside is found, and what was read before is dropped.
    let bad = value!({"name": "root", "list": [(leaf()), {"name": 1, "list": []}]});
    assert!(Tree::parse(Some(bad)).is_err());
}

/// The same types in a schema, which has each of them once.
#[tokio::test]
async fn a_type_in_itself_in_a_schema() {
    struct Query;

    #[Object]
    impl Query {
        async fn echo(&self, tree: Tree) -> Tree {
            tree
        }

        async fn aligned(&self, value: Aligned) -> Aligned {
            value
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl();
    assert_eq!(sdl.matches("input TreeIn {").count(), 1);
    assert!(sdl.contains("some: [TreeIn]"));
    assert!(sdl.contains("trees: [TreeIn!]!"));
    let data = schema
        .execute(
            r#"{ echo(tree: {name: "a", list: [{name: "b", list: []}], some: [null]}) {
                name list { name } some { name } other { trees { name } }
            } aligned(value: {a: true, c: [], d: {a: true, b: 1.5, c: false, d: "x"}}) {
                a b { a } c { a } d { a b c d }
            } }"#,
        )
        .await
        .into_result()
        .unwrap()
        .data;
    assert_eq!(
        data,
        value!({
            "echo": {"name": "a", "list": [{"name": "b"}], "some": [null], "other": null},
            "aligned": {"a": true, "b": null, "c": [], "d": {"a": true, "b": 1.5, "c": false, "d": "x"}},
        })
    );
}

#[test]
fn left_midway() {
    // A default that panics after two fields.
    let read = std::panic::catch_unwind(|| {
        Drops::parse(Some(value!({"a": "1", "b": ["2", "3"]}))).is_ok()
    });
    assert!(read.is_err());
    assert_eq!(DROPS.load(Relaxed), 0);
    assert!(Drops::parse(Some(value!({"a": "1", "b": ["2"], "c": 1}))).is_err());
    assert_eq!(DROPS.load(Relaxed), 0);
    drop(Drops::parse(Some(value!({"a": "1", "b": ["2"], "c": "x"}))));
    assert_eq!(DROPS.load(Relaxed), 1);
    assert!(Never::parse(Some(value!({"a": "x", "never": 1}))).is_err());
    let bad = value!({"x": 1, "a": true, "b": 1.5, "c": false, "d": 1});
    assert!(Outer::parse(Some(value!({"one": {"a": "x"}, "more": [(bad)]}))).is_err());
}

/// Every wrapper there is, around each other.
#[test]
fn wrappers() {
    use std::sync::Arc;

    #[derive(SimpleObject)]
    struct Wrapped<'a> {
        list: Vec<Option<Arc<Box<i32>>>>,
        text: Arc<str>,
        more: Option<Box<Vec<Arc<str>>>>,
        by: &'a Option<Box<&'a str>>,
        same: Arc<Option<Option<u8>>>,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn wrapped<'a>(&self, ctx: &Context<'a>) -> Wrapped<'a> {
            Wrapped {
                list: vec![Some(Arc::new(Box::new(1))), None],
                text: "a".into(),
                more: Some(Box::new(vec!["b".into(), "c".into()])),
                by: ctx.data_unchecked::<Option<Box<&'static str>>>(),
                same: Arc::new(Some(Some(5))),
            }
        }
    }

    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .data(Some(Box::new("d")))
        .finish()
        .unwrap();
    let query = "{ wrapped { list text more by same } }";
    let response = futures_util::FutureExt::now_or_never(schema.execute(query)).unwrap();
    assert_eq!(
        response.into_result().unwrap().data,
        value!({"wrapped": {"list": [1, null], "text": "a", "more": ["b", "c"], "by": "d", "same": 5}})
    );
}

/// What only some fields have is with the right ones, and texts that a table cannot
/// hold are not lost.
#[test]
fn what_some_fields_have() {
    struct Query;

    #[Object]
    impl Query {
        async fn first(&self) -> i32 {
            1
        }

        /// The second.
        #[graphql(deprecation = "old")]
        async fn second(&self) -> i32 {
            2
        }

        async fn third(
            &self,
            a: i32,
            #[graphql(default = 5)] b: i32,
            #[graphql(desc = "The last.")] c: Option<i32>,
        ) -> i32 {
            a + b + c.unwrap_or_default()
        }

        #[graphql(deprecation)]
        async fn fourth(&self, #[graphql(desc = "x", default = 1)] a: i32) -> i32 {
            a
        }

        async fn fifth(&self) -> Odd {
            Odd { zero: 0, after: 1 }
        }
    }

    #[derive(SimpleObject)]
    struct Odd {
        #[doc = "a\0b"]
        zero: i32,
        after: i32,
    }

    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .finish()
        .unwrap();
    let query = r#"{
        query: __type(name: "Query") {
            fields(includeDeprecated: true) {
                name description isDeprecated deprecationReason
                args { name description defaultValue }
            }
        }
        odd: __type(name: "Odd") { fields { name description } }
    }"#;
    let response = futures_util::FutureExt::now_or_never(schema.execute(query)).unwrap();
    let plain = |name: &str| {
        value!({"name": (name), "description": null, "isDeprecated": false,
            "deprecationReason": null, "args": []})
    };
    assert_eq!(
        response.into_result().unwrap().data,
        value!({
            "query": {"fields": [
                (plain("first")),
                {"name": "second", "description": "The second.", "isDeprecated": true,
                    "deprecationReason": "old", "args": []},
                {"name": "third", "description": null, "isDeprecated": false,
                    "deprecationReason": null, "args": [
                        {"name": "a", "description": null, "defaultValue": null},
                        {"name": "b", "description": null, "defaultValue": "5"},
                        {"name": "c", "description": "The last.", "defaultValue": null},
                    ]},
                {"name": "fourth", "description": null, "isDeprecated": true,
                    "deprecationReason": "No longer supported", "args": [
                        {"name": "a", "description": "x", "defaultValue": "1"},
                    ]},
                (plain("fifth")),
            ]},
            "odd": {"fields": [
                {"name": "zero", "description": "a\u{0}b"},
                {"name": "after", "description": null},
            ]},
        })
    );
}
