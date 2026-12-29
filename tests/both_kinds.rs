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
        // The possible types of an interface are in the order of their names, and not in this
        // one.
        [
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
            Object::new("Room")
                .implement("Node")
                .field(field("id", sure("Int"), 7))
                .field(field("size", sure("Int"), 20)),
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

/// The guard of an object is for its fields, whatever kind of field it is, and also if they
/// have one of their own.
mod guarded {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use graphql_turbo::{Interface, Object, Schema, SimpleObject, Subscription, Union};

    use super::*;

    /// How often a resolver ran for a request.
    #[derive(Clone, Default)]
    struct Ran(Arc<AtomicUsize>);

    /// How often the guard of a field was asked.
    #[derive(Clone, Default)]
    struct Asked(Arc<AtomicUsize>);

    fn ran(ctx: &Context<'_>) -> i32 {
        ctx.data_unchecked::<Ran>().0.fetch_add(1, Ordering::SeqCst);
        1
    }

    fn anyone(ctx: &Context<'_>) -> Result<()> {
        let asked = ctx.data_unchecked::<Asked>();
        asked.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn nobody(ctx: &Context<'_>) -> Result<()> {
        anyone(ctx)?;
        Err("nobody".into())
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

        #[graphql(guard = "anyone")]
        fn cell_too(&self, ctx: &Context<'_>) -> Option<i32> {
            Some(ran(ctx))
        }

        #[graphql(guard = "anyone")]
        async fn late_too(&self, ctx: &Context<'_>) -> Option<i32> {
            yield_now().await;
            Some(ran(ctx))
        }
    }

    /// The same fields as those of the query, each with a guard of its own.
    struct Too;

    #[Object(guard = "Admins")]
    impl Too {
        #[graphql(guard = "anyone")]
        fn now(&self, ctx: &Context<'_>) -> Option<i32> {
            Some(ran(ctx))
        }

        #[graphql(guard = "anyone")]
        async fn waits(&self, ctx: &Context<'_>) -> Option<i32> {
            yield_now().await;
            Some(ran(ctx))
        }

        #[graphql(guard = "anyone")]
        async fn argument(&self, ctx: &Context<'_>, of: i32) -> Option<i32> {
            Some(ran(ctx) * of)
        }

        #[graphql(guard = "anyone")]
        async fn list(&self, ctx: &Context<'_>) -> Option<Vec<i32>> {
            Some(vec![ran(ctx)])
        }

        #[graphql(guard = "anyone")]
        async fn object(&self, ctx: &Context<'_>) -> Option<Leaf> {
            Some(Leaf { id: ran(ctx) })
        }

        #[graphql(guard = "anyone")]
        async fn interface(&self, ctx: &Context<'_>) -> Option<Node> {
            Some(Leaf { id: ran(ctx) }.into())
        }

        #[graphql(guard = "anyone")]
        async fn union(&self, ctx: &Context<'_>) -> Option<Thing> {
            Some(Leaf { id: ran(ctx) }.into())
        }

        #[graphql(guard = "nobody")]
        async fn never(&self, ctx: &Context<'_>) -> Option<i32> {
            Some(ran(ctx))
        }
    }

    struct Query;

    #[Object(guard = "Admins")]
    impl Query {
        #[graphql(skip_object_guard)]
        async fn too(&self) -> Too {
            Too
        }

        #[graphql(skip_object_guard)]
        async fn free(&self, ctx: &Context<'_>) -> Option<i32> {
            Some(ran(ctx))
        }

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

        #[graphql(skip_object_guard, guard = "anyone")]
        async fn open(&self, ctx: &Context<'_>) -> Option<i32> {
            Some(ran(ctx))
        }

        #[graphql(skip_object_guard)]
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

        #[graphql(guard = "anyone")]
        async fn change_too(&self, ctx: &Context<'_>) -> Option<i32> {
            Some(ran(ctx))
        }

        #[graphql(skip_object_guard)]
        async fn free(&self, ctx: &Context<'_>) -> Option<i32> {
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
        async fn ticks_too(&self, ctx: &Context<'_>) -> impl Stream<Item = i32> + use<> {
            stream::iter([ran(ctx)])
        }

        #[graphql(skip_object_guard, guard = "anyone")]
        async fn open(&self, ctx: &Context<'_>) -> impl Stream<Item = i32> + use<> {
            stream::iter([ran(ctx)])
        }

        #[graphql(skip_object_guard)]
        async fn free(&self, ctx: &Context<'_>) -> impl Stream<Item = i32> + use<> {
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
        let fields = || {
            [
                now("now"),
                waits("waits"),
                Field::new("argument", int(), |ctx| {
                    let of = ctx.args.get("of").unwrap().i64().unwrap();
                    FieldFuture::from_value(Some((i64::from(ran(&ctx)) * of).into()))
                })
                .argument(InputValue::new("of", sure())),
                Field::new("list", TypeRef::named_nn_list(TypeRef::INT), |ctx| {
                    FieldFuture::from_value(Some(Value::List(vec![ran(&ctx).into()])))
                }),
                Field::new("object", TypeRef::named("Leaf"), |ctx| {
                    FieldFuture::Value(Some(leaf(&ctx)))
                }),
                typed("interface", "Node"),
                typed("union", "Thing"),
            ]
        };
        let object = |name: &str| dynamic::Object::new(name).guard(admins_only);
        let too = (fields().into_iter())
            .fold(object("Too"), |too, field| too.field(field.guard(anyone)))
            .field(now("never").guard(nobody));
        let query = (fields().into_iter())
            .fold(object("Query"), dynamic::Object::field)
            .field(
                Field::new("too", TypeRef::named_nn("Too"), |_| {
                    FieldFuture::Value(Some(FieldValue::owned_any(())))
                })
                .skip_object_guard(),
            )
            .field(now("free").skip_object_guard())
            .field(now("open").guard(anyone).skip_object_guard())
            .field(
                Field::new("rows", TypeRef::named_nn_list_nn("Row"), |_| {
                    let rows = [FieldValue::owned_any(()), FieldValue::owned_any(())];
                    FieldFuture::Value(Some(FieldValue::list(rows)))
                })
                .skip_object_guard(),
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
            .register(too)
            .register(
                object("Row")
                    .field(now("cell"))
                    .field(waits("late"))
                    .field(now("cellToo").guard(anyone))
                    .field(waits("lateToo").guard(anyone)),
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
                object("Mutation")
                    .field(now("change"))
                    .field(now("changeToo").guard(anyone))
                    .field(now("free").skip_object_guard()),
            )
            .register(
                dynamic::Subscription::new("Subscription")
                    .guard(admins_only)
                    .field(ticks("ticks"))
                    .field(ticks("ticksToo").guard(anyone))
                    .field(ticks("open").guard(anyone).skip_object_guard())
                    .field(ticks("free").skip_object_guard()),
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
        let (errors, data, ran, _) = run_and_count(schema, query, admin).await;
        (errors, data, ran)
    }

    /// The same, and how often the guards of fields were asked.
    async fn run_and_count(
        schema: &AnyExecutor,
        query: &str,
        admin: bool,
    ) -> (Vec<String>, String, usize, usize) {
        let (ran, asked) = (Ran::default(), Asked::default());
        let mut request = Request::new(query).data(ran.clone()).data(asked.clone());
        if admin {
            request = request.data(Admin);
        }
        let mut events = schema.execute_stream(request, None);
        let response = events.next().await.unwrap();
        let errors = response.errors.iter().map(|err| err.message.clone());
        let data = serde_json::to_string(&response.data).unwrap();
        (
            errors.collect(),
            data,
            ran.0.load(Ordering::SeqCst),
            asked.0.load(Ordering::SeqCst),
        )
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
        for field in ["cell", "late", "cellToo", "lateToo"] {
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

    /// The guard of the field lets anyone through, and that of the object does not. It
    /// refuses first, so the other one is not asked.
    #[tokio::test]
    async fn the_guard_of_a_field_does_not_replace_that_of_its_object() {
        for (query, refused, agreed) in [
            (
                "{ too { now } }",
                r#"{"too":{"now":null}}"#,
                r#"{"too":{"now":1}}"#,
            ),
            (
                "{ too { waits } }",
                r#"{"too":{"waits":null}}"#,
                r#"{"too":{"waits":1}}"#,
            ),
            (
                "{ too { argument(of: 3) } }",
                r#"{"too":{"argument":null}}"#,
                r#"{"too":{"argument":3}}"#,
            ),
            (
                "{ too { list } }",
                r#"{"too":{"list":null}}"#,
                r#"{"too":{"list":[1]}}"#,
            ),
            (
                "{ too { object { id } } }",
                r#"{"too":{"object":null}}"#,
                r#"{"too":{"object":{"id":1}}}"#,
            ),
            (
                "{ too { interface { id } } }",
                r#"{"too":{"interface":null}}"#,
                r#"{"too":{"interface":{"id":1}}}"#,
            ),
            (
                "{ too { union { ... on Leaf { id } } } }",
                r#"{"too":{"union":null}}"#,
                r#"{"too":{"union":{"id":1}}}"#,
            ),
            (
                "mutation { changeToo }",
                r#"{"changeToo":null}"#,
                r#"{"changeToo":1}"#,
            ),
            ("subscription { ticksToo }", "null", r#"{"ticksToo":1}"#),
        ] {
            for (kind, schema) in schemas() {
                let refused = (vec!["admins only".to_owned()], refused.to_owned(), 0, 0);
                let found = run_and_count(&schema, query, false).await;
                assert_eq!(found, refused, "{kind}: {query}");
                let agreed = (Vec::new(), agreed.to_owned(), 1, 1);
                let found = run_and_count(&schema, query, true).await;
                assert_eq!(found, agreed, "{kind}: {query}");
            }
        }
    }

    #[tokio::test]
    async fn the_error_is_that_of_the_first_guard_that_refuses() {
        for (admin, message, asked) in [(false, "admins only", 0), (true, "nobody", 1)] {
            for (kind, schema) in schemas() {
                let found = run_and_count(&schema, "{ too { never } }", admin).await;
                let data = r#"{"too":{"never":null}}"#.to_owned();
                assert_eq!(found, (vec![message.to_owned()], data, 0, asked), "{kind}");
            }
        }
    }

    #[tokio::test]
    async fn a_field_can_skip_the_guard_of_its_object() {
        for (query, data, asked) in [
            ("{ free }", r#"{"free":1}"#, 0),
            ("{ open }", r#"{"open":1}"#, 1),
            ("mutation { free }", r#"{"free":1}"#, 0),
            ("subscription { free }", r#"{"free":1}"#, 0),
            ("subscription { open }", r#"{"open":1}"#, 1),
        ] {
            for (kind, schema) in schemas() {
                let agreed = (Vec::new(), data.to_owned(), 1, asked);
                let found = run_and_count(&schema, query, false).await;
                assert_eq!(found, agreed, "{kind}: {query}");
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

/// What validators say of a value, and that nothing says one that is secret.
mod values {
    use graphql_turbo::{
        CustomValidator, EmptyMutation, EmptySubscription, Enum, InputObject, Object, Schema,
        Variables,
        validators::{
            chars_max_length, chars_min_length, max_items, max_length, maximum, min_items,
            min_length, minimum, multiple_of,
        },
        value,
    };

    use super::*;

    /// A number that has to be even, with a code of its own.
    #[derive(Clone, Copy)]
    struct IsEven;

    impl CustomValidator<i32> for IsEven {
        fn check(&self, value: &i32) -> Result<(), InputValueError<i32>> {
            match value % 2 {
                0 => Ok(()),
                _ => Err(InputValueError::custom("it is odd").with_extension("code", 99)),
            }
        }
    }

    #[derive(Clone, Copy, Enum, Eq, PartialEq)]
    enum Color {
        Red,
    }

    #[derive(InputObject)]
    #[allow(dead_code)]
    struct Login {
        #[graphql(default = "me", validator(min_length = 2))]
        name: String,
        #[graphql(secret, validator(max_length = 4))]
        password: String,
        #[graphql(secret, default = 1234, validator(maximum = 9999))]
        pin: i32,
        #[graphql(secret)]
        color: Option<Color>,
    }

    #[derive(InputObject)]
    #[allow(dead_code)]
    struct Card {
        #[graphql(validator(maximum = 9999))]
        pin: i32,
        #[graphql(validator(list, minimum = 5))]
        digits: Option<Vec<i32>>,
    }

    struct Query;

    #[Object]
    impl Query {
        #[allow(clippy::too_many_arguments, unused_variables)]
        async fn check(
            &self,
            #[graphql(validator(minimum = -5, maximum = 10))] n: Option<i64>,
            #[graphql(validator(maximum = 1))] float: Option<f64>,
            #[graphql(validator(multiple_of = 3))] three: Option<i32>,
            #[graphql(validator(custom = "IsEven"))] even: Option<i32>,
            #[graphql(validator(min_length = 2, max_length = 4))] bytes: Option<String>,
            #[graphql(validator(chars_min_length = 2, chars_max_length = 4))] chars: Option<String>,
            #[graphql(validator(min_items = 1, max_items = 2, list, maximum = 9))] items: Option<
                Vec<i32>,
            >,
            #[graphql(secret, validator(maximum = 10))] number: Option<i32>,
            #[graphql(secret, validator(max_items = 2, list, maximum = 10))] pins: Option<Vec<i32>>,
            #[graphql(secret, default = 7, validator(maximum = 10))] with_default: i32,
            #[graphql(secret)] color: Option<Color>,
            login: Option<Login>,
            #[graphql(secret)] card: Option<Card>,
        ) -> bool {
            true
        }
    }

    fn of_names() -> dynamic::Schema {
        let named = TypeRef::named;
        let list = TypeRef::named_nn_list;
        let check = Field::new("check", TypeRef::named_nn("Boolean"), |_| {
            FieldFuture::from_value(Some(true.into()))
        })
        .argument(
            InputValue::new("n", named("Int"))
                .validator(|n: &i64| maximum(n, 10))
                .validator(|n: &i64| minimum(n, -5)),
        )
        .argument(InputValue::new("float", named("Float")).validator(|n: &f64| maximum(n, 1)))
        .argument(InputValue::new("three", named("Int")).validator(|n: &i32| multiple_of(n, 3)))
        .argument(InputValue::new("even", named("Int")).validator(IsEven))
        .argument(
            InputValue::new("bytes", named("String"))
                .validator(|text: &String| max_length(text, 4))
                .validator(|text: &String| min_length(text, 2)),
        )
        .argument(
            InputValue::new("chars", named("String"))
                .validator(|text: &String| chars_max_length(text, 4))
                .validator(|text: &String| chars_min_length(text, 2)),
        )
        .argument(
            InputValue::new("items", list("Int"))
                .validator(|items: &Vec<i32>| max_items(items, 2))
                .validator(|items: &Vec<i32>| min_items(items, 1))
                .item_validator(|item: &i32| maximum(item, 9)),
        )
        .argument(
            InputValue::new("number", named("Int"))
                .secret()
                .validator(|n: &i32| maximum(n, 10)),
        )
        .argument(
            InputValue::new("pins", list("Int"))
                .secret()
                .validator(|pins: &Vec<i32>| max_items(pins, 2))
                .item_validator(|pin: &i32| maximum(pin, 10)),
        )
        .argument(
            InputValue::new("withDefault", TypeRef::named_nn("Int"))
                .secret()
                .default_value(7)
                .validator(|n: &i32| maximum(n, 10)),
        )
        .argument(InputValue::new("color", named("Color")).secret())
        .argument(InputValue::new("login", named("Login")))
        .argument(InputValue::new("card", named("Card")).secret());
        let login = InputObject::new("Login")
            .field(
                InputValue::new("name", TypeRef::named_nn("String"))
                    .default_value("me")
                    .validator(|name: &String| min_length(name, 2)),
            )
            .field(
                InputValue::new("password", TypeRef::named_nn("String"))
                    .secret()
                    .validator(|password: &String| max_length(password, 4)),
            )
            .field(
                InputValue::new("pin", TypeRef::named_nn("Int"))
                    .secret()
                    .default_value(1234)
                    .validator(|pin: &i32| maximum(pin, 9999)),
            )
            .field(InputValue::new("color", named("Color")).secret());
        let card = InputObject::new("Card")
            .field(
                InputValue::new("pin", TypeRef::named_nn("Int"))
                    .validator(|pin: &i32| maximum(pin, 9999)),
            )
            .field(
                InputValue::new("digits", list("Int"))
                    .item_validator(|digit: &i32| minimum(digit, 5)),
            );
        dynamic::Schema::build("Query", None, None)
            .register(dynamic::Object::new("Query").field(check))
            .register(login)
            .register(card)
            .register(dynamic::Enum::new("Color").item("RED"))
            .finish()
            .unwrap()
    }

    fn schemas() -> [(&'static str, AnyExecutor); 2] {
        let of_types = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        [
            ("types", of_types.into_any()),
            ("names", of_names().into_any()),
        ]
    }

    #[tokio::test]
    async fn an_error_has_the_code_and_what_is_wrong() {
        for (argument, message, extensions) in [
            (
                "n: 11",
                r#"Failed to parse "Int": the value is 11, must be less than or equal to 10"#,
                value!({ "code": "VALUE_TOO_LARGE", "actual": 11, "limit": 10 }),
            ),
            (
                "n: -6",
                r#"Failed to parse "Int": the value is -6, must be greater than or equal to -5"#,
                value!({ "code": "VALUE_TOO_SMALL", "actual": -6, "limit": -5 }),
            ),
            (
                "float: 1.5",
                r#"Failed to parse "Float": the value is 1.5, must be less than or equal to 1"#,
                value!({ "code": "VALUE_TOO_LARGE", "actual": 1.5, "limit": 1 }),
            ),
            (
                "three: 4",
                r#"Failed to parse "Int": the value is 4, must be a multiple of 3"#,
                value!({ "code": "VALUE_NOT_MULTIPLE", "actual": 4, "limit": 3 }),
            ),
            (
                "even: 3",
                r#"Failed to parse "Int": it is odd"#,
                value!({ "code": 99 }),
            ),
            (
                r#"bytes: "ééé""#,
                r#"Failed to parse "String": the string length is 6, must be less than or equal to 4"#,
                value!({ "code": "VALUE_TOO_LONG", "actual": 6, "limit": 4, "unit": "BYTES" }),
            ),
            (
                r#"chars: "é""#,
                r#"Failed to parse "String": the chars length is 1, must be greater than or equal to 2"#,
                value!({ "code": "VALUE_TOO_SHORT", "actual": 1, "limit": 2, "unit": "CHARACTERS" }),
            ),
            (
                "items: []",
                r#"Failed to parse "[Int!]": the value length is 0, must be greater than or equal to 1"#,
                value!({ "code": "TOO_FEW_ITEMS", "actual": 0, "limit": 1 }),
            ),
            (
                r#"login: { name: "x", password: "long enough" }"#,
                // The first of its fields that is wrong.
                r#"Failed to parse "String": the string length is 1, must be greater than or equal to 2 (occurred while parsing "Login")"#,
                value!({
                    "code": "VALUE_TOO_SHORT", "actual": 1, "limit": 2, "path": ["name"],
                    "unit": "BYTES",
                }),
            ),
            (
                "number: 43214",
                r#"Failed to parse "Int": the value is <secret>, must be less than or equal to 10"#,
                value!({ "code": "VALUE_TOO_LARGE", "limit": 10 }),
            ),
            (
                "withDefault: 43214",
                r#"Failed to parse "Int": the value is <secret>, must be less than or equal to 10"#,
                value!({ "code": "VALUE_TOO_LARGE", "limit": 10 }),
            ),
            (
                "pins: [1, 43214]",
                r#"Failed to parse "Int": the value is <secret>, must be less than or equal to 10"#,
                value!({ "code": "VALUE_TOO_LARGE", "index": 1, "limit": 10, "path": [1] }),
            ),
            (
                "pins: [1, 2, 3]",
                r#"Failed to parse "[Int!]": the value length is <secret>, must be less than or equal to 2"#,
                value!({ "code": "TOO_MANY_ITEMS", "limit": 2 }),
            ),
            (
                r#"login: { password: "43214" }"#,
                r#"Failed to parse "String": the string length is <secret>, must be less than or equal to 4 (occurred while parsing "Login")"#,
                value!({
                    "code": "VALUE_TOO_LONG", "limit": 4, "path": ["password"], "unit": "BYTES",
                }),
            ),
            // All that is in a secret one is secret.
            (
                "card: { pin: 43214 }",
                r#"Failed to parse "Int": the value is <secret>, must be less than or equal to 9999 (occurred while parsing "Card")"#,
                value!({ "code": "VALUE_TOO_LARGE", "limit": 9999, "path": ["pin"] }),
            ),
            (
                "card: { pin: 1, digits: [5, 6, 1] }",
                r#"Failed to parse "Int": the value is <secret>, must be greater than or equal to 5 (occurred while parsing "Card")"#,
                value!({ "code": "VALUE_TOO_SMALL", "index": 2, "limit": 5, "path": ["digits", 2] }),
            ),
            (
                "color: X43214",
                r#"Invalid value for argument "color", enumeration type "Color" does not contain the value "<secret>""#,
                value!({ "code": "BAD_USER_INPUT" }),
            ),
            (
                r#"login: { password: "x", color: X43214 }"#,
                r#"Invalid value for argument "login.color", enumeration type "Color" does not contain the value "<secret>""#,
                value!({ "code": "BAD_USER_INPUT" }),
            ),
        ] {
            for (kind, schema) in schemas() {
                let query = format!("{{ check({argument}) }}");
                let errors = schema.execute(Request::new(query)).await.errors;
                assert_eq!(errors.len(), 1, "{kind}: {argument}: {errors:?}");
                assert_eq!(errors[0].message, message, "{kind}: {argument}");
                let found = graphql_turbo::to_value(errors[0].sent_extensions()).unwrap();
                assert_eq!(found, extensions, "{kind}: {argument}");
            }
        }
    }

    #[tokio::test]
    async fn a_value_at_the_limit_and_null_are_right() {
        for (kind, schema) in schemas() {
            for arguments in [
                r#"n: -5, float: 1, three: 3, even: 2, bytes: "éé", chars: "éééé", items: [1, 9]"#,
                "n: null, float: null, items: null, number: null, pins: null, login: null",
                r#"login: { password: "1234" }, card: { pin: 9999, digits: null }, color: RED"#,
            ] {
                let query = format!("{{ check({arguments}) }}");
                let response = schema.execute(Request::new(query)).await;
                assert_eq!(response.errors, [], "{kind}: {arguments}");
            }
        }
    }

    #[tokio::test]
    async fn a_secret_of_a_variable_is_not_in_the_error() {
        for (query, variables, said) in [
            (
                "query($n: Int) { check(number: $n) }",
                value!({ "n": "43214" }),
                "Invalid value for variable",
            ),
            (
                "query($n: Int) { check(number: $n) }",
                value!({ "n": 43214 }),
                "the value is <secret>",
            ),
            (
                "query($card: Card) { check(card: $card) }",
                value!({ "card": { "pin": "43214" } }),
                "Invalid value for variable",
            ),
            (
                "query($login: Login) { check(login: $login) }",
                value!({ "login": { "password": "x", "pin": "43214" } }),
                "Invalid value for variable",
            ),
            (
                "query($color: Color) { ...F } fragment F on Query { check(color: $color) }",
                value!({ "color": "X43214" }),
                "Invalid value for variable",
            ),
        ] {
            let [types, names] = schemas().map(|(_, schema)| schema);
            let request =
                || Request::new(query).variables(Variables::from_value(variables.clone()));
            let types = serde_json::to_string(&types.execute(request()).await).unwrap();
            let names = serde_json::to_string(&names.execute(request()).await).unwrap();
            assert!(!types.contains("43214"), "{types}");
            assert!(types.contains(said), "{types}");
            assert_eq!(names, types, "{query}");
        }
    }
}

/// Which types there are, for whom, and what a value of several of them has.
mod shapes {
    use graphql_turbo::{
        GuardExt, InputObject, Interface, Object, Schema, SimpleObject, Subscription, Union,
    };

    use super::*;

    #[derive(SimpleObject)]
    #[graphql(getters)]
    struct Cat {
        id: i32,
        lives: i32,
    }

    #[derive(SimpleObject)]
    #[graphql(visible = "is_admin", getters)]
    struct Spy {
        id: i32,
    }

    #[derive(Interface)]
    #[graphql(field(name = "id", ty = "&i32"))]
    enum Being {
        // The possible types are in the order of their names, and not in this one.
        Spy(Spy),
        Cat(Cat),
    }

    #[derive(Interface)]
    #[graphql(field(name = "lives", ty = "&i32"))]
    enum Living {
        Cat(Cat),
    }

    #[derive(Union)]
    enum Either {
        Cat(Cat),
        Spy(Spy),
    }

    /// Only a field that is hidden has these.
    #[derive(InputObject)]
    struct OnlyIn {
        n: i32,
    }

    #[derive(SimpleObject)]
    struct OnlyOut {
        n: i32,
    }

    fn cat(id: i32) -> Cat {
        Cat { id, lives: 9 }
    }

    struct Member;

    fn members_only(ctx: &Context<'_>) -> Result<()> {
        match ctx.data_opt::<Member>() {
            Some(_) => Ok(()),
            None => Err("members only".into()),
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn beings(&self) -> Vec<Being> {
            vec![cat(1).into(), Spy { id: 2 }.into()]
        }

        async fn living(&self) -> Living {
            cat(3).into()
        }

        async fn either(&self) -> Vec<Either> {
            vec![Spy { id: 4 }.into(), cat(5).into()]
        }

        #[graphql(visible = "is_admin")]
        async fn hidden(&self, of: Option<OnlyIn>) -> OnlyOut {
            OnlyOut {
                n: of.map_or(0, |of| of.n),
            }
        }

        #[graphql(guard = "admins_only.and(members_only)")]
        async fn both(&self) -> Option<i32> {
            Some(1)
        }

        #[graphql(guard = "admins_only.or(members_only)")]
        async fn one(&self) -> Option<i32> {
            Some(1)
        }
    }

    struct Events;

    #[Subscription(name = "Subscription", visible = "is_admin")]
    impl Events {
        async fn ticks(&self) -> impl Stream<Item = i32> + use<> {
            stream::iter([1])
        }
    }

    struct Mutation;

    #[Object(visible = "is_admin")]
    impl Mutation {
        async fn act(&self) -> i32 {
            1
        }
    }

    fn of_names() -> dynamic::Schema {
        let sure = || TypeRef::named_nn(TypeRef::INT);
        let known = |name: &str, n: i32| {
            Field::new(name, TypeRef::named_nn(TypeRef::INT), move |_| {
                FieldFuture::from_value(Some(n.into()))
            })
        };
        let id = || {
            Field::new("id", TypeRef::named_nn(TypeRef::INT), |ctx| {
                let id = ctx.parent_value.try_downcast_ref::<i32>().copied();
                FieldFuture::new(async move { id.map(|id| Some(Value::from(id))) })
            })
        };
        fn of(ty: &'static str, id: i32) -> FieldValue<'static> {
            FieldValue::owned_any(id).with_type(ty)
        }
        let guarded = |name: &str| {
            Field::new(name, TypeRef::named(TypeRef::INT), |_| {
                FieldFuture::from_value(Some(1.into()))
            })
        };
        let query = dynamic::Object::new("Query")
            .field(Field::new(
                "beings",
                TypeRef::named_nn_list_nn("Being"),
                |_| FieldFuture::Value(Some(FieldValue::list([of("Cat", 1), of("Spy", 2)]))),
            ))
            .field(Field::new("living", TypeRef::named_nn("Living"), |_| {
                FieldFuture::Value(Some(of("Cat", 3)))
            }))
            .field(Field::new(
                "either",
                TypeRef::named_nn_list_nn("Either"),
                |_| FieldFuture::Value(Some(FieldValue::list([of("Spy", 4), of("Cat", 5)]))),
            ))
            .field(
                Field::new("hidden", TypeRef::named_nn("OnlyOut"), |_| {
                    FieldFuture::Value(Some(FieldValue::owned_any(())))
                })
                .argument(InputValue::new("of", TypeRef::named("OnlyIn")))
                .visible(is_admin),
            )
            .field(guarded("both").guard(admins_only.and(members_only)))
            .field(guarded("one").guard(admins_only.or(members_only)));
        dynamic::Schema::build("Query", Some("Mutation"), Some("Subscription"))
            .register(query)
            .register(
                dynamic::Subscription::new("Subscription")
                    .visible(is_admin)
                    .field(SubscriptionField::new("ticks", sure(), |_| {
                        SubscriptionFieldFuture::new(async {
                            Ok(stream::iter([1]).map(|n| Ok(Value::from(n))))
                        })
                    })),
            )
            .register(
                dynamic::Object::new("Mutation")
                    .visible(is_admin)
                    .field(known("act", 1)),
            )
            .register(
                dynamic::Object::new("Spy")
                    .visible(is_admin)
                    .implement("Being")
                    .field(id()),
            )
            .register(
                dynamic::Object::new("Cat")
                    .implement("Being")
                    .implement("Living")
                    .field(id())
                    .field(known("lives", 9)),
            )
            .register(dynamic::Interface::new("Being").field(InterfaceField::new("id", sure())))
            .register(dynamic::Interface::new("Living").field(InterfaceField::new("lives", sure())))
            .register(
                dynamic::Union::new("Either")
                    .possible_type("Cat")
                    .possible_type("Spy"),
            )
            .register(
                dynamic::InputObject::new("OnlyIn")
                    .description("Only a field that is hidden has these.")
                    .field(InputValue::new("n", sure())),
            )
            .register(dynamic::Object::new("OnlyOut").field(known("n", 0)))
            .finish()
            .unwrap()
    }

    fn schemas() -> [(&'static str, AnyExecutor); 2] {
        let of_types = Schema::new(Query, Mutation, Events).unwrap();
        assert_eq!(of_types.sdl(), of_names().sdl());
        [
            ("types", of_types.into_any()),
            ("names", of_names().into_any()),
        ]
    }

    async fn check(request: impl Fn() -> Request, expected: &str) {
        for (kind, schema) in schemas() {
            let query = request().query.clone();
            let response = schema.execute(request()).await;
            let written = serde_json::to_string(&response).unwrap();
            assert_eq!(written, expected, "{kind}: {query}");
        }
    }

    #[tokio::test]
    async fn a_value_is_of_all_its_types() {
        for (query, expected) in [
            (
                "{ beings { id ... on Living { lives } ... on Cat { cat: id } } }",
                r#"{"data":{"beings":[{"id":1,"lives":9,"cat":1},{"id":2}]}}"#,
            ),
            (
                "{ living { __typename lives ... on Being { id } ... on Cat { cat: id } } }",
                r#"{"data":{"living":{"__typename":"Cat","lives":9,"id":3,"cat":3}}}"#,
            ),
            (
                "{ either { ... on Being { id } ...L __typename } } fragment L on Living { lives }",
                r#"{"data":{"either":[{"id":4,"__typename":"Spy"},{"id":5,"lives":9,"__typename":"Cat"}]}}"#,
            ),
        ] {
            check(|| Request::new(query), expected).await;
        }
    }

    #[tokio::test]
    async fn skip_and_include_are_for_fields_and_fragments() {
        const QUERY: &str = "query($yes: Boolean! = true, $no: Boolean! = false) {
            living {
                a: lives @skip(if: $yes) b: lives @include(if: $yes)
                c: lives @skip(if: $no) @include(if: $no)
                ... @include(if: $no) { d: lives }
                ... on Cat @skip(if: $no) { e: lives }
                ...F @include(if: $yes) ...F @skip(if: $yes)
            }
        } fragment F on Living { f: lives g: lives @include(if: $no) }";
        check(
            || Request::new(QUERY),
            r#"{"data":{"living":{"b":9,"e":9,"f":9}}}"#,
        )
        .await;
    }

    #[tokio::test]
    async fn guards_are_put_together() {
        let refused = |field: &str, message: &str| {
            let null = format!(r#"{{"{field}":null}}"#);
            failed(message, 3, &format!("{field:?}"), "", &null)
        };
        let ask = |field: &'static str, admin: bool, member: bool| {
            move || {
                let mut request = Request::new(format!("{{ {field} }}"));
                if admin {
                    request = request.data(Admin);
                }
                if member {
                    request = request.data(Member);
                }
                request
            }
        };
        const BOTH: &str = r#"{"data":{"both":1}}"#;
        const ONE: &str = r#"{"data":{"one":1}}"#;
        check(ask("both", true, true), BOTH).await;
        check(ask("both", true, false), &refused("both", "members only")).await;
        check(ask("both", false, true), &refused("both", "admins only")).await;
        check(ask("one", true, false), ONE).await;
        check(ask("one", false, true), ONE).await;
        check(ask("one", false, false), &refused("one", "members only")).await;
    }

    #[tokio::test]
    async fn what_is_hidden_is_nowhere() {
        const QUERY: &str = r#"{
            __schema { queryType { name } mutationType { name } subscriptionType { name } types { name } }
            being: __type(name: "Being") { possibleTypes { name } }
            either: __type(name: "Either") { possibleTypes { name } }
            only: __type(name: "OnlyOut") { name }
            input: __type(name: "OnlyIn") { name }
        }"#;
        for is_admin in [false, true] {
            for (kind, schema) in schemas() {
                let request = match is_admin {
                    true => Request::new(QUERY).data(Admin),
                    false => Request::new(QUERY),
                };
                let response = schema.execute(request).await;
                assert_eq!(response.errors, [], "{kind}");
                let data = serde_json::to_value(&response.data).unwrap();
                let names = |types: &serde_json::Value| -> Vec<String> {
                    let types = types.as_array().unwrap().iter();
                    let names = types.map(|ty| ty["name"].as_str().unwrap().to_owned());
                    names.filter(|name| !name.starts_with("__")).collect()
                };
                assert_eq!(data["__schema"]["queryType"]["name"], "Query", "{kind}");
                let mutation = &data["__schema"]["mutationType"];
                let subscription = &data["__schema"]["subscriptionType"];
                let types = names(&data["__schema"]["types"]);
                if is_admin {
                    assert_eq!(mutation["name"], "Mutation", "{kind}");
                    assert_eq!(subscription["name"], "Subscription", "{kind}");
                    assert_eq!(
                        names(&data["being"]["possibleTypes"]),
                        ["Cat", "Spy"],
                        "{kind}"
                    );
                    assert_eq!(
                        names(&data["either"]["possibleTypes"]),
                        ["Cat", "Spy"],
                        "{kind}"
                    );
                    assert_eq!(data["only"]["name"], "OnlyOut", "{kind}");
                    assert_eq!(data["input"]["name"], "OnlyIn", "{kind}");
                    assert_eq!(
                        types,
                        [
                            "Being",
                            "Boolean",
                            "Cat",
                            "Either",
                            "Int",
                            "Living",
                            "Mutation",
                            "OnlyIn",
                            "OnlyOut",
                            "Query",
                            "Spy",
                            "String",
                            "Subscription",
                        ],
                        "{kind}"
                    );
                } else {
                    assert!(mutation.is_null(), "{kind}");
                    assert!(subscription.is_null(), "{kind}");
                    assert_eq!(names(&data["being"]["possibleTypes"]), ["Cat"], "{kind}");
                    assert_eq!(names(&data["either"]["possibleTypes"]), ["Cat"], "{kind}");
                    assert!(data["only"].is_null(), "{kind}");
                    assert!(data["input"].is_null(), "{kind}");
                    assert_eq!(
                        types,
                        [
                            "Being", "Boolean", "Cat", "Either", "Int", "Living", "Query", "String"
                        ],
                        "{kind}"
                    );
                }
            }
        }
    }
}

/// The hooks of an extension, in the order in which they are called.
mod hooks {
    use graphql_turbo::{
        Data, EmptyMutation, ErrorCode, Object, Response, Schema, Subscription, ValidationResult,
        Variables,
        extensions::{
            NextExecute, NextParseQuery, NextPrepareRequest, NextRequest, NextValidation,
        },
        parser::types::ExecutableDocument,
    };

    use super::*;

    /// Notes the hooks, gives the resolvers a number, and refuses the second item of a list.
    #[derive(Clone, Default)]
    struct Hooks(Arc<Mutex<Vec<&'static str>>>);

    impl Hooks {
        fn note(&self, hook: &'static str) {
            self.0.lock().unwrap().push(hook);
        }
    }

    impl ExtensionFactory for Hooks {
        fn create(&self) -> Arc<dyn Extension> {
            Arc::new(self.clone())
        }
    }

    impl Extension for Hooks {
        fn request<'a>(
            &'a self,
            ctx: &'a ExtensionContext<'_>,
            next: NextRequest<'a>,
        ) -> BoxFuture<'a, Response> {
            Box::pin(async move {
                self.note("request");
                let response = next.run(ctx).await;
                self.note("request is done");
                response
            })
        }

        fn prepare_request<'a>(
            &'a self,
            ctx: &'a ExtensionContext<'_>,
            request: Request,
            next: NextPrepareRequest<'a>,
        ) -> BoxFuture<'a, ServerResult<Request>> {
            self.note("prepare");
            Box::pin(next.run(ctx, request))
        }

        fn parse_query<'a>(
            &'a self,
            ctx: &'a ExtensionContext<'_>,
            query: &'a str,
            variables: &'a Variables,
            next: NextParseQuery<'a>,
        ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
            self.note("parse");
            Box::pin(next.run(ctx, query, variables))
        }

        fn validation<'a>(
            &'a self,
            ctx: &'a ExtensionContext<'_>,
            next: NextValidation<'a>,
        ) -> BoxFuture<'a, Result<ValidationResult, Vec<graphql_turbo::ServerError>>> {
            self.note("validation");
            Box::pin(next.run(ctx))
        }

        fn execute<'a>(
            &'a self,
            ctx: &'a ExtensionContext<'_>,
            operation_name: Option<&'a str>,
            next: NextExecute<'a>,
        ) -> BoxFuture<'a, Response> {
            Box::pin(async move {
                self.note("execute");
                let mut data = Data::default();
                data.insert(5_i32);
                let response = next.run_with_data(ctx, operation_name, data).await;
                self.note("execute is done");
                response
            })
        }

        fn resolve<'a>(
            &'a self,
            ctx: &'a ExtensionContext<'_>,
            info: ResolveInfo<'a>,
            next: NextResolve<'a>,
        ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
            Box::pin(async move {
                if let QueryPathSegment::Index(1) = info.path_node.segment {
                    let pos = info.field.name.pos;
                    return Err(graphql_turbo::ServerError::new("not this one", Some(pos)));
                }
                self.note("resolve");
                next.run(ctx, info).await
            })
        }
    }

    #[derive(Debug, PartialEq)]
    struct Broken(u8);

    impl std::fmt::Display for Broken {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "broken {}", self.0)
        }
    }

    fn broken() -> Error {
        Error::new_with_source(Broken(7))
    }

    struct Query;

    #[Object]
    impl Query {
        async fn given(&self, ctx: &Context<'_>) -> Result<i32> {
            ctx.data::<i32>().copied()
        }

        async fn numbers(&self) -> Vec<Option<i32>> {
            vec![Some(1), Some(2), Some(3)]
        }

        async fn needed(&self) -> Option<Vec<i32>> {
            Some(vec![1, 2, 3])
        }

        async fn breaks(&self) -> Result<Option<i32>> {
            Err(broken())
        }
    }

    struct Events;

    #[Subscription(name = "Subscription")]
    impl Events {
        async fn ticks(&self) -> impl Stream<Item = i32> + use<> {
            stream::iter([1, 2])
        }
    }

    fn of_names() -> dynamic::SchemaBuilder {
        let numbers = |name: &str, ty| {
            Field::new(name, ty, |_| {
                FieldFuture::from_value(Some(Value::List(vec![1.into(), 2.into(), 3.into()])))
            })
        };
        let query = dynamic::Object::new("Query")
            .field(Field::new("given", TypeRef::named_nn("Int"), |ctx| {
                FieldFuture::new(async move { ctx.data::<i32>().map(|n| Some(Value::from(*n))) })
            }))
            .field(numbers("numbers", TypeRef::named_list_nn("Int")))
            .field(numbers("needed", TypeRef::named_nn_list("Int")))
            .field(Field::new("breaks", TypeRef::named("Int"), |_| {
                FieldFuture::new(async { Err::<Option<Value>, _>(broken()) })
            }));
        let ticks = SubscriptionField::new("ticks", TypeRef::named_nn("Int"), |_| {
            SubscriptionFieldFuture::new(async {
                Ok(stream::iter([1, 2]).map(|n| Ok(Value::from(n))))
            })
        });
        dynamic::Schema::build("Query", None, Some("Subscription"))
            .register(query)
            .register(dynamic::Subscription::new("Subscription").field(ticks))
    }

    fn schemas(hooks: &Hooks) -> [(&'static str, AnyExecutor); 2] {
        let of_types = Schema::build(Query, EmptyMutation, Events).extension(hooks.clone());
        let of_names = of_names().extension(hooks.clone());
        [
            ("types", of_types.finish().unwrap().into_any()),
            ("names", of_names.finish().unwrap().into_any()),
        ]
    }

    #[tokio::test]
    async fn are_called_in_the_same_order() {
        let hooks = Hooks::default();
        for (kind, schema) in schemas(&hooks) {
            let response = schema.execute(Request::new("{ given }")).await;
            let written = serde_json::to_string(&response).unwrap();
            // The data of the hook is there for the resolver.
            assert_eq!(written, r#"{"data":{"given":5}}"#, "{kind}");
            assert_eq!(
                std::mem::take(&mut *hooks.0.lock().unwrap()),
                [
                    "request",
                    "prepare",
                    "parse",
                    "validation",
                    "execute",
                    "resolve",
                    "execute is done",
                    "request is done",
                ],
                "{kind}"
            );

            let events = schema.execute_stream(Request::new("subscription { ticks }"), None);
            assert_eq!(events.count().await, 2, "{kind}");
            assert_eq!(
                std::mem::take(&mut *hooks.0.lock().unwrap()),
                [
                    "prepare",
                    "parse",
                    "validation",
                    "execute",
                    "resolve",
                    "execute is done",
                    "execute",
                    "resolve",
                    "execute is done",
                ],
                "{kind}"
            );
        }
    }

    #[tokio::test]
    async fn an_error_at_an_item_is_that_of_the_item() {
        for (kind, schema) in schemas(&Hooks::default()) {
            for (query, path, data) in [
                ("{ numbers }", r#""numbers",1"#, r#"{"numbers":[1,null,3]}"#),
                ("{ needed }", r#""needed",1"#, r#"{"needed":null}"#),
            ] {
                let response = schema.execute(Request::new(query)).await;
                let written = serde_json::to_string(&response).unwrap();
                let expected = failed("not this one", 3, path, "", data);
                assert_eq!(written, expected, "{kind}: {query}");
            }
        }
    }

    #[tokio::test]
    async fn an_error_keeps_what_it_was_made_of() {
        for (kind, schema) in schemas(&Hooks::default()) {
            let response = schema.execute(Request::new("{ breaks }")).await;
            assert_eq!(response.errors.len(), 1, "{kind}");
            let error = &response.errors[0];
            assert_eq!(error.source::<Broken>(), Some(&Broken(7)), "{kind}");
            assert_eq!(error.code, None::<ErrorCode>, "{kind}");
        }
    }
}

/// The marks of a subgraph on each kind of type, and strings that have to be escaped.
mod marks {
    use graphql_turbo::{
        EmptyMutation, Enum, InputObject, Interface, Object, Scalar, ScalarType, Schema,
        SimpleObject, Subscription, Union,
    };

    use super::*;

    #[derive(Clone, Copy, Enum, Eq, PartialEq)]
    #[graphql(inaccessible, tag = "kinds")]
    enum Kind {
        #[graphql(inaccessible, tag = "first")]
        First,
        Second,
    }

    #[derive(InputObject)]
    #[graphql(inaccessible, tag = "ins")]
    #[allow(dead_code)]
    struct In {
        #[graphql(inaccessible, tag = "in")]
        kind: Kind,
    }

    struct Any(Value);

    /// The scalar of federation is `_Any`, and this one is not.
    #[Scalar(inaccessible, tag = "any")]
    impl ScalarType for Any {
        fn parse(value: Value) -> InputValueResult<Self> {
            Ok(Self(value))
        }

        fn to_value(&self) -> Value {
            self.0.clone()
        }
    }

    #[derive(SimpleObject)]
    #[graphql(getters)]
    struct Parcel {
        weight: i32,
        cost: i32,
        owner: i32,
    }

    #[derive(Interface)]
    #[graphql(
        inaccessible,
        field(name = "weight", ty = "&i32", external, inaccessible),
        field(name = "cost", ty = "&i32", requires = "weight"),
        field(name = "owner", ty = "&i32", provides = "id", override_from = "Users")
    )]
    enum Shipped {
        Parcel(Parcel),
    }

    #[derive(Union)]
    #[graphql(inaccessible, tag = "either")]
    enum Either {
        Parcel(Parcel),
    }

    #[derive(SimpleObject)]
    #[graphql(interface_object)]
    struct Media {
        id: i32,
    }

    struct Query;

    #[Object]
    impl Query {
        /// Says """hello""" and C:\new.
        #[graphql(tag = "a\\b\"c", deprecation = "Not \"good\".")]
        async fn any(&self, _of: Option<In>) -> Option<Any> {
            None
        }

        async fn shipped(&self) -> Option<Shipped> {
            None
        }

        async fn either(&self) -> Option<Either> {
            None
        }

        #[graphql(entity)]
        async fn media(&self, id: i32) -> Option<Media> {
            (id == 1).then_some(Media { id })
        }
    }

    struct Events;

    #[Subscription(name = "Subscription")]
    impl Events {
        async fn events(
            &self,
            #[graphql(inaccessible)] from: i32,
            #[graphql(tag = "internal")] to: i32,
        ) -> impl Stream<Item = i32> + use<> {
            stream::iter(from..to)
        }
    }

    fn of_names() -> dynamic::Schema {
        let sure = |name: &str| TypeRef::named_nn(name);
        let none = |name: &str, ty: &str| {
            Field::new(name, TypeRef::named(ty), |_| FieldFuture::from_value(None))
        };
        let int = |name: &str| {
            Field::new(name, TypeRef::named_nn("Int"), |_| {
                FieldFuture::from_value(None)
            })
        };
        let id = Field::new("id", TypeRef::named_nn("Int"), |ctx| {
            let id = ctx.parent_value.downcast_ref::<i32>().copied();
            FieldFuture::from_value(id.map(Value::from))
        });
        let query = dynamic::Object::new("Query")
            .field(
                none("any", "Any")
                    .description("Says \"\"\"hello\"\"\" and C:\\new.")
                    .tags(["a\\b\"c"])
                    .deprecation(Some("Not \"good\"."))
                    .argument(InputValue::new("of", TypeRef::named("In"))),
            )
            .field(none("shipped", "Shipped"))
            .field(none("either", "Either"));
        let shipped = dynamic::Interface::new("Shipped")
            .inaccessible()
            .field(
                InterfaceField::new("weight", sure("Int"))
                    .external()
                    .inaccessible(),
            )
            .field(InterfaceField::new("cost", sure("Int")).requires("weight"))
            .field(
                InterfaceField::new("owner", sure("Int"))
                    .provides("id")
                    .override_from("Users"),
            );
        let events = SubscriptionField::new("events", sure("Int"), |_| {
            SubscriptionFieldFuture::new(async { Ok(stream::empty::<Result<Value>>()) })
        })
        .argument(InputValue::new("from", sure("Int")).inaccessible())
        .argument(InputValue::new("to", sure("Int")).tags(["internal"]));
        dynamic::Schema::build("Query", None, Some("Subscription"))
            .register(query)
            .register(
                dynamic::Enum::new("Kind")
                    .inaccessible()
                    .tags(["kinds"])
                    .item(EnumItem::new("FIRST").inaccessible().tags(["first"]))
                    .item("SECOND"),
            )
            .register(
                dynamic::InputObject::new("In")
                    .inaccessible()
                    .tags(["ins"])
                    .field(
                        InputValue::new("kind", sure("Kind"))
                            .inaccessible()
                            .tags(["in"]),
                    ),
            )
            .register(
                dynamic::Scalar::new("Any")
                    .description("The scalar of federation is `_Any`, and this one is not.")
                    .inaccessible()
                    .tags(["any"]),
            )
            .register(
                dynamic::Object::new("Parcel")
                    .implement("Shipped")
                    .field(int("weight"))
                    .field(int("cost"))
                    .field(int("owner")),
            )
            .register(shipped)
            .register(
                dynamic::Union::new("Either")
                    .inaccessible()
                    .tags(["either"])
                    .possible_type("Parcel"),
            )
            .register(
                dynamic::Object::new("Media")
                    .interface_object()
                    .key("id")
                    .field(id),
            )
            .register(dynamic::Subscription::new("Subscription").field(events))
            .entity_resolver(|ctx| {
                FieldFuture::new(async move {
                    let mut found = Vec::new();
                    for of in ctx.args.try_get("representations")?.list()?.iter() {
                        found.push(match of.object()?.try_get("id")?.i64()? {
                            1 => FieldValue::owned_any(1_i32).with_type("Media"),
                            _ => FieldValue::NULL,
                        });
                    }
                    Ok(Some(FieldValue::list(found)))
                })
            })
            .enable_subscription_in_federation()
            .finish()
            .unwrap()
    }

    fn of_types() -> Schema<Query, EmptyMutation, Events> {
        Schema::build(Query, EmptyMutation, Events)
            .enable_subscription_in_federation()
            .finish()
            .unwrap()
    }

    #[test]
    fn are_in_the_sdl() {
        let options = || SDLExportOptions::new().federation();
        let types = of_types().sdl_with_options(options());
        for part in [
            r#"enum Kind @inaccessible @tag(name: "kinds") {"#,
            r#"FIRST @inaccessible @tag(name: "first")"#,
            r#"input In @inaccessible @tag(name: "ins") {"#,
            r#"kind: Kind! @inaccessible @tag(name: "in")"#,
            r#"scalar Any @inaccessible @tag(name: "any")"#,
            "interface Shipped @inaccessible {",
            "weight: Int! @external @inaccessible",
            r#"cost: Int! @requires(fields: "weight")"#,
            r#"owner: Int! @provides(fields: "id") @override(from: "Users")"#,
            r#"union Either @inaccessible @tag(name: "either") = Parcel"#,
            r#"type Media @key(fields: "id") @interfaceObject {"#,
            r#"Says \"""hello\""" and C:\new."#,
            r#"@tag(name: "a\\b\"c")"#,
            r#"@deprecated(reason: "Not \"good\".")"#,
            r#"events(from: Int! @inaccessible, to: Int! @tag(name: "internal")): Int!"#,
        ] {
            assert!(types.contains(part), "{part}\n\n{types}");
        }
        assert_eq!(of_names().sdl_with_options(options()), types);
        graphql_turbo::parser::parse_schema(&types).unwrap();
    }

    #[tokio::test]
    async fn an_entity_that_is_not_there_is_null() {
        const QUERY: &str = r#"{
            _entities(representations: [
                { __typename: "Media", id: 2 }, { __typename: "Media", id: 1 }
            ]) { __typename ... on Media { id } }
            union: __type(name: "_Entity") { possibleTypes { name } }
            service: __type(name: "_Service") { fields { name type { kind ofType { name } } } }
        }"#;
        for (kind, schema) in [
            ("types", of_types().into_any()),
            ("names", of_names().into_any()),
        ] {
            let response = schema.execute(Request::new(QUERY)).await;
            assert_eq!(
                serde_json::to_string(&response).unwrap(),
                r#"{"data":{"_entities":[null,{"__typename":"Media","id":1}],"union":{"possibleTypes":[{"name":"Media"}]},"service":{"fields":[{"name":"sdl","type":{"kind":"NON_NULL","ofType":{"name":"String"}}}]}}}"#,
                "{kind}"
            );
        }
    }
}

/// Defaults, arguments of a subscription, patterns, the type of an implementing field and
/// what is said of caching if a field says nothing.
mod others {
    use graphql_turbo::{
        BatchRequest, CacheControl, EmptyMutation, InputObject, Interface, Object, Schema,
        SimpleObject, Subscription, validators::minimum,
    };

    #[cfg(feature = "regex")]
    use graphql_turbo::EmptySubscription;

    use super::*;

    fn trim(text: &mut String) {
        *text = text.trim().to_owned();
    }

    /// Has something for `None`, which shows whether it is called.
    fn trim_or_fill(text: &mut Option<String>) {
        trim(text.get_or_insert_with(|| "called".to_owned()));
    }

    fn trim_value(value: &mut Value) {
        if let Value::String(text) = value {
            trim(text);
        }
    }

    fn trim_or_fill_value(value: &mut Value) {
        if let Value::Null = value {
            *value = "called".into();
        }
        trim_value(value);
    }

    #[derive(InputObject)]
    struct Within {
        #[graphql(process_with = "trim_or_fill")]
        text: Option<String>,
    }

    #[derive(InputObject)]
    struct Texts {
        #[graphql(default = " a ", process_with = "trim", validator(max_length = 3))]
        a: String,
        #[graphql(process_with = "trim", validator(max_length = 1))]
        b: String,
        #[graphql(default_with = "vec![1, 2]")]
        numbers: Vec<i32>,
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

    struct Tree;

    #[Object]
    impl Tree {
        /// The interface has a `Node`, and this is the object.
        async fn child(&self) -> Leaf {
            Leaf { id: 1 }
        }
    }

    impl From<Leaf> for Option<Node> {
        fn from(leaf: Leaf) -> Self {
            Some(Node::Leaf(leaf))
        }
    }

    #[derive(Interface)]
    #[graphql(field(name = "child", ty = "Option<Node>"))]
    enum Parent {
        Tree(Tree),
    }

    struct Query;

    #[Object]
    impl Query {
        async fn texts(&self, of: Texts) -> String {
            format!("{}|{}|{:?}", of.a, of.b, of.numbers)
        }

        async fn text(
            &self,
            #[graphql(default = " a ", process_with = "trim")] of: String,
        ) -> String {
            of
        }

        async fn maybe(
            &self,
            #[graphql(process_with = "trim_or_fill")] of: Option<String>,
        ) -> Option<String> {
            of
        }

        async fn within(&self, of: Within) -> Option<String> {
            of.text
        }

        async fn long(
            &self,
            #[graphql(default = " a ", process_with = "trim", validator(max_length = 1))]
            of: String,
        ) -> String {
            of
        }

        async fn parent(&self) -> Parent {
            Tree.into()
        }

        async fn number(&self) -> i32 {
            1
        }

        #[graphql(cache_control(max_age = 60))]
        async fn sixty(&self) -> i32 {
            60
        }

        #[graphql(cache_control(max_age = 30, private))]
        async fn thirty(&self) -> i32 {
            30
        }
    }

    struct Events;

    #[Subscription(name = "Subscription")]
    impl Events {
        async fn count(
            &self,
            #[graphql(validator(minimum = 1, maximum = 3))] to: i32,
        ) -> impl Stream<Item = i32> + use<> {
            stream::iter(0..to)
        }
    }

    fn of_names() -> dynamic::SchemaBuilder {
        let sure = |name: &str| TypeRef::named_nn(name);
        let number = |name: &str, n: i32| {
            Field::new(name, TypeRef::named_nn("Int"), move |_| {
                FieldFuture::from_value(Some(n.into()))
            })
        };
        let texts = Field::new("texts", sure("String"), |ctx| {
            FieldFuture::new(async move {
                let of = ctx.args.try_get("of")?.object()?;
                let numbers = of.try_get("numbers")?.list()?;
                let numbers = numbers
                    .iter()
                    .map(|n| n.i64())
                    .collect::<Result<Vec<_>>>()?;
                let (a, b) = (of.try_get("a")?.string()?, of.try_get("b")?.string()?);
                Ok(Some(Value::from(format!("{a}|{b}|{numbers:?}"))))
            })
        })
        .argument(InputValue::new("of", sure("Texts")));
        let text = Field::new("text", sure("String"), |ctx| {
            FieldFuture::new(async move { Ok(Some(ctx.args.try_get("of")?.as_value().clone())) })
        })
        .argument(
            InputValue::new("of", sure("String"))
                .default_value(" a ")
                .process_with(trim_value),
        );
        let maybe_text = |name: &str| {
            InputValue::new(name, TypeRef::named("String")).process_with(trim_or_fill_value)
        };
        let maybe = Field::new("maybe", TypeRef::named("String"), |ctx| {
            FieldFuture::new(async move { Ok(ctx.args.get("of").map(|of| of.as_value().clone())) })
        })
        .argument(maybe_text("of"));
        let within = Field::new("within", TypeRef::named("String"), |ctx| {
            FieldFuture::new(async move {
                let of = ctx.args.try_get("of")?.object()?;
                Ok(of.get("text").map(|text| text.as_value().clone()))
            })
        })
        .argument(InputValue::new("of", sure("Within")));
        let long = Field::new("long", sure("String"), |ctx| {
            FieldFuture::new(async move { Ok(Some(ctx.args.try_get("of")?.as_value().clone())) })
        })
        .argument(
            InputValue::new("of", sure("String"))
                .default_value(" a ")
                .process_with(trim_value)
                .validator(|of: &String| max_length(of, 1)),
        );
        let count = SubscriptionField::new("count", sure("Int"), |ctx| {
            SubscriptionFieldFuture::new(async move {
                let to = ctx.args.try_get("to")?.i64()?;
                Ok(stream::iter(0..to).map(|n| Ok(Value::from(n))))
            })
        })
        .argument(
            InputValue::new("to", sure("Int"))
                .validator(|to: &i32| maximum(to, 3))
                .validator(|to: &i32| minimum(to, 1)),
        );
        let trimmed = |name: &str, len: usize| {
            InputValue::new(name, TypeRef::named_nn("String"))
                .process_with(trim_value)
                .validator(move |text: &String| max_length(text, len))
        };
        dynamic::Schema::build("Query", None, Some("Subscription"))
            .register(
                dynamic::Object::new("Query")
                    .field(texts)
                    .field(text)
                    .field(maybe)
                    .field(within)
                    .field(long)
                    .field(Field::new("parent", sure("Parent"), |_| {
                        FieldFuture::Value(Some(FieldValue::owned_any(()).with_type("Tree")))
                    }))
                    .field(number("number", 1))
                    .field(number("sixty", 60).cache_control(CacheControl {
                        public: true,
                        max_age: 60,
                    }))
                    .field(number("thirty", 30).cache_control(CacheControl {
                        public: false,
                        max_age: 30,
                    })),
            )
            .register(dynamic::InputObject::new("Within").field(maybe_text("text")))
            .register(
                dynamic::InputObject::new("Texts")
                    .field(trimmed("a", 3).default_value(" a "))
                    .field(trimmed("b", 1))
                    .field(
                        InputValue::new("numbers", TypeRef::named_nn_list_nn("Int"))
                            .default_value(Value::List(vec![1.into(), 2.into()])),
                    ),
            )
            .register(dynamic::Interface::new("Node").field(InterfaceField::new("id", sure("Int"))))
            .register(
                dynamic::Interface::new("Parent")
                    .field(InterfaceField::new("child", TypeRef::named("Node"))),
            )
            .register(
                dynamic::Object::new("Leaf")
                    .implement("Node")
                    .field(number("id", 1)),
            )
            .register(
                dynamic::Object::new("Tree").implement("Parent").field(
                    Field::new("child", sure("Leaf"), |_| {
                        FieldFuture::Value(Some(FieldValue::owned_any(())))
                    })
                    .description("The interface has a `Node`, and this is the object."),
                ),
            )
            .register(dynamic::Subscription::new("Subscription").field(count))
    }

    fn schemas() -> [(&'static str, AnyExecutor); 2] {
        let of_types = Schema::new(Query, EmptyMutation, Events).unwrap();
        let of_names = of_names().finish().unwrap();
        assert_eq!(of_types.sdl(), of_names.sdl());
        [
            ("types", of_types.into_any()),
            ("names", of_names.into_any()),
        ]
    }

    #[tokio::test]
    async fn only_what_a_request_has_is_processed() {
        for (query, expected) in [
            ("{ text }", r#"{"data":{"text":" a "}}"#),
            (r#"{ text(of: " b ") }"#, r#"{"data":{"text":"b"}}"#),
            // A default that the request gives a variable is of the request.
            (
                r#"query($of: String! = " c ") { text(of: $of) }"#,
                r#"{"data":{"text":"c"}}"#,
            ),
            // Without a value for it the argument is left out.
            (
                "query($of: String) { text(of: $of) }",
                r#"{"data":{"text":" a "}}"#,
            ),
            (r#"{ maybe(of: " d ") }"#, r#"{"data":{"maybe":"d"}}"#),
            ("{ maybe }", r#"{"data":{"maybe":null}}"#),
            // The request has null then, which is not the same as nothing.
            ("{ maybe(of: null) }", r#"{"data":{"maybe":"called"}}"#),
            (
                "query($of: String = null) { maybe(of: $of) }",
                r#"{"data":{"maybe":"called"}}"#,
            ),
            (
                "query($of: String) { maybe(of: $of) }",
                r#"{"data":{"maybe":null}}"#,
            ),
            ("{ within(of: {}) }", r#"{"data":{"within":null}}"#),
            (
                "{ within(of: { text: null }) }",
                r#"{"data":{"within":"called"}}"#,
            ),
            (
                r#"{ within(of: { text: " f " }) }"#,
                r#"{"data":{"within":"f"}}"#,
            ),
            // It is checked as the author of the schema wrote it.
            (
                "{ long }",
                r#"{"errors":[{"message":"Failed to parse \"String\": the string length is 3, must be less than or equal to 1","locations":[{"line":1,"column":3}],"path":["long"],"extensions":{"code":"VALUE_TOO_LONG","actual":3,"limit":1,"unit":"BYTES"}}],"data":null}"#,
            ),
            (r#"{ long(of: " e ") }"#, r#"{"data":{"long":"e"}}"#),
            (
                r#"{ texts(of: { b: " b " }) }"#,
                r#"{"data":{"texts":" a |b|[1, 2]"}}"#,
            ),
            (
                r#"{ texts(of: { a: " c ", b: "", numbers: [] }) }"#,
                r#"{"data":{"texts":"c||[]"}}"#,
            ),
        ] {
            for (kind, schema) in schemas() {
                let response = schema.execute(Request::new(query)).await;
                let written = serde_json::to_string(&response).unwrap();
                assert_eq!(written, expected, "{kind}: {query}");
            }
        }
    }

    #[tokio::test]
    async fn a_field_may_have_a_narrower_type_than_that_of_the_interface() {
        const QUERY: &str = "{ parent { child { __typename id } ... on Tree { leaf: child { ... on Node { id } } } } }";
        for (kind, schema) in schemas() {
            let response = schema.execute(Request::new(QUERY)).await;
            assert_eq!(
                serde_json::to_string(&response).unwrap(),
                r#"{"data":{"parent":{"child":{"__typename":"Leaf","id":1},"leaf":{"id":1}}}}"#,
                "{kind}"
            );
        }
    }

    #[tokio::test]
    async fn arguments_of_a_subscription_are_checked() {
        for (query, expected) in [
            (
                "subscription { count(to: 2) }",
                vec![r#"{"data":{"count":0}}"#, r#"{"data":{"count":1}}"#],
            ),
            (
                "subscription { count(to: 4) }",
                vec![
                    r#"{"errors":[{"message":"Failed to parse \"Int\": the value is 4, must be less than or equal to 3","locations":[{"line":1,"column":26}],"path":["count"],"extensions":{"code":"VALUE_TOO_LARGE","actual":4,"limit":3}}]}"#,
                ],
            ),
        ] {
            for (kind, schema) in schemas() {
                let events = schema.execute_stream(Request::new(query), None);
                let events: Vec<_> = events
                    .map(|event| serde_json::to_string(&event).unwrap())
                    .collect()
                    .await;
                assert_eq!(events, expected, "{kind}: {query}");
            }
        }
    }

    #[tokio::test]
    async fn a_schema_may_have_a_default_for_caching() {
        for (default, query, expected) in [
            (None, "{ number }", Some("no-store")),
            (None, "{ sixty }", Some("max-age=60")),
            (None, "{ sixty number }", Some("no-store")),
            (Some(0), "{ number }", Some("no-store")),
            (Some(45), "{ number }", Some("max-age=45")),
            (Some(45), "{ sixty }", Some("max-age=60")),
            (Some(45), "{ sixty number }", Some("max-age=45")),
        ] {
            let mut of_types = Schema::build(Query, EmptyMutation, Events);
            let mut of_names = of_names();
            if let Some(seconds) = default {
                of_types = of_types.default_max_age(seconds);
                of_names = of_names.default_max_age(seconds);
            }
            for (kind, schema) in [
                ("types", of_types.finish().unwrap().into_any()),
                ("names", of_names.finish().unwrap().into_any()),
            ] {
                let response = schema.execute(Request::new(query)).await;
                let written = response.cache_control_header();
                assert_eq!(written.as_deref(), expected, "{kind}: {default:?} {query}");
            }
        }
    }

    #[tokio::test]
    async fn a_batch_may_be_cached_as_long_as_its_responses() {
        for (queries, expected) in [
            (["{ sixty }", "{ thirty }"], "max-age=30, private"),
            (["{ sixty }", "{ sixty }"], "max-age=60"),
            (["{ sixty }", "{ number }"], "no-store"),
        ] {
            for (kind, schema) in schemas() {
                let batch = BatchRequest::Batch(queries.map(Request::new).into());
                let response = schema.execute_batch(batch).await;
                assert!(response.is_ok(), "{kind}: {queries:?}");
                let written = response.cache_control().value();
                assert_eq!(written.as_deref(), Some(expected), "{kind}: {queries:?}");
            }
        }
    }

    #[cfg(feature = "regex")]
    #[tokio::test]
    async fn a_text_that_does_not_match_is_refused() {
        use graphql_turbo::validators::{Pattern, regex};

        struct Query;

        #[Object]
        impl Query {
            async fn number(
                &self,
                #[graphql(validator(regex = "^[0-9]+$"))] of: Option<String>,
            ) -> Option<String> {
                of
            }

            async fn numbers(
                &self,
                #[graphql(validator(list, regex = "^[0-9]+$"))] of: Vec<String>,
            ) -> i32 {
                of.len().try_into().unwrap()
            }
        }

        let digits = || Pattern::compile("^[0-9]+$").unwrap();
        let (one, each) = (digits(), digits());
        let number = Field::new("number", TypeRef::named("String"), |ctx| {
            FieldFuture::new(async move { Ok(ctx.args.get("of").map(|of| of.as_value().clone())) })
        })
        .argument(
            InputValue::new("of", TypeRef::named("String"))
                .validator(move |of: &String| regex(of, &one)),
        );
        let numbers = Field::new("numbers", TypeRef::named_nn("Int"), |ctx| {
            FieldFuture::new(
                async move { Ok(Some(Value::from(ctx.args.try_get("of")?.list()?.len()))) },
            )
        })
        .argument(
            InputValue::new("of", TypeRef::named_nn_list_nn("String"))
                .item_validator(move |of: &String| regex(of, &each)),
        );
        let of_names = dynamic::Schema::build("Query", None, None)
            .register(dynamic::Object::new("Query").field(number).field(numbers))
            .finish()
            .unwrap();
        let of_types = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        for (kind, schema) in [
            ("types", of_types.into_any()),
            ("names", of_names.into_any()),
        ] {
            for (query, expected) in [
                (
                    r#"{ number(of: "12") numbers(of: ["1", "2"]) }"#,
                    r#"{"data":{"number":"12","numbers":2}}"#,
                ),
                (
                    r#"{ number(of: "1a") }"#,
                    r#"{"errors":[{"message":"Failed to parse \"String\": value doesn't match expected format '^[0-9]+$'","locations":[{"line":1,"column":14}],"path":["number"],"extensions":{"code":"VALUE_PATTERN_MISMATCH","pattern":"^[0-9]+$"}}],"data":{"number":null}}"#,
                ),
                (
                    r#"{ numbers(of: ["1", "a"]) }"#,
                    r#"{"errors":[{"message":"Failed to parse \"String\": value doesn't match expected format '^[0-9]+$'","locations":[{"line":1,"column":15}],"path":["numbers"],"extensions":{"code":"VALUE_PATTERN_MISMATCH","index":1,"path":[1],"pattern":"^[0-9]+$"}}],"data":null}"#,
                ),
            ] {
                let response = schema.execute(Request::new(query)).await;
                let written = serde_json::to_string(&response).unwrap();
                assert_eq!(written, expected, "{kind}: {query}");
            }
        }
    }
}
