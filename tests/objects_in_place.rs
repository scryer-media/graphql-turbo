//! Objects that resolvers return are written into the object around them when
//! nothing in them has to wait. The answer is the same, and each resolver runs
//! once.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use graphql_turbo::{resolver_utils::View, *};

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
enum Unsaid {
    Leaf(Leaf),
    Slow(SlowLeaf),
}

#[derive(Clone)]
struct SlowLeaf(i32);

#[Object]
impl SlowLeaf {
    async fn id(&self) -> i32 {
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

struct Around(i32);

#[Object]
impl Around {
    async fn note(&self) -> Result<Option<i32>> {
        Err("no note".into())
    }

    async fn unsaid(&self) -> Unsaid {
        if self.0 == 3 {
            Unsaid::Slow(SlowLeaf(self.0))
        } else {
            Unsaid::Leaf(Leaf(self.0 * 2, Calls::default()))
        }
    }
}

struct Arounds;

#[Object]
impl Arounds {
    async fn all(&self) -> Vec<Around> {
        (1..=4).map(Around).collect()
    }
}

#[tokio::test]
async fn an_object_that_the_schema_does_not_tell_of() {
    let schema = Schema::new(Arounds, EmptyMutation, EmptySubscription).unwrap();
    let response = schema.execute("{ all { note unsaid { id } } }").await;
    // One for each, also where the object was begun twice.
    let paths: Vec<_> = response
        .errors
        .iter()
        .map(|err| json::to_string(err.path()).unwrap())
        .collect();
    assert_eq!(
        paths,
        [0, 1, 2, 3].map(|at| format!(r#"["all",{at},"note"]"#))
    );
    assert_eq!(
        json::to_string(&response.data).unwrap(),
        concat!(
            r#"{"all":[{"note":null,"unsaid":{"id":2}},{"note":null,"unsaid":{"id":4}},"#,
            r#"{"note":null,"unsaid":{"id":3}},{"note":null,"unsaid":{"id":8}}]}"#
        )
    );
}
