// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a request gives for an argument is read, refused and counted in one way, whether
//! the schema is made of Rust types or at run time.

#![cfg(feature = "dynamic-schema")]

use graphql_turbo::{
    EmptyMutation, EmptySubscription, Enum, ErrorCode, ID, InputObject, InputType, InputValueError,
    InputValueResult, Name, Object, OneofObject, Request, Response, Scalar, ScalarType,
    ValidationMode, Value, Variables,
    dynamic::{self, Field, FieldFuture, InputValue, ResolverContext, TypeRef},
    validators::maximum,
    value,
};

#[derive(Clone, Copy, Enum, Eq, PartialEq)]
enum Side {
    Left,
    Right,
}

struct Even(i32);

fn check_even(value: &Value) -> Result<i32, &'static str> {
    match value {
        Value::Number(number) => match number.as_i64() {
            Some(n) if n % 2 == 0 => Ok(n as i32),
            _ => Err("the number is odd"),
        },
        _ => Err("this is no number"),
    }
}

#[Scalar]
impl ScalarType for Even {
    fn parse(value: Value) -> InputValueResult<Self> {
        check_even(&value)
            .map(Even)
            .map_err(InputValueError::custom)
    }

    fn to_value(&self) -> Value {
        self.0.into()
    }
}

#[derive(InputObject)]
struct Inner {
    #[graphql(default = 7)]
    size: i32,
    #[graphql(default_with = "vec![1, 2]")]
    list: Vec<i32>,
}

#[derive(InputObject)]
struct Filter {
    n: i32,
    side: Option<Side>,
    even: Option<Even>,
    ids: Option<Vec<ID>>,
    #[graphql(default_with = "Inner { size: 7, list: vec![1, 2] }")]
    inner: Inner,
    and: Option<Vec<Filter>>,
    #[graphql(validator(maximum = 9))]
    small: Option<i32>,
    #[graphql(secret, validator(maximum = 9))]
    pin: Option<i32>,
}

#[derive(OneofObject)]
enum By {
    Id(i32),
    Name(String),
}

/// The value without the fields that are null: a dynamic schema has none for what is left
/// out.
fn shown(value: &Value) -> Value {
    match value {
        Value::List(items) => Value::List(items.iter().map(shown).collect()),
        Value::Object(fields) => {
            let mut fields: Vec<(Name, Value)> = fields
                .iter()
                .filter(|(_, value)| **value != Value::Null)
                .map(|(name, value)| (name.clone(), shown(value)))
                .collect();
            fields.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(fields.into_iter().collect())
        }
        // Whoever asks for the name of an enum gets it from the text of a variable as well.
        Value::Enum(name) => Value::String(name.to_string()),
        value => value.clone(),
    }
}

fn text(value: impl InputType) -> String {
    shown(&value.to_value().unwrap()).to_string()
}

#[derive(OneofObject)]
enum Key {
    #[graphql(secret, validator(maximum = 9))]
    Pin(i32),
    Name(String),
}

struct Query;

#[Object]
impl Query {
    async fn int(&self, of: i32) -> String {
        text(of)
    }

    async fn float(&self, of: Option<f64>) -> String {
        text(of)
    }

    async fn id(&self, of: Option<ID>) -> String {
        text(of)
    }

    async fn flag(&self, of: Option<bool>) -> String {
        text(of)
    }

    async fn name(&self, of: Option<String>) -> String {
        tokio::task::yield_now().await;
        text(of)
    }

    /// Its cost is calculated from the argument, before that is read for the field.
    #[graphql(complexity = "usize::from(of.is_some()) + child_complexity")]
    async fn costly(&self, of: Option<Filter>) -> String {
        text(of)
    }

    async fn side(&self, of: Option<Side>) -> String {
        text(of)
    }

    async fn even(&self, of: Option<Even>) -> String {
        text(of)
    }

    async fn ints(&self, of: Option<Vec<i32>>) -> String {
        tokio::task::yield_now().await;
        text(of)
    }

    async fn lists(&self, of: Option<Vec<Vec<i32>>>) -> String {
        text(of)
    }

    async fn filter(&self, of: Option<Filter>) -> String {
        text(of)
    }

    async fn by(&self, of: Option<By>) -> String {
        text(of)
    }

    async fn key(&self, of: Option<Key>) -> String {
        text(of)
    }

    async fn small(
        &self,
        #[graphql(default = 5, validator(maximum = 9))] of: Option<i32>,
    ) -> String {
        text(of)
    }

    async fn code(&self, #[graphql(secret)] of: i32) -> String {
        text(of)
    }

    async fn pin(&self, #[graphql(secret, validator(maximum = 9))] of: Option<i32>) -> String {
        text(of)
    }
}

/// The same as [`Query`].
fn made_at_run_time() -> dynamic::SchemaBuilder {
    fn show(ctx: ResolverContext<'_>) -> FieldFuture<'_> {
        let value = ctx.args.get("of");
        let value = value.map_or(Value::Null, |value| shown(value.as_value()));
        // It holds its argument while the others are asked.
        FieldFuture::new(async move {
            tokio::task::yield_now().await;
            Ok(Some(Value::from(value.to_string())))
        })
    }
    let named = TypeRef::named;
    let int = || named(TypeRef::INT);
    let field = |name: &str, of: InputValue| {
        Field::new(name.to_owned(), TypeRef::named_nn(TypeRef::STRING), show).argument(of)
    };
    let of = |ty: TypeRef| InputValue::new("of", ty);
    let at_most_9 = |of: InputValue| of.validator(|n: &i32| maximum(n, 9));
    let lists = TypeRef::NonNull(Box::new(TypeRef::named_nn_list(TypeRef::INT)));
    let query = dynamic::Object::new("Query")
        .field(field("int", of(TypeRef::named_nn(TypeRef::INT))))
        .field(field("float", of(named(TypeRef::FLOAT))))
        .field(field("id", of(named(TypeRef::ID))))
        .field(field("flag", of(named(TypeRef::BOOLEAN))))
        .field(field("name", of(named(TypeRef::STRING))))
        .field(
            field("costly", of(named("Filter")))
                .complexity(|args, child| usize::from(args.get("of").is_some()) + child),
        )
        .field(field("side", of(named("Side"))))
        .field(field("even", of(named("Even"))))
        .field(field("ints", of(TypeRef::named_nn_list(TypeRef::INT))))
        .field(field("lists", of(TypeRef::List(Box::new(lists)))))
        .field(field("filter", of(named("Filter"))))
        .field(field("by", of(named("By"))))
        .field(field("key", of(named("Key"))))
        .field(field("small", at_most_9(of(int())).default_value(5)))
        .field(field("code", of(TypeRef::named_nn(TypeRef::INT)).secret()))
        .field(field("pin", at_most_9(of(int()).secret())));
    let inner = dynamic::InputObject::new("Inner")
        .field(InputValue::new("size", TypeRef::named_nn(TypeRef::INT)).default_value(7))
        .field(
            InputValue::new("list", TypeRef::named_nn_list_nn(TypeRef::INT))
                .default_value(value!([1, 2])),
        );
    let filter = dynamic::InputObject::new("Filter")
        .field(InputValue::new("n", TypeRef::named_nn(TypeRef::INT)))
        .field(InputValue::new("side", named("Side")))
        .field(InputValue::new("even", named("Even")))
        .field(InputValue::new("ids", TypeRef::named_nn_list(TypeRef::ID)))
        .field(
            InputValue::new("inner", TypeRef::named_nn("Inner"))
                .default_value(value!({ "size": 7, "list": [1, 2] })),
        )
        .field(InputValue::new("and", TypeRef::named_nn_list("Filter")))
        .field(at_most_9(InputValue::new("small", int())))
        .field(at_most_9(InputValue::new("pin", int()).secret()));
    let by = dynamic::InputObject::new("By")
        .oneof()
        .field(InputValue::new("id", int()))
        .field(InputValue::new("name", named(TypeRef::STRING)));
    let key = dynamic::InputObject::new("Key")
        .oneof()
        .field(at_most_9(InputValue::new("pin", int()).secret()))
        .field(InputValue::new("name", named(TypeRef::STRING)));
    dynamic::Schema::build("Query", None, None)
        .register(query)
        .register(inner)
        .register(filter)
        .register(by)
        .register(key)
        .register(dynamic::Enum::new("Side").items(["LEFT", "RIGHT"]))
        .register(
            dynamic::Scalar::new("Even").validator(|value: &Value| check_even(value).map(drop)),
        )
}

/// The answers of the static schema and of the dynamic one.
fn both(mode: ValidationMode, limit: usize, query: &str, variables: &Value) -> [Response; 2] {
    let request = || Request::new(query).variables(Variables::from_value(variables.clone()));
    let built = graphql_turbo::Schema::build(Query, EmptyMutation, EmptySubscription)
        .validation_mode(mode)
        .limit_input_values(limit)
        .finish()
        .unwrap();
    let made = made_at_run_time()
        .validation_mode(mode)
        .limit_input_values(limit)
        .finish()
        .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread().build();
    runtime.unwrap().block_on(async {
        [
            built.execute(request()).await,
            made.execute(request()).await,
        ]
    })
}
/// What the field returns, or the code of each error with where it is, the path of the field,
/// what it says, and the path to what is wrong in the value.
fn said(response: &Response) -> String {
    if response.errors.is_empty() {
        let data = serde_json::to_value(&response.data).unwrap();
        let mut fields = data.as_object().unwrap().values();
        return format!("= {}", fields.next().unwrap().as_str().unwrap());
    }
    let errors = response.errors.iter().map(|err| {
        let code = err
            .code
            .map_or_else(|| "none".to_owned(), |code| code.to_string());
        let places: Vec<_> = err
            .locations()
            .iter()
            .map(|it| format!("{}:{}", it.line, it.column))
            .collect();
        let field = serde_json::to_string(err.path()).unwrap();
        let path = err
            .extensions()
            .get("path")
            .map(|path| format!(" at {path}"))
            .unwrap_or_default();
        format!("{code} {} {field} {}{path}", places.join(","), err.message)
    });
    errors.collect::<Vec<_>>().join(" & ")
}

fn none() -> Value {
    value!({})
}

/// Both schemas answer with this in a mode of validation.
#[track_caller]
fn answers(mode: ValidationMode, query: &str, variables: &Value, expected: &str) {
    let [built, made] = both(mode, 1_000_000, query, variables);
    assert_eq!(said(&built), expected, "static, {mode:?}: {query}");
    assert_eq!(said(&made), expected, "dynamic, {mode:?}: {query}");
}

#[track_caller]
fn same(query: &str, variables: Value, expected: &str) {
    answers(ValidationMode::Strict, query, &variables, expected);
    answers(ValidationMode::Fast, query, &variables, expected);
}

/// The validation finds what is wrong. The fast one does not look, and the field does.
#[track_caller]
fn found_first(query: &str, variables: Value, strict: &str, fast: &str) {
    answers(ValidationMode::Strict, query, &variables, strict);
    answers(ValidationMode::Fast, query, &variables, fast);
}

#[test]
fn values_are_read_the_same() {
    same("{ int(of: 3) }", none(), "= 3");
    same("{ float(of: 1.5) }", none(), "= 1.5");
    same("{ id(of: 1) }", none(), r#"= "1""#);
    same("{ side(of: LEFT) }", none(), r#"= "LEFT""#);
    same(
        "query($v: Side) { side(of: $v) }",
        value!({"v": "RIGHT"}),
        r#"= "RIGHT""#,
    );
    same("{ even(of: 2) }", none(), "= 2");
    same("{ ints(of: 1) }", none(), "= [1]");
    same("{ lists(of: 1) }", none(), "= [[1]]");
    same("{ lists(of: [1, 2]) }", none(), "= [[1], [2]]");
    same(
        "{ filter(of: {n: 1}) }",
        none(),
        "= {inner: {list: [1, 2], size: 7}, n: 1}",
    );
    same(
        "{ filter(of: {n: 1, inner: {}}) }",
        none(),
        "= {inner: {list: [1, 2], size: 7}, n: 1}",
    );
    same(
        "{ filter(of: {n: 1, inner: {size: 1, list: 3}, ids: 1}) }",
        none(),
        r#"= {ids: ["1"], inner: {list: [3], size: 1}, n: 1}"#,
    );
    same(
        "query($v: Filter) { filter(of: $v) }",
        value!({"v": {"n": 1, "and": {"n": 1}}}),
        "= {and: [{inner: {list: [1, 2], size: 7}, n: 1}], inner: {list: [1, 2], size: 7}, n: 1}",
    );
    same(
        "query($v: Inner) { filter(of: {n: 1, inner: $v}) }",
        none(),
        "= {inner: {list: [1, 2], size: 7}, n: 1}",
    );
    same("{ by(of: {id: 1}) }", none(), "= {id: 1}");
    same("{ key(of: {pin: 9}) }", none(), "= {pin: 9}");
    same("{ small }", none(), "= 5");
    same("query($v: Int) { small(of: $v) }", none(), "= 5");
    same("{ small(of: null) }", none(), "= null");
}

#[test]
fn what_the_field_finds_is_said_the_same() {
    same(
        "query($v: Int!) { int(of: $v) }",
        none(),
        r#"BAD_USER_INPUT 1:7 [] Variable "$v" of the required type "Int!" was not provided. at []"#,
    );
    same(
        "query($v: Int = 3) { int(of: $v) }",
        value!({"v": null}),
        r#"BAD_USER_INPUT 1:30 ["int"] Expected input type "Int", found null."#,
    );
    same(
        "query($v: Int!) { int(of: $v) }",
        value!({"v": 2147483648_i64}),
        r#"BAD_USER_INPUT 1:7 [] Invalid value for variable "v", expected type "Int": Only integers from -2147483648 to 2147483647 are accepted. at []"#,
    );
    same(
        "query($v: Int!) { int(of: $v) }",
        value!({"v": 0.0}),
        r#"BAD_USER_INPUT 1:7 [] Invalid value for variable "v", expected type "Int": Only integers of up to 64 bits are accepted. at []"#,
    );
    same(
        "query($v: Side) { side(of: $v) }",
        value!({"v": "UP"}),
        r#"BAD_USER_INPUT 1:7 [] Invalid value for variable "v", enumeration type "Side" does not contain the value "UP" at []"#,
    );
    same(
        "query($v: Int = 1) { ints(of: [1, $v]) }",
        value!({"v": null}),
        r#"BAD_USER_INPUT 1:31 ["ints"] Expected input type "Int", found null. (occurred while parsing "[Int!]") at [1]"#,
    );
    same(
        "query($v: Int = 1) { filter(of: {n: $v}) }",
        value!({"v": null}),
        r#"BAD_USER_INPUT 1:33 ["filter"] Expected input type "Int", found null. (occurred while parsing "Filter") at ["n"]"#,
    );
    same(
        "query($v: Int = 1) { filter(of: {n: 1, inner: {size: $v}}) }",
        value!({"v": null}),
        r#"BAD_USER_INPUT 1:33 ["filter"] Expected input type "Int", found null. (occurred while parsing "Inner") (occurred while parsing "Filter") at ["inner", "size"]"#,
    );
    same(
        "query($v: Int = 1) { filter(of: {n: 1, and: [{n: $v}]}) }",
        value!({"v": null}),
        r#"BAD_USER_INPUT 1:33 ["filter"] Expected input type "Int", found null. (occurred while parsing "Filter") (occurred while parsing "[Filter!]") (occurred while parsing "Filter") at ["and", 0, "n"]"#,
    );
    same(
        "query($v: Filter) { filter(of: $v) }",
        value!({"v": {"n": 1, "and": {}}}),
        r#"BAD_USER_INPUT 1:7 [] Invalid value for variable "v.and", field "n" of type "Int!" is required but not provided at ["and"]"#,
    );
    same(
        "query($v: Inner!) { filter(of: {n: 1, inner: $v}) }",
        none(),
        r#"BAD_USER_INPUT 1:7 [] Variable "$v" of the required type "Inner!" was not provided. at []"#,
    );
    same(
        "query($v: Inner = {}) { filter(of: {n: 1, inner: $v}) }",
        value!({"v": null}),
        r#"BAD_USER_INPUT 1:36 ["filter"] Expected input type "Inner", found null. (occurred while parsing "Filter") at ["inner"]"#,
    );
    same(
        "{ filter(of: {n: 1, small: 10}) }",
        none(),
        r#"VALUE_TOO_LARGE 1:14 ["filter"] Failed to parse "Int": the value is 10, must be less than or equal to 9 (occurred while parsing "Filter") at ["small"]"#,
    );
    same(
        "{ filter(of: {n: 1, and: {n: 1, small: 10}}) }",
        none(),
        r#"VALUE_TOO_LARGE 1:14 ["filter"] Failed to parse "Int": the value is 10, must be less than or equal to 9 (occurred while parsing "Filter") (occurred while parsing "[Filter!]") (occurred while parsing "Filter") at ["and", "small"]"#,
    );
    same(
        "{ filter(of: {n: 1, pin: 4321}) }",
        none(),
        r#"VALUE_TOO_LARGE 1:14 ["filter"] Failed to parse "Int": the value is <secret>, must be less than or equal to 9 (occurred while parsing "Filter") at ["pin"]"#,
    );
    same(
        "query($v: Int = 1) { by(of: {id: $v}) }",
        value!({"v": null}),
        r#"BAD_USER_INPUT 1:29 ["by"] Expected input type "Int", found null. (occurred while parsing "By") at ["id"]"#,
    );
    same(
        "query($v: Int!) { by(of: {id: $v}) }",
        none(),
        r#"BAD_USER_INPUT 1:7 [] Variable "$v" of the required type "Int!" was not provided. at []"#,
    );
    same(
        "{ key(of: {pin: 4321}) }",
        none(),
        r#"VALUE_TOO_LARGE 1:11 ["key"] Failed to parse "Int": the value is <secret>, must be less than or equal to 9 (occurred while parsing "Key") at ["pin"]"#,
    );
    same(
        "query($v: Key!) { key(of: $v) }",
        value!({"v": {"pin": 4321, "name": "a"}}),
        r#"BAD_USER_INPUT 1:7 [] Invalid value for variable "v", Oneof input objects require exactly one field at []"#,
    );
    same(
        "query($v: Int = 1) { key(of: {pin: $v}) }",
        value!({"v": null}),
        r#"BAD_USER_INPUT 1:30 ["key"] Expected input type "Int", found <secret>. (occurred while parsing "Key") at ["pin"]"#,
    );
    same(
        "{ small(of: 10) }",
        none(),
        r#"VALUE_TOO_LARGE 1:13 ["small"] Failed to parse "Int": the value is 10, must be less than or equal to 9"#,
    );
    same(
        "{ pin(of: 4321) }",
        none(),
        r#"VALUE_TOO_LARGE 1:11 ["pin"] Failed to parse "Int": the value is <secret>, must be less than or equal to 9"#,
    );
    same(
        "query($v: Int = 1) { code(of: $v) }",
        value!({"v": null}),
        r#"BAD_USER_INPUT 1:31 ["code"] Expected input type "Int", found <secret>."#,
    );
}

#[test]
fn what_the_validation_finds_is_said_the_same() {
    // It has all fields with a default, so only the one that is not in the type is wrong.
    found_first(
        "{ filter(of: {n: 1, inner: {size: 1, list: [2], more: 3}}) }",
        none(),
        r#"BAD_USER_INPUT 1:10 [] Invalid value for argument "of.inner", unknown field "more" of type "Inner""#,
        "= {inner: {list: [2], size: 1}, n: 1}",
    );
    // Nothing looks at the variable, as the schema does not have its type.
    found_first(
        "query($v: Other) { filter(of: $v) }",
        value!({"v": {"n": 1, "inner": {"size": 1, "list": [2]}, "more": 3}}),
        r#"GRAPHQL_VALIDATION_FAILED 1:7 [] Unknown type "Other""#,
        "= {inner: {list: [2], size: 1}, n: 1}",
    );
    found_first(
        "{ int(of: 2147483648) }",
        none(),
        r#"BAD_USER_INPUT 1:7 [] Invalid value for argument "of", expected type "Int": Only integers from -2147483648 to 2147483647 are accepted."#,
        r#"BAD_USER_INPUT 1:11 ["int"] Failed to parse "Int": Only integers from -2147483648 to 2147483647 are accepted."#,
    );
    found_first(
        "{ int(of: 1.5) }",
        none(),
        r#"BAD_USER_INPUT 1:7 [] Invalid value for argument "of", expected type "Int": Only integers of up to 64 bits are accepted."#,
        r#"BAD_USER_INPUT 1:11 ["int"] Failed to parse "Int": Only integers of up to 64 bits are accepted."#,
    );
    found_first(
        r#"{ int(of: "1") }"#,
        none(),
        r#"BAD_USER_INPUT 1:7 [] Invalid value for argument "of", expected type "Int""#,
        r#"BAD_USER_INPUT 1:11 ["int"] Expected input type "Int", found "1"."#,
    );
    found_first(
        "{ int }",
        none(),
        r#"GRAPHQL_VALIDATION_FAILED 1:3 [] Field "int" argument "of" of type "Int!" is required but not provided"#,
        r#"BAD_USER_INPUT 1:3 ["int"] Expected input type "Int", found null."#,
    );
    found_first(
        "{ int(of: null) }",
        none(),
        r#"BAD_USER_INPUT 1:7 [] Invalid value for argument "of", expected type "Int""#,
        r#"BAD_USER_INPUT 1:11 ["int"] Expected input type "Int", found null."#,
    );
    found_first(
        r#"{ float(of: "1") }"#,
        none(),
        r#"BAD_USER_INPUT 1:9 [] Invalid value for argument "of", expected type "Float""#,
        r#"BAD_USER_INPUT 1:13 ["float"] Expected input type "Float", found "1"."#,
    );
    found_first(
        "{ id(of: 1.5) }",
        none(),
        r#"BAD_USER_INPUT 1:6 [] Invalid value for argument "of", expected type "ID""#,
        r#"BAD_USER_INPUT 1:10 ["id"] Expected input type "ID", found 1.5."#,
    );
    found_first(
        "{ id(of: true) }",
        none(),
        r#"BAD_USER_INPUT 1:6 [] Invalid value for argument "of", expected type "ID""#,
        r#"BAD_USER_INPUT 1:10 ["id"] Expected input type "ID", found true."#,
    );
    found_first(
        "{ flag(of: 1) }",
        none(),
        r#"BAD_USER_INPUT 1:8 [] Invalid value for argument "of", expected type "Boolean""#,
        r#"BAD_USER_INPUT 1:12 ["flag"] Expected input type "Boolean", found 1."#,
    );
    found_first(
        "{ name(of: 1) }",
        none(),
        r#"BAD_USER_INPUT 1:8 [] Invalid value for argument "of", expected type "String""#,
        r#"BAD_USER_INPUT 1:12 ["name"] Expected input type "String", found 1."#,
    );
    found_first(
        "{ side(of: UP) }",
        none(),
        r#"BAD_USER_INPUT 1:8 [] Invalid value for argument "of", enumeration type "Side" does not contain the value "UP""#,
        r#"BAD_USER_INPUT 1:12 ["side"] Failed to parse "Side": enumeration type "Side" does not contain the value "UP""#,
    );
    found_first(
        "{ side(of: 1) }",
        none(),
        r#"BAD_USER_INPUT 1:8 [] Invalid value for argument "of", expected type "Side""#,
        r#"BAD_USER_INPUT 1:12 ["side"] Expected input type "Side", found 1."#,
    );
    found_first(
        "{ even(of: 3) }",
        none(),
        r#"BAD_USER_INPUT 1:8 [] Invalid value for argument "of", expected type "Even": the number is odd"#,
        r#"BAD_USER_INPUT 1:12 ["even"] Failed to parse "Even": the number is odd"#,
    );
    found_first(
        r#"{ even(of: "a") }"#,
        none(),
        r#"BAD_USER_INPUT 1:8 [] Invalid value for argument "of", expected type "Even": this is no number"#,
        r#"BAD_USER_INPUT 1:12 ["even"] Failed to parse "Even": this is no number"#,
    );
    found_first(
        "{ ints(of: [1, null]) }",
        none(),
        r#"BAD_USER_INPUT 1:8 [] Invalid value for argument "of.1", expected type "Int""#,
        r#"BAD_USER_INPUT 1:12 ["ints"] Expected input type "Int", found null. (occurred while parsing "[Int!]") at [1]"#,
    );
    found_first(
        r#"{ ints(of: [1, "a"]) }"#,
        none(),
        r#"BAD_USER_INPUT 1:8 [] Invalid value for argument "of.1", expected type "Int""#,
        r#"BAD_USER_INPUT 1:12 ["ints"] Expected input type "Int", found "a". (occurred while parsing "[Int!]") at [1]"#,
    );
    found_first(
        r#"{ ints(of: "a") }"#,
        none(),
        r#"BAD_USER_INPUT 1:8 [] Invalid value for argument "of", expected type "Int""#,
        r#"BAD_USER_INPUT 1:12 ["ints"] Expected input type "Int", found "a". (occurred while parsing "[Int!]")"#,
    );
    found_first(
        "query($v: Int = 1) { ints(of: $v) }",
        value!({"v": null}),
        r#"GRAPHQL_VALIDATION_FAILED 1:7,1:22 [] Variable "v" of type "Int" used in position expecting type "[Int!]""#,
        "= null",
    );
    found_first(
        "query($v: Int) { ints(of: $v) }",
        none(),
        r#"GRAPHQL_VALIDATION_FAILED 1:7,1:18 [] Variable "v" of type "Int" used in position expecting type "[Int!]""#,
        "= null",
    );
    found_first(
        "query($v: Int = 1) { lists(of: [1, $v]) }",
        value!({"v": null}),
        r#"GRAPHQL_VALIDATION_FAILED 1:7,1:22 [] Variable "v" of type "Int" used in position expecting type "[Int!]!""#,
        r#"BAD_USER_INPUT 1:32 ["lists"] Expected input type "[Int!]", found null. (occurred while parsing "[[Int!]!]") at [1]"#,
    );
    found_first(
        "{ filter(of: {}) }",
        none(),
        r#"BAD_USER_INPUT 1:10 [] Invalid value for argument "of", field "n" of type "Int!" is required but not provided"#,
        r#"BAD_USER_INPUT 1:14 ["filter"] Expected input type "Int", found null. (occurred while parsing "Filter") at ["n"]"#,
    );
    found_first(
        "{ filter(of: 1) }",
        none(),
        r#"BAD_USER_INPUT 1:10 [] Invalid value for argument "of", expected type "Filter""#,
        r#"BAD_USER_INPUT 1:14 ["filter"] Expected input type "Filter", found 1."#,
    );
    found_first(
        "{ filter(of: {n: 1, more: 1}) }",
        none(),
        r#"BAD_USER_INPUT 1:10 [] Invalid value for argument "of", unknown field "more" of type "Filter""#,
        "= {inner: {list: [1, 2], size: 7}, n: 1}",
    );
    found_first(
        "{ filter(of: {n: null}) }",
        none(),
        r#"BAD_USER_INPUT 1:10 [] Invalid value for argument "of.n", expected type "Int""#,
        r#"BAD_USER_INPUT 1:14 ["filter"] Expected input type "Int", found null. (occurred while parsing "Filter") at ["n"]"#,
    );
    found_first(
        "{ filter(of: {n: 1, side: UP}) }",
        none(),
        r#"BAD_USER_INPUT 1:10 [] Invalid value for argument "of.side", enumeration type "Side" does not contain the value "UP""#,
        r#"BAD_USER_INPUT 1:14 ["filter"] Failed to parse "Side": enumeration type "Side" does not contain the value "UP" (occurred while parsing "Filter") at ["side"]"#,
    );
    found_first(
        "{ filter(of: {n: 1, even: 3}) }",
        none(),
        r#"BAD_USER_INPUT 1:10 [] Invalid value for argument "of.even", expected type "Even": the number is odd"#,
        r#"BAD_USER_INPUT 1:14 ["filter"] Failed to parse "Even": the number is odd (occurred while parsing "Filter") at ["even"]"#,
    );
    found_first(
        "{ filter(of: {n: 1, and: [{n: 1, even: 3}]}) }",
        none(),
        r#"BAD_USER_INPUT 1:10 [] Invalid value for argument "of.and.0.even", expected type "Even": the number is odd"#,
        r#"BAD_USER_INPUT 1:14 ["filter"] Failed to parse "Even": the number is odd (occurred while parsing "Filter") (occurred while parsing "[Filter!]") (occurred while parsing "Filter") at ["and", 0, "even"]"#,
    );
    found_first(
        r#"{ filter(of: {n: 1, pin: "4321"}) }"#,
        none(),
        r#"BAD_USER_INPUT 1:10 [] Invalid value for argument "of.pin", expected type "Int""#,
        r#"BAD_USER_INPUT 1:14 ["filter"] Expected input type "Int", found <secret>. (occurred while parsing "Filter") at ["pin"]"#,
    );
    found_first(
        "{ by(of: {}) }",
        none(),
        r#"BAD_USER_INPUT 1:6 [] Invalid value for argument "of", Oneof input objects require exactly one field"#,
        r#"BAD_USER_INPUT 1:10 ["by"] Failed to parse "By": Oneof input objects require exactly one field"#,
    );
    found_first(
        r#"{ by(of: {id: 1, name: "a"}) }"#,
        none(),
        r#"BAD_USER_INPUT 1:6 [] Invalid value for argument "of", Oneof input objects require exactly one field"#,
        r#"BAD_USER_INPUT 1:10 ["by"] Failed to parse "By": Oneof input objects require exactly one field"#,
    );
    found_first(
        "{ by(of: {id: null}) }",
        none(),
        r#"BAD_USER_INPUT 1:6 [] Invalid value for argument "of", Oneof Input Objects require that exactly one field must be supplied and that field must not be null"#,
        r#"BAD_USER_INPUT 1:10 ["by"] Expected input type "Int", found null. (occurred while parsing "By") at ["id"]"#,
    );
    found_first(
        "{ by(of: {more: 1}) }",
        none(),
        r#"BAD_USER_INPUT 1:6 [] Invalid value for argument "of", unknown field "more" of type "By""#,
        r#"BAD_USER_INPUT 1:10 ["by"] Failed to parse "By": unknown field "more" of type "By""#,
    );
    found_first(
        "{ by(of: {name: 1}) }",
        none(),
        r#"BAD_USER_INPUT 1:6 [] Invalid value for argument "of.name", expected type "String""#,
        r#"BAD_USER_INPUT 1:10 ["by"] Expected input type "String", found 1. (occurred while parsing "By") at ["name"]"#,
    );
    found_first(
        "query($v: Int) { by(of: {id: $v}) }",
        none(),
        r#"GRAPHQL_VALIDATION_FAILED 1:7,1:18 [] Variable "v" of type "Int" must be non-nullable to be used for OneOf Input Object "By""#,
        r#"BAD_USER_INPUT 1:25 ["by"] Failed to parse "By": Oneof input objects require exactly one field"#,
    );
    found_first(
        r#"query($v: Int) { by(of: {id: 1, name: "a"}) }"#,
        none(),
        r#"BAD_USER_INPUT 1:21 [] Invalid value for argument "of", Oneof input objects require exactly one field & GRAPHQL_VALIDATION_FAILED 1:7 [] Variable "$v" is not used"#,
        r#"BAD_USER_INPUT 1:25 ["by"] Failed to parse "By": Oneof input objects require exactly one field"#,
    );
    found_first(
        r#"{ key(of: {pin: "4321"}) }"#,
        none(),
        r#"BAD_USER_INPUT 1:7 [] Invalid value for argument "of.pin", expected type "Int""#,
        r#"BAD_USER_INPUT 1:11 ["key"] Expected input type "Int", found <secret>. (occurred while parsing "Key") at ["pin"]"#,
    );
    found_first(
        r#"{ key(of: {pin: 4321, name: "a"}) }"#,
        none(),
        r#"BAD_USER_INPUT 1:7 [] Invalid value for argument "of", Oneof input objects require exactly one field"#,
        r#"BAD_USER_INPUT 1:11 ["key"] Failed to parse "Key": Oneof input objects require exactly one field"#,
    );
    found_first(
        "{ key(of: 1) }",
        none(),
        r#"BAD_USER_INPUT 1:7 [] Invalid value for argument "of", expected type "Key""#,
        r#"BAD_USER_INPUT 1:11 ["key"] Expected input type "Key", found 1."#,
    );
    found_first(
        r#"{ pin(of: "4321") }"#,
        none(),
        r#"BAD_USER_INPUT 1:7 [] Invalid value for argument "of", expected type "Int""#,
        r#"BAD_USER_INPUT 1:11 ["pin"] Expected input type "Int", found <secret>."#,
    );
    found_first(
        "{ code }",
        none(),
        r#"GRAPHQL_VALIDATION_FAILED 1:3 [] Field "code" argument "of" of type "Int!" is required but not provided"#,
        r#"BAD_USER_INPUT 1:3 ["code"] Expected input type "Int", found <secret>."#,
    );
    found_first(
        "{ int(of: $v) }",
        none(),
        r#"GRAPHQL_VALIDATION_FAILED 1:7 [] Variable "$v" is not defined"#,
        r#"BAD_USER_INPUT 1:11 ["int"] Variable v is not defined."#,
    );
}

#[test]
fn a_string_in_a_query_is_no_enum_value() {
    found_first(
        r#"{ side(of: "LEFT") }"#,
        none(),
        r#"BAD_USER_INPUT 1:8 [] Invalid value for argument "of", expected type "Side""#,
        r#"BAD_USER_INPUT 1:12 ["side"] Expected input type "Side", found "LEFT"."#,
    );
    found_first(
        r#"{ filter(of: {n: 1, side: "LEFT"}) }"#,
        none(),
        r#"BAD_USER_INPUT 1:10 [] Invalid value for argument "of.side", expected type "Side""#,
        r#"BAD_USER_INPUT 1:14 ["filter"] Expected input type "Side", found "LEFT". (occurred while parsing "Filter") at ["side"]"#,
    );
    found_first(
        r#"{ filter(of: {n: 1, and: [{n: 1, side: "LEFT"}]}) }"#,
        none(),
        r#"BAD_USER_INPUT 1:10 [] Invalid value for argument "of.and.0.side", expected type "Side""#,
        r#"BAD_USER_INPUT 1:14 ["filter"] Expected input type "Side", found "LEFT". (occurred while parsing "Filter") (occurred while parsing "[Filter!]") (occurred while parsing "Filter") at ["and", 0, "side"]"#,
    );

    // JSON has no other text for it, wherever the variable is.
    let shown = r#"= {inner: {list: [1, 2], size: 7}, n: 1, side: "LEFT"}"#;
    same("{ filter(of: {n: 1, side: LEFT}) }", none(), shown);
    same(
        "query($v: Side) { filter(of: {n: 1, side: $v}) }",
        value!({"v": "LEFT"}),
        shown,
    );
    same(
        "query($v: Filter) { filter(of: $v) }",
        value!({"v": {"n": 1, "side": "LEFT"}}),
        shown,
    );
    same(
        "query($v: Side) { filter(of: {n: 1, and: [{n: 1, side: $v}]}) }",
        value!({"v": "LEFT"}),
        r#"= {and: [{inner: {list: [1, 2], size: 7}, n: 1, side: "LEFT"}], inner: {list: [1, 2], size: 7}, n: 1}"#,
    );
    same(
        "query($v: Side) { costly(of: {n: 1, side: $v}) }",
        value!({"v": "LEFT"}),
        shown,
    );
    same(
        "query($v: Side = LEFT) { side(of: $v) }",
        none(),
        r#"= "LEFT""#,
    );
}

/// The query reads this many values beyond its own, on both schemas. The static one makes
/// this many filters of them, which count for the memory they take.
#[track_caller]
fn takes(values: usize, filters: usize, query: &str, variables: Value) {
    let room = filters * ((size_of::<Filter>() - 1) / 64);
    let run = |spare: usize| {
        let [built, _] = both(ValidationMode::Strict, spare + room, query, &variables);
        let [_, made] = both(ValidationMode::Strict, spare, query, &variables);
        [built, made]
    };
    for answer in run(values) {
        assert!(answer.errors.is_empty(), "{query}: {:?}", answer.errors);
    }
    let [built, made] = run(values - 1).map(|answer| {
        assert_eq!(answer.errors.len(), 1, "{query}");
        assert_eq!(answer.errors[0].code, Some(ErrorCode::TooManyInputValues));
        said(&answer)
    });
    assert_eq!(built, made, "{query}");
}

#[test]
fn values_count_the_same() {
    let many = |item: Value| Value::List(vec![item; 200]);
    let ints = value!({ "v": (many(value!(1))) });
    // The variables are free once, and so is one for each item of the query.
    takes(
        194,
        0,
        "query($v: [Int!]) { a: ints(of: $v) b: ints(of: $v) }",
        ints.clone(),
    );
    // Each number has a list made around it.
    takes(194, 0, "query($v: [[Int!]!]) { lists(of: $v) }", ints);
    // Each filter has the default of `inner`: an object with two names, a number, and a
    // list of two.
    let filters = value!({ "v": { "n": 1, "and": (many(value!({ "n": 1 }))) } });
    takes(1403, 201, "query($v: Filter) { filter(of: $v) }", filters);
    // And here only the defaults in it.
    let filters = value!({ "v": { "n": 1, "and": (many(value!({ "n": 1, "inner": {} }))) } });
    takes(803, 201, "query($v: Filter) { filter(of: $v) }", filters);
    // A long text counts by its length.
    let text = value!({ "v": ("x".repeat(6400)) });
    takes(
        194,
        0,
        "query($v: String) { a: name(of: $v) b: name(of: $v) c: name(of: $v) }",
        text,
    );
}
