use futures_util::stream::{Stream, StreamExt, TryStreamExt};
use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        10
    }
}

#[tokio::test]
pub async fn test_subscription() {
    #[derive(SimpleObject)]
    struct Event {
        a: i32,
        b: i32,
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn values(&self, start: i32, end: i32) -> impl Stream<Item = i32> {
            futures_util::stream::iter(start..end)
        }

        async fn events(&self, start: i32, end: i32) -> impl Stream<Item = Event> {
            futures_util::stream::iter((start..end).map(|n| Event { a: n, b: n * 10 }))
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();

    {
        let mut stream = schema
            .execute_stream("subscription { values(start: 10, end: 20) }")
            .map(|resp| resp.into_result().unwrap().data);
        for i in 10..20 {
            assert_eq!(value!({ "values": i }), stream.next().await.unwrap());
        }
        assert!(stream.next().await.is_none());
    }

    {
        let mut stream = schema
            .execute_stream("subscription { events(start: 10, end: 20) { a b } }")
            .map(|resp| resp.into_result().unwrap().data);
        for i in 10..20 {
            assert_eq!(
                value!({ "events": {"a": i, "b": i * 10} }),
                stream.next().await.unwrap()
            );
        }
        assert!(stream.next().await.is_none());
    }
}

#[tokio::test]
pub async fn test_subscription_with_ctx_data() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            10
        }
    }

    struct MyObject;

    #[Object]
    impl MyObject {
        async fn value(&self, ctx: &Context<'_>) -> i32 {
            *ctx.data_unchecked::<i32>()
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn values(&self, ctx: &Context<'_>) -> impl Stream<Item = i32> {
            let value = *ctx.data_unchecked::<i32>();
            futures_util::stream::once(async move { value })
        }

        async fn objects(&self) -> impl Stream<Item = MyObject> {
            futures_util::stream::once(async move { MyObject })
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();

    for (query, data) in [
        ("subscription { values }", value!({ "values": 100 })),
        (
            "subscription { objects { value } }",
            value!({ "objects": { "value": 100 } }),
        ),
    ] {
        let mut stream = schema
            .execute_stream(Request::new(query).data(100i32))
            .map(|resp| resp.data);
        assert_eq!(data, stream.next().await.unwrap());
        assert!(stream.next().await.is_none());
    }
}

#[tokio::test]
pub async fn test_subscription_with_token() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            10
        }
    }

    struct Subscription;

    struct Token(String);

    #[Subscription]
    impl Subscription {
        async fn values(&self, ctx: &Context<'_>) -> Result<impl Stream<Item = i32>> {
            if ctx.data_unchecked::<Token>().0 != "123456" {
                return Err("forbidden".into());
            }
            Ok(futures_util::stream::once(async move { 100 }))
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();

    {
        let mut stream = schema
            .execute_stream(
                Request::new("subscription { values }").data(Token("123456".to_string())),
            )
            .map(|resp| resp.into_result().unwrap().data);
        assert_eq!(value!({ "values": 100 }), stream.next().await.unwrap());
        assert!(stream.next().await.is_none());
    }

    {
        assert!(
            schema
                .execute_stream(
                    Request::new("subscription { values }").data(Token("654321".to_string()))
                )
                .next()
                .await
                .unwrap()
                .is_err()
        );
    }
}

#[tokio::test]
pub async fn test_subscription_inline_fragment() {
    #[derive(SimpleObject)]
    struct Event {
        a: i32,
        b: i32,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            10
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn events(&self, start: i32, end: i32) -> impl Stream<Item = Event> {
            futures_util::stream::iter((start..end).map(|n| Event { a: n, b: n * 10 }))
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    let mut stream = schema
        .execute_stream(
            r#"
            subscription {
                events(start: 10, end: 20) {
                    a
                    ... {
                        b
                    }
                }
            }
            "#,
        )
        .map(|resp| resp.data);
    for i in 10..20 {
        assert_eq!(
            value!({ "events": {"a": i, "b": i * 10} }),
            stream.next().await.unwrap()
        );
    }
    assert!(stream.next().await.is_none());
}

#[tokio::test]
pub async fn test_subscription_fragment() {
    #[derive(SimpleObject)]
    #[graphql(getters)]
    struct Event {
        a: i32,
        b: i32,
    }

    #[derive(Interface)]
    #[graphql(field(name = "a", ty = "&i32"))]
    enum MyInterface {
        Event(Event),
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn events(&self, start: i32, end: i32) -> impl Stream<Item = Event> {
            futures_util::stream::iter((start..end).map(|n| Event { a: n, b: n * 10 }))
        }
    }

    let schema = Schema::build(Query, EmptyMutation, Subscription)
        .register_output_type::<MyInterface>()
        .finish()
        .unwrap();
    let mut stream = schema
        .execute_stream(
            r#"
            subscription s {
                events(start: 10, end: 20) {
                    ... on MyInterface {
                        a
                    }
                    b
                }
            }
            "#,
        )
        .map(|resp| resp.data);
    for i in 10i32..20 {
        assert_eq!(
            value!({ "events": {"a": i, "b": i * 10} }),
            stream.next().await.unwrap()
        );
    }
    assert!(stream.next().await.is_none());
}

#[tokio::test]
pub async fn test_subscription_fragment2() {
    #[derive(SimpleObject)]
    #[graphql(getters)]
    struct Event {
        a: i32,
        b: i32,
    }

    #[derive(Interface)]
    #[graphql(field(name = "a", ty = "&i32"))]
    enum MyInterface {
        Event(Event),
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn events(&self, start: i32, end: i32) -> impl Stream<Item = Event> {
            futures_util::stream::iter((start..end).map(|n| Event { a: n, b: n * 10 }))
        }
    }

    let schema = Schema::build(Query, EmptyMutation, Subscription)
        .register_output_type::<MyInterface>()
        .finish()
        .unwrap();
    let mut stream = schema
        .execute_stream(
            r#"
            subscription s {
                events(start: 10, end: 20) {
                    ... Frag
                }
            }

            fragment Frag on Event {
                a b
            }
            "#,
        )
        .map(|resp| resp.data);
    for i in 10..20 {
        assert_eq!(
            value!({ "events": {"a": i, "b": i * 10} }),
            stream.next().await.unwrap()
        );
    }
    assert!(stream.next().await.is_none());
}

#[tokio::test]
pub async fn test_subscription_error() {
    struct Event {
        value: i32,
    }

    #[Object]
    impl Event {
        async fn value(&self) -> Result<i32> {
            if self.value != 5 {
                Ok(self.value)
            } else {
                Err("TestError".into())
            }
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn events(&self) -> impl Stream<Item = Event> {
            futures_util::stream::iter((0..10).map(|n| Event { value: n }))
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    let mut stream = schema
        .execute_stream("subscription { events { value } }")
        .map(|resp| resp.into_result())
        .map_ok(|resp| resp.data);

    for i in 0i32..5 {
        assert_eq!(
            value!({ "events": { "value": i } }),
            stream.next().await.unwrap().unwrap()
        );
    }

    assert_eq!(
        stream.next().await,
        Some(Err(vec![ServerError {
            code: None,
            message: "TestError".to_string(),
            source: None,
            locations: vec![Pos {
                line: 1,
                column: 25
            }],
            path: vec![
                PathSegment::Field("events".to_owned()),
                PathSegment::Field("value".to_owned())
            ],
            extensions: None,
        }]))
    );

    for i in 6i32..10 {
        assert_eq!(
            value!({ "events": { "value": i } }),
            stream.next().await.unwrap().unwrap()
        );
    }

    assert!(stream.next().await.is_none());
}

#[tokio::test]
pub async fn test_subscription_fieldresult() {
    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn values(&self) -> impl Stream<Item = Result<i32>> {
            futures_util::stream::iter(0..5)
                .map(Result::Ok)
                .chain(futures_util::stream::once(async move {
                    Err("StreamErr".into())
                }))
                .chain(futures_util::stream::iter(5..10).map(Result::Ok))
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    let mut stream = schema.execute_stream("subscription { values }");

    for i in 0i32..5 {
        assert_eq!(
            Response::new(value!({ "values": i })),
            stream.next().await.unwrap()
        );
    }

    let resp = stream.next().await.unwrap();
    assert_eq!(
        resp.errors,
        vec![ServerError {
            code: None,
            message: "StreamErr".to_string(),
            source: None,
            locations: vec![Pos {
                line: 1,
                column: 16
            }],
            path: vec![PathSegment::Field("values".to_owned())],
            extensions: None,
        }]
    );

    for i in 5i32..10 {
        assert_eq!(
            Response::new(value!({ "values": i })),
            stream.next().await.unwrap()
        );
    }

    assert!(stream.next().await.is_none());
}

#[tokio::test]
pub async fn test_errors_stay_with_their_message() {
    struct Item(i32);

    #[Object]
    impl Item {
        async fn odd(&self) -> Option<Result<i32>> {
            Some(match self.0 % 2 {
                0 => Err("failed".into()),
                _ => Ok(self.0),
            })
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            1
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn items(&self) -> impl Stream<Item = Item> {
            futures_util::stream::iter([Item(1), Item(2), Item(3), Item(4)])
        }
    }

    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    let responses: Vec<_> = schema
        .execute_stream("subscription { items { odd } }")
        .map(|response| (response.data, response.errors.len()))
        .collect()
        .await;
    assert_eq!(
        responses,
        [
            (value!({ "items": { "odd": 1 } }), 0),
            (value!({ "items": { "odd": null } }), 1),
            (value!({ "items": { "odd": 3 } }), 0),
            (value!({ "items": { "odd": null } }), 1),
        ]
    );
}

#[tokio::test]
async fn a_reference_is_as_empty_as_what_it_refers_to() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            1
        }
    }

    static NONE: EmptySubscription = EmptySubscription;

    assert!(<&EmptySubscription as SubscriptionType>::is_empty());
    let schema = Schema::new(Query, EmptyMutation, &NONE).unwrap();
    assert!(!schema.sdl().contains("subscription"), "{}", schema.sdl());
}

mod root_fields {
    use graphql_turbo::*;

    use super::*;

    #[derive(SimpleObject)]
    struct Event {
        a: i32,
        b: i32,
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn events(&self) -> impl Stream<Item = Event> {
            futures_util::stream::iter([Event { a: 1, b: 2 }])
        }

        async fn value(&self) -> impl Stream<Item = i32> {
            futures_util::stream::iter([7])
        }
    }

    async fn run(query: &str, mode: ValidationMode) -> Vec<Response> {
        Schema::build(Query, EmptyMutation, Subscription)
            .validation_mode(mode)
            .finish()
            .unwrap()
            .execute_stream(query)
            .collect()
            .await
    }

    #[tokio::test]
    async fn fragments_are_followed() {
        for query in [
            "subscription { ...F } fragment F on Subscription { value }",
            "subscription { ... on Subscription { value } }",
            "subscription { ... { value } }",
            "subscription { ... { ...F } } fragment F on Subscription { ... { value } }",
            "subscription { value ...F } fragment F on Subscription { value }",
        ] {
            for mode in [ValidationMode::Strict, ValidationMode::Fast] {
                let responses = run(query, mode).await;
                assert_eq!(responses.len(), 1, "{query}");
                assert_eq!(responses[0].errors, [], "{query}");
                assert_eq!(responses[0].data, value!({ "value": 7 }), "{query}");
            }
        }
    }

    #[tokio::test]
    async fn selections_of_one_field_are_merged() {
        let query =
            "subscription { events { a } ...F } fragment F on Subscription { events { b } }";
        let responses = run(query, ValidationMode::Strict).await;
        assert_eq!(responses.len(), 1);
        assert_eq!(responses[0].errors, []);
        assert_eq!(responses[0].data, value!({ "events": { "a": 1, "b": 2 } }));
    }

    #[tokio::test]
    async fn exactly_one_field() {
        for (query, message) in [
            (
                "subscription { value events { a } }",
                "An anonymous subscription must select only one root field.",
            ),
            (
                "subscription S { value other: value }",
                "Subscription \"S\" must select only one root field.",
            ),
            (
                "subscription S { value ...F } fragment F on Subscription { events { a } }",
                "Subscription \"S\" must select only one root field.",
            ),
            (
                "subscription { ... { value } ... on Subscription { events { a } } }",
                "An anonymous subscription must select only one root field.",
            ),
            (
                "subscription { __typename }",
                "Unknown field \"__typename\" on type \"Subscription\".",
            ),
            (
                "subscription { value ...F } fragment F on Subscription { __typename }",
                "Unknown field \"__typename\" on type \"Subscription\".",
            ),
            (
                "subscription { value @include(if: true) }",
                "\"@include\" is not allowed on the root field of a subscription.",
            ),
            (
                "subscription { ...F @skip(if: false) } fragment F on Subscription { value }",
                "\"@skip\" is not allowed on the root field of a subscription.",
            ),
        ] {
            for mode in [ValidationMode::Strict, ValidationMode::Fast] {
                let responses = run(query, mode).await;
                assert_eq!(responses.len(), 1, "{query}");
                assert_eq!(responses[0].data, Value::Null, "{query}");
                assert_eq!(responses[0].errors[0].message, message, "{query}");
            }
        }
    }
}
