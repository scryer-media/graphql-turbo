//! A build without the feature `resolvers` writes the same schema as one with it.
//!
//! The files `schemas/schema_only*.graphql` are what both have to write.
#![allow(unused)]

use futures_util::stream::{self, Stream};
use graphql_turbo::*;

/// What only the bodies of resolvers use. It is not there without the feature, so that a
/// body which gets to the compiler is an error.
#[cfg(feature = "resolvers")]
mod service {
    pub fn count() -> i32 {
        3
    }

    pub fn allowed() -> bool {
        true
    }

    pub enum Kind {
        Colour,
        BlackAndWhite,
    }

    pub fn trim(text: &mut String) {
        text.truncate(text.trim_end().len());
    }

    pub fn title(text: String) -> super::Title {
        super::Title(text)
    }
}

const LIMIT: i32 = 25;

fn first_page() -> i32 {
    1
}

#[TypeDirective(location = "FieldDefinition", location = "Object")]
fn audited(by: String, times: Option<i32>) {}

struct Loud;

impl CustomDirective for Loud {}

/// Says it louder.
#[Directive(location = "Field")]
fn loud(#[graphql(default = 2)] times: i32) -> impl CustomDirective {
    Loud
}

/// Which films.
#[derive(Enum, Copy, Clone, Eq, PartialEq)]
#[graphql(remote = "service::Kind")]
enum Kind {
    /// In colour.
    Colour,
    #[graphql(name = "BW", deprecation = "nobody asks")]
    BlackAndWhite,
}

struct Minutes(i32);

/// How long a film is.
#[Scalar]
impl ScalarType for Minutes {
    fn parse(value: Value) -> InputValueResult<Self> {
        Ok(Self(
            <i32 as InputType>::parse(Some(value)).map_err(InputValueError::propagate)?,
        ))
    }

    fn to_value(&self) -> Value {
        Value::from(self.0)
    }
}

/// The key of a film.
#[derive(NewType, Default)]
#[graphql(name)]
struct FilmId(i32);

#[derive(NewType)]
struct Stars(i32);

/// Where it was filmed.
#[derive(NewType)]
#[graphql(name = "Place", specified_by_url = "https://example.com/place")]
struct Location(String);

#[derive(Enum, Copy, Clone, Eq, PartialEq)]
enum Order {
    Up = 1,
    Down = -1,
}

/// How films are sorted.
#[derive(InputObject)]
struct Sort {
    order: Order,
    #[graphql(default_with = "Location(\"somewhere\".to_owned())")]
    near: Location,
    #[graphql(default = 3)]
    after: FilmId,
    #[graphql(name = "then")]
    second: Option<Box<Sort>>,
}

impl Default for Sort {
    fn default() -> Self {
        Self {
            order: Order::Down,
            near: Location("here".to_owned()),
            after: FilmId(1),
            second: None,
        }
    }
}

#[derive(OneofObject)]
enum Limit {
    First(i32),
    Last(i32),
}

#[derive(InputObject)]
struct Page {
    #[graphql(default_with = "first_page()")]
    number: i32,
    #[graphql(default_with = "LIMIT", validator(maximum = 100))]
    size: i32,
}

#[derive(InputObject)]
#[graphql(concrete(name = "FilmFilter", params(Kind)))]
struct Filter<T: InputType> {
    of: Option<T>,
    #[graphql(default = "a \"title\"", process_with = "service::trim")]
    title: String,
    #[graphql(flatten)]
    page: Page,
}

#[derive(OneofObject)]
enum FilmBy {
    Id(FilmId),
    #[graphql(validator(max_length = 40))]
    Title(String),
}

#[derive(NewType)]
struct Title(String);

/// A film.
#[derive(SimpleObject, Clone)]
#[graphql(complex, directive = audited::apply("the house".to_owned(), None))]
struct Film {
    /// Its key.
    #[graphql(guard = "Allowed", complexity = 7)]
    id: i32,
    #[graphql(
        owned,
        deprecation = "use `name`",
        derived(name = "name", into = "Title", with = "service::title")
    )]
    title: String,
    #[graphql(flatten)]
    credits: Credits,
    #[graphql(skip)]
    hidden: i32,
}

#[derive(SimpleObject, Clone)]
struct Credits {
    #[graphql(directive = audited::apply("them".to_owned(), Some(2)))]
    director: Option<&'static str>,
}

#[ComplexObject]
impl Film {
    async fn key(&self) -> i32 {
        self.id + service::count()
    }

    async fn copies(
        &self,
        #[graphql(default_with = "LIMIT * 2", desc = "At most.", validator(minimum = 1))]
        at_most: i32,
    ) -> Result<Vec<Series>> {
        let _ = service::count().min(at_most);
        Ok(Vec::new())
    }
}

#[derive(SimpleObject)]
#[graphql(complex)]
struct Series {
    id: i32,
    of: Kind,
}

#[ComplexObject]
impl Series {
    async fn key(&self) -> i32 {
        self.id
    }
}

#[derive(SimpleObject)]
#[graphql(concrete(name = "FilmList", params(Film)))]
struct List<T: OutputType> {
    items: Vec<T>,
    length: Minutes,
}

/// What has a key.
#[derive(Interface)]
#[graphql(field(name = "key", ty = "i32", desc = "The key."))]
enum Node {
    Film(Film),
    Series(Series),
}

#[derive(Union)]
enum Found {
    Film(Film),
    Series(Series),
}

struct Allowed;

#[cfg(feature = "resolvers")]
impl Guard for Allowed {
    async fn check(&self, _ctx: &Context<'_>) -> Result<()> {
        if service::allowed() {
            Ok(())
        } else {
            Err("no".into())
        }
    }
}

fn film() -> Film {
    Film {
        id: 1,
        title: "Film".to_owned(),
        credits: Credits { director: None },
        hidden: 0,
    }
}

struct Films;

/// The films.
#[Object]
impl Films {
    /// How many there are.
    #[graphql(
        guard = "Allowed",
        complexity = "service::count() as usize + child_complexity"
    )]
    async fn count(&self, of: Option<Kind>) -> i32 {
        let _ = of;
        service::count()
    }

    #[graphql(derived(name = "same_film", into = "Option<Film>"))]
    async fn film(&self, by: FilmBy) -> Option<Film> {
        let _ = (by, service::count());
        Some(film())
    }

    async fn list(&self, filter: Option<Filter<Kind>>) -> Result<List<Film>> {
        let _ = filter;
        Ok(List {
            items: vec![film()],
            length: Minutes(service::count()),
        })
    }

    // The defaults are in the schema, for which their types have to be written.
    async fn sorted(
        &self,
        #[graphql(default)] sort: Sort,
        #[graphql(default_with = "Limit::Last(5)")] limit: Limit,
        #[graphql(default_with = "Order::Up")] order: Order,
    ) -> Vec<Location> {
        let _ = (sort, limit, order, service::count());
        Vec::new()
    }

    fn stars(&self) -> Stars {
        Stars(service::count())
    }

    #[graphql(entity)]
    async fn film_by_id(&self, id: i32) -> Film {
        Film {
            id: id + service::count(),
            ..film()
        }
    }

    #[graphql(skip)]
    fn not_a_field(&self) -> i32 {
        LIMIT
    }
}

/// The scalars that come with the library.
#[derive(SimpleObject, InputObject)]
#[graphql(input_name = "ScalarsInput")]
struct Scalars {
    at: DateTime,
    day: Date,
    time: LocalTime,
    length: Duration,
    #[graphql(default_with = "Long(1 << 40)")]
    size: Long,
    key: Uuid,
    data: Bytes,
    more: Option<Json<Vec<i32>>>,
}

struct Search;

#[Object]
impl Search {
    async fn scalars(&self, of: Scalars) -> Scalars {
        let _ = service::count();
        of
    }

    async fn node(&self) -> Node {
        let _ = service::count();
        film().into()
    }

    async fn search<'a>(&'a self, _ctx: &Context<'a>, text: String) -> Vec<Found> {
        let _ = (text, service::count());
        vec![film().into()]
    }
}

#[derive(MergedObject)]
struct Query(Films, Search);

struct Mutation;

#[Object]
impl Mutation {
    async fn add(&self, #[graphql(default)] times: i32) -> Result<bool> {
        Ok(times < service::count())
    }
}

struct Counts;

#[Subscription]
impl Counts {
    async fn counts(&self, #[graphql(default = 3)] to: i32) -> impl Stream<Item = i32> {
        stream::iter(0..to.min(service::count()))
    }

    #[graphql(guard = "Allowed", complexity = 3)]
    async fn checked(&self) -> Result<impl Stream<Item = Result<i32>> + use<>> {
        Ok(stream::iter([Ok(service::count())]))
    }
}

struct Names;

#[Subscription]
impl Names {
    async fn names(&self) -> futures_util::stream::BoxStream<'static, String> {
        let _ = service::count();
        Box::pin(stream::empty())
    }
}

#[derive(MergedSubscription)]
struct Subscriptions(Counts, Names);

fn schema() -> Schema<Query, Mutation, Subscriptions> {
    Schema::build(Query(Films, Search), Mutation, Subscriptions(Counts, Names))
        .directive(loud)
        .finish()
        .unwrap()
}

#[test]
fn the_same_schema() {
    assert_eq!(schema().sdl(), include_str!("schemas/schema_only.graphql"));
    assert_eq!(
        schema().sdl_with_options(SDLExportOptions::new().federation()),
        include_str!("schemas/schema_only_federation.graphql")
    );
}

/// Introspection says the same in either mode, which the names stand for here.
#[tokio::test]
async fn introspection_works() {
    let response = schema()
        .execute(
            r#"
            query Names { ...Schema __type(name: "FilmFilter") { inputFields { name defaultValue } } }
            fragment Schema on Query {
                ... { __schema { queryType { name } mutationType { name } subscriptionType { name } } }
            }
            "#,
        )
        .await;
    assert_eq!(
        response.into_result().unwrap().data,
        value!({
            "__schema": {
                "queryType": { "name": "Query" },
                "mutationType": { "name": "Mutation" },
                "subscriptionType": { "name": "Subscriptions" },
            },
            "__type": { "inputFields": [
                { "name": "of", "defaultValue": null },
                { "name": "title", "defaultValue": "\"a \\\"title\\\"\"" },
                { "name": "number", "defaultValue": "1" },
                { "name": "size", "defaultValue": "25" },
            ] },
        })
    );
}

const EXECUTES: [&str; 7] = [
    "{ count }",
    "{ __typename }",
    "{ stars __schema { queryType { name } } }",
    "{ ...Count } fragment Count on Query { ... { count } }",
    "{ node { key } search(text: \"a\") { ... on Film { name copies { of } } } }",
    "mutation { add }",
    "mutation { __typename }",
];

#[cfg(feature = "resolvers")]
#[tokio::test]
async fn queries_are_executed() {
    for query in EXECUTES {
        let response = schema().execute(query).await;
        assert!(response.is_ok(), "{query}: {:?}", response.errors);
    }
}

#[cfg(not(feature = "resolvers"))]
#[tokio::test]
async fn everything_else_is_refused() {
    use futures_util::StreamExt;

    let refused = |query: &str, response: Response| {
        let codes: Vec<_> = response.errors.iter().map(|err| err.code).collect();
        assert_eq!(codes, [Some(ErrorCode::SchemaOnly)], "{query}");
        assert_eq!(response.data, Value::Null, "{query}");
    };
    for query in EXECUTES {
        refused(query, schema().execute(query).await);
        let streamed: Vec<_> = schema().execute_stream(query).collect().await;
        assert_eq!(streamed.len(), 1, "{query}");
        refused(query, streamed.into_iter().next().unwrap());
    }
    let query = "subscription { counts }";
    let streamed: Vec<_> = schema().execute_stream(query).collect().await;
    assert_eq!(streamed.len(), 1);
    refused(query, streamed.into_iter().next().unwrap());
}

/// More fields than there are in one tuple of the library.
#[test]
fn a_large_input_object_is_written() {
    #[derive(InputObject, Default)]
    #[rustfmt::skip]
    struct Large {
        a: i32, b: i32, c: i32, d: i32, e: i32, f: i32, g: i32, h: i32, i: i32, j: i32, k: i32,
        l: i32, m: i32, n: i32, o: i32, p: i32, q: String, r: i32, s: i32, t: i32, u: i32, v: i32,
        w: i32, x: i32, y: i32, z: i32, a1: i32, b1: i32, c1: i32, d1: i32, e1: i32, f1: i32,
        g1: Option<bool>,
    }
    let large = Large {
        p: 1,
        q: "2".to_owned(),
        f1: 3,
        g1: Some(true),
        ..Default::default()
    };
    let Value::Object(fields) = large.to_value().unwrap() else {
        panic!("not an object");
    };
    assert_eq!(fields.len(), 33);
    let given: Vec<_> = fields
        .iter()
        .filter(|(_, value)| **value != Value::from(0))
        .map(|(name, value)| format!("{name}: {value}"))
        .collect();
    assert_eq!(given, ["p: 1", "q: \"2\"", "f1: 3", "g1: true"]);
}
