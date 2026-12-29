// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a resolver is told about the selections of a request, for all types and
//! for one of them.

#![cfg(feature = "resolvers")]

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use futures_util::{FutureExt, future::BoxFuture};
use graphql_turbo::*;

type Told = Arc<Mutex<Vec<String>>>;

/// The fields for the type `on`, from the fragments one by one.
fn in_fragments<'a>(
    selections: impl Iterator<Item = Selected<'a>>,
    on: &str,
    fields: &mut Vec<&'a str>,
) {
    for selected in selections {
        match selected {
            Selected::Field(field) => fields.push(field.name()),
            Selected::Fragment(fragment) => {
                let is_about = match fragment.type_condition() {
                    None => true,
                    Some("Titled" | "Found") => ["Movie", "Series"].contains(&on),
                    Some(name) => name == on,
                };
                if is_about {
                    in_fragments(fragment.selections(), on, fields);
                }
            }
        }
    }
}

/// Says for every type which of the fields are selected, in the ways to ask.
fn tell(ctx: &Context<'_>) {
    let mut told = Vec::new();
    let here = ctx.look_ahead();
    for on in [
        None,
        Some("Movie"),
        Some("Series"),
        Some("Titled"),
        Some("Nothing"),
    ] {
        let (ahead, field) = match on {
            None => (here.field("self"), ctx.field()),
            Some(on) => (here.for_type(on), ctx.field().for_type(on)),
        };
        let ahead = if on.is_none() {
            ctx.look_ahead()
        } else {
            ahead
        };
        let selected: Vec<&str> = ["title", "minutes", "director", "seasons", "studio"]
            .into_iter()
            .filter(|name| ahead.field(name).exists())
            .collect();
        // Iterating says the same as asking by name.
        let mut listed: Vec<&str> = field.selection_set().map(|field| field.name()).collect();
        let mut from_ahead: Vec<&str> = Vec::new();
        for field in ahead.selection_fields() {
            from_ahead.extend(field.selection_set().map(|field| field.name()));
        }
        assert_eq!(listed, from_ahead);
        if let Some(on @ ("Movie" | "Series")) = on {
            for field in [ctx.field(), field] {
                let mut walked = Vec::new();
                in_fragments(field.selections(), on, &mut walked);
                assert_eq!(listed, walked);
            }
        }
        listed.retain(|name| *name != "__typename");
        listed.sort_unstable();
        listed.dedup();
        let mut sorted = selected.clone();
        sorted.sort_unstable();
        assert_eq!(listed, sorted);
        told.push(format!("{}: {}", on.unwrap_or("any"), selected.join(" ")));
    }
    let all = ctx.data_unchecked::<Told>();
    *all.lock().unwrap() = told;
}

/// Both schemas are told the same, which is this.
async fn check(schemas: &[(&dyn Executing, Told)], query: &str, expected: [&str; 5]) {
    for (schema, told) in schemas {
        let response = schema.run(query).await;
        assert!(response.errors.is_empty(), "{query}: {:?}", response.errors);
        let names = ["any", "Movie", "Series", "Titled", "Nothing"];
        let expected: Vec<String> = names
            .iter()
            .zip(expected)
            .map(|(name, fields)| format!("{name}: {fields}"))
            .collect();
        assert_eq!(*told.lock().unwrap(), expected, "{query}");
    }
}

/// A schema that was made in one way or the other.
trait Executing {
    fn run<'a>(&'a self, query: &'a str) -> BoxFuture<'a, Response>;
}

impl<Q: ObjectType + 'static> Executing for Schema<Q, EmptyMutation, EmptySubscription> {
    fn run<'a>(&'a self, query: &'a str) -> BoxFuture<'a, Response> {
        self.execute(query).boxed()
    }
}

#[derive(SimpleObject)]
struct Studio {
    title: String,
}

#[derive(SimpleObject)]
#[graphql(getters)]
struct Movie {
    title: String,
    minutes: i32,
    director: String,
    studio: Option<Studio>,
}

#[derive(SimpleObject)]
#[graphql(getters)]
struct Series {
    title: String,
    minutes: i32,
    seasons: i32,
    studio: Option<Studio>,
}

#[derive(Interface)]
#[graphql(
    field(name = "title", ty = "&String"),
    field(name = "minutes", ty = "&i32"),
    field(name = "studio", ty = "&Option<Studio>")
)]
enum Titled {
    Movie(Movie),
    Series(Series),
}

#[derive(Union)]
enum Found {
    Movie(Movie),
    Series(Series),
}

struct Query;

#[Object]
impl Query {
    async fn titles(&self, ctx: &Context<'_>) -> Vec<Titled> {
        tell(ctx);
        let on = ctx.look_ahead();
        for (typed, named) in [
            (on.on::<Movie>(), "Movie"),
            (on.on::<Option<Series>>(), "Series"),
        ] {
            assert_eq!(
                typed.field("minutes").exists(),
                on.for_type(named).field("minutes").exists()
            );
        }
        vec![]
    }

    async fn found(&self, ctx: &Context<'_>) -> Vec<Found> {
        tell(ctx);
        vec![]
    }
}

fn fixed() -> (Schema<Query, EmptyMutation, EmptySubscription>, Told) {
    let told = Told::default();
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .data(told.clone())
        .finish()
        .unwrap();
    (schema, told)
}

#[cfg(feature = "dynamic-schema")]
mod dynamic {
    use futures_util::{FutureExt, future::BoxFuture};
    use graphql_turbo::dynamic::*;

    use super::{Executing, Response, Told, tell};

    impl Executing for Schema {
        fn run<'a>(&'a self, query: &'a str) -> BoxFuture<'a, Response> {
            self.execute(query).boxed()
        }
    }

    pub fn schema() -> (Schema, Told) {
        let told = Told::default();
        let object = |name: &str, own: &str| {
            let mut object = Object::new(name).implement("Titled");
            for (field, ty) in [
                ("title", TypeRef::named(TypeRef::STRING)),
                ("minutes", TypeRef::named(TypeRef::INT)),
                (own, TypeRef::named(TypeRef::STRING)),
                ("studio", TypeRef::named("Studio")),
            ] {
                object = object.field(Field::new(field, ty, |_| FieldFuture::Value(None)));
            }
            object
        };
        let studio = Object::new("Studio").field(Field::new(
            "title",
            TypeRef::named(TypeRef::STRING),
            |_| FieldFuture::Value(None),
        ));
        let titled = Interface::new("Titled")
            .field(InterfaceField::new(
                "title",
                TypeRef::named(TypeRef::STRING),
            ))
            .field(InterfaceField::new("minutes", TypeRef::named(TypeRef::INT)))
            .field(InterfaceField::new("studio", TypeRef::named("Studio")));
        let found = Union::new("Found")
            .possible_type("Movie")
            .possible_type("Series");
        let mut query = Object::new("Query");
        for (name, ty) in [("titles", "Titled"), ("found", "Found")] {
            query = query.field(Field::new(name, TypeRef::named_list(ty), |ctx| {
                tell(ctx.ctx);
                FieldFuture::Value(None)
            }));
        }
        let schema = Schema::build("Query", None, None)
            .data(told.clone())
            .register(object("Movie", "director"))
            .register(object("Series", "seasons"))
            .register(studio)
            .register(titled)
            .register(found)
            .register(query)
            .finish()
            .unwrap();
        (schema, told)
    }
}

#[tokio::test]
async fn a_field_is_selected_for_the_types_of_its_fragments() {
    let (fixed, fixed_told) = fixed();
    #[cfg(feature = "dynamic-schema")]
    let dynamic = dynamic::schema();
    let schemas: &[(&dyn Executing, Told)] = &[
        (&fixed, fixed_told),
        #[cfg(feature = "dynamic-schema")]
        (&dynamic.0, dynamic.1.clone()),
    ];

    let for_movies = ["title minutes", "title minutes", "title", "title", "title"];
    for query in [
        // An inline fragment, with and without an alias.
        "{ titles { title ... on Movie { minutes } } }",
        "{ titles { name: title ... on Movie { length: minutes } } }",
        // A fragment with a name.
        "{ titles { title ...M } } fragment M on Movie { minutes }",
        // Fragments in fragments: all of the conditions have to hold.
        "{ titles { title ... on Titled { ... on Movie { minutes } } } }",
        "{ titles { title ... on Movie { ... on Titled { minutes } } } }",
        "{ titles { title ... on Movie { ... { minutes } } } }",
        "{ titles { title ...A } } fragment A on Movie { ...B } fragment B on Titled { minutes }",
        // Directives.
        "{ titles { title ... on Movie @include(if: true) { minutes } } }",
        "{ titles { title ... on Movie { minutes seasons: minutes @skip(if: false) } } }",
        "{ titles { title ... on Movie { minutes } ... on Series @skip(if: true) { minutes } } }",
        "{ titles { title ... on Movie { minutes } ... on Series { minutes @include(if: false) } } }",
        "query($no: Boolean = false) { titles { title ... on Movie { minutes } ...S @include(if: $no) } } fragment S on Series { minutes }",
    ] {
        check(schemas, query, for_movies).await;
    }

    for (query, expected) in [
        // On the interface itself, which all of the types are.
        (
            "{ titles { ... on Titled { minutes } } }",
            ["minutes", "minutes", "minutes", "minutes", ""],
        ),
        // On each type something else.
        (
            "{ titles { ... on Movie { director minutes } ... on Series { seasons } } }",
            [
                "minutes director seasons",
                "minutes director",
                "seasons",
                "",
                "",
            ],
        ),
        // On the members of a union, and on an interface that they implement.
        (
            "{ found { ... on Movie { minutes } ... on Series { title } } }",
            ["title minutes", "minutes", "title", "", ""],
        ),
        (
            "{ found { ... on Titled { title ... on Series { minutes } } } }",
            ["title minutes", "title", "title minutes", "title", ""],
        ),
        (
            "{ found { ... on Found { ... on Movie { title } } } }",
            ["title", "title", "", "", ""],
        ),
        // Nothing but what every type has.
        ("{ titles { __typename } }", ["", "", "", "", ""]),
        // What is below a field is asked about on its own.
        (
            "{ titles { ... on Movie { studio { title } } } }",
            ["studio", "studio", "", "", ""],
        ),
    ] {
        check(schemas, query, expected).await;
    }
}

/// The type is that of the fields directly below, and not of theirs.
#[tokio::test]
async fn a_type_is_asked_for_one_level() {
    struct Query;

    #[Object]
    impl Query {
        async fn titles(&self, ctx: &Context<'_>) -> Vec<Titled> {
            let ahead = ctx.look_ahead();
            assert!(
                ahead
                    .for_type("Movie")
                    .field("studio")
                    .field("title")
                    .exists()
            );
            assert!(!ahead.for_type("Series").field("studio").exists());
            // The last type asked for counts.
            let movie = ahead.for_type("Series").for_type("Movie");
            assert!(movie.field("studio").exists());

            let fields = ahead.for_type("Series").selection_fields();
            assert!(
                !Lookahead::from(fields.into_iter().next().unwrap())
                    .field("studio")
                    .exists()
            );
            let series = ctx.field().for_type("Series");
            let movie = ctx.field().on::<Movie>();
            let both = Lookahead::try_from([series, movie].as_slice()).unwrap();
            assert!(both.field("studio").exists());
            vec![]
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = "{ titles { ... on Movie { studio { ... on Studio { title } } } } }";
    let response = schema.execute(query).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
}

struct Conditions;

#[Object]
impl Conditions {
    async fn titles(&self, ctx: &Context<'_>) -> Vec<Titled> {
        let ahead = ctx.look_ahead();
        let told = [
            ahead.type_conditions(),
            ahead.for_type("Movie").type_conditions(),
            ahead.field("studio").type_conditions(),
        ];
        *ctx.data_unchecked::<Told>().lock().unwrap() = told.map(|types| types.join(" ")).to_vec();
        vec![]
    }
}

#[tokio::test]
async fn the_types_of_the_fragments_are_told() {
    let told = Told::default();
    let schema = Schema::build(Conditions, EmptyMutation, EmptySubscription)
        .data(told.clone())
        .finish()
        .unwrap();
    for (query, expected) in [
        ("{ titles { title } }", ["", "", ""]),
        ("{ titles { ... { title } } }", ["", "", ""]),
        (
            "{ titles { ... on Series { title } ... on Movie { title } ... on Series { minutes } } }",
            ["Series Movie", "Movie", ""],
        ),
        (
            "{ titles { ...A ...A } } fragment A on Titled { ... on Movie { title } ...B } \
             fragment B on Series { title }",
            ["Titled Movie Series", "Titled Movie", ""],
        ),
        (
            "{ titles { ... on Movie @skip(if: true) { title } ... on Series { \
             studio { ... on Studio { title } } } } }",
            ["Series", "", "Studio"],
        ),
    ] {
        let response = schema.execute(query).await;
        assert!(response.errors.is_empty(), "{query}: {:?}", response.errors);
        assert_eq!(*told.lock().unwrap(), expected, "{query}");
    }
}

#[tokio::test]
async fn spreads_that_multiply_are_gone_into_once() {
    let told = Told::default();
    let schema = Schema::build(Conditions, EmptyMutation, EmptySubscription)
        .data(told.clone())
        .finish()
        .unwrap();
    // 2^12 ways to the last one.
    let mut query = "{ titles { ...F0 } }".to_owned();
    for n in 0..12 {
        let next = n + 1;
        query += &format!(" fragment F{n} on Titled {{ ...F{next} ...F{next} }}");
    }
    query += " fragment F12 on Movie { title }";
    let response = schema.execute(query).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    assert_eq!(told.lock().unwrap()[0], "Titled Movie");
}

struct Rows;

#[Object]
impl Rows {
    async fn rows(&self, count: usize) -> Vec<Row> {
        (0..count).map(|_| Row).collect()
    }
}

struct Row;

#[Object]
impl Row {
    /// The aliases of all that `x` is selected as, in the ways to ask.
    async fn child(&self, ctx: &Context<'_>) -> Option<Studio> {
        let alias = |field: SelectionField<'_>| field.alias().unwrap_or(field.name()).to_owned();
        let ahead = ctx.look_ahead();
        assert!(ahead.field("title").exists());
        let found = ahead.field("title").selection_fields();
        let field = ctx.field();
        let listed = field.selection_set();
        let told = [
            found.into_iter().map(alias).collect::<Vec<_>>().join(" "),
            listed.map(alias).collect::<Vec<_>>().join(" "),
        ];
        *ctx.data_unchecked::<Told>().lock().unwrap() = told.to_vec();
        None
    }
}

/// There are 2^14 ways to the last fragment. A field in it is there once, and before
/// what comes after the first spread that leads to it.
#[tokio::test]
async fn a_field_is_told_once_for_all_spreads_that_lead_to_it() {
    let told = Told::default();
    let schema = Schema::build(Rows, EmptyMutation, EmptySubscription)
        .data(told.clone())
        .limit_selections(250_000)
        .finish()
        .unwrap();
    let mut query =
        "{ rows(count: 2) { child { a: title ...F0 ... { ...F0 } b: title } } }".to_owned();
    for n in 0..14 {
        let next = n + 1;
        query += &format!(" fragment F{n} on Studio {{ ...F{next} f{n}: title ...F{next} }}");
    }
    query += " fragment F14 on Studio { a: title title }";
    let response = schema.execute(query).await;
    assert_eq!(response.errors, []);
    // The same alias twice is two fields of the document.
    let between = (0..14).rev().map(|n| format!("f{n} "));
    let expected = format!("a a title {}b", between.collect::<String>());
    assert_eq!(*told.lock().unwrap(), [expected.clone(), expected]);
}

/// Two fields that spread the same fragment have its fields once together.
#[tokio::test]
async fn a_fragment_of_several_fields_is_told_once() {
    struct Query;

    #[Object]
    impl Query {
        async fn titles(&self, ctx: &Context<'_>) -> Vec<Titled> {
            let studio = ctx.look_ahead().field("studio");
            assert_eq!(studio.selection_fields().len(), 2);
            let titles = studio.field("title").selection_fields();
            assert_eq!(titles.len(), 2);
            assert_eq!(titles[0].alias(), None);
            assert_eq!(titles[1].alias(), Some("b"));
            vec![]
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = "{ titles { studio { ...F } more: studio { ...F b: title } } } \
                 fragment F on Studio { title }";
    assert_eq!(schema.execute(query).await.errors, []);
}

/// Each row reads the whole selection, which has a lot of fields for a response that
/// has none of them.
#[tokio::test]
async fn what_is_looked_at_has_a_limit() {
    struct Counting;

    static ROWS: AtomicUsize = AtomicUsize::new(0);

    struct Row;

    #[Object(name = "CountedRow")]
    impl Row {
        async fn ahead(&self, ctx: &Context<'_>) -> Option<Studio> {
            ROWS.fetch_add(1, Ordering::Relaxed);
            assert!(!ctx.look_ahead().field("nothing").exists());
            None
        }

        async fn listed(&self, ctx: &Context<'_>) -> Option<Studio> {
            ROWS.fetch_add(1, Ordering::Relaxed);
            assert_eq!(ctx.field().selection_set().count(), 1000);
            None
        }

        async fn walked(&self, ctx: &Context<'_>) -> Option<Studio> {
            ROWS.fetch_add(1, Ordering::Relaxed);
            let field = ctx.field();
            let fragment = field.selections().next();
            let Some(Selected::Fragment(fragment)) = fragment else {
                panic!("no fragment");
            };
            assert_eq!(fragment.selections().count(), 1000);
            None
        }

        async fn types(&self, ctx: &Context<'_>) -> Option<Studio> {
            ROWS.fetch_add(1, Ordering::Relaxed);
            assert_eq!(ctx.look_ahead().type_conditions(), ["Studio"]);
            None
        }
    }

    #[Object]
    impl Counting {
        async fn rows(&self, count: usize) -> Vec<Row> {
            (0..count).map(|_| Row).collect()
        }
    }

    // The rest of the response is far shorter.
    let schema = Schema::build(Counting, EmptyMutation, EmptySubscription)
        .limit_response_bytes(500_000)
        .finish()
        .unwrap();
    let titles = (0..1000).map(|at| format!("t{at}: title "));
    let titles = titles.collect::<String>();
    for field in ["ahead", "listed", "walked", "types"] {
        let query = |count: usize| {
            format!(
                "{{ rows(count: {count}) {{ {field} {{ ...F }} }} }} \
                 fragment F on Studio {{ {titles} }}"
            )
        };
        assert_eq!(schema.execute(query(1000)).await.errors, [], "{field}");
        assert_eq!(ROWS.swap(0, Ordering::Relaxed), 1000);

        // 1,500 of them, after the 2^20 that do not count.
        let response = schema.execute(query(5000)).await;
        let error = serde_json::to_value(&response.errors[0]).unwrap();
        assert_eq!(
            error["extensions"],
            serde_json::json!({"code": "TOO_MANY_LOOKAHEAD_SELECTIONS", "limit": 500_000}),
            "{field}"
        );
        let rows = ROWS.swap(0, Ordering::Relaxed);
        assert!((1400..=1700).contains(&rows), "{field}: {rows}");
    }

    // A response that is too long by itself is that, whatever was looked at.
    let query = format!(
        "{{ rows(count: 1200) {{ {}: __typename listed {{ ...F }} }} }} \
         fragment F on Studio {{ {titles} }}",
        "n".repeat(500)
    );
    let error = schema.execute(query).await.errors.swap_remove(0);
    assert_eq!(error.code, Some(ErrorCode::ResponseTooLarge));
}
