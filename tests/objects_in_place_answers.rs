// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]
//! An object that is written in place gives the same answer as one that has to be
//! waited for: the same data, and the same errors in the same order.

use graphql_turbo::{
    connection::{Connection, ConnectionNameType, CursorType, Edge, EdgeNameType, EmptyFields},
    *,
};

/// The field `wait` makes every object with it one that waits.
macro_rules! object {
    ($(#[$attr:meta])* $name:ident { $($body:tt)* }) => {
        $(#[$attr])*
        #[Object]
        impl $name {
            $($body)*
        }
    };
}

/// Runs the request three times with one schema, which learns of the query, and
/// gives what is always the answer.
async fn answers<Q: ObjectType + 'static>(
    schema: &Schema<Q, EmptyMutation, EmptySubscription>,
    query: &str,
) -> Vec<String> {
    let mut answers = Vec::new();
    for _ in 0..3 {
        let response = schema.execute(query).await;
        answers.push(json::to_string(&response).unwrap());
    }
    answers
}

fn schema<Q: ObjectType + 'static>(query: Q) -> Schema<Q, EmptyMutation, EmptySubscription> {
    Schema::build(query, EmptyMutation, EmptySubscription)
        .document_cache(DocumentCacheOptions::default())
        .finish()
        .unwrap()
}

fn assert_all_same(answers: &[String]) {
    for answer in answers {
        assert_eq!(answer, &answers[0]);
    }
}

// Flattened objects that are not always there.

struct Inner;

object!(Inner {
    async fn inner(&self) -> i32 {
        1
    }

    async fn inner_later(&self) -> i32 {
        tokio::task::yield_now().await;
        2
    }
});

struct Outer(i32);

object!(Outer {
    async fn id(&self) -> i32 {
        self.0
    }

    #[graphql(flatten)]
    async fn part(&self) -> Result<Inner> {
        if self.0 % 2 == 0 {
            Ok(Inner)
        } else {
            Err("no part".into())
        }
    }
});

struct Flattened;

object!(Flattened {
    async fn from_even(&self) -> Vec<Option<Outer>> {
        (0..4).map(|id| Some(Outer(id))).collect()
    }

    async fn from_odd(&self) -> Vec<Option<Outer>> {
        (1..5).map(|id| Some(Outer(id))).collect()
    }

    async fn one(&self, id: i32) -> Option<Outer> {
        Some(Outer(id))
    }

    async fn nested(&self) -> Vec<Nest> {
        (0..4).map(Nest).collect()
    }
});

struct Nest(i32);

object!(Nest {
    async fn outer(&self) -> Option<Outer> {
        Some(Outer(self.0))
    }
});

#[tokio::test]
async fn a_flattened_object_that_is_an_error() {
    for field in ["fromEven", "fromOdd"] {
        let schema = schema(Flattened);
        let now = answers(&schema, &format!("{{ {field} {{ id inner }} }}")).await;
        assert_all_same(&now);
        let later = answers(
            &schema,
            &format!("{{ {field} {{ id inner: innerLater }} }}"),
        )
        .await;
        assert_all_same(&later);
        assert_eq!(
            now[0],
            later[0].replace(":2", ":1").replace("\"id\":1", "\"id\":2"),
            "{field}"
        );
    }
}

#[tokio::test]
async fn a_flattened_object_in_one_that_is_nested() {
    let schema = schema(Flattened);
    let now = answers(&schema, "{ nested { outer { id inner } } }").await;
    assert_all_same(&now);
    assert!(!now[0].contains("did not return"), "{}", now[0]);
    assert_eq!(now[0].matches("no part").count(), 2, "{}", now[0]);
}

#[tokio::test]
async fn a_flattened_object_in_another_request() {
    for order in [[0, 1], [1, 0]] {
        let schema = schema(Flattened);
        let mut seen = Vec::new();
        for id in order.into_iter().chain(order) {
            let request = Request::new("query($id: Int!) { one(id: $id) { id inner } }")
                .variables(Variables::from_value(value!({ "id": id })));
            let response = schema.execute(request).await;
            seen.push((id, json::to_string(&response).unwrap()));
        }
        assert_eq!(seen[0], seen[2]);
        assert_eq!(seen[1], seen[3]);
        for (id, answer) in seen {
            assert_eq!(answer.contains("no part"), id == 1, "{answer}");
            assert!(!answer.contains("did not return"), "{answer}");
        }
    }
}

// The order of errors.

struct Failing;

object!(Failing {
    async fn now(&self) -> Result<Option<i32>> {
        Err("now".into())
    }

    async fn later(&self) -> Result<Option<i32>> {
        tokio::task::yield_now().await;
        Err("later".into())
    }

    async fn ready(&self) -> Result<Option<i32>> {
        std::future::ready(()).await;
        Err("ready".into())
    }

    async fn below(&self) -> Option<Failing> {
        Some(Failing)
    }

    async fn below_later(&self) -> Option<Failing> {
        tokio::task::yield_now().await;
        Some(Failing)
    }

    async fn many(&self) -> Vec<Option<Failing>> {
        vec![Some(Failing), None, Some(Failing)]
    }

    async fn fatal(&self) -> Result<i32> {
        Err("fatal".into())
    }

    async fn fatal_later(&self) -> Result<i32> {
        tokio::task::yield_now().await;
        Err("fatal later".into())
    }
});

#[tokio::test]
async fn errors_are_in_the_order_of_the_query() {
    let schema = schema(Failing);
    for (query, expected) in [
        (
            "{ below { a: now fatalLater } now }",
            &["below.a", "below.fatalLater", "now"][..],
        ),
        ("{ later ready now }", &["later", "ready", "now"]),
        (
            "{ many { later now } now }",
            &[
                "many.0.later",
                "many.0.now",
                "many.2.later",
                "many.2.now",
                "now",
            ],
        ),
        (
            "{ below { ...Two later } now } fragment Two on Failing { ... { now later } ready }",
            &["below.now", "below.later", "below.ready", "now"],
        ),
        (
            "{ below { below { later } } now below { below { now } ready } }",
            &["below.below.later", "below.below.now", "below.ready", "now"],
        ),
    ] {
        for _ in 0..3 {
            let response = schema.execute(query).await;
            let paths: Vec<_> = response
                .errors
                .iter()
                .map(|error| {
                    let path = error.path().iter().map(|segment| match segment {
                        PathSegment::Field(name) => name.clone(),
                        PathSegment::Index(index) => index.to_string(),
                    });
                    path.collect::<Vec<_>>().join(".")
                })
                .collect();
            assert_eq!(paths, expected, "{query}");
        }
    }
}

#[tokio::test]
async fn errors_are_in_the_same_order_each_time() {
    let mut wrong = Vec::new();
    for query in [
        "{ a: now b: now }",
        "{ below { a: now fatalLater } now }",
        "{ below { fatalLater a: now } now }",
        "{ below { fatalLater later } ready now }",
        "{ below { a: ready b: now } }",
        "{ below { a: later b: now } }",
        "{ a: ready b: now c: below { d: ready e: now } }",
        "{ many { a: ready b: now c: below { d: ready e: now } } }",
        "{ below { below { now } a: now } }",
        "{ belowLater { a: ready b: now } }",
        "{ below { a: now fatal b: now } now }",
        "{ below { a: ready fatal b: now } now }",
        "{ many { below { now fatal } b: now } }",
        "{ many { belowLater { now fatal } b: now } }",
    ] {
        let schema = schema(Failing);
        let answers = answers(&schema, query).await;
        if answers.iter().any(|answer| answer != &answers[0]) {
            wrong.push((query, answers));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// Interfaces with members that are only registered.

struct Quick;

object!(Quick {
    async fn id(&self) -> i32 {
        1
    }
});

struct Hidden;

object!(Hidden {
    async fn id(&self) -> i32 {
        tokio::task::yield_now().await;
        2
    }
});

struct Guarded;

object!(Guarded {
    #[graphql(guard = "Later")]
    async fn id(&self) -> i32 {
        3
    }
});

struct Later;

impl Guard for Later {
    async fn check(&self, _ctx: &Context<'_>) -> Result<()> {
        tokio::task::yield_now().await;
        Err("guarded".into())
    }
}

#[derive(Interface)]
#[graphql(field(name = "id", ty = "i32"))]
enum Inside {
    Hidden(Hidden),
    Guarded(Guarded),
}

/// Has another enum for one of its members.
#[derive(Interface)]
#[graphql(field(name = "id", ty = "i32"))]
enum Known {
    Quick(Quick),
    Inside(Inside),
}

#[derive(Union)]
enum Three {
    Quick(Quick),
    Hidden(Hidden),
    Guarded(Guarded),
}

#[derive(Union)]
enum Any {
    #[graphql(flatten)]
    Three(Three),
    Failing(Failing),
}

/// A generic object with one name for two types.
#[derive(SimpleObject)]
#[graphql(concrete(name = "HolderOfQuick", params(Quick)))]
#[graphql(concrete(name = "HolderOfHidden", params(Hidden)))]
struct Holder<T: OutputType> {
    value: T,
    values: Vec<Option<T>>,
}

#[derive(SimpleObject)]
#[graphql(complex)]
struct Complex {
    base: i32,
}

#[ComplexObject]
impl Complex {
    #[graphql(derived(name = "same_again", into = "Doubled"))]
    async fn doubled(&self) -> i32 {
        tokio::task::yield_now().await;
        self.base * 2
    }
}

struct Doubled(i32);

#[Scalar]
impl ScalarType for Doubled {
    fn parse(_value: Value) -> InputValueResult<Self> {
        Ok(Self(0))
    }

    fn to_value(&self) -> Value {
        self.0.into()
    }
}

impl From<i32> for Doubled {
    fn from(value: i32) -> Self {
        Self(value)
    }
}

struct Members;

object!(Members {
    async fn known(&self) -> Vec<Known> {
        vec![
            Quick.into(),
            Known::Inside(Hidden.into()),
            Quick.into(),
        ]
    }

    async fn guarded(&self) -> Vec<Option<Known>> {
        vec![
            Some(Quick.into()),
            Some(Known::Inside(Guarded.into())),
            Some(Known::Inside(Hidden.into())),
        ]
    }

    async fn any(&self) -> Vec<Option<Any>> {
        vec![
            Some(Any::Three(Quick.into())),
            Some(Any::Three(Hidden.into())),
            Some(Any::Three(Guarded.into())),
        ]
    }

    async fn quick_holder(&self) -> Holder<Quick> {
        Holder { value: Quick, values: vec![Some(Quick), None] }
    }

    async fn hidden_holder(&self) -> Holder<Hidden> {
        Holder { value: Hidden, values: vec![Some(Hidden), None] }
    }

    async fn complex(&self) -> Vec<Complex> {
        vec![Complex { base: 1 }, Complex { base: 2 }]
    }
});

#[tokio::test]
async fn members_that_wait() {
    let schema = Schema::build(Members, EmptyMutation, EmptySubscription)
        .document_cache(DocumentCacheOptions::default())
        .register_output_type::<Inside>()
        .finish()
        .unwrap();
    for (query, expected) in [
        (
            "{ known { id } }",
            r#"{"data":{"known":[{"id":1},{"id":2},{"id":1}]}}"#,
        ),
        (
            "{ guarded { id } }",
            r#"{"errors":[{"message":"guarded","locations":[{"line":1,"column":13}],"path":["guarded",1,"id"]}],"data":{"guarded":[{"id":1},null,{"id":2}]}}"#,
        ),
        (
            "{ any { ... on Known { id } __typename } }",
            r#"{"errors":[{"message":"guarded","locations":[{"line":1,"column":24}],"path":["any",2,"id"]}],"data":{"any":[{"id":1,"__typename":"Quick"},{"id":2,"__typename":"Hidden"},null]}}"#,
        ),
        (
            "{ q: quickHolder { value { id } values { id } } h: hiddenHolder { value { id } values { id } } }",
            r#"{"data":{"q":{"value":{"id":1},"values":[{"id":1},null]},"h":{"value":{"id":2},"values":[{"id":2},null]}}}"#,
        ),
        (
            "{ complex { base doubled sameAgain } }",
            r#"{"data":{"complex":[{"base":1,"doubled":2,"sameAgain":2},{"base":2,"doubled":4,"sameAgain":4}]}}"#,
        ),
    ] {
        for answer in answers(&schema, query).await {
            assert_eq!(answer, expected, "{query}");
        }
    }
}

// Types of the library.

struct Unwritable;

impl CursorType for Unwritable {
    type Error = std::convert::Infallible;

    fn decode_cursor(_: &str) -> Result<Self, Self::Error> {
        Ok(Self)
    }

    fn encode_cursor(&self) -> Result<String> {
        Err("no cursor".into())
    }
}

struct SameName;

impl ConnectionNameType for SameName {
    fn type_name<T: OutputType>() -> String {
        "Rows".to_owned()
    }
}

impl EdgeNameType for SameName {
    fn type_name<T: OutputType>() -> String {
        "RowsEdge".to_owned()
    }
}

struct Connections;

object!(Connections {
    async fn rows(&self) -> Vec<Option<Holding>> {
        (0..2).map(|_| Some(Holding)).collect()
    }
});

struct Holding;

object!(Holding {
    async fn bad(&self) -> Option<Connection<Unwritable, Hidden, EmptyFields, EmptyFields, SameName, SameName>> {
        let mut connection = Connection::new(false, false);
        connection.edges.push(Edge::new(Unwritable, Hidden));
        Some(connection)
    }
});

#[tokio::test]
async fn a_cursor_that_cannot_be_written() {
    let schema = schema(Connections);
    for (query, errors) in [
        ("{ rows { bad { nodes { id } } } }", 0),
        ("{ rows { bad { pageInfo { endCursor } } } }", 2),
        ("{ rows { bad { edges { cursor } } } }", 2),
        ("{ rows { bad { edges { node { id } cursor } } } }", 2),
    ] {
        let answers = answers(&schema, query).await;
        assert_all_same(&answers);
        assert_eq!(
            answers[0].matches("no cursor").count(),
            errors,
            "{}",
            answers[0]
        );
        assert!(!answers[0].contains("did not return"), "{}", answers[0]);
    }
}

// Two members with one name.

struct Slower;

#[Object(name = "Quick")]
impl Slower {
    async fn id(&self) -> i32 {
        tokio::task::yield_now().await;
        2
    }
}

#[derive(Interface)]
#[graphql(name = "Twins", field(name = "id", ty = "i32"))]
enum Twins {
    Quick(Quick),
    Slower(Slower),
}

struct Doubles;

object!(Doubles {
    async fn twins(&self) -> Vec<Option<Twins>> {
        vec![Some(Quick.into()), Some(Slower.into()), Some(Quick.into())]
    }

    async fn rows(&self) -> Vec<Twin> {
        (0..4).map(Twin).collect()
    }
});

struct Twin(i32);

object!(Twin {
    async fn one(&self) -> Option<Twins> {
        Some(if self.0 % 2 == 0 { Quick.into() } else { Slower.into() })
    }
});

#[tokio::test]
async fn two_types_with_one_name() {
    let schema = Schema::build_with_ignore_name_conflicts(
        Doubles,
        EmptyMutation,
        EmptySubscription,
        ["Quick"],
    )
    .document_cache(DocumentCacheOptions::default())
    .finish()
    .unwrap();
    for (query, expected) in [
        (
            "{ twins { id } }",
            r#"{"data":{"twins":[{"id":1},{"id":2},{"id":1}]}}"#,
        ),
        (
            "{ rows { one { id } } }",
            r#"{"data":{"rows":[{"one":{"id":1}},{"one":{"id":2}},{"one":{"id":1}},{"one":{"id":2}}]}}"#,
        ),
    ] {
        for answer in answers(&schema, query).await {
            assert_eq!(answer, expected, "{query}");
        }
    }
}

// Entities of a federated schema.

struct Parcel {
    weight: Option<i32>,
}

object!(Parcel {
    async fn id(&self) -> i32 {
        1
    }

    #[graphql(external)]
    async fn weight(&self) -> Option<i32> {
        self.weight
    }

    #[graphql(requires = "weight")]
    async fn cost(&self) -> Result<i32> {
        self.weight.map(|weight| weight * 2).ok_or_else(|| "no weight".into())
    }

    #[graphql(requires = "weight")]
    async fn cost_later(&self) -> Result<i32> {
        tokio::task::yield_now().await;
        self.weight.map(|weight| weight * 2).ok_or_else(|| "no weight".into())
    }
});

struct Parcels;

object!(Parcels {
    #[graphql(entity)]
    async fn find_parcel(&self, #[graphql(key)] id: i32, weight: Option<i32>) -> Option<Parcel> {
        let _ = id;
        Some(Parcel { weight })
    }
});

#[tokio::test]
async fn a_field_that_requires_another() {
    let schema = schema(Parcels);
    let query = |field: &str| {
        format!(
            "{{ _entities(representations: [{{__typename: \"Parcel\", id: 1, weight: 4}}, \
             {{__typename: \"Parcel\", id: 1}}]) {{ ... on Parcel {{ id cost: {field} }} }} }}"
        )
    };
    let now = answers(&schema, &query("cost")).await;
    let later = answers(&schema, &query("costLater")).await;
    assert_all_same(&now);
    assert_eq!(now, later);
    assert_eq!(now[0].matches("no weight").count(), 1, "{}", now[0]);
    assert!(
        now[0].ends_with(r#""data":{"_entities":[{"id":1,"cost":8},null]}}"#),
        "{}",
        now[0]
    );
}

// A derived field whose value comes from a loader.

#[cfg(all(feature = "dataloader", feature = "tokio"))]
mod loaded {
    use std::convert::Infallible;

    use graphql_turbo::{
        dataloader::{DataLoader, Loader},
        runtime::{TokioSpawner, TokioTimer},
    };

    use super::*;

    struct Twice;

    impl Loader<i32> for Twice {
        type Value = i32;
        type Error = Infallible;

        async fn load(&self, keys: &[i32]) -> Result<Vec<Option<i32>>, Infallible> {
            Ok(keys
                .iter()
                .map(|key| (*key != 2).then_some(key * 2))
                .collect())
        }
    }

    struct Row(i32);

    object!(Row {
        async fn id(&self) -> i32 {
            self.0
        }

        #[graphql(derived(name = "as_scalar", into = "Doubled"))]
        async fn twice(&self, ctx: &Context<'_>) -> Result<i32> {
            let loader = ctx.data_unchecked::<DataLoader<Twice>>();
            loader.load_one(self.0).await?.ok_or_else(|| "no row".into())
        }
    });

    struct Rows;

    object!(Rows {
        async fn rows(&self) -> Vec<Option<Row>> {
            (1..4).map(|id| Some(Row(id))).collect()
        }
    });

    #[tokio::test]
    async fn a_derived_field_with_a_loader() {
        let schema = Schema::build(Rows, EmptyMutation, EmptySubscription)
            .document_cache(DocumentCacheOptions::default())
            .data(DataLoader::new(
                Twice,
                TokioSpawner::current(),
                TokioTimer::default(),
            ))
            .finish()
            .unwrap();
        for answer in answers(&schema, "{ rows { id asScalar } }").await {
            assert_eq!(
                answer,
                r#"{"errors":[{"message":"no row","locations":[{"line":1,"column":13}],"path":["rows",1,"asScalar"]}],"data":{"rows":[{"id":1,"asScalar":2},null,{"id":3,"asScalar":6}]}}"#
            );
        }
    }
}
