// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The fields of an input object as the arguments of a field, with `flatten`.

#![cfg(feature = "resolvers")]

use std::sync::atomic::{AtomicUsize, Ordering};

use futures_util::{StreamExt, stream};
use graphql_turbo::{registry::SchemaError, *};

#[path = "support/items.rs"]
mod items;
use items::items;

/// Which part of a list.
#[derive(InputObject)]
struct Paging {
    /// How many
    #[graphql(default = 10, validator(maximum = 100))]
    first: i32,
    #[graphql(deprecation = "Use a cursor", name = "skip")]
    offset: Option<i32>,
    #[graphql(visible = false)]
    hidden: Option<i32>,
}

impl Paging {
    fn shown(&self) -> String {
        format!("{}+{:?}", self.first, self.offset)
    }
}

/// With an object that is flat itself.
#[derive(InputObject)]
struct Search {
    text: String,
    #[graphql(flatten)]
    page: Paging,
}

/// Its arguments are not known to a static table.
#[derive(InputObject)]
#[graphql(concrete(name = "BetweenInts", params(i32)))]
struct Between<T: InputType> {
    low: T,
    high: Option<T>,
}

struct Below(i32);

impl Guard for Below {
    async fn check(&self, _: &Context<'_>) -> Result<()> {
        match self.0 < 50 {
            true => Ok(()),
            false => Err("too many".into()),
        }
    }
}

#[derive(SimpleObject)]
#[graphql(complex)]
struct Shelf {
    id: i32,
}

#[ComplexObject]
impl Shelf {
    async fn books(&self, #[graphql(flatten)] page: Paging) -> String {
        format!("{}: {}", self.id, page.shown())
    }

    #[graphql(batch)]
    async fn many(shelves: &[&Self], #[graphql(flatten)] page: Paging) -> Vec<String> {
        let shown = shelves
            .iter()
            .map(|it| format!("{}: {}", it.id, page.shown()));
        shown.collect()
    }
}

#[derive(Interface)]
#[graphql(field(
    name = "books",
    ty = "String",
    arg(name = "page", ty = "Paging", flatten)
))]
enum Holder {
    Shelf(Shelf),
}

static CALLS: AtomicUsize = AtomicUsize::new(0);

struct Query;

#[Object]
impl Query {
    async fn plain(&self, #[graphql(flatten)] page: Paging) -> String {
        page.shown()
    }

    fn sync(&self, before: i32, #[graphql(flatten)] page: Paging, after: Option<i32>) -> String {
        format!("{before} {} {after:?}", page.shown())
    }

    #[graphql(derived(name = "search_length", into = "Length"))]
    async fn search(&self, #[graphql(flatten)] by: Search) -> String {
        CALLS.fetch_add(1, Ordering::Relaxed);
        format!("{} {}", by.text, by.page.shown())
    }

    async fn between(&self, #[graphql(flatten)] range: Between<i32>) -> String {
        format!("{}..{:?}", range.low, range.high)
    }

    #[graphql(guard = "Below(page.first)")]
    async fn guarded(&self, #[graphql(flatten)] page: Paging) -> String {
        page.shown()
    }

    #[graphql(complexity = "page.first as usize + other as usize")]
    async fn costly(&self, #[graphql(flatten)] page: Paging, other: i32) -> i32 {
        page.first + other
    }

    async fn hides(&self, #[graphql(flatten, secret)] page: Paging) -> String {
        page.shown()
    }

    async fn shelf(&self, id: i32) -> Shelf {
        Shelf { id }
    }

    async fn shelves(&self) -> Vec<Shelf> {
        vec![Shelf { id: 1 }, Shelf { id: 2 }]
    }

    async fn holder(&self) -> Holder {
        Shelf { id: 7 }.into()
    }
}

struct Length(usize);

impl From<String> for Length {
    fn from(text: String) -> Self {
        Self(text.len())
    }
}

#[Scalar]
impl ScalarType for Length {
    fn parse(_: Value) -> InputValueResult<Self> {
        Err("an output".into())
    }

    fn to_value(&self) -> Value {
        self.0.into()
    }
}

struct Numbers;

#[Subscription]
impl Numbers {
    async fn numbers(
        &self,
        #[graphql(flatten)] page: Paging,
    ) -> impl futures_util::Stream<Item = i32> {
        stream::iter(page.offset.unwrap_or(0)..page.first)
    }
}

fn schema() -> Schema<Query, EmptyMutation, Numbers> {
    Schema::new(Query, EmptyMutation, Numbers).unwrap()
}

async fn data(request: impl Into<Request>) -> Value {
    schema().execute(request).await.into_result().unwrap().data
}

/// The code, the position, the path and the message of the only error, and its extension
/// `path`, which is where in a value it is.
async fn refused(request: impl Into<Request>) -> String {
    let errors = schema().execute(request).await.errors;
    let [error] = &errors[..] else {
        panic!("{errors:?}");
    };
    let at = error.locations().first().copied().unwrap_or_default();
    let within = error.extensions().get("path");
    let within = within.map(|it| format!(" at {it}")).unwrap_or_default();
    format!(
        "{}:{} {:?} {}{within}",
        at.line,
        at.column,
        error.path(),
        error.message
    )
}

#[test]
fn the_schema_has_the_fields_as_arguments() {
    let sdl = schema().sdl();
    let paging = "\"\"\"\n\t\tHow many\n\t\t\"\"\"\n\t\tfirst: Int! = 10, \
         skip: Int @deprecated(reason: \"Use a cursor\"), hidden: Int";
    // A description puts each argument on a line of its own.
    let squeezed = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let sdl = squeezed(&sdl).replace(", ", " ");
    let paging = squeezed(paging).replace(", ", " ");
    for field in [
        format!("plain({paging}): String!"),
        format!("sync(before: Int! {paging} after: Int): String!"),
        format!("search(text: String! {paging}): String!"),
        format!("searchLength(text: String! {paging}): Length!"),
        "between(low: Int! high: Int): String!".to_owned(),
        format!("costly({paging} other: Int!): Int!"),
        format!("many({paging}): String!"),
        format!("numbers({paging}): Int!"),
    ] {
        let sdl = sdl.replace("( ", "(").replace(" )", ")");
        assert!(sdl.contains(&field), "{field}\n{sdl}");
    }
    // Of the object and of its interface.
    let sdl = sdl.replace("( ", "(").replace(" )", ")");
    assert_eq!(sdl.matches(&format!("books({paging}): String!")).count(), 2);
    for absent in ["input Paging", "input Search", "input BetweenInts"] {
        assert!(!sdl.contains(absent), "{absent}\n{sdl}");
    }
}

#[tokio::test]
async fn introspection_has_them() {
    let query = r#"{ __type(name: "Shelf") { fields { name args(includeDeprecated: true) {
        name description defaultValue isDeprecated deprecationReason type { kind name }
    } } } }"#;
    let args = value!([
        {
            "name": "first", "description": "How many", "defaultValue": "10",
            "isDeprecated": false, "deprecationReason": null,
            "type": { "kind": "NON_NULL", "name": null },
        },
        {
            "name": "skip", "description": null, "defaultValue": null,
            "isDeprecated": true, "deprecationReason": "Use a cursor",
            "type": { "kind": "SCALAR", "name": "Int" },
        },
    ]);
    assert_eq!(
        data(query).await,
        value!({ "__type": { "fields": [
            { "name": "id", "args": [] },
            { "name": "books", "args": args.clone() },
            { "name": "many", "args": args },
        ] } })
    );
}

#[tokio::test]
async fn a_resolver_gets_the_object() {
    for (query, expected) in [
        ("{ v: plain }", "10+None"),
        ("{ v: plain(first: 3) }", "3+None"),
        ("{ v: plain(skip: 4, first: 3) }", "3+Some(4)"),
        ("{ v: plain(skip: null) }", "10+None"),
        ("{ v: sync(before: 1) }", "1 10+None None"),
        (
            "{ v: sync(after: 9, skip: 2, before: 1) }",
            "1 10+Some(2) Some(9)",
        ),
        (r#"{ v: search(text: "a", skip: 1) }"#, "a 10+Some(1)"),
        ("{ v: between(low: 1) }", "1..None"),
        ("{ v: between(high: 5, low: 1) }", "1..Some(5)"),
        ("{ v: guarded(first: 49) }", "49+None"),
        ("{ v: hides(first: 1) }", "1+None"),
    ] {
        assert_eq!(data(query).await, value!({ "v": expected }), "{query}");
    }
    assert_eq!(
        data(r#"{ searchLength(text: "ab", first: 1) }"#).await,
        value!({ "searchLength": 9 })
    );
}

#[tokio::test]
async fn fields_of_other_kinds() {
    assert_eq!(
        data(
            "{ shelf(id: 5) { books(first: 2) }
               shelves { many(skip: 3) }
               holder { books(first: 4, skip: 1) } }"
        )
        .await,
        value!({
            "shelf": { "books": "5: 2+None" },
            "shelves": [{ "many": "1: 10+Some(3)" }, { "many": "2: 10+Some(3)" }],
            "holder": { "books": "7: 4+Some(1)" },
        })
    );
    let schema = schema();
    let events = schema.execute_stream("subscription { numbers(first: 4, skip: 2) }");
    let events: Vec<_> = events
        .map(|it| it.into_result().unwrap().data)
        .collect()
        .await;
    assert_eq!(events, [value!({ "numbers": 2 }), value!({ "numbers": 3 })]);
}

#[tokio::test]
async fn the_values_come_from_variables() {
    let query = "query($n: Int, $m: Int = 7) { plain(first: $n, skip: $m) }";
    let with = |variables: Value| Request::new(query).variables(Variables::from_value(variables));
    for (variables, expected) in [
        // One that is left out is the default of the field.
        (value!({}), "10+Some(7)"),
        (value!({ "n": 3 }), "3+Some(7)"),
        (value!({ "n": 3, "m": null }), "3+None"),
    ] {
        assert_eq!(data(with(variables)).await, value!({ "plain": expected }));
    }
}

/// As the resolver would have them if they were its own.
#[tokio::test]
async fn an_error_is_one_of_the_argument() {
    assert_eq!(
        refused("{ plain(skip: 1, first: 101) }").await,
        r#"1:25 [Field("plain")] Failed to parse "Int": the value is 101, must be less than or equal to 100 (occurred while parsing "Paging")"#,
    );
    let query = "query($n: Int) { books: shelf(id: 1) { books(first: $n) } }";
    let request = Request::new(query).variables(Variables::from_value(value!({ "n": 200 })));
    assert_eq!(
        refused(request).await,
        r#"1:53 [Field("books"), Field("books")] Failed to parse "Int": the value is 200, must be less than or equal to 100 (occurred while parsing "Paging")"#,
    );
    // Validation knows the arguments, and nothing of the object.
    for (query, expected) in [
        (
            "{ search }",
            r#"argument "text" of type "String!" is required"#,
        ),
        ("{ plain(page: {}) }", r#"Unknown argument "page""#),
        ("{ plain(hidden: 1, first: \"a\") }", r#"argument "first""#),
        ("{ plain(offset: 1) }", r#"Unknown argument "offset""#),
    ] {
        let response = schema().execute(query).await;
        let found = response
            .errors
            .iter()
            .any(|it| it.message.contains(expected));
        assert!(found, "{query}: {:?}", response.errors);
    }
}

/// Without the validation there is no more than what is read for the resolver.
#[tokio::test]
async fn an_error_without_validation() {
    let schema = Schema::build(Query, EmptyMutation, Numbers)
        .validation_mode(ValidationMode::Fast)
        .finish()
        .unwrap();
    let before = CALLS.load(Ordering::Relaxed);
    for query in [
        "{ search(first: 3) }",
        "{ search(text: $no) }",
        "{ search(text: 3) }",
    ] {
        let response = schema.execute(query).await;
        assert_eq!(response.errors.len(), 1, "{query}: {:?}", response.errors);
        assert_eq!(response.data, Value::Null, "{query}");
    }
    assert_eq!(CALLS.load(Ordering::Relaxed), before);
}

#[tokio::test]
async fn a_guard_and_a_complexity_can_name_the_object() {
    assert_eq!(
        refused("{ guarded(first: 50) }").await,
        r#"1:3 [Field("guarded")] too many"#
    );
    let schema = Schema::build(Query, EmptyMutation, Numbers)
        .limit_complexity(20)
        .finish()
        .unwrap();
    let query = "query($n: Int) { costly(first: $n, other: 8) }";
    let run = |variables| {
        let request = Request::new(query).variables(Variables::from_value(variables));
        schema.execute(request)
    };
    // 10 + 8, 12 + 8 and 13 + 8.
    assert_eq!(run(value!({})).await.data, value!({ "costly": 18 }));
    assert_eq!(
        run(value!({ "n": 12 })).await.data,
        value!({ "costly": 20 })
    );
    let errors = run(value!({ "n": 13 })).await.errors;
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].message, "Query is too complex.");
    // What is wrong with an argument is found here as well.
    let errors = run(value!({ "n": 101 })).await.errors;
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        errors[0].locations(),
        [Pos {
            line: 1,
            column: 18
        }]
    );
}

/// The values count as they do for arguments that the resolver has itself: a list is one, and
/// so is each value in it.
#[tokio::test]
async fn the_values_are_limited() {
    #[derive(InputObject)]
    struct Lists {
        list: Vec<i32>,
    }

    struct Item;

    #[Object]
    impl Item {
        /// It waits, so all of them hold their arguments at once.
        async fn len(&self, #[graphql(flatten)] of: Lists) -> Option<usize> {
            tokio::task::yield_now().await;
            Some(of.list.len())
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn items(&self) -> Vec<Item> {
            (0..100).map(|_| Item).collect()
        }
    }

    let query = "{ items { len(list: [1, 2, 3]) } }";
    let errors = async |limit: usize| {
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .limit_input_values(limit)
            .finish()
            .unwrap();
        let response = schema.execute(query).await;
        let code = Some(ErrorCode::TooManyInputValues);
        assert!(response.errors.iter().all(|err| err.code == code));
        response.errors.len()
    };
    // The request may read one more for each item of its document.
    let spare = 100 * 4 - items(query);
    assert_eq!(errors(spare).await, 0);
    assert_eq!(errors(spare - 1).await, 1);
}

#[test]
fn a_name_that_two_arguments_have() {
    struct Before;
    #[Object]
    impl Before {
        async fn a(&self, first: i32, #[graphql(flatten)] page: Paging) -> i32 {
            first + page.first
        }
    }

    struct After;
    #[Object]
    impl After {
        async fn a(&self, #[graphql(flatten)] page: Paging, skip: i32) -> i32 {
            skip + page.first
        }
    }

    struct Twice;
    #[Object]
    impl Twice {
        async fn a(
            &self,
            #[graphql(flatten)] page: Paging,
            #[graphql(flatten)] search: Search,
        ) -> i32 {
            search.page.first + page.first
        }
    }

    // One with code for its schema, as there is a complexity.
    struct Code;
    #[Object]
    impl Code {
        #[graphql(complexity = 1)]
        async fn a(&self, #[graphql(flatten)] range: Between<i32>, low: i32) -> i32 {
            low + range.low
        }
    }

    struct CodeBefore;
    #[Object]
    impl CodeBefore {
        #[graphql(complexity = 1)]
        async fn a(&self, low: i32, #[graphql(flatten)] range: Between<i32>) -> i32 {
            low + range.low
        }
    }

    fn error(query: impl ObjectType + 'static) -> SchemaError {
        let schema = Schema::build(query, EmptyMutation, EmptySubscription).finish();
        schema.err().expect("two arguments of one name")
    }
    let duplicate = |at: &str| SchemaError::Duplicate { at: at.into() };
    assert_eq!(error(Before), duplicate("Before.a(first:)"));
    assert_eq!(error(After), duplicate("After.a(skip:)"));
    assert_eq!(error(Twice), duplicate("Twice.a(first:)"));
    assert_eq!(error(Code), duplicate("Code.a(low:)"));
    assert_eq!(error(CodeBefore), duplicate("CodeBefore.a(low:)"));
}

#[test]
fn a_oneof_object_stays_an_object() {
    #[derive(OneofObject)]
    enum By {
        Id(i32),
        Name(String),
    }

    struct Query;
    #[Object]
    impl Query {
        async fn a(&self, #[graphql(flatten)] by: By) -> String {
            match by {
                By::Id(id) => id.to_string(),
                By::Name(name) => name,
            }
        }
    }

    let error = Schema::build(Query, EmptyMutation, EmptySubscription).finish();
    let error = error.err().expect("a oneof object has one field");
    assert_eq!(
        error,
        SchemaError::FlattenedOneof {
            at: "Query.a".into(),
            ty: "By".into()
        }
    );
    assert_eq!(
        error.to_string(),
        "\"Query.a\" has the fields of \"By\" as arguments, which is a oneof input object"
    );
}
