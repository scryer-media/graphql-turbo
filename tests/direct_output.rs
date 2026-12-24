//! Answers are written straight to JSON, with holes for the fields that wait.
//! These check that nobody can tell.

use std::{
    collections::HashSet,
    num::NonZeroUsize,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use graphql_turbo::{
    extensions::{
        BoxFuture, Extension, ExtensionContext, ExtensionFactory, NextParseQuery, NextResolve,
        ResolveInfo,
    },
    parser::types::{ExecutableDocument, Selection},
    *,
};

/// How many notes were asked for.
#[derive(Default)]
struct Notes(AtomicUsize);

#[derive(SimpleObject, Clone)]
#[graphql(complex, getters)]
struct Place {
    id: ID,
    name: String,
    lat: f64,
    tags: Vec<String>,
    near: Option<Box<Place>>,
}

#[ComplexObject]
impl Place {
    /// Waits before it answers.
    async fn note(&self, ctx: &Context<'_>) -> String {
        if let Ok(notes) = ctx.data::<Notes>() {
            notes.0.fetch_add(1, Ordering::Relaxed);
        }
        tokio::task::yield_now().await;
        format!("note of \"{}\"", self.name)
    }

    /// Fails for one place.
    async fn stars(&self) -> Result<i32> {
        self.count_stars().await
    }

    /// The same, but the place can do without.
    async fn maybe_stars(&self) -> Result<Option<i32>> {
        self.count_stars().await.map(Some)
    }
}

impl Place {
    async fn count_stars(&self) -> Result<i32> {
        tokio::task::yield_now().await;
        if self.id.as_str() == "2" {
            return Err("no stars".into());
        }
        Ok(5)
    }

    fn new(id: &str, near: Option<Place>) -> Self {
        Self {
            id: id.into(),
            name: format!("place\n{id}"),
            lat: -9.885121999999999,
            tags: vec!["a\\b".into(), "ø\u{1}".into()],
            near: near.map(Box::new),
        }
    }
}

#[derive(SimpleObject, Clone)]
#[graphql(getters)]
struct User {
    id: ID,
    name: String,
}

#[derive(Interface, Clone)]
#[graphql(field(name = "id", ty = "&ID"), field(name = "name", ty = "&String"))]
enum Named {
    Place(Place),
    User(User),
}

#[derive(Union, Clone)]
enum Found {
    Place(Place),
    User(User),
}

struct Query;

#[Object]
impl Query {
    async fn places(&self) -> Vec<Place> {
        vec![
            Place::new("1", Some(Place::new("3", None))),
            Place::new("2", Some(Place::new("3", None))),
            Place::new("1", None),
        ]
    }

    async fn maybe_places(&self) -> Vec<Option<Place>> {
        vec![
            Some(Place::new("1", None)),
            None,
            Some(Place::new("2", None)),
        ]
    }

    async fn named(&self) -> Vec<Named> {
        vec![Place::new("1", None).into(), self.user().into()]
    }

    async fn found(&self) -> Vec<Found> {
        vec![Place::new("1", None).into(), self.user().into()]
    }

    #[graphql(complexity = "count * child_complexity")]
    async fn many(&self, count: usize) -> Vec<Place> {
        vec![Place::new("1", None); count]
    }
}

impl Query {
    fn user(&self) -> User {
        User {
            id: "1".into(),
            name: "u".into(),
        }
    }
}

struct Mutation;

#[Object]
impl Mutation {
    /// What the calls before this one left, and leaves `n`.
    async fn push(&self, ctx: &Context<'_>, n: usize) -> Vec<usize> {
        let log = ctx.data_unchecked::<Mutex<Vec<usize>>>();
        for _ in 0..(5 - n) {
            tokio::task::yield_now().await;
        }
        let mut log = log.lock().unwrap();
        log.push(n);
        log.clone()
    }
}

/// Wants to see every field, so none is written without its future.
struct Watch;

impl ExtensionFactory for Watch {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Watch)
    }
}

impl Extension for Watch {
    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move { next.run(ctx, info).await })
    }
}

fn schema() -> SchemaBuilder<Query, Mutation, EmptySubscription> {
    Schema::build(Query, Mutation, EmptySubscription)
}

fn cached() -> SchemaBuilder<Query, Mutation, EmptySubscription> {
    schema().document_cache(NonZeroUsize::new(10).unwrap())
}

fn text(response: &Response) -> String {
    let json = String::from_utf8(response.to_json()).unwrap();
    assert_eq!(json, serde_json::to_string(response).unwrap());
    // And it is the JSON of the tree of values.
    let tree = Response::new(response.data.clone().into_tree());
    let data = Response::new(response.data.clone());
    assert_eq!(data.to_json(), tree.to_json());
    assert_eq!(
        serde_json::to_string(&data).unwrap(),
        serde_json::to_string(&tree).unwrap()
    );
    json
}

const EVERYTHING: &str = "{
    places { __typename id name lat tags note near { id note ...P } }
    maybePlaces { name note }
    named { __typename id ... on User { name } ... on Place { lat } }
    found { __typename ... on Named { id } ... on Found { ... on User { name } } ...P }
}
fragment P on Place { tags near { id } }";

#[tokio::test]
async fn values_that_wait_end_up_in_their_places() {
    let response = schema().finish().execute(EVERYTHING).await;
    assert_eq!(response.errors, []);
    let place = |id: &str, note: &str, near: &str| {
        format!(
            r#"{{"__typename":"Place","id":"{id}","name":"place\n{id}","lat":-9.885121999999999,"tags":["a\\b","ø\u0001"],"note":{note},"near":{near}}}"#
        )
    };
    let note = |id: &str| format!(r#""note of \"place\n{id}\"""#);
    let near = format!(
        r#"{{"id":"3","note":{},"tags":["a\\b","ø\u0001"],"near":null}}"#,
        note("3")
    );
    let expected = [
        r#"{"data":{"places":["#,
        &place("1", &note("1"), &near),
        ",",
        &place("2", &note("2"), &near),
        ",",
        &place("1", &note("1"), "null"),
        r#"],"maybePlaces":[{"name":"place\n1","note":"#,
        &note("1"),
        r#"},null,{"name":"place\n2","note":"#,
        &note("2"),
        r#"}],"named":[{"__typename":"Place","id":"1","lat":-9.885121999999999},{"__typename":"User","id":"1","name":"u"}],"#,
        r#""found":[{"__typename":"Place","id":"1","tags":["a\\b","ø\u0001"],"near":null},{"__typename":"User","id":"1","name":"u"}]}}"#,
    ]
    .concat();
    assert_eq!(text(&response), expected);
}

#[tokio::test]
async fn an_extension_that_watches_fields_changes_nothing() {
    let direct = schema().finish().execute(EVERYTHING).await;
    let watched = schema().extension(Watch).finish().execute(EVERYTHING).await;
    assert_eq!(text(&direct), text(&watched));
}

#[tokio::test]
async fn a_field_selected_twice_is_resolved_once() {
    let schema = schema().data(Notes::default()).finish();
    let response = schema
        .execute(
            "{ places { note near { id } note ...N } }
            fragment N on Place { note near { name } }",
        )
        .await;
    assert!(text(&response).starts_with(
        r#"{"data":{"places":[{"note":"note of \"place\n1\"","near":{"id":"3","name":"place\n3"}},"#
    ));
    let notes = schema.data::<Notes>().unwrap();
    assert_eq!(notes.0.load(Ordering::Relaxed), 3);
}

#[tokio::test]
async fn errors_say_where_and_nulls_go_up() {
    let schema = schema().finish();
    let ask = async |query: &str| text(&schema.execute(query).await);
    assert_eq!(
        ask("{ places { id maybeStars } }").await,
        r#"{"errors":[{"message":"no stars","locations":[{"line":1,"column":15}],"path":["places",1,"maybeStars"]}],"data":null}"#
    );
    assert_eq!(
        ask("{ maybePlaces { id stars } }").await,
        r#"{"errors":[{"message":"no stars","locations":[{"line":1,"column":20}],"path":["maybePlaces",2,"stars"]}],"data":{"maybePlaces":[{"id":"1","stars":5},null,null]}}"#
    );
}

#[tokio::test]
async fn mutations_run_one_after_another() {
    let schema = schema().data(Mutex::new(Vec::<usize>::new())).finish();
    let response = schema
        .execute("mutation { a: push(n: 1) b: push(n: 2) c: push(n: 3) }")
        .await;
    assert_eq!(
        text(&response),
        r#"{"data":{"a":[1],"b":[1,2],"c":[1,2,3]}}"#
    );
}

#[tokio::test]
async fn a_known_query_still_follows_its_variables() {
    let schema = cached().finish();
    let query = "query A($yes: Boolean!, $no: Boolean!) { places { id @include(if: $yes) ...F } }
        query B { maybePlaces { id } }
        fragment F on Place { near @skip(if: $no) { id } name @include(if: $no) }";
    // More than are kept, and each of them more than once.
    for _ in 0..3 {
        for (yes, no) in [(true, false), (true, true), (false, true), (false, false)] {
            let ask = |schema: Schema<Query, Mutation, EmptySubscription>| async move {
                let request =
                    Request::new(query)
                        .operation_name("A")
                        .variables(Variables::from_json(
                            serde_json::json!({"yes": yes, "no": no}),
                        ));
                text(&schema.execute(request).await)
            };
            let answer = ask(schema.clone()).await;
            assert_eq!(answer, ask(self::schema().finish()).await);
            assert_eq!(answer.contains(r#"{"id":"1""#), yes);
            assert_eq!(answer.contains(r#""near""#), !no);
            assert_eq!(answer.contains(r#""name""#), no);
        }
        let b = schema
            .execute(Request::new(query).operation_name("B"))
            .await;
        assert_eq!(
            text(&b),
            r#"{"data":{"maybePlaces":[{"id":"1"},null,{"id":"2"}]}}"#
        );
        let unknown = schema
            .execute(Request::new(query).operation_name("C"))
            .await;
        assert_eq!(unknown.errors[0].message, r#"Unknown operation named "C""#);
        let unnamed = schema.execute(Request::new(query)).await;
        assert_eq!(
            unnamed.errors[0].message,
            "Operation name required in request."
        );
    }
}

#[tokio::test]
async fn a_known_query_is_still_measured_and_checked() {
    let schema = cached().limit_complexity(10).finish();
    let ask = |count: serde_json::Value| {
        let request = Request::new("query($n: Int!) { many(count: $n) { id name } }")
            .variables(Variables::from_json(serde_json::json!({ "n": count })));
        schema.execute(request)
    };
    for _ in 0..2 {
        assert_eq!(ask(2.into()).await.errors, []);
        assert_eq!(
            ask(6.into()).await.errors[0].message,
            "Query is too complex."
        );
        assert!(ask("x".into()).await.is_err());
    }
    let schema = cached().limit_depth(1).finish();
    for _ in 0..3 {
        let response = schema.execute("{ places { id } }").await;
        assert_eq!(response.errors[0].message, "Query is nested too deep.");
    }
}

/// Takes the first field out of every query.
struct Shorten;

impl ExtensionFactory for Shorten {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Shorten)
    }
}

impl Extension for Shorten {
    fn parse_query<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        query: &'a str,
        variables: &'a Variables,
        next: NextParseQuery<'a>,
    ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
        Box::pin(async move {
            let mut document = next.run(ctx, query, variables).await?;
            if query.contains("shorten") {
                for operation in match &mut Arc::make_mut(&mut document).operations {
                    parser::types::DocumentOperations::Single(operation) => vec![operation],
                    parser::types::DocumentOperations::Multiple(all) => all.values_mut().collect(),
                } {
                    let Selection::Field(field) =
                        &mut operation.node.selection_set.node.items[0].node
                    else {
                        continue;
                    };
                    field.node.selection_set.node.items.remove(0);
                }
            }
            Ok(document)
        })
    }
}

#[tokio::test]
async fn an_extension_may_change_a_known_query() {
    let schema = cached().extension(Shorten).finish();
    for _ in 0..3 {
        let response = schema
            .execute("query shorten { maybePlaces { id lat } }")
            .await;
        assert_eq!(
            text(&response),
            r#"{"data":{"maybePlaces":[{"lat":-9.885121999999999},null,{"lat":-9.885121999999999}]}}"#
        );
    }
}

/// What graphql-deduplicator does to a tree of values.
fn deflate(
    value: &mut Value,
    path: &mut Vec<String>,
    seen: &mut HashSet<(String, String, String)>,
) {
    match value {
        Value::List(items) => {
            for item in items {
                deflate(item, path, seen);
            }
        }
        Value::Object(fields) => {
            if let (Some(Value::String(typename)), Some(Value::String(id))) =
                (fields.get("__typename"), fields.get("id"))
                && !id.is_empty()
                && !seen.insert((path.join(","), typename.clone(), id.clone()))
            {
                fields.retain(|name, _| name == "__typename" || name == "id");
                return;
            }
            for (name, value) in fields.iter_mut() {
                path.push(name.to_string());
                deflate(value, path, seen);
                path.pop();
            }
        }
        _ => {}
    }
}

#[tokio::test]
async fn repeated_objects_can_be_left_out() {
    for query in [
        EVERYTHING,
        "{ places { __typename id name near { name id note __typename } } named { id __typename name } }",
        "{ places { id __typename note } again: places { note __typename id } }",
        "{ places { id: name __typename } maybePlaces { id __typename: name lat } }",
        "{ places { id name } }",
    ] {
        let mut response = schema().finish().execute(query).await;
        assert_eq!(response.errors, []);
        let mut expected = response.data.clone().into_tree();
        deflate(&mut expected, &mut Vec::new(), &mut HashSet::new());
        let Value::Rendered(rendered) = &mut response.data else {
            panic!("not written directly");
        };
        rendered.deduplicate();
        assert_eq!(text(&response), text(&Response::new(expected)), "{query}");
    }
}
