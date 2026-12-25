//! What the macros write into the tables of types, where there is little or much of it.
#![cfg(all(feature = "resolvers", feature = "serde_json"))]

use graphql_turbo::*;
use serde_json::json;

#[derive(Enum, Clone, Copy, PartialEq, Eq)]
#[doc = ""]
enum Empty {
    #[doc = ""]
    One,
    Two,
}

/// Has a description.
#[derive(Enum, Clone, Copy, PartialEq, Eq)]
enum Described {
    One,
    /// The last.
    Two,
}

#[derive(InputObject)]
#[doc = ""]
struct Defaults {
    #[graphql(default = "a\u{0}b")]
    nul: String,
    #[graphql(default = "a\u{1}b")]
    one: String,
    /// Text.
    #[graphql(default = "")]
    empty: String,
    #[graphql(default)]
    list: Vec<i32>,
    #[graphql(default = -1)]
    number: i32,
    #[graphql(secret, default = "x")]
    secret: String,
    #[graphql(default_with = "vec![Described::Two]")]
    values: Vec<Described>,
}

macro_rules! many {
    ($name:ident, $input:ident: $($field:ident)*) => {
        #[derive(SimpleObject, Default)]
        struct $name { $($field: Option<Vec<Vec<i32>>>,)* }

        #[derive(InputObject, Default)]
        struct $input { $(#[graphql(default)] $field: Option<Vec<i32>>,)* }
    };
}

many!(Objects32, Inputs32: a b c d e f g h i j k l m n o p q r s t u v w x y z a1 b1 c1 d1 e1 f1);
many!(Objects33, Inputs33: a b c d e f g h i j k l m n o p q r s t u v w x y z a1 b1 c1 d1 e1 f1 g1);

#[derive(SimpleObject, Default)]
struct Deep {
    #[allow(clippy::type_complexity)]
    it: Option<Vec<Option<Vec<Option<Vec<Option<Vec<Option<Vec<Option<Vec<Option<bool>>>>>>>>>>>>>,
    this: Option<Box<Deep>>,
}

struct Root;

#[Object]
impl Root {
    async fn few(&self, input: Inputs32) -> Objects32 {
        Objects32 {
            a: input.f1.map(|it| vec![it]),
            ..Default::default()
        }
    }
    async fn many(&self, input: Inputs33) -> Objects33 {
        Objects33 {
            a: input.g1.map(|it| vec![it]),
            ..Default::default()
        }
    }
    async fn defaults(&self, input: Defaults) -> Vec<String> {
        let Defaults {
            nul,
            one,
            empty,
            list,
            number,
            secret,
            values,
        } = input;
        let values = values.iter().map(|value| value.name());
        vec![
            nul,
            one,
            empty,
            list.len().to_string(),
            number.to_string(),
            secret,
            values.collect(),
        ]
    }
    async fn empty(&self) -> [Empty; 2] {
        [Empty::Two, Empty::One]
    }
    async fn deep(&self) -> Deep {
        Deep {
            it: Some(vec![None, Some(vec![])]),
            this: Some(Box::default()),
        }
    }
}

fn schema() -> Schema<Root, EmptyMutation, EmptySubscription> {
    Schema::new(Root, EmptyMutation, EmptySubscription).unwrap()
}

#[tokio::test]
async fn values_are_read_and_written() {
    let answer = schema()
        .execute(
            r#"{
        few(input: { f1: [1] }) { a f1 }
        many(input: { g1: [2] }) { a g1 }
        defaults(input: {})
        empty
        deep { it this { it } }
    }"#,
        )
        .await
        .into_result()
        .unwrap();
    assert_eq!(
        answer.data,
        value!({
            "few": { "a": [[1]], "f1": null },
            "many": { "a": [[2]], "g1": null },
            "defaults": ["a\u{0}b", "a\u{1}b", "", "0", "-1", "x", "TWO"],
            "empty": ["TWO", "ONE"],
            "deep": { "it": [null, []], "this": { "it": null } },
        })
    );
}

#[tokio::test]
async fn the_schema_says_what_the_types_say() {
    let query = r#"{
        empty: __type(name: "Empty") { description enumValues { name description } }
        described: __type(name: "Described") { description enumValues { name description } }
        defaults: __type(name: "Defaults") { description inputFields { name description defaultValue } }
        few: __type(name: "Objects32") { fields { name } }
        many: __type(name: "Objects33") { fields { name } }
        fewIn: __type(name: "Inputs32") { inputFields { name } }
        manyIn: __type(name: "Inputs33") { inputFields { name } }
    }"#;
    let data = schema().execute(query).await.into_result().unwrap().data;
    let data = serde_json::to_value(data).unwrap();
    let values = |name: &str| data[name]["enumValues"].clone();
    assert_eq!(data["empty"]["description"], "");
    assert_eq!(
        values("empty"),
        json!([{ "name": "ONE", "description": "" }, { "name": "TWO", "description": null }])
    );
    assert_eq!(data["described"]["description"], "Has a description.");
    assert_eq!(
        values("described"),
        json!([{ "name": "ONE", "description": null }, { "name": "TWO", "description": "The last." }])
    );
    assert_eq!(data["defaults"]["description"], "");
    let fields = data["defaults"]["inputFields"].as_array().unwrap();
    let default = |field: &serde_json::Value| field["defaultValue"].as_str().unwrap().to_string();
    assert_eq!(
        fields.iter().map(default).collect::<Vec<_>>(),
        [
            r#""a\u0000b""#,
            r#""a\u0001b""#,
            r#""""#,
            "[]",
            "-1",
            r#""x""#,
            "[TWO]"
        ]
    );
    let descriptions = fields.iter().map(|field| field["description"].as_str());
    assert_eq!(descriptions.flatten().collect::<Vec<_>>(), ["Text."]);
    assert!(schema().sdl().contains("it: [[[[[[Boolean]]]]]]\n"));
    for (name, list, count) in [
        ("few", "fields", 32),
        ("many", "fields", 33),
        ("fewIn", "inputFields", 32),
        ("manyIn", "inputFields", 33),
    ] {
        assert_eq!(data[name][list].as_array().unwrap().len(), count);
    }
}

#[tokio::test]
async fn types_may_say_self_and_be_in_a_function() {
    #[derive(SimpleObject, InputObject, Default)]
    #[graphql(input_name = "TreeInput")]
    struct r#Tree {
        r#type: i32,
        next: Option<Box<Self>>,
        list: Vec<Self>,
    }

    #[derive(Enum, Clone, Copy, PartialEq, Eq)]
    #[repr(i8)]
    enum Numbers {
        r#One = -1,
        Two = 5,
    }

    struct Here;

    #[Object]
    impl Here {
        async fn tree(&self, tree: Tree) -> Tree {
            tree
        }
        async fn number(&self, number: Numbers) -> Numbers {
            number
        }
    }

    let schema = Schema::new(Here, EmptyMutation, EmptySubscription).unwrap();
    let query = "{
        tree(tree: { type: 1, next: { type: 2, list: [] }, list: [{ type: 3, list: [] }] }) {
            type next { type } list { type }
        }
        one: number(number: ONE)
        two: number(number: TWO)
    }";
    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({
            "tree": { "type": 1, "next": { "type": 2 }, "list": [{ "type": 3 }] },
            "one": "ONE",
            "two": "TWO",
        })
    );
    let tree = Tree {
        r#type: 4,
        ..Default::default()
    };
    assert_eq!(
        InputType::to_value(&tree).unwrap(),
        value!({ "type": 4, "next": null, "list": [] })
    );
}
