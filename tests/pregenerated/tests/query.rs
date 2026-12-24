use async_graphql::{Value, value};
use futures_util::StreamExt;
use test_pregenerated::schema;

async fn run(query: &str) -> Value {
    schema().execute(query).await.into_result().unwrap().data
}

#[tokio::test]
async fn objects_and_inputs() {
    assert_eq!(
        run(r#"{ things(filter: {name: "a"}) { items {
            name size count price(times: 2) length lengthText
        } } }"#)
        .await,
        value!({ "things": { "items": [
            { "name": "a", "size": "LARGE", "count": 0, "price": 0, "length": 0, "lengthText": "0 m" },
            { "name": "a", "size": "LARGE", "count": 1, "price": 20, "length": 1, "lengthText": "1 m" },
        ] } })
    );
    assert_eq!(
        run("{ a: thing(key: {id: 4}) { count } b: thing(key: {name: \"x\"}) { count } }").await,
        value!({ "a": { "count": 4 }, "b": null })
    );
}

#[tokio::test]
async fn errors_reach_the_client() {
    let errors = schema()
        .execute("{ thing(key: {id: -1}) { count } }")
        .await
        .into_result()
        .unwrap_err();
    assert_eq!(errors[0].message, "negative");
    let errors = schema()
        .execute(r#"{ things(filter: {name: "a", count: 10}) { items { name } } }"#)
        .await
        .into_result()
        .unwrap_err();
    assert_eq!(errors.len(), 1);
}

#[tokio::test]
async fn unions_interfaces_generics_and_directives() {
    assert_eq!(
        run(r#"{
            any { __typename ... on Thing { count } ... on Color { value } }
            named { __typename name @shout(mark: "!") }
            colors { __typename items { name } }
        }"#)
        .await,
        value!({
            "any": [
                { "__typename": "Thing", "count": 1 },
                { "__typename": "Color", "value": "#ff0000" },
            ],
            "named": { "__typename": "Color", "name": "RED!" },
            "colors": { "__typename": "ColorPage", "items": [{ "name": "red" }] },
        })
    );
}

#[tokio::test]
async fn subscriptions() {
    for (query, expected) in [
        (
            "subscription { count(to: 2) }",
            vec![value!({"count": 0}), value!({"count": 1})],
        ),
        (
            "subscription { checked(to: 1) }",
            vec![value!({"checked": 0})],
        ),
    ] {
        let found: Vec<_> = schema()
            .execute_stream(query)
            .map(|response| response.into_result().unwrap().data)
            .collect()
            .await;
        assert_eq!(found, expected);
    }
}

#[test]
fn descriptions_and_options_are_in_the_schema() {
    let sdl = schema().sdl();
    for part in [
        "The size of a \"thing\".",
        "Not \\small\\.",
        "XL @deprecated(reason: \"use LARGE\")",
        "count: Int! = 2",
        "price(times: Int! = 1): Int!",
    ] {
        assert!(sdl.contains(part), "{part} is not in\n{sdl}");
    }
    assert!(!sdl.contains("notAField"));
    assert_eq!(sdl.contains("extra: Int!"), cfg!(feature = "extra"));
}
