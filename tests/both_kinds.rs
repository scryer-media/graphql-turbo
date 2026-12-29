// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! One schema of Rust types and the same one made at run time: what guards, directives,
//! validators, extensions and introspection do is the same in both.

#![cfg(feature = "dynamic-schema")]

use std::sync::{Arc, Mutex};

use futures_util::{Stream, StreamExt, stream};
use graphql_turbo::{
    AnyExecutor, Context, CustomDirective, Error, ErrorExtensions, Executor, Guard,
    InputValueError, InputValueResult, Name, QueryPathNode, QueryPathSegment, Request, ResolveFut,
    Result, SDLExportOptions, ServerResult, Value,
    dynamic::{
        self, EnumItem, Field, FieldFuture, FieldValue, InputObject, InputValue, InterfaceField,
        SubscriptionField, SubscriptionFieldFuture, TypeRef,
    },
    extensions::{
        BoxFuture, Extension, ExtensionContext, ExtensionFactory, NextResolve, ResolveInfo,
    },
    validators::{max_items, max_length, maximum},
};
use tokio::task::yield_now;

struct Admin;

/// What the mutations of a request add to.
#[derive(Clone, Default)]
struct Sum(Arc<Mutex<i32>>);

fn add(ctx: &Context<'_>, n: i32) -> i32 {
    let mut sum = ctx.data_unchecked::<Sum>().0.lock().unwrap();
    *sum += n;
    *sum
}

fn is_admin(ctx: &Context<'_>) -> bool {
    ctx.data_opt::<Admin>().is_some()
}

fn admins_only(ctx: &Context<'_>) -> Result<()> {
    match is_admin(ctx) {
        true => Ok(()),
        false => Err(Error::new("admins only")),
    }
}

struct Admins;

impl Guard for Admins {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        admins_only(ctx)
    }
}

fn no_value() -> Error {
    Error::new("no value").extend_with(|_, more| {
        more.set("reason", "none");
        more.set("tries", 3);
    })
}

fn trim(text: &mut String) {
    *text = text.trim().to_owned();
}

/// The types of the schema that is made by the compiler.
mod of_types {
    use graphql_turbo::{
        Enum, InputObject, Interface, Object, OneofObject, Scalar, ScalarType, Schema,
        SchemaBuilder, SimpleObject, Subscription,
    };

    use super::*;

    #[derive(Clone, Copy, Enum, Eq, PartialEq)]
    pub enum Role {
        User,
        #[graphql(visible = "is_admin")]
        Admin,
        #[graphql(deprecation = "Use USER.")]
        Guest,
    }

    #[derive(InputObject)]
    #[graphql(validator = "in_order")]
    pub struct Range {
        #[graphql(default = 1)]
        from: i32,
        to: i32,
        #[graphql(visible = "is_admin")]
        step: Option<i32>,
    }

    fn in_order(range: &Range) -> Result<(), &'static str> {
        match range.from > range.to {
            true => Err("ends before it begins"),
            false => Ok(()),
        }
    }

    #[derive(InputObject)]
    pub struct Line {
        #[graphql(validator(list, max_length = 2))]
        words: Vec<String>,
    }

    #[derive(OneofObject)]
    pub enum By {
        Id(i32),
        Name(String),
    }

    pub struct Even(i32);

    #[Scalar(specified_by_url = "https://example.com/even")]
    impl ScalarType for Even {
        fn parse(value: Value) -> InputValueResult<Self> {
            super::even(&value)
                .map(Self)
                .map_err(InputValueError::custom)
        }

        fn to_value(&self) -> Value {
            self.0.into()
        }
    }

    pub struct User(pub i32);

    #[Object]
    impl User {
        async fn id(&self) -> i32 {
            self.0
        }

        async fn name(&self) -> String {
            format!("u{}", self.0)
        }

        async fn late(&self) -> Result<i32> {
            yield_now().await;
            super::late(self.0)
        }

        async fn friends(&self) -> Vec<User> {
            vec![User(self.0 + 1), User(self.0 + 2)]
        }
    }

    pub struct Room;

    #[Object]
    impl Room {
        async fn id(&self) -> i32 {
            7
        }

        async fn size(&self) -> i32 {
            20
        }
    }

    #[derive(Interface)]
    #[graphql(
        field(name = "id", ty = "i32"),
        field(name = "name", ty = "String", visible = "is_admin")
    )]
    pub enum Named {
        User(User),
    }

    #[derive(Interface)]
    #[graphql(field(name = "id", ty = "i32"))]
    pub enum Node {
        Named(Named),
        Room(Room),
    }

    /// Whoever is no administrator sees nothing of it.
    #[derive(SimpleObject)]
    #[graphql(visible = "is_admin")]
    pub struct Hidden {
        value: i32,
    }

    pub struct Shown;

    #[Object]
    impl Shown {
        async fn plain(
            &self,
            a: Option<i32>,
            #[graphql(visible = "is_admin")] b: Option<i32>,
        ) -> i32 {
            a.unwrap_or(0) + b.unwrap_or(0)
        }

        async fn hidden(&self) -> Hidden {
            Hidden { value: 1 }
        }
    }

    pub struct Vault;

    #[Object(guard = "Admins")]
    impl Vault {
        async fn gold(&self) -> Option<i32> {
            Some(5)
        }

        async fn silver(&self) -> i32 {
            6
        }
    }

    #[derive(SimpleObject)]
    #[graphql(cache_control(max_age = 30))]
    pub struct Cached {
        long: i32,
        #[graphql(cache_control(max_age = 5, private))]
        brief: i32,
    }

    pub struct Query;

    #[Object]
    impl Query {
        async fn number(&self, of: i32) -> Option<i32> {
            Some(of)
        }

        async fn user(&self) -> User {
            User(1)
        }

        async fn nodes(&self) -> Vec<Node> {
            vec![Named::User(User(1)).into(), Room.into()]
        }

        async fn named(&self) -> Option<Named> {
            Some(User(3).into())
        }

        async fn role(&self, #[graphql(default_with = "Role::User")] of: Role) -> Role {
            of
        }

        async fn between(&self, of: Range) -> i32 {
            of.to - of.from + of.step.unwrap_or(0)
        }

        #[graphql(guard = "Admins")]
        async fn between_for_admins(&self, of: Range) -> Option<i32> {
            Some(of.to - of.from)
        }

        async fn count(&self, #[graphql(validator(max_items = 2))] of: Vec<i32>) -> i32 {
            of.len() as i32
        }

        async fn levels(
            &self,
            #[graphql(validator(max_items = 3, list, maximum = 9))] of: Vec<Option<i32>>,
        ) -> i32 {
            of.len() as i32
        }

        async fn lines(&self, of: Vec<Line>) -> i32 {
            of.iter().map(|line| line.words.len() as i32).sum()
        }

        async fn text(
            &self,
            #[graphql(process_with = "trim", validator(max_length = 3))] of: String,
        ) -> String {
            of
        }

        async fn by(&self, of: By) -> String {
            match of {
                By::Id(id) => format!("id {id}"),
                By::Name(name) => format!("name {name}"),
            }
        }

        async fn even(&self, of: Even) -> Even {
            of
        }

        async fn fails(&self) -> Result<Option<i32>> {
            Err(no_value())
        }

        async fn shown(&self) -> Shown {
            Shown
        }

        async fn vault(&self) -> Option<Vault> {
            Some(Vault)
        }

        #[graphql(cache_control(max_age = 60))]
        async fn cached(&self) -> Cached {
            Cached { long: 1, brief: 2 }
        }

        #[graphql(deprecation = "Use number.")]
        async fn old(&self) -> Option<i32> {
            None
        }
    }

    pub struct Mutation;

    #[Object]
    impl Mutation {
        async fn add(&self, ctx: &Context<'_>, n: i32) -> Option<i32> {
            yield_now().await;
            Some(super::add(ctx, n))
        }
    }

    pub struct Events;

    #[Subscription(name = "Subscription")]
    impl Events {
        async fn groups(&self) -> impl Stream<Item = Option<Vec<User>>> + use<> {
            stream::iter(GROUPS.map(|ids| Some(ids.iter().copied().map(User).collect())))
        }
    }

    pub fn build() -> SchemaBuilder<Query, Mutation, Events> {
        Schema::build(Query, Mutation, Events)
    }
}

/// The users in each event.
const GROUPS: [&[i32]; 3] = [&[1], &[1, 2], &[3]];

fn even(value: &Value) -> Result<i32, &'static str> {
    match value {
        Value::Number(number) => match number.as_i64() {
            Some(number) if number % 2 == 0 => Ok(number as i32),
            _ => Err("it is odd"),
        },
        _ => Err("it is no number"),
    }
}

fn late(id: i32) -> Result<i32> {
    match id {
        2 => Err(no_value()),
        id => Ok(id * 10),
    }
}

/// The same schema, made at run time.
mod of_names {
    use graphql_turbo::{
        Any, CacheControl,
        dynamic::{
            Enum, Interface, Object, ObjectAccessor, ResolverContext, Scalar, Schema,
            SchemaBuilder, Subscription,
        },
    };

    use super::*;

    struct User(i32);

    fn int() -> TypeRef {
        TypeRef::named(TypeRef::INT)
    }

    fn sure(name: &str) -> TypeRef {
        TypeRef::named_nn(name)
    }

    /// A field with a value that is known.
    fn field(name: &str, ty: TypeRef, value: impl Into<Value>) -> Field {
        let value = value.into();
        Field::new(name, ty, move |_| {
            FieldFuture::from_value(Some(value.clone()))
        })
    }

    /// A field with the value of its argument `of`, once that is changed.
    fn echo(name: &str, ty: TypeRef, of: InputValue, change: fn(&Value) -> Value) -> Field {
        Field::new(name, ty, move |ctx| {
            FieldFuture::from_value(ctx.args.get("of").map(|of| change(of.as_value())))
        })
        .argument(of)
    }

    fn user(id: i32) -> FieldValue<'static> {
        FieldValue::owned_any(User(id))
    }

    fn id_of(ctx: &ResolverContext<'_>) -> i32 {
        ctx.parent_value.try_downcast_ref::<User>().unwrap().0
    }

    fn object(name: &str, ty: TypeRef, make: fn() -> FieldValue<'static>) -> Field {
        Field::new(name, ty, move |_| FieldFuture::Value(Some(make())))
    }

    fn width(range: &ObjectAccessor<'_>) -> i64 {
        let part = |name| range.get(name).and_then(|part| part.i64().ok());
        part("to").unwrap() - part("from").unwrap() + part("step").unwrap_or(0)
    }

    fn between(name: &str, ty: TypeRef) -> Field {
        Field::new(name, ty, |ctx| {
            let of = ctx.args.get("of").unwrap();
            FieldFuture::from_value(Some(width(&of.object().unwrap()).into()))
        })
        .argument(InputValue::new("of", sure("Range")))
    }

    fn cache(max_age: i32, public: bool) -> CacheControl {
        CacheControl { public, max_age }
    }

    fn query() -> Object {
        let of = |ty| InputValue::new("of", ty);
        Object::new("Query")
            .field(echo("number", int(), of(sure("Int")), Value::clone))
            .field(object("user", sure("User"), || user(1)))
            .field(object("nodes", TypeRef::named_nn_list_nn("Node"), || {
                let room = FieldValue::NULL.with_type("Room");
                FieldValue::list([user(1).with_type("User"), room])
            }))
            .field(object("named", TypeRef::named("Named"), || {
                user(3).with_type("User")
            }))
            .field(echo(
                "role",
                sure("Role"),
                of(sure("Role")).default_value(Value::Enum(Name::new("USER"))),
                Value::clone,
            ))
            .field(between("between", sure("Int")))
            .field(between("betweenForAdmins", int()).guard(admins_only))
            .field(echo(
                "count",
                sure("Int"),
                of(TypeRef::named_nn_list_nn("Int")).validator(|of: &Vec<i32>| max_items(of, 2)),
                |of| match of {
                    Value::List(items) => items.len().into(),
                    _ => Value::Null,
                },
            ))
            .field(echo(
                "levels",
                sure("Int"),
                of(TypeRef::named_list_nn("Int"))
                    .validator(|of: &Vec<Option<i32>>| max_items(of, 3))
                    .item_validator(|of: &i32| maximum(of, 9)),
                |of| match of {
                    Value::List(items) => items.len().into(),
                    _ => Value::Null,
                },
            ))
            .field(
                Field::new("lines", sure("Int"), |ctx| {
                    let lines = ctx.args.get("of").unwrap().list().unwrap();
                    let words = lines.iter().map(|line| {
                        let line = line.object().unwrap();
                        let words = line.get("words").unwrap();
                        words.list().unwrap().len()
                    });
                    FieldFuture::from_value(Some(words.sum::<usize>().into()))
                })
                .argument(of(TypeRef::named_nn_list_nn("Line"))),
            )
            .field(echo(
                "text",
                sure("String"),
                of(sure("String"))
                    .process_with(|of| {
                        if let Value::String(text) = of {
                            trim(text);
                        }
                    })
                    .validator(|of: &String| max_length(of, 3)),
                Value::clone,
            ))
            .field(echo("by", sure("String"), of(sure("By")), |of| match of {
                Value::Object(by) => match by.first().unwrap() {
                    (name, Value::String(value)) => format!("{name} {value}").into(),
                    (name, value) => format!("{name} {value}").into(),
                },
                _ => Value::Null,
            }))
            .field(echo("even", sure("Even"), of(sure("Even")), Value::clone))
            .field(Field::new("fails", int(), |_| {
                FieldFuture::new(async { Err::<Option<Value>, _>(no_value()) })
            }))
            .field(object("shown", sure("Shown"), || FieldValue::owned_any(())))
            .field(object("vault", TypeRef::named("Vault"), || {
                FieldValue::owned_any(())
            }))
            .field(
                object("cached", sure("Cached"), || FieldValue::owned_any(()))
                    .cache_control(cache(60, true)),
            )
            .field(field("old", int(), Value::Null).deprecation(Some("Use number.")))
    }

    fn objects() -> [Object; 6] {
        // The possible types of an interface are in the order of the builder, and in that of
        // their names in a schema of Rust types.
        [
            Object::new("Room")
                .implement("Node")
                .field(field("id", sure("Int"), 7))
                .field(field("size", sure("Int"), 20)),
            Object::new("User")
                .implement("Named")
                .implement("Node")
                .field(Field::new("id", sure("Int"), |ctx| {
                    FieldFuture::from_value(Some(id_of(&ctx).into()))
                }))
                .field(Field::new("name", sure("String"), |ctx| {
                    FieldFuture::from_value(Some(format!("u{}", id_of(&ctx)).into()))
                }))
                .field(Field::new("late", sure("Int"), |ctx| {
                    FieldFuture::new(async move {
                        yield_now().await;
                        late(id_of(&ctx)).map(|late| Some(Value::from(late)))
                    })
                }))
                .field(Field::new(
                    "friends",
                    TypeRef::named_nn_list_nn("User"),
                    |ctx| {
                        let id = id_of(&ctx);
                        FieldFuture::Value(Some(FieldValue::list([user(id + 1), user(id + 2)])))
                    },
                )),
            Object::new("Hidden")
                .visible(is_admin)
                .description("Whoever is no administrator sees nothing of it.")
                .field(field("value", sure("Int"), 1)),
            Object::new("Shown")
                .field(
                    Field::new("plain", sure("Int"), |ctx| {
                        let part = |name| ctx.args.get(name).and_then(|part| part.i64().ok());
                        let sum = part("a").unwrap_or(0) + part("b").unwrap_or(0);
                        FieldFuture::from_value(Some(sum.into()))
                    })
                    .argument(InputValue::new("a", int()))
                    .argument(InputValue::new("b", int()).visible(is_admin)),
                )
                .field(object("hidden", sure("Hidden"), || {
                    FieldValue::owned_any(())
                })),
            Object::new("Vault")
                .guard(admins_only)
                .field(field("gold", int(), 5))
                .field(field("silver", sure("Int"), 6)),
            Object::new("Cached")
                .cache_control(cache(30, true))
                .field(field("long", sure("Int"), 1))
                .field(field("brief", sure("Int"), 2).cache_control(cache(5, false))),
        ]
    }

    pub fn build() -> SchemaBuilder {
        let range = InputObject::new("Range")
            .field(InputValue::new("from", sure("Int")).default_value(1))
            .field(InputValue::new("to", sure("Int")))
            .field(InputValue::new("step", int()).visible(is_admin))
            .validator(|range: &Any| {
                let Value::Object(range) = &range.0 else {
                    return Ok(());
                };
                let part = |name: &str| match range.get(name) {
                    Some(Value::Number(number)) => number.as_i64(),
                    _ => None,
                };
                match part("from") > part("to") {
                    true => Err(InputValueError::custom("ends before it begins")),
                    false => Ok(()),
                }
            });
        let line = InputObject::new("Line").field(
            InputValue::new("words", TypeRef::named_nn_list_nn("String"))
                .item_validator(|word: &String| max_length(word, 2)),
        );
        let mutation = Object::new("Mutation").field(
            Field::new("add", int(), |ctx| {
                FieldFuture::new(async move {
                    yield_now().await;
                    let n = ctx.args.try_get("n")?.i64()? as i32;
                    Ok(Some(Value::from(add(&ctx, n))))
                })
            })
            .argument(InputValue::new("n", sure("Int"))),
        );
        let by = InputObject::new("By")
            .oneof()
            .field(InputValue::new("id", int()))
            .field(InputValue::new("name", TypeRef::named("String")));
        let role = Enum::new("Role")
            .item("USER")
            .item(EnumItem::new("ADMIN").visible(is_admin))
            .item(EnumItem::new("GUEST").deprecation(Some("Use USER.")));
        let id = || InterfaceField::new("id", sure("Int"));
        let named = Interface::new("Named")
            .implement("Node")
            .field(id())
            .field(InterfaceField::new("name", sure("String")).visible(is_admin));
        let groups = SubscriptionField::new("groups", TypeRef::named_nn_list("User"), |_| {
            SubscriptionFieldFuture::new(async {
                Ok(stream::iter(GROUPS.map(|ids| {
                    Ok(FieldValue::list(ids.iter().copied().map(user)))
                })))
            })
        });
        let mut builder = Schema::build("Query", Some("Mutation"), Some("Subscription"));
        for object in objects() {
            builder = builder.register(object);
        }
        builder
            .register(query())
            .register(mutation)
            .register(line)
            .register(range)
            .register(by)
            .register(role)
            .register(named)
            .register(Interface::new("Node").field(id()))
            .register(
                Scalar::new("Even")
                    .specified_by_url("https://example.com/even")
                    .validator(|value: &Value| even(value).map(drop)),
            )
            .register(Subscription::new("Subscription").field(groups))
    }
}

/// Multiplies a number.
struct Times(i64);

impl CustomDirective for Times {
    fn resolve_field<'a>(
        &'a self,
        _ctx: &'a Context<'_>,
        resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            Ok(resolve.await?.map(|value| match value {
                Value::Number(number) => (number.as_i64().unwrap() * self.0).into(),
                value => value,
            }))
        })
    }
}

#[graphql_turbo::Directive(location = "Field")]
fn times(#[graphql(validator(maximum = 9))] by: i64) -> impl CustomDirective {
    Times(by)
}

struct Plus(i64);

impl CustomDirective for Plus {
    fn resolve_field<'a>(
        &'a self,
        _ctx: &'a Context<'_>,
        resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            Ok(resolve.await?.map(|value| match value {
                Value::Number(number) => (number.as_i64().unwrap() + self.0).into(),
                value => value,
            }))
        })
    }
}

#[graphql_turbo::Directive(location = "Field")]
fn plus(n: i64) -> impl CustomDirective {
    Plus(n)
}

/// Is an error in the place of the field, which does not run.
struct Refuse;

impl CustomDirective for Refuse {
    fn resolve_field<'a>(
        &'a self,
        ctx: &'a Context<'_>,
        _resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async { Err(Error::new("refused").into_server_error(ctx.item.pos)) })
    }
}

#[graphql_turbo::Directive(location = "Field")]
fn refuse() -> impl CustomDirective {
    Refuse
}

/// The two schemas with the same settings, the one of Rust types first.
macro_rules! both {
    ($($setters:tt)*) => {
        [
            ("types", of_types::build()$($setters)*.finish().unwrap().into_any()),
            ("names", of_names::build()$($setters)*.finish().unwrap().into_any()),
        ]
    };
}

fn schemas() -> [(&'static str, AnyExecutor); 2] {
    both!(.directive(times).directive(plus).directive(refuse))
}

async fn answers(requests: impl Fn() -> Request, expected: &str) {
    for (kind, schema) in schemas() {
        let request = requests();
        let query = request.query.clone();
        let response = schema.execute(request).await;
        let written = serde_json::to_string(&response).unwrap();
        assert_eq!(written, expected, "{kind}: {query}");
    }
}

async fn check(query: &str, expected: &str) {
    answers(|| Request::new(query), expected).await;
}

async fn check_admin(query: &str, expected: &str) {
    answers(|| Request::new(query).data(Admin), expected).await;
}

/// `{"errors":[…],"data":…}` for one error in the first line.
fn failed(message: &str, column: usize, path: &str, more: &str, data: &str) -> String {
    format!(
        r#"{{"errors":[{{"message":"{message}","locations":[{{"line":1,"column":{column}}}],"path":[{path}]{more}}}],"data":{data}}}"#
    )
}

#[tokio::test]
async fn a_guard_of_an_object_is_for_each_of_its_fields() {
    check_admin(
        "{ vault { gold silver } }",
        r#"{"data":{"vault":{"gold":5,"silver":6}}}"#,
    )
    .await;
    check(
        "{ vault { gold __typename } }",
        &failed(
            "admins only",
            11,
            r#""vault","gold""#,
            "",
            r#"{"vault":{"gold":null,"__typename":"Vault"}}"#,
        ),
    )
    .await;
    check(
        "{ vault { silver } }",
        &failed(
            "admins only",
            11,
            r#""vault","silver""#,
            "",
            r#"{"vault":null}"#,
        ),
    )
    .await;
}

/// The value does not pass the check of its type, and nobody is told so.
#[tokio::test]
async fn a_guard_is_asked_before_the_arguments_are_checked() {
    const QUERY: &str = "{ betweenForAdmins(of: { from: 3, to: 2 }) }";
    const PATH: &str = r#""betweenForAdmins""#;
    const NULL: &str = r#"{"betweenForAdmins":null}"#;
    check(QUERY, &failed("admins only", 3, PATH, "", NULL)).await;
    check_admin(
        QUERY,
        &failed(
            r#"Failed to parse \"Range\": ends before it begins"#,
            24,
            PATH,
            r#","extensions":{"code":"BAD_USER_INPUT"}"#,
            NULL,
        ),
    )
    .await;
}

#[tokio::test]
async fn values_are_changed_and_checked() {
    check(
        r#"{ between(of: { to: 5 }) text(of: " abc ") count(of: [1, 2]) }"#,
        r#"{"data":{"between":4,"text":"abc","count":2}}"#,
    )
    .await;
    for (field, column, message, more) in [
        (
            "between(of: { from: 6, to: 5 })",
            15,
            r#"Failed to parse \"Range\": ends before it begins"#,
            r#""code":"BAD_USER_INPUT""#,
        ),
        (
            r#"text(of: " abcd ")"#,
            12,
            r#"Failed to parse \"String\": the string length is 4, must be less than or equal to 3"#,
            r#""code":"VALUE_TOO_LONG","actual":4,"limit":3,"unit":"BYTES""#,
        ),
        (
            "count(of: [1, 2, 3])",
            13,
            r#"Failed to parse \"[Int!]\": the value length is 3, must be less than or equal to 2"#,
            r#""code":"TOO_MANY_ITEMS","actual":3,"limit":2"#,
        ),
    ] {
        let name = field.split('(').next().unwrap();
        check(
            &format!("{{ {field} }}"),
            &failed(
                message,
                column,
                &format!("{name:?}"),
                &format!(r#","extensions":{{{more}}}"#),
                "null",
            ),
        )
        .await;
    }
}

#[tokio::test]
async fn an_error_of_an_item_says_which() {
    check(
        r#"{ levels(of: [1, null, 9]) lines(of: [{ words: ["a", "bc"] }, { words: "d" }]) }"#,
        r#"{"data":{"levels":3,"lines":3}}"#,
    )
    .await;
    const LARGE: &str =
        r#"Failed to parse \"Int\": the value is 10, must be less than or equal to 9"#;
    const LONG: &str = r#"Failed to parse \"String\": the string length is 3, must be less than or equal to 2 (occurred while parsing \"Line\") (occurred while parsing \"[Line!]\")"#;
    for (field, column, message, more) in [
        (
            "levels(of: [1, null, 10])",
            14,
            LARGE,
            r#""code":"VALUE_TOO_LARGE","actual":10,"index":2,"limit":9,"path":[2]"#,
        ),
        // One value stands for a list of it.
        (
            "levels(of: 10)",
            14,
            LARGE,
            r#""code":"VALUE_TOO_LARGE","actual":10,"index":0,"limit":9,"path":[0]"#,
        ),
        // The list is checked first.
        (
            "levels(of: [10, 1, 1, 1])",
            14,
            r#"Failed to parse \"[Int]\": the value length is 4, must be less than or equal to 3"#,
            r#""code":"TOO_MANY_ITEMS","actual":4,"limit":3"#,
        ),
        (
            r#"lines(of: [{ words: [] }, { words: ["a", "bcd"] }])"#,
            13,
            LONG,
            r#""code":"VALUE_TOO_LONG","actual":3,"index":1,"limit":2,"path":[1,"words",1],"unit":"BYTES""#,
        ),
    ] {
        let name = field.split('(').next().unwrap();
        let more = format!(r#","extensions":{{{more}}}"#);
        check(
            &format!("{{ {field} }}"),
            &failed(message, column, &format!("{name:?}"), &more, "null"),
        )
        .await;
    }
}

#[tokio::test]
async fn directives_are_around_a_mutation() {
    let run = async |query: &str, expected: &str| {
        answers(|| Request::new(query).data(Sum::default()), expected).await;
    };
    run(
        "mutation { a: add(n: 1) @times(by: 3) b: add(n: 3) @plus(n: 10) @times(by: 2) }",
        r#"{"data":{"a":3,"b":28}}"#,
    )
    .await;
    // What is refused does not run, and those after it do.
    run(
        "mutation { a: add(n: 1) @times(by: 3) b: add(n: 2) @refuse c: add(n: 3) }",
        &failed("refused", 39, r#""b""#, "", r#"{"a":3,"b":null,"c":4}"#),
    )
    .await;
    run(
        "mutation($off: Boolean = true) { a: add(n: 1) @skip(if: $off) b: add(n: 2) }",
        r#"{"data":{"b":2}}"#,
    )
    .await;
}

#[tokio::test]
async fn kinds_of_input_are_read() {
    check(
        r#"{ a: by(of: { id: 1 }) b: by(of: { name: "x" }) role c: role(of: GUEST) even(of: 4) }"#,
        r#"{"data":{"a":"id 1","b":"name x","role":"USER","c":"GUEST","even":4}}"#,
    )
    .await;
}

#[tokio::test]
async fn an_error_has_what_the_resolver_gives_it() {
    const MORE: &str = r#","extensions":{"reason":"none","tries":3}"#;
    check(
        "{ it: fails number(of: 1) }",
        &failed("no value", 3, r#""it""#, MORE, r#"{"it":null,"number":1}"#),
    )
    .await;
}

#[tokio::test]
async fn directives_are_around_the_resolver() {
    for (directives, value) in [
        ("@times(by: 3)", 6),
        ("@times(by: 3) @plus(n: 1)", 7),
        ("@plus(n: 1) @times(by: 3)", 9),
    ] {
        check(
            &format!("{{ number(of: 2) {directives} }}"),
            &format!(r#"{{"data":{{"number":{value}}}}}"#),
        )
        .await;
    }
    check(
        "query($by: Int! = 2) { user { friends @times(by: 2) { id @times(by: $by) } } }",
        r#"{"data":{"user":{"friends":[{"id":4},{"id":6}]}}}"#,
    )
    .await;
    check(
        "{ named { id ... on User @skip(if: false) { id2: id @plus(n: 4) } } }",
        r#"{"data":{"named":{"id":3,"id2":7}}}"#,
    )
    .await;
}

#[tokio::test]
async fn an_error_of_a_directive_is_that_of_the_field() {
    check(
        "{ fails @refuse number(of: 1) }",
        &failed(
            "refused",
            3,
            r#""fails""#,
            "",
            r#"{"fails":null,"number":1}"#,
        ),
    )
    .await;
    check(
        "{ named { id @refuse } }",
        &failed("refused", 11, r#""named","id""#, "", r#"{"named":null}"#),
    )
    .await;
    check(
        "{ number(of: 2) @times(by: 10) }",
        &failed(
            r#"Failed to parse \"Int\": the value is 10, must be less than or equal to 9"#,
            28,
            r#""number""#,
            r#","extensions":{"code":"VALUE_TOO_LARGE","actual":10,"limit":9}"#,
            r#"{"number":null}"#,
        ),
    )
    .await;
}

#[tokio::test]
async fn an_interface_may_be_of_another() {
    check(
        "{ nodes { __typename id ... on Named { name } ... on Room { size } ... on Node { id } } }",
        r#"{"data":{"nodes":[{"__typename":"User","id":1,"name":"u1"},{"__typename":"Room","id":7,"size":20}]}}"#,
    )
    .await;
    check(
        r#"{ __type(name: "Named") { interfaces { name } possibleTypes { name } }
             node: __type(name: "Node") { interfaces { name } possibleTypes { name } }
             user: __type(name: "User") { interfaces { name } } }"#,
        r#"{"data":{"__type":{"interfaces":[{"name":"Node"}],"possibleTypes":[{"name":"User"}]},"node":{"interfaces":[],"possibleTypes":[{"name":"Room"},{"name":"User"}]},"user":{"interfaces":[{"name":"Named"},{"name":"Node"}]}}}"#,
    )
    .await;
}

#[tokio::test]
async fn introspection_has_what_the_request_may_see() {
    const QUERY: &str = r#"{
        role: __type(name: "Role") { enumValues(includeDeprecated: true) { name } }
        range: __type(name: "Range") { inputFields { name } }
        named: __type(name: "Named") { fields { name } }
        shown: __type(name: "Shown") { fields { name args { name } } }
        hidden: __type(name: "Hidden") { name }
    }"#;
    check(
        QUERY,
        r#"{"data":{"role":{"enumValues":[{"name":"USER"},{"name":"GUEST"}]},"range":{"inputFields":[{"name":"from"},{"name":"to"}]},"named":{"fields":[{"name":"id"}]},"shown":{"fields":[{"name":"plain","args":[{"name":"a"}]}]},"hidden":null}}"#,
    )
    .await;
    check_admin(
        QUERY,
        r#"{"data":{"role":{"enumValues":[{"name":"USER"},{"name":"ADMIN"},{"name":"GUEST"}]},"range":{"inputFields":[{"name":"from"},{"name":"to"},{"name":"step"}]},"named":{"fields":[{"name":"id"},{"name":"name"}]},"shown":{"fields":[{"name":"plain","args":[{"name":"a"},{"name":"b"}]},{"name":"hidden","args":[]}]},"hidden":{"name":"Hidden"}}}"#,
    )
    .await;
    // What is not shown can be asked for: a guard is for that.
    check(
        "{ shown { plain(a: 1, b: 2) hidden { value } } }",
        r#"{"data":{"shown":{"plain":3,"hidden":{"value":1}}}}"#,
    )
    .await;
}

#[tokio::test]
async fn introspection_has_what_the_types_say() {
    check(
        r#"{
        role: __type(name: "Role") { enumValues(includeDeprecated: true) { isDeprecated deprecationReason } shown: enumValues { name } }
        range: __type(name: "Range") { isOneOf inputFields { defaultValue type { kind } } }
        by: __type(name: "By") { isOneOf }
        even: __type(name: "Even") { kind specifiedByURL }
        }"#,
        r#"{"data":{"role":{"enumValues":[{"isDeprecated":false,"deprecationReason":null},{"isDeprecated":true,"deprecationReason":"Use USER."}],"shown":[{"name":"USER"}]},"range":{"isOneOf":false,"inputFields":[{"defaultValue":"1","type":{"kind":"NON_NULL"}},{"defaultValue":null,"type":{"kind":"NON_NULL"}}]},"by":{"isOneOf":true},"even":{"kind":"SCALAR","specifiedByURL":"https://example.com/even"}}}"#,
    )
    .await;
}

#[test]
fn the_schemas_are_the_same() {
    let types = of_types::build().finish().unwrap().sdl();
    assert_eq!(types, of_names::build().finish().unwrap().sdl());
    assert!(
        types.contains("interface Named implements Node {"),
        "{types}"
    );
    assert!(
        types.contains("type User implements Named & Node {"),
        "{types}"
    );
}

#[tokio::test]
async fn a_response_may_be_cached_as_long_as_its_parts() {
    for (query, header) in [
        ("{ cached { long } }", Some("max-age=30")),
        ("{ cached { long brief } }", Some("max-age=5, private")),
        ("{ cached { long } old }", Some("no-store")),
    ] {
        for (kind, schema) in schemas() {
            let response = schema.execute(Request::new(query)).await;
            assert!(response.is_ok(), "{kind}: {query}");
            let written = response.cache_control_header();
            assert_eq!(written.as_deref(), header, "{kind}: {query}");
        }
    }
}

#[tokio::test]
async fn an_error_in_a_list_is_only_of_its_event() {
    for (kind, schema) in schemas() {
        let events = schema.execute_stream("subscription { groups { late } }".into(), None);
        let events: Vec<_> = events
            .map(|event| serde_json::to_string(&event).unwrap())
            .collect()
            .await;
        let second = failed(
            "no value",
            25,
            r#""groups",1,"late""#,
            r#","extensions":{"reason":"none","tries":3}"#,
            r#"{"groups":null}"#,
        );
        assert_eq!(
            events,
            [
                r#"{"data":{"groups":[{"late":10}]}}"#,
                &second,
                r#"{"data":{"groups":[{"late":30}]}}"#,
            ],
            "{kind}"
        );
    }
}

/// Notes what it is told of each field.
#[derive(Clone, Default)]
struct Told(Arc<Mutex<Vec<String>>>);

impl ExtensionFactory for Told {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(self.clone())
    }
}

fn path_of(node: &QueryPathNode<'_>) -> String {
    let own = match node.segment {
        QueryPathSegment::Index(index) => index.to_string(),
        QueryPathSegment::Name(name) => name.to_string(),
    };
    match node.parent {
        Some(parent) => format!("{}.{own}", path_of(parent)),
        None => own,
    }
}

impl Extension for Told {
    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move {
            let path = path_of(info.path_node);
            let (parent, name, ty) = (info.parent_type, info.name, info.return_type);
            let alias = info.alias.unwrap_or("-");
            let told = format!("{path}: {parent}.{name} {alias} {ty}");
            self.0.lock().unwrap().push(told);
            let result = next.run(ctx, info).await;
            if let Err(err) = &result {
                let told = format!("{path}: {}", err.message);
                self.0.lock().unwrap().push(told);
            }
            result
        })
    }
}

#[tokio::test]
async fn an_extension_is_told_the_same_of_each_field() {
    let told = Told::default();
    for (kind, schema) in both!(.extension(told.clone())) {
        for (query, expected) in [
            (
                "{ me: user { friends { id } } }",
                [
                    "me: Query.user me User!",
                    "me.friends: User.friends - [User!]!",
                    "me.friends.0: [User!].friends - User!",
                    "me.friends.0.id: User.id - Int!",
                    "me.friends.1: [User!].friends - User!",
                    "me.friends.1.id: User.id - Int!",
                ]
                .as_slice(),
            ),
            (
                "{ named { ... on User { it: late } } fails }",
                &[
                    "fails: Query.fails - Int",
                    "fails: no value",
                    "named: Query.named - Named",
                    "named.it: User.late it Int!",
                ],
            ),
        ] {
            schema.execute(Request::new(query)).await;
            // Those beside each other have no order.
            let mut told = std::mem::take(&mut *told.0.lock().unwrap());
            told.sort_by(|a, b| a.split(':').next().cmp(&b.split(':').next()));
            assert_eq!(told, expected, "{kind}: {query}");
        }
    }
}

/// What a subgraph says to its gateway.
mod subgraph {
    use graphql_turbo::{
        EmptyMutation, EmptySubscription, Interface, Object, Schema, SimpleObject,
    };

    use super::*;

    #[derive(SimpleObject)]
    #[graphql(tag = "people", requires_scopes = "user:read")]
    struct Person {
        id: i32,
        #[graphql(external)]
        weight: i32,
        #[graphql(requires = "weight", shareable)]
        cost: i32,
        #[graphql(override_from = "Users", requires_scopes = "user:owner")]
        owner: i32,
        #[graphql(inaccessible, tag = "internal")]
        note: Option<String>,
    }

    #[derive(SimpleObject)]
    #[graphql(unresolvable = "id", shareable, getters)]
    struct Place {
        id: i32,
    }

    #[derive(Interface)]
    #[graphql(field(name = "id", ty = "&i32", tag = "key"), tag = "places")]
    enum Located {
        Place(Place),
    }

    struct Query;

    #[Object]
    impl Query {
        #[graphql(provides = "weight")]
        async fn person(&self, #[graphql(tag = "arg")] _of: Option<i32>) -> Option<Person> {
            None
        }

        async fn located(&self) -> Option<Located> {
            None
        }

        #[graphql(entity)]
        async fn find_person(&self, id: i32) -> Option<Person> {
            let _ = id;
            None
        }
    }

    fn of_names() -> dynamic::Schema {
        let sure = || TypeRef::named_nn(TypeRef::INT);
        let none =
            |name: &str, ty: TypeRef| Field::new(name, ty, |_| FieldFuture::from_value(None));
        let person = dynamic::Object::new("Person")
            .key("id")
            .tags(["people"])
            .requires_scopes(["user:read"])
            .field(none("id", sure()))
            .field(none("weight", sure()).external())
            .field(none("cost", sure()).requires("weight").shareable())
            .field(
                none("owner", sure())
                    .override_from("Users")
                    .requires_scopes(["user:owner"]),
            )
            .field(
                none("note", TypeRef::named(TypeRef::STRING))
                    .inaccessible()
                    .tags(["internal"]),
            );
        let place = dynamic::Object::new("Place")
            .implement("Located")
            .unresolvable("id")
            .shareable()
            .field(none("id", sure()));
        let located = dynamic::Interface::new("Located")
            .tags(["places"])
            .field(InterfaceField::new("id", sure()).tags(["key"]));
        let of = InputValue::new("of", TypeRef::named(TypeRef::INT)).tags(["arg"]);
        let query = dynamic::Object::new("Query")
            .field(
                none("person", TypeRef::named("Person"))
                    .provides("weight")
                    .argument(of),
            )
            .field(none("located", TypeRef::named("Located")));
        dynamic::Schema::build("Query", None, None)
            .register(query)
            .register(person)
            .register(place)
            .register(located)
            .entity_resolver(|_| FieldFuture::from_value(None))
            .finish()
            .unwrap()
    }

    #[test]
    fn says_the_same() {
        let of_types = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        let options = || SDLExportOptions::new().federation();
        for (kind, sdl) in [
            ("types", of_types.sdl_with_options(options())),
            ("names", of_names().sdl_with_options(options())),
        ] {
            for part in [
                r#"interface Located @tag(name: "places") {
	id: Int! @tag(name: "key")
}"#,
                r#"type Person @key(fields: "id") @tag(name: "people") @requiresScopes(scopes: [["user:read"]]) {
	id: Int!
	weight: Int! @external
	cost: Int! @requires(fields: "weight") @shareable
	owner: Int! @override(from: "Users") @requiresScopes(scopes: [["user:owner"]])
	note: String @inaccessible @tag(name: "internal")
}"#,
                r#"type Place implements Located @key(fields: "id", resolvable: false) @shareable {
	id: Int!
}"#,
                r#"	person(of: Int @tag(name: "arg")): Person @provides(fields: "weight")
	located: Located
"#,
            ] {
                assert!(sdl.contains(part), "{kind}: {part}\n\n{sdl}");
            }
        }
        assert_eq!(
            of_types.sdl_with_options(options()),
            of_names().sdl_with_options(options())
        );
    }
}

/// The guard of an object is that of its fields, whatever kind of field it is.
mod guarded {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use graphql_turbo::{Interface, Object, Schema, SimpleObject, Subscription, Union};

    use super::*;

    /// How often a resolver ran for a request.
    #[derive(Clone, Default)]
    struct Ran(Arc<AtomicUsize>);

    fn ran(ctx: &Context<'_>) -> i32 {
        ctx.data_unchecked::<Ran>().0.fetch_add(1, Ordering::SeqCst);
        1
    }

    fn anyone(_: &Context<'_>) -> Result<()> {
        Ok(())
    }

    #[derive(SimpleObject)]
    #[graphql(getters)]
    struct Leaf {
        id: i32,
    }

    #[derive(Interface)]
    #[graphql(field(name = "id", ty = "&i32"))]
    enum Node {
        Leaf(Leaf),
    }

    #[derive(Union)]
    enum Thing {
        Leaf(Leaf),
    }

    #[derive(Clone)]
    struct Row;

    #[Object(guard = "Admins")]
    impl Row {
        fn cell(&self, ctx: &Context<'_>) -> Option<i32> {
            Some(ran(ctx))
        }

        async fn late(&self, ctx: &Context<'_>) -> Option<i32> {
            yield_now().await;
            Some(ran(ctx))
        }
    }

    struct Query;

    #[Object(guard = "Admins")]
    impl Query {
        fn now(&self, ctx: &Context<'_>) -> Option<i32> {
            Some(ran(ctx))
        }

        async fn waits(&self, ctx: &Context<'_>) -> Option<i32> {
            yield_now().await;
            Some(ran(ctx))
        }

        async fn argument(&self, ctx: &Context<'_>, of: i32) -> Option<i32> {
            Some(ran(ctx) * of)
        }

        async fn list(&self, ctx: &Context<'_>) -> Option<Vec<i32>> {
            Some(vec![ran(ctx)])
        }

        async fn object(&self, ctx: &Context<'_>) -> Option<Leaf> {
            Some(Leaf { id: ran(ctx) })
        }

        async fn interface(&self, ctx: &Context<'_>) -> Option<Node> {
            Some(Leaf { id: ran(ctx) }.into())
        }

        async fn union(&self, ctx: &Context<'_>) -> Option<Thing> {
            Some(Leaf { id: ran(ctx) }.into())
        }

        #[graphql(guard = "anyone")]
        async fn open(&self, ctx: &Context<'_>) -> Option<i32> {
            Some(ran(ctx))
        }

        #[graphql(guard = "anyone")]
        async fn rows(&self) -> Vec<Row> {
            vec![Row; 2]
        }

        #[graphql(entity)]
        async fn find_leaf(&self, ctx: &Context<'_>, id: i32) -> Leaf {
            Leaf { id: ran(ctx) * id }
        }
    }

    struct Mutation;

    #[Object(guard = "Admins")]
    impl Mutation {
        async fn change(&self, ctx: &Context<'_>) -> Option<i32> {
            Some(ran(ctx))
        }
    }

    struct Events;

    #[Subscription(guard = "Admins", name = "Subscription")]
    impl Events {
        async fn ticks(&self, ctx: &Context<'_>) -> impl Stream<Item = i32> + use<> {
            stream::iter([ran(ctx)])
        }

        #[graphql(guard = "anyone")]
        async fn open(&self, ctx: &Context<'_>) -> impl Stream<Item = i32> + use<> {
            stream::iter([ran(ctx)])
        }
    }

    fn of_names() -> dynamic::Schema {
        fn leaf(ctx: &Context<'_>) -> FieldValue<'static> {
            FieldValue::owned_any(ran(ctx))
        }
        let int = || TypeRef::named(TypeRef::INT);
        let sure = || TypeRef::named_nn(TypeRef::INT);
        let now = |name: &str| {
            Field::new(name, int(), |ctx| {
                FieldFuture::from_value(Some(ran(&ctx).into()))
            })
        };
        let waits = |name: &str| {
            Field::new(name, int(), |ctx| {
                FieldFuture::new(async move {
                    yield_now().await;
                    Ok(Some(Value::from(ran(&ctx))))
                })
            })
        };
        let typed = |name: &str, ty: &str| {
            Field::new(name, TypeRef::named(ty), |ctx| {
                FieldFuture::Value(Some(leaf(&ctx).with_type("Leaf")))
            })
        };
        let query = dynamic::Object::new("Query")
            .guard(admins_only)
            .field(now("now"))
            .field(waits("waits"))
            .field(
                Field::new("argument", int(), |ctx| {
                    let of = ctx.args.get("of").unwrap().i64().unwrap();
                    FieldFuture::from_value(Some((i64::from(ran(&ctx)) * of).into()))
                })
                .argument(InputValue::new("of", sure())),
            )
            .field(Field::new(
                "list",
                TypeRef::named_nn_list(TypeRef::INT),
                |ctx| FieldFuture::from_value(Some(Value::List(vec![ran(&ctx).into()]))),
            ))
            .field(Field::new("object", TypeRef::named("Leaf"), |ctx| {
                FieldFuture::Value(Some(leaf(&ctx)))
            }))
            .field(typed("interface", "Node"))
            .field(typed("union", "Thing"))
            .field(now("open").guard(anyone))
            .field(
                Field::new("rows", TypeRef::named_nn_list_nn("Row"), |_| {
                    let rows = [FieldValue::owned_any(()), FieldValue::owned_any(())];
                    FieldFuture::Value(Some(FieldValue::list(rows)))
                })
                .guard(anyone),
            );
        let ticks = |name: &str| {
            SubscriptionField::new(name, sure(), |ctx| {
                SubscriptionFieldFuture::new(async move {
                    Ok(stream::iter([Ok(Value::from(ran(&ctx)))]))
                })
            })
        };
        dynamic::Schema::build("Query", Some("Mutation"), Some("Subscription"))
            .register(query)
            .register(
                dynamic::Object::new("Row")
                    .guard(admins_only)
                    .field(now("cell"))
                    .field(waits("late")),
            )
            .register(
                dynamic::Object::new("Leaf")
                    .key("id")
                    .implement("Node")
                    .field(Field::new("id", sure(), |ctx| {
                        let id = *ctx.parent_value.try_downcast_ref::<i32>().unwrap();
                        FieldFuture::from_value(Some(id.into()))
                    })),
            )
            .register(dynamic::Interface::new("Node").field(InterfaceField::new("id", sure())))
            .register(dynamic::Union::new("Thing").possible_type("Leaf"))
            .register(
                dynamic::Object::new("Mutation")
                    .guard(admins_only)
                    .field(now("change")),
            )
            .register(
                dynamic::Subscription::new("Subscription")
                    .guard(admins_only)
                    .field(ticks("ticks"))
                    .field(ticks("open").guard(anyone)),
            )
            .entity_resolver(|ctx| {
                FieldFuture::Value(Some(FieldValue::list([leaf(&ctx).with_type("Leaf")])))
            })
            .finish()
            .unwrap()
    }

    fn schemas() -> [(&'static str, AnyExecutor); 2] {
        let of_types = Schema::new(Query, Mutation, Events).unwrap();
        [
            ("types", of_types.into_any()),
            ("names", of_names().into_any()),
        ]
    }

    /// The messages of the errors, the data and how many resolvers ran.
    async fn run(schema: &AnyExecutor, query: &str, admin: bool) -> (Vec<String>, String, usize) {
        let ran = Ran::default();
        let mut request = Request::new(query).data(ran.clone());
        if admin {
            request = request.data(Admin);
        }
        let mut events = schema.execute_stream(request, None);
        let response = events.next().await.unwrap();
        let errors = response.errors.iter().map(|err| err.message.clone());
        let data = serde_json::to_string(&response.data).unwrap();
        (errors.collect(), data, ran.0.load(Ordering::SeqCst))
    }

    #[tokio::test]
    async fn no_field_runs_if_the_guard_refuses() {
        for (query, refused, agreed) in [
            ("{ now }", r#"{"now":null}"#, r#"{"now":1}"#),
            ("{ waits }", r#"{"waits":null}"#, r#"{"waits":1}"#),
            (
                "{ argument(of: 3) }",
                r#"{"argument":null}"#,
                r#"{"argument":3}"#,
            ),
            ("{ list }", r#"{"list":null}"#, r#"{"list":[1]}"#),
            (
                "{ object { id } }",
                r#"{"object":null}"#,
                r#"{"object":{"id":1}}"#,
            ),
            (
                "{ interface { id } }",
                r#"{"interface":null}"#,
                r#"{"interface":{"id":1}}"#,
            ),
            (
                "{ union { ... on Leaf { id } } }",
                r#"{"union":null}"#,
                r#"{"union":{"id":1}}"#,
            ),
            (
                "mutation { change }",
                r#"{"change":null}"#,
                r#"{"change":1}"#,
            ),
            ("subscription { ticks }", "null", r#"{"ticks":1}"#),
        ] {
            for (kind, schema) in schemas() {
                let refused = (vec!["admins only".to_owned()], refused.to_owned(), 0);
                assert_eq!(run(&schema, query, false).await, refused, "{kind}: {query}");
                let agreed = (Vec::new(), agreed.to_owned(), 1);
                assert_eq!(run(&schema, query, true).await, agreed, "{kind}: {query}");
            }
        }
    }

    #[tokio::test]
    async fn each_object_of_a_list_is_guarded() {
        for field in ["cell", "late"] {
            let query = format!("{{ rows {{ {field} }} }}");
            let rows =
                |value| format!(r#"{{"rows":[{{"{field}":{value}}},{{"{field}":{value}}}]}}"#);
            for (kind, schema) in schemas() {
                let refused = (vec!["admins only".to_owned(); 2], rows("null"), 0);
                assert_eq!(
                    run(&schema, &query, false).await,
                    refused,
                    "{kind}: {query}"
                );
                let agreed = (Vec::new(), rows("1"), 2);
                assert_eq!(run(&schema, &query, true).await, agreed, "{kind}: {query}");
            }
        }
    }

    #[tokio::test]
    async fn a_field_with_its_own_guard_has_that_one_instead() {
        for query in ["{ open }", "subscription { open }"] {
            for (kind, schema) in schemas() {
                let agreed = (Vec::new(), r#"{"open":1}"#.to_owned(), 1);
                assert_eq!(run(&schema, query, false).await, agreed, "{kind}: {query}");
            }
        }
    }

    /// Entities are found one by one in a schema of Rust types, and all at once in one made
    /// at run time.
    #[tokio::test]
    async fn no_entity_is_found_if_the_guard_of_the_query_refuses() {
        const QUERY: &str = r#"{
            _entities(representations: [{ __typename: "Leaf", id: 1 }]) { ... on Leaf { id } }
        }"#;
        for (kind, schema) in schemas() {
            let (errors, _, count) = run(&schema, QUERY, false).await;
            assert_eq!(
                (errors, count),
                (vec!["admins only".to_owned()], 0),
                "{kind}"
            );
            let found = (Vec::new(), r#"{"_entities":[{"id":1}]}"#.to_owned(), 1);
            assert_eq!(run(&schema, QUERY, true).await, found, "{kind}");
        }
    }
}
