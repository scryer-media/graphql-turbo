// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Objects that resolvers return are written into the object around them when
//! nothing in them has to wait. The answer is the same, and each resolver runs
//! once.

#![cfg(feature = "resolvers")]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use graphql_turbo::{connection::EmptyFields, resolver_utils::View, *};

type Calls = Arc<AtomicUsize>;

fn call(calls: &Calls) {
    calls.fetch_add(1, Ordering::Relaxed);
}

#[derive(Clone)]
struct Leaf(i32, Calls);

/// An object with only resolvers that return at once.
#[Object]
impl Leaf {
    async fn id(&self) -> i32 {
        call(&self.1);
        self.0
    }

    async fn even(&self) -> Result<i32> {
        call(&self.1);
        if self.0 % 2 == 0 {
            Ok(self.0)
        } else {
            Err("odd".into())
        }
    }
}

#[derive(Clone)]
struct Slow(i32, Calls);

#[Object]
impl Slow {
    async fn id(&self) -> i32 {
        call(&self.1);
        tokio::task::yield_now().await;
        self.0
    }
}

#[derive(Union)]
enum Either {
    Leaf(Leaf),
    Slow(Slow),
}

/// Of the same types as `Either`.
#[derive(Interface)]
#[graphql(field(name = "id", ty = "i32"))]
enum Numbered {
    Leaf(Leaf),
    Slow(Slow),
}

#[derive(SimpleObject)]
struct Held {
    name: String,
    leaf: Leaf,
    leaves: Vec<Leaf>,
}

struct Row(i32, Calls);

#[Object]
impl Row {
    async fn number(&self) -> i32 {
        call(&self.1);
        self.0
    }

    async fn leaf(&self) -> Leaf {
        call(&self.1);
        Leaf(self.0, self.1.clone())
    }

    async fn maybe(&self) -> Option<Leaf> {
        call(&self.1);
        (self.0 != 2).then(|| Leaf(self.0, self.1.clone()))
    }

    async fn refused(&self) -> Result<Option<Leaf>> {
        call(&self.1);
        Err("refused".into())
    }

    async fn leaves(&self) -> Vec<Leaf> {
        call(&self.1);
        (0..self.0).map(|id| Leaf(id, self.1.clone())).collect()
    }

    async fn maybe_leaves(&self) -> Vec<Option<Leaf>> {
        call(&self.1);
        (0..self.0)
            .map(|id| Some(Leaf(id, self.1.clone())))
            .collect()
    }

    async fn results(&self) -> Vec<Result<Option<Leaf>>> {
        call(&self.1);
        vec![Ok(Some(Leaf(0, self.1.clone()))), Err("no item".into())]
    }

    async fn either(&self) -> Either {
        call(&self.1);
        if self.0 == 3 {
            Slow(self.0, self.1.clone()).into()
        } else {
            Leaf(self.0, self.1.clone()).into()
        }
    }

    async fn numbered(&self) -> Numbered {
        call(&self.1);
        if self.0 == 3 {
            Slow(self.0, self.1.clone()).into()
        } else {
            Leaf(self.0, self.1.clone()).into()
        }
    }

    async fn numbers(&self) -> Vec<Numbered> {
        call(&self.1);
        vec![
            Leaf(self.0, self.1.clone()).into(),
            Slow(self.0, self.1.clone()).into(),
        ]
    }

    async fn slow(&self) -> Slow {
        call(&self.1);
        Slow(self.0, self.1.clone())
    }

    async fn held(&self) -> Held {
        call(&self.1);
        Held {
            name: format!("held \"{}\"", self.0),
            leaf: Leaf(self.0, self.1.clone()),
            leaves: vec![Leaf(self.0 + 1, self.1.clone())],
        }
    }
}

struct Query(Calls);

#[Object]
impl Query {
    async fn rows(&self) -> Vec<Row> {
        (1..=4).map(|id| Row(id, self.0.clone())).collect()
    }

    async fn maybe_rows(&self) -> Vec<Option<Row>> {
        (1..=4).map(|id| Some(Row(id, self.0.clone()))).collect()
    }
}

/// The items, the errors, and how many resolvers ran in the rows. Twice, as the
/// second request finds what the first one learned of the query.
async fn run(field: &str, selections: &str) -> (Vec<String>, Vec<String>, usize) {
    let calls = Calls::default();
    let schema = Schema::build(Query(calls.clone()), EmptyMutation, EmptySubscription)
        .document_cache(DocumentCacheOptions::default())
        .finish()
        .unwrap();
    let mut before = None;
    for _ in 0..2 {
        calls.store(0, Ordering::Relaxed);
        let response = schema
            .execute(format!("{{ {field} {{ {selections} }} }}"))
            .await;
        let errors: Vec<_> = response
            .errors
            .iter()
            .map(|err| {
                let path = json::to_string(err.path()).unwrap();
                format!("{} {path}", err.message)
            })
            .collect();
        let data = json::to_string(&response.data).unwrap();
        let items = match data
            .strip_prefix(&format!("{{\"{field}\":["))
            .and_then(|data| data.strip_suffix("]}"))
        {
            Some(items) => items
                .split_inclusive("},{\"n\"")
                .map(str::to_owned)
                .collect(),
            None => vec![data],
        };
        let now = (items, errors, calls.load(Ordering::Relaxed));
        if let Some(before) = &before {
            assert_eq!(before, &now);
        }
        before = Some(now);
    }
    before.unwrap()
}

/// The four rows, each with `n` and what `rest` gives for it.
fn rows(rest: impl Fn(i32) -> String) -> Vec<String> {
    (1..=4)
        .map(|id| {
            let start = if id == 1 { "{\"n\"" } else { "" };
            let end = if id == 4 { "}" } else { "},{\"n\"" };
            format!("{start}:{id},{}{end}", rest(id))
        })
        .collect()
}

#[tokio::test]
async fn an_object() {
    let (items, errors, calls) = run("rows", "n: number leaf { id __typename } last: number").await;
    assert_eq!(
        items,
        rows(|id| format!(r#""leaf":{{"id":{id},"__typename":"Leaf"}},"last":{id}"#))
    );
    assert!(errors.is_empty());
    assert_eq!(calls, 4 * 4);
}

#[tokio::test]
async fn an_object_that_may_be_null() {
    let (items, errors, calls) = run("rows", "n: number maybe { id }").await;
    assert_eq!(
        items,
        rows(|id| if id == 2 {
            r#""maybe":null"#.to_owned()
        } else {
            format!(r#""maybe":{{"id":{id}}}"#)
        })
    );
    assert!(errors.is_empty());
    assert_eq!(calls, 4 * 2 + 3);
}

#[tokio::test]
async fn an_error_goes_up_to_what_may_be_null() {
    let (items, errors, calls) = run("rows", "n: number maybe { id even } last: number").await;
    assert_eq!(
        items,
        rows(|id| if id == 4 {
            r#""maybe":{"id":4,"even":4},"last":4"#.to_owned()
        } else {
            format!(r#""maybe":null,"last":{id}"#)
        })
    );
    assert_eq!(
        errors,
        [
            r#"odd ["rows",0,"maybe","even"]"#,
            r#"odd ["rows",2,"maybe","even"]"#
        ]
    );
    assert_eq!(calls, 4 * 3 + 3 * 2);

    let (items, errors, _) = run("maybeRows", "n: number leaf { even }").await;
    assert_eq!(
        items.concat(),
        r#"null,{"n":2,"leaf":{"even":2}},null,{"n":4,"leaf":{"even":4}}"#
    );
    assert_eq!(
        errors,
        [
            r#"odd ["maybeRows",0,"leaf","even"]"#,
            r#"odd ["maybeRows",2,"leaf","even"]"#
        ]
    );

    let (items, errors, _) = run("rows", "n: number leaf { even }").await;
    assert_eq!(items, ["null"]);
    assert_eq!(errors, [r#"odd ["rows",0,"leaf","even"]"#]);
}

#[tokio::test]
async fn a_resolver_that_fails() {
    let (items, errors, calls) = run("rows", "n: number refused { id } last: number").await;
    assert_eq!(items, rows(|id| format!(r#""refused":null,"last":{id}"#)));
    assert_eq!(
        errors,
        [0, 1, 2, 3].map(|at| format!(r#"refused ["rows",{at},"refused"]"#))
    );
    assert_eq!(calls, 4 * 3);
}

#[tokio::test]
async fn a_list_of_objects() {
    let (items, errors, calls) = run("rows", "n: number leaves { id }").await;
    assert_eq!(
        items,
        rows(|id| {
            let leaves: Vec<_> = (0..id).map(|id| format!(r#"{{"id":{id}}}"#)).collect();
            format!(r#""leaves":[{}]"#, leaves.join(","))
        })
    );
    assert!(errors.is_empty());
    assert_eq!(calls, 4 * 2 + 10);

    let (items, errors, _) = run("rows", "n: number maybeLeaves { even }").await;
    let texts = [r#"{"even":0}"#, "null", r#"{"even":2}"#, "null"];
    assert_eq!(
        items,
        rows(|id| {
            let texts = &texts[..usize::try_from(id).unwrap()];
            format!(r#""maybeLeaves":[{}]"#, texts.join(","))
        })
    );
    assert_eq!(
        errors,
        [
            r#"odd ["rows",1,"maybeLeaves",1,"even"]"#,
            r#"odd ["rows",2,"maybeLeaves",1,"even"]"#,
            r#"odd ["rows",3,"maybeLeaves",1,"even"]"#,
            r#"odd ["rows",3,"maybeLeaves",3,"even"]"#,
        ]
    );
}

#[tokio::test]
async fn an_item_that_is_an_error() {
    let (items, errors, calls) = run("rows", "n: number results { id }").await;
    assert_eq!(items, rows(|_| r#""results":[{"id":0},null]"#.to_owned()));
    assert_eq!(
        errors,
        [0, 1, 2, 3].map(|at| format!(r#"no item ["rows",{at},"results",1]"#))
    );
    assert_eq!(calls, 4 * 3);
}

#[tokio::test]
async fn one_of_the_types_waits() {
    let (items, errors, calls) = run(
        "rows",
        "n: number either { ... on Leaf { id } ... on Slow { slow: id } } last: number",
    )
    .await;
    assert_eq!(
        items,
        rows(|id| {
            let key = if id == 3 { "slow" } else { "id" };
            format!(r#""either":{{"{key}":{id}}},"last":{id}"#)
        })
    );
    assert!(errors.is_empty());
    assert_eq!(calls, 4 * 4);
}

#[tokio::test]
async fn one_of_the_members_of_an_interface_waits() {
    let (items, errors, calls) = run("rows", "n: number numbered { id } last: number").await;
    assert_eq!(
        items,
        rows(|id| format!(r#""numbered":{{"id":{id}}},"last":{id}"#))
    );
    assert!(errors.is_empty());
    assert_eq!(calls, 4 * 4);

    let (items, errors, calls) = run("rows", "n: number numbers { id } last: number").await;
    assert_eq!(
        items,
        rows(|id| format!(r#""numbers":[{{"id":{id}}},{{"id":{id}}}],"last":{id}"#))
    );
    assert!(errors.is_empty());
    assert_eq!(calls, 4 * 5);

    // Nothing in the one member that is asked for something waits.
    let (items, _, calls) = run("rows", "n: number numbered { ... on Leaf { id } }").await;
    assert_eq!(
        items,
        rows(|id| if id == 3 {
            r#""numbered":{}"#.to_owned()
        } else {
            format!(r#""numbered":{{"id":{id}}}"#)
        })
    );
    assert_eq!(calls, 4 * 2 + 3);
}

#[tokio::test]
async fn an_object_that_waits() {
    let (items, errors, calls) = run("rows", "n: number slow { id } leaf { id }").await;
    assert_eq!(
        items,
        rows(|id| format!(r#""slow":{{"id":{id}}},"leaf":{{"id":{id}}}"#))
    );
    assert!(errors.is_empty());
    assert_eq!(calls, 4 * 5);
}

#[tokio::test]
async fn a_held_object_with_resolvers() {
    let (items, errors, _) = run(
        "rows",
        "n: number held { name leaf { id } leaves { id even } }",
    )
    .await;
    assert_eq!(items, ["null"]);
    assert_eq!(errors, [r#"odd ["rows",1,"held","leaves",0,"even"]"#]);

    let (items, errors, calls) =
        run("rows", "n: number held { name leaf { id } leaves { id } }").await;
    assert_eq!(
        items,
        rows(|id| {
            let next = id + 1;
            format!(
                r#""held":{{"name":"held \"{id}\"","leaf":{{"id":{id}}},"leaves":[{{"id":{next}}}]}}"#
            )
        })
    );
    assert!(errors.is_empty());
    assert_eq!(calls, 4 * 4);
}

/// Says that it is a `Leaf`, and may be something else that has to wait.
#[derive(Clone)]
enum Unsaid {
    Leaf(Leaf),
    Slow(SlowLeaf),
}

#[derive(Clone)]
struct SlowLeaf(i32, Calls);

#[Object(name = "Leaf")]
impl SlowLeaf {
    async fn id(&self) -> i32 {
        call(&self.1);
        tokio::task::yield_now().await;
        self.0
    }
}

impl Output for Unsaid {
    fn view(&self) -> View<'_> {
        match self {
            Self::Leaf(leaf) => leaf.view(),
            Self::Slow(slow) => slow.view(),
        }
    }
}

impl OutputType for Unsaid {
    fn type_name() -> std::borrow::Cow<'static, str> {
        <Leaf as OutputType>::type_name()
    }

    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        <Leaf as OutputType>::create_type_info(registry)
    }
}

impl ObjectType for Unsaid {}

/// The same, and claims to be from the macros.
struct Untrue(Unsaid);

impl Output for Untrue {
    fn view(&self) -> View<'_> {
        self.0.view()
    }
}

impl OutputType for Untrue {
    const TYPE_REF: __private::TypeRef = <Leaf as OutputType>::TYPE_REF;

    fn type_name() -> std::borrow::Cow<'static, str> {
        <Leaf as OutputType>::type_name()
    }

    fn create_type_info(registry: &mut registry::Registry) -> registry::Text {
        <Leaf as OutputType>::create_type_info(registry)
    }
}

#[derive(Union)]
enum OneOf {
    Leaf(Unsaid),
    Row(Row),
}

#[derive(Interface)]
#[graphql(field(name = "id", ty = "i32"))]
enum Any {
    Leaf(Unsaid),
}

impl Unsaid {
    #[allow(clippy::unused_async)]
    #[expect(dead_code, reason = "only the objects are asked")]
    async fn id(&self, _: &Context<'_>) -> Result<i32> {
        Err("only the objects are asked".into())
    }
}

struct Named;

impl connection::ConnectionNameType for Named {
    fn type_name<T: OutputType>() -> String {
        "Unsaids".into()
    }
}

impl connection::EdgeNameType for Named {
    fn type_name<T: OutputType>() -> String {
        "UnsaidEdge".into()
    }
}

type Unsaids = connection::Connection<i32, Unsaid, EmptyFields, EmptyFields, Named, Named>;

struct Around(i32, Calls);

impl Around {
    fn one(&self) -> Unsaid {
        let calls = self.1.clone();
        if self.0 == 3 {
            Unsaid::Slow(SlowLeaf(self.0, calls))
        } else {
            Unsaid::Leaf(Leaf(self.0 * 2, calls))
        }
    }
}

#[Object]
impl Around {
    async fn note(&self) -> Result<Option<i32>> {
        call(&self.1);
        Err("no note".into())
    }

    async fn unsaid(&self) -> Unsaid {
        call(&self.1);
        self.one()
    }

    async fn unsaids(&self) -> Vec<Option<Unsaid>> {
        call(&self.1);
        vec![Some(self.one()), Some(self.one())]
    }

    async fn one_of(&self) -> OneOf {
        call(&self.1);
        OneOf::Leaf(self.one())
    }

    async fn any(&self) -> Any {
        call(&self.1);
        Any::Leaf(self.one())
    }

    async fn untrue(&self) -> Option<Untrue> {
        call(&self.1);
        Some(Untrue(self.one()))
    }

    async fn inner(&self) -> Self {
        call(&self.1);
        Self(self.0, self.1.clone())
    }

    async fn page(&self) -> Unsaids {
        call(&self.1);
        let mut page = connection::Connection::new(false, false);
        page.edges.push(connection::Edge::new(self.0, self.one()));
        page
    }
}

struct Arounds(Calls);

#[Object]
impl Arounds {
    async fn all(&self) -> Vec<Around> {
        (1..=4).map(|id| Around(id, self.0.clone())).collect()
    }
}

struct Change(Calls);

#[Object]
impl Change {
    async fn change(&self) -> Around {
        call(&self.0);
        Around(3, self.0.clone())
    }

    async fn change_all(&self) -> Vec<Around> {
        call(&self.0);
        (1..=4).map(|id| Around(id, self.0.clone())).collect()
    }
}

/// The data, the paths of the errors, and how many resolvers ran: the same for
/// each of three requests, of which the later ones find what the first learned.
async fn around(query: &str) -> (String, Vec<String>, usize) {
    let calls = Calls::default();
    let schema = Schema::build(
        Arounds(calls.clone()),
        Change(calls.clone()),
        EmptySubscription,
    )
    .document_cache(DocumentCacheOptions::default())
    .finish()
    .unwrap();
    let mut before = None;
    for _ in 0..3 {
        calls.store(0, Ordering::Relaxed);
        let response = schema.execute(query).await;
        let paths: Vec<_> = response
            .errors
            .iter()
            .map(|err| json::to_string(err.path()).unwrap())
            .collect();
        let data = json::to_string(&response.data).unwrap();
        let now = (data, paths, calls.load(Ordering::Relaxed));
        if let Some(before) = &before {
            assert_eq!(before, &now);
        }
        before = Some(now);
    }
    before.unwrap()
}

/// `item` for each of the four, with the number that is in its `Leaf`.
fn all_four(field: &str, item: impl Fn(i32) -> String) -> String {
    let items: Vec<_> = [2, 4, 3, 8].into_iter().map(item).collect();
    format!(r#"{{"{field}":[{}]}}"#, items.join(","))
}

#[tokio::test]
async fn an_object_that_the_schema_does_not_tell_of() {
    let notes = |field: &str| [0, 1, 2, 3].map(|at| format!(r#"["{field}",{at},"note"]"#));

    let (data, errors, calls) = around("{ all { note unsaid { id } } }").await;
    let item = |id| format!(r#"{{"note":null,"unsaid":{{"id":{id}}}}}"#);
    assert_eq!(data, all_four("all", item));
    assert_eq!(errors, notes("all"));
    assert_eq!(calls, 4 * 3);

    let (data, errors, calls) = around("{ all { note unsaids { id } } }").await;
    let item = |id| format!(r#"{{"note":null,"unsaids":[{{"id":{id}}},{{"id":{id}}}]}}"#);
    assert_eq!(data, all_four("all", item));
    assert_eq!(errors, notes("all"));
    assert_eq!(calls, 4 * 4);

    let (data, errors, calls) = around("{ all { note oneOf { ... on Leaf { id } } } }").await;
    let item = |id| format!(r#"{{"note":null,"oneOf":{{"id":{id}}}}}"#);
    assert_eq!(data, all_four("all", item));
    assert_eq!(errors, notes("all"));
    assert_eq!(calls, 4 * 3);

    let (data, errors, calls) = around("{ all { note any { id } } }").await;
    let item = |id| format!(r#"{{"note":null,"any":{{"id":{id}}}}}"#);
    assert_eq!(data, all_four("all", item));
    assert_eq!(errors, notes("all"));
    assert_eq!(calls, 4 * 3);

    let (data, errors, calls) = around("{ all { note page { edges { node { id } } } } }").await;
    let item = |id| format!(r#"{{"note":null,"page":{{"edges":[{{"node":{{"id":{id}}}}}]}}}}"#);
    assert_eq!(data, all_four("all", item));
    assert_eq!(errors, notes("all"));
    assert_eq!(calls, 4 * 3);
}

#[tokio::test]
async fn a_mutation_with_such_an_object_runs_once() {
    let (data, errors, calls) =
        around("mutation { change { note inner { note unsaid { id } } } }").await;
    assert_eq!(
        data,
        r#"{"change":{"note":null,"inner":{"note":null,"unsaid":{"id":3}}}}"#
    );
    assert_eq!(
        errors,
        [r#"["change","note"]"#, r#"["change","inner","note"]"#]
    );
    // The mutation, its two fields, two in the object in it, and `id`.
    assert_eq!(calls, 6);

    let (data, _, calls) = around("mutation { changeAll { inner { unsaid { id } } } }").await;
    let item = |id| format!(r#"{{"inner":{{"unsaid":{{"id":{id}}}}}}}"#);
    assert_eq!(data, all_four("changeAll", item));
    assert_eq!(calls, 1 + 4 * 3);
}

/// Such a type is wrong, and what waits in it is an error rather than resolved
/// again.
#[tokio::test]
async fn a_type_with_the_description_of_another_one_runs_once() {
    let (data, errors, calls) = around("{ all { inner { untrue { id } } } }").await;
    assert_eq!(calls, 4 * 3);
    if !errors.is_empty() {
        assert_eq!(errors, [r#"["all",2,"inner","untrue"]"#]);
        assert!(data.contains(r#"{"inner":{"untrue":null}}"#), "{data}");
    }
}

/// Which fields are sure to give objects of the types in the schema.
#[test]
fn hand_written_types_are_not_trusted() {
    #[derive(SimpleObject)]
    struct Pages {
        leaves: connection::Connection<i32, Leaf>,
        unsaids: Unsaids,
    }

    struct Both(Calls);

    #[Object]
    impl Both {
        async fn row(&self) -> Row {
            Row(1, self.0.clone())
        }

        async fn around(&self) -> Around {
            Around(1, self.0.clone())
        }

        async fn pages(&self) -> Option<Pages> {
            None
        }
    }

    let mut registry = registry::Registry::default();
    <Both as OutputType>::create_type_info(&mut registry);
    let sure = |ty: &str, field: &str| {
        let ty = &registry.types[ty];
        ty.field_by_name(field).unwrap().is_sure()
    };
    for field in [
        "leaf",
        "maybeLeaves",
        "results",
        "either",
        "numbered",
        "numbers",
        "held",
    ] {
        assert!(sure("Row", field), "{field}");
    }
    assert!(sure("Around", "inner"));
    for field in ["unsaid", "unsaids", "oneOf", "any"] {
        assert!(!sure("Around", field), "{field}");
    }
    assert!(sure("Pages", "leaves") && sure("LeafConnection", "edges"));
    assert!(sure("LeafConnection", "nodes") && sure("LeafEdge", "node"));
    assert!(sure("Pages", "unsaids") && sure("Unsaids", "edges"));
    assert!(!sure("Unsaids", "nodes") && !sure("UnsaidEdge", "node"));
}

/// Types that register themselves in code, for a reason each.
mod in_code {
    use super::*;

    #[derive(SimpleObject)]
    #[graphql(concrete(name = "LeafPair", params(Leaf)))]
    #[graphql(concrete(name = "UnsaidPair", params(Unsaid)))]
    struct Pair<T: OutputType> {
        first: T,
        second: Vec<T>,
    }

    /// Its name comes from the type in it.
    #[derive(SimpleObject)]
    #[graphql(name_type)]
    struct Boxed<T: OutputType> {
        value: T,
    }

    impl<T: OutputType> TypeName for Boxed<T> {
        fn type_name() -> std::borrow::Cow<'static, str> {
            format!("Boxed{}", <T as OutputType>::type_name()).into()
        }
    }

    struct Resolved<T>(T, Calls);

    #[Object(concrete(name = "ResolvedLeaf", params(Leaf)))]
    impl<T: OutputType + Clone> Resolved<T> {
        async fn value(&self) -> T {
            call(&self.1);
            self.0.clone()
        }
    }

    #[derive(Union)]
    enum Flat {
        #[graphql(flatten)]
        Either(Either),
        Pair(Pair<Leaf>),
    }

    #[derive(Union)]
    #[graphql(concrete(name = "LeafOr", params(Leaf)))]
    enum Or<T: OutputType + ObjectType> {
        One(T),
        Slow(Slow),
    }

    #[derive(Union)]
    enum FlatUnsaid {
        #[graphql(flatten)]
        OneOf(OneOf),
        Slow(Slow),
    }

    struct Label(Calls);

    #[Object]
    impl Label {
        async fn label(&self) -> &str {
            call(&self.0);
            "a label"
        }
    }

    #[derive(MergedObject)]
    struct Merged(Leaf, Label);

    #[derive(SimpleObject)]
    #[graphql(complex)]
    struct Shapes {
        id: i32,
        #[graphql(skip)]
        calls: Calls,
    }

    impl Shapes {
        fn leaf(&self) -> Leaf {
            call(&self.calls);
            Leaf(self.id, self.calls.clone())
        }
    }

    #[ComplexObject]
    impl Shapes {
        /// The error, which is `null` in what is written, has the path of its row.
        async fn note(&self) -> Result<Option<i32>> {
            call(&self.calls);
            Err("no note".into())
        }

        // This one is why the fields are not in a table.
        #[graphql(complexity = 1)]
        async fn plain(&self) -> Leaf {
            self.leaf()
        }

        async fn pair(&self) -> Pair<Leaf> {
            Pair {
                first: self.leaf(),
                second: vec![Leaf(self.id, self.calls.clone())],
            }
        }

        async fn boxed(&self) -> Boxed<Leaf> {
            Boxed { value: self.leaf() }
        }

        async fn resolved(&self) -> Resolved<Leaf> {
            Resolved(self.leaf(), self.calls.clone())
        }

        async fn flat(&self) -> Flat {
            call(&self.calls);
            match self.id {
                1 => Flat::Either(Leaf(1, self.calls.clone()).into()),
                2 => Flat::Pair(Pair {
                    first: Leaf(2, self.calls.clone()),
                    second: Vec::new(),
                }),
                id => Flat::Either(Slow(id, self.calls.clone()).into()),
            }
        }

        async fn or(&self) -> Or<Leaf> {
            match self.leaf() {
                Leaf(3, calls) => Or::Slow(Slow(3, calls)),
                leaf => Or::One(leaf),
            }
        }

        async fn merged(&self) -> Merged {
            Merged(self.leaf(), Label(self.calls.clone()))
        }

        async fn unsaid_pair(&self) -> Pair<Unsaid> {
            Pair {
                first: Unsaid::Leaf(self.leaf()),
                second: Vec::new(),
            }
        }

        async fn flat_unsaid(&self) -> FlatUnsaid {
            FlatUnsaid::OneOf(OneOf::Leaf(Unsaid::Leaf(self.leaf())))
        }
    }

    struct Query(Calls);

    #[Object]
    impl Query {
        async fn all(&self) -> Vec<Shapes> {
            (1..=3)
                .map(|id| Shapes {
                    id,
                    calls: self.0.clone(),
                })
                .collect()
        }
    }

    /// `item` for each of the three, and how many resolvers run for them together.
    async fn check(selections: &str, item: impl Fn(i32) -> String, runs: usize) {
        let calls = Calls::default();
        let schema = Schema::build(Query(calls.clone()), EmptyMutation, EmptySubscription)
            .document_cache(DocumentCacheOptions::default())
            .finish()
            .unwrap();
        for _ in 0..3 {
            calls.store(0, Ordering::Relaxed);
            let query = format!("{{ all {{ note {selections} }} }}");
            let response = schema.execute(query).await;
            let paths: Vec<_> = response
                .errors
                .iter()
                .map(|err| json::to_string(err.path()).unwrap())
                .collect();
            assert_eq!(paths, [0, 1, 2].map(|at| format!(r#"["all",{at},"note"]"#)));
            let items = [1, 2, 3].map(|id| format!(r#"{{"note":null,{}}}"#, item(id)));
            assert_eq!(
                json::to_string(&response.data).unwrap(),
                format!(r#"{{"all":[{}]}}"#, items.join(","))
            );
            assert_eq!(calls.load(Ordering::Relaxed), 3 + runs, "{selections}");
        }
    }

    #[tokio::test]
    async fn each_resolver_runs_once() {
        check(
            "plain { id }",
            |id| format!(r#""plain":{{"id":{id}}}"#),
            3 * 2,
        )
        .await;
        check(
            "pair { first { id } second { id } }",
            |id| format!(r#""pair":{{"first":{{"id":{id}}},"second":[{{"id":{id}}}]}}"#),
            3 * 3,
        )
        .await;
        check(
            "boxed { value { id } }",
            |id| format!(r#""boxed":{{"value":{{"id":{id}}}}}"#),
            3 * 2,
        )
        .await;
        check(
            "resolved { value { id } }",
            |id| format!(r#""resolved":{{"value":{{"id":{id}}}}}"#),
            3 * 3,
        )
        .await;
        check(
            "or { ... on Leaf { id } ... on Slow { id } }",
            |id| format!(r#""or":{{"id":{id}}}"#),
            3 * 2,
        )
        .await;
        check(
            "merged { label id }",
            |id| format!(r#""merged":{{"label":"a label","id":{id}}}"#),
            3 * 3,
        )
        .await;
        check(
            "unsaidPair { first { id } }",
            |id| format!(r#""unsaidPair":{{"first":{{"id":{id}}}}}"#),
            3 * 2,
        )
        .await;
        check(
            "flatUnsaid { ... on Leaf { id } }",
            |id| format!(r#""flatUnsaid":{{"id":{id}}}"#),
            3 * 2,
        )
        .await;
        check(
            "flat { __typename ... on Leaf { id } ... on LeafPair { first { id } } ... on Slow { id } }",
            |id| match id {
                1 => r#""flat":{"__typename":"Leaf","id":1}"#.to_owned(),
                2 => r#""flat":{"__typename":"LeafPair","first":{"id":2}}"#.to_owned(),
                _ => r#""flat":{"__typename":"Slow","id":3}"#.to_owned(),
            },
            3 * 2,
        )
        .await;
    }

    #[test]
    fn what_is_sure() {
        let mut registry = registry::Registry::default();
        <Query as OutputType>::create_type_info(&mut registry);
        let sure = |ty: &str, field: &str| {
            let ty = &registry.types[ty];
            ty.field_by_name(field).unwrap().is_sure()
        };
        assert!(sure("Query", "all"));
        for field in [
            "plain",
            "pair",
            "boxed",
            "resolved",
            "flat",
            "or",
            "merged",
            "unsaidPair",
        ] {
            assert!(sure("Shapes", field), "{field}");
        }
        assert!(!sure("Shapes", "flatUnsaid"));
        assert!(sure("LeafPair", "first") && sure("LeafPair", "second"));
        assert!(!sure("UnsaidPair", "first") && !sure("UnsaidPair", "second"));
        assert!(sure("ResolvedLeaf", "value"));
    }
}
