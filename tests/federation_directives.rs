// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The directives of federation that are newer than what every subgraph links: where they
//! are in the SDL, and which version that links.

#![cfg(feature = "resolvers")]
#![allow(dead_code)]

use graphql_turbo::*;

fn federated<Q: ObjectType + 'static>(query: Q) -> String {
    Schema::build(query, EmptyMutation, EmptySubscription)
        .enable_federation()
        .finish()
        .unwrap()
        .sdl_with_options(SDLExportOptions::new().federation())
}

/// The version and the names that a SDL imports after those that all have.
fn linked(sdl: &str) -> (&str, &str) {
    let (_, link) = sdl
        .split_once("https://specs.apollo.dev/federation/v")
        .unwrap();
    let (version, imports) = link.split_once('"').unwrap();
    let (_, imports) = imports.split_once("\"@requiresScopes\"").unwrap();
    (version, imports.split_once(']').unwrap().0)
}

/// All of it, as it was before there were newer directives.
#[test]
fn a_schema_without_them_stays_as_it_is() {
    #[derive(SimpleObject)]
    #[graphql(shareable, tag = "t", requires_scopes = "a b")]
    struct Product {
        id: ID,
        #[graphql(override_from = "Products", requires_scopes = "c")]
        in_stock: bool,
    }

    struct Query;

    #[Object]
    impl Query {
        #[graphql(entity)]
        async fn product(&self, _id: ID) -> Option<Product> {
            None
        }

        async fn named(&self, #[graphql(inaccessible)] _name: Option<String>) -> i32 {
            1
        }
    }

    assert_eq!(
        federated(Query),
        concat!(
            "type Product @key(fields: \"id\") @shareable @tag(name: \"t\") ",
            "@requiresScopes(scopes: [[\"a\", \"b\"]]) {\n",
            "\tid: ID!\n",
            "\tinStock: Boolean! @override(from: \"Products\") @requiresScopes(scopes: [[\"c\"]])\n",
            "}\n\n",
            "type Query {\n",
            "\tnamed(name: String @inaccessible): Int!\n",
            "}\n\n",
            "extend schema @link(\n",
            "\turl: \"https://specs.apollo.dev/federation/v2.5\",\n",
            "\timport: [\"@key\", \"@tag\", \"@shareable\", \"@inaccessible\", \"@override\", ",
            "\"@external\", \"@provides\", \"@requires\", \"@composeDirective\", ",
            "\"@interfaceObject\", \"@requiresScopes\"]\n",
            ")\n",
        )
    );
}

#[derive(Enum, Copy, Clone, PartialEq, Eq)]
#[graphql(authenticated, policy = "p q", policy = "r", cost = -1)]
enum Side {
    Left,
}

/// One that needs code, since its name does.
#[derive(Enum, Copy, Clone, PartialEq, Eq)]
#[graphql(name_type, authenticated, cost = 2)]
enum Named {
    One,
}

impl TypeName for Named {
    fn type_name() -> std::borrow::Cow<'static, str> {
        "NamedAtRunTime".into()
    }
}

struct Money(i64);

#[Scalar(authenticated, policy = "money", cost = 3)]
impl ScalarType for Money {
    fn parse(_: Value) -> InputValueResult<Self> {
        Ok(Self(0))
    }

    fn to_value(&self) -> Value {
        Value::from(self.0)
    }
}

#[derive(InputObject)]
struct Filter {
    #[graphql(cost = 4)]
    text: String,
}

#[derive(InputObject)]
struct FilterOf<T: InputType> {
    #[graphql(cost = 5)]
    of: T,
}

#[derive(OneofObject)]
enum Either {
    #[graphql(cost = 6)]
    A(i32),
    B(i32),
}

#[derive(SimpleObject)]
#[graphql(
    complex,
    authenticated,
    policy = "user",
    cost = 7,
    cache_tag = "user",
    cache_tag = "user-{$key.id}",
    context = "user",
    context = "me"
)]
struct User {
    #[graphql(authenticated, policy = "a\"b", cost = 8, cache_tag = "id")]
    id: ID,
    #[graphql(override_from = "old", override_label = "percent(10)")]
    name: String,
    side: Side,
    money: Money,
    named: Named,
}

#[ComplexObject]
impl User {
    #[graphql(list_size(
        slicing_arguments("first", "last"),
        require_one_slicing_argument = false
    ))]
    async fn friends(
        &self,
        #[graphql(cost = 9)] _first: Option<i32>,
        _last: Option<i32>,
        #[graphql(from_context = "$user { id }")] _id: Option<ID>,
    ) -> Vec<i32> {
        Vec::new()
    }
}

/// The same for one that needs code.
#[derive(SimpleObject)]
#[graphql(authenticated, cost = 10, cache_tag = "page", context = "page")]
struct Page<T: OutputType> {
    #[graphql(list_size(assumed_size = 50), policy = "items")]
    items: Vec<T>,
    #[graphql(override_from = "old", override_label = "l")]
    total: i32,
}

struct Holder<T>(T);

#[Object(name = "Holder", policy = "holder", context = "holder")]
impl<T: OutputType> Holder<T> {
    #[graphql(cost = 11, list_size(assumed_size = 1, sized_fields("items")))]
    async fn page(
        &self,
        #[graphql(cost = 12, from_context = "$holder { x }")] _x: Option<i32>,
    ) -> Option<Page<i32>> {
        None
    }

    async fn held(&self) -> &T {
        &self.0
    }
}

#[derive(SimpleObject)]
#[graphql(getters)]
struct Cat {
    id: ID,
}

#[derive(Interface)]
#[graphql(
    authenticated,
    policy = "animal",
    context = "animal",
    field(name = "id", ty = "&ID", authenticated, policy = "id")
)]
enum Animal {
    Cat(Cat),
}

#[derive(Union)]
#[graphql(context = "found")]
enum Found {
    Cat(Cat),
}

/// One that needs code.
#[derive(Union)]
#[graphql(name_type, context = "named")]
enum FoundToo {
    Cat(Cat),
}

impl TypeName for FoundToo {
    fn type_name() -> std::borrow::Cow<'static, str> {
        "FoundAtRunTime".into()
    }
}

struct Everything;

#[Object(name = "Query")]
impl Everything {
    #[graphql(entity)]
    async fn user(&self, _id: ID) -> Option<User> {
        None
    }

    async fn holder(&self, _a: Filter, _b: FilterOf<i32>, _c: Either) -> Holder<i32> {
        Holder(1)
    }

    async fn animal(&self) -> Option<Animal> {
        None
    }

    async fn found(&self) -> Option<Found> {
        None
    }

    async fn found_too(&self) -> Option<FoundToo> {
        None
    }
}

#[test]
fn where_the_macros_put_them() {
    let sdl = federated(Everything);
    for expected in [
        "enum Side @authenticated @policy(policies: [[\"p\", \"q\"], [\"r\"]]) @cost(weight: -1) {",
        "enum NamedAtRunTime @authenticated @cost(weight: 2) {",
        "scalar Money @authenticated @policy(policies: [[\"money\"]]) @cost(weight: 3)\n",
        "\ttext: String! @cost(weight: 4)\n",
        "\tof: Int! @cost(weight: 5)\n",
        "\ta: Int @cost(weight: 6)\n\tb: Int\n",
        "type User @key(fields: \"id\") @authenticated @policy(policies: [[\"user\"]]) \
         @cost(weight: 7) @cacheTag(format: \"user\") @cacheTag(format: \"user-{$key.id}\") \
         @context(name: \"user\") @context(name: \"me\") {\n",
        "\tid: ID! @authenticated @policy(policies: [[\"a\\\"b\"]]) @cost(weight: 8) \
         @cacheTag(format: \"id\")\n",
        "\tname: String! @override(from: \"old\", label: \"percent(10)\")\n",
        "\tfriends(first: Int @cost(weight: 9), last: Int, \
         id: ID @fromContext(field: \"$user { id }\")): [Int!]! \
         @listSize(slicingArguments: [\"first\", \"last\"], requireOneSlicingArgument: false)\n",
        " @authenticated @cost(weight: 10) @cacheTag(format: \"page\") @context(name: \"page\") {\n\
         \titems: [Int!]! @policy(policies: [[\"items\"]]) @listSize(assumedSize: 50)\n\
         \ttotal: Int! @override(from: \"old\", label: \"l\")\n",
        "type Holder @policy(policies: [[\"holder\"]]) @context(name: \"holder\") {\n\
         \tpage(x: Int @cost(weight: 12) @fromContext(field: \"$holder { x }\")): Page \
         @cost(weight: 11) @listSize(assumedSize: 1, sizedFields: [\"items\"])\n",
        "interface Animal @authenticated @policy(policies: [[\"animal\"]]) \
         @context(name: \"animal\") {\n\
         \tid: ID! @authenticated @policy(policies: [[\"id\"]])\n",
        "union Found @context(name: \"found\") = Cat",
        "union FoundAtRunTime @context(name: \"named\") = Cat",
    ] {
        assert!(sdl.contains(expected), "{expected}\n{sdl}");
    }
    assert_eq!(
        linked(&sdl),
        (
            "2.12",
            ", \"@authenticated\", \"@policy\", \"@context\", \"@fromContext\", \"@cost\", \
             \"@listSize\", \"@cacheTag\""
        )
    );
}

/// The fields of a flattened argument have those that they have in the input object.
#[test]
fn the_fields_of_a_flattened_argument_have_theirs() {
    #[derive(InputObject)]
    struct Paging {
        #[graphql(cost = 2, tag = "paging", inaccessible)]
        first: Option<i32>,
        after: Option<i32>,
    }

    #[derive(SimpleObject, Default)]
    #[graphql(complex)]
    struct Shelf {
        id: i32,
    }

    #[ComplexObject]
    impl Shelf {
        async fn books(&self, #[graphql(flatten)] _page: Paging) -> i32 {
            1
        }
    }

    #[derive(Interface)]
    #[graphql(field(name = "books", ty = "i32", arg(name = "page", ty = "Paging", flatten)))]
    enum Holds {
        Shelf(Shelf),
    }

    struct Query;

    #[Object]
    impl Query {
        async fn holds(&self) -> Holds {
            Shelf::default().into()
        }

        async fn plain(
            &self,
            #[graphql(cost = 1)] _x: i32,
            #[graphql(flatten)] _page: Paging,
        ) -> i32 {
            1
        }

        /// This one needs code.
        async fn generic(&self, #[graphql(flatten)] _filter: FilterOf<i32>) -> i32 {
            1
        }
    }

    let sdl = federated(Query);
    let paging = "first: Int @inaccessible @tag(name: \"paging\") @cost(weight: 2), after: Int";
    assert_eq!(
        sdl.matches(&format!("\tbooks({paging}): Int!\n")).count(),
        2,
        "{sdl}"
    );
    for expected in [
        format!("\tplain(x: Int! @cost(weight: 1), {paging}): Int!\n"),
        "\tgeneric(of: Int! @cost(weight: 5)): Int!\n".to_owned(),
    ] {
        assert!(sdl.contains(&expected), "{expected}\n{sdl}");
    }
    assert!(!sdl.contains("input "), "{sdl}");

    // They alone tell which version to link.
    struct Flat;

    #[Object]
    impl Flat {
        async fn flat(&self, #[graphql(flatten)] _filter: Filter) -> i32 {
            1
        }
    }

    let sdl = federated(Flat);
    assert!(
        sdl.contains("\tflat(text: String! @cost(weight: 4)): Int!\n"),
        "{sdl}"
    );
    assert_eq!(linked(&sdl), ("2.9", ", \"@cost\""));
}

/// What is merged, a scalar around another, the arguments of an interface, and those of a
/// directive.
#[test]
fn where_the_other_macros_put_them() {
    #[derive(NewType)]
    #[graphql(
        name,
        authenticated,
        requires_scopes = "read:meters",
        requires_scopes = "admin read:all",
        policy = "meters",
        cost = 1
    )]
    struct Meters(i32);

    #[derive(SimpleObject)]
    struct Size {
        height: Meters,
    }

    #[derive(SimpleObject)]
    struct Weight {
        weight: i32,
    }

    #[derive(MergedObject)]
    #[graphql(
        authenticated,
        requires_scopes = "read:body",
        requires_scopes = "admin read:all",
        policy = "body",
        cost = 2,
        cache_tag = "body",
        cache_tag = "size",
        context = "body"
    )]
    struct Body(Size, Weight);

    /// One that needs code.
    #[derive(MergedObject)]
    #[graphql(name_type, requires_scopes = "read:other", cost = 3)]
    struct Other(Weight);

    impl TypeName for Other {
        fn type_name() -> std::borrow::Cow<'static, str> {
            "OtherAtRunTime".into()
        }
    }

    struct Dog;

    #[Object]
    impl Dog {
        async fn walks(&self, _first: Option<i32>, _of: Option<ID>) -> i32 {
            1
        }
    }

    #[derive(Interface)]
    #[graphql(field(
        name = "walks",
        ty = "i32",
        arg(name = "first", ty = "Option<i32>", cost = 4),
        arg(name = "of", ty = "Option<ID>", from_context = "$body { id }")
    ))]
    enum Walker {
        Dog(Dog),
    }

    #[TypeDirective(location = "Object")]
    fn marked(#[graphql(cost = 5)] by: i32) {}

    #[derive(SimpleObject)]
    #[graphql(directive = marked::apply(1))]
    struct Marked {
        id: ID,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn body(&self) -> Option<Body> {
            None
        }

        async fn other(&self) -> Option<Other> {
            None
        }

        async fn walker(&self) -> Option<Walker> {
            None
        }

        async fn marked(&self) -> Option<Marked> {
            None
        }
    }

    let sdl = federated(Query);
    for expected in [
        "scalar Meters @requiresScopes(scopes: [[\"read:meters\"], [\"admin\", \"read:all\"]]) \
         @authenticated @policy(policies: [[\"meters\"]]) @cost(weight: 1)\n",
        "type Body @requiresScopes(scopes: [[\"read:body\"], [\"admin\", \"read:all\"]]) \
         @authenticated @policy(policies: [[\"body\"]]) @cost(weight: 2) \
         @cacheTag(format: \"body\") @cacheTag(format: \"size\") @context(name: \"body\") {\n",
        "type OtherAtRunTime @requiresScopes(scopes: [[\"read:other\"]]) @cost(weight: 3) {\n",
        "interface Walker {\n\twalks(first: Int @cost(weight: 4), \
         of: ID @fromContext(field: \"$body { id }\")): Int!\n",
        "directive @marked(by: Int! @cost(weight: 5)) on OBJECT\n",
    ] {
        assert!(sdl.contains(expected), "{expected}\n{sdl}");
    }
}

/// An argument of a directive has it, and nothing else does.
#[test]
fn what_the_argument_of_a_directive_has_is_imported() {
    #[TypeDirective(location = "Object")]
    fn marked(#[graphql(cost = 1)] by: i32) {}

    #[derive(SimpleObject)]
    #[graphql(name = "Query", directive = marked::apply(1))]
    struct Marked {
        id: ID,
    }

    let sdl = federated(Marked { id: ID::from("a") });
    assert_eq!(linked(&sdl), ("2.9", ", \"@cost\""));
}

/// They are for the router: neither the SDL for a client nor introspection has one. An
/// argument that the router fills in is an argument like any other.
#[tokio::test]
async fn a_client_sees_none_of_them() {
    let schema = Schema::new(Everything, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl();
    for name in [
        "@authenticated",
        "@policy",
        "@override",
        "@cost",
        "@listSize",
        "@cacheTag",
        "@context",
        "@fromContext",
    ] {
        assert!(!sdl.contains(name), "{name}\n{sdl}");
    }
    let query = "{ __type(name: \"User\") { fields { name args { name type { name } } } } \
                 __schema { directives { name } } }";
    let response = schema.execute(query).await;
    assert_eq!(response.errors, []);
    let response: serde_json::Value = serde_json::from_slice(&response.into_json_text()).unwrap();
    let data = &response["data"];
    let fields = data["__type"]["fields"].as_array().unwrap();
    let friends = fields.iter().find(|it| it["name"] == "friends").unwrap();
    assert_eq!(friends["args"][2]["name"], "id");
    assert_eq!(friends["args"][2]["type"]["name"], "ID");
    let directives = data["__schema"]["directives"].as_array().unwrap();
    assert!(!directives.iter().any(|it| it["name"] == "cost"));
}

/// Each needs a version, and the highest of them is linked.
#[test]
fn the_version_is_as_high_as_it_has_to_be() {
    macro_rules! check {
        ($(($($attribute:tt)*) $version:literal $imports:literal;)*) => {$({
            struct Query;

            #[Object]
            impl Query {
                #[graphql($($attribute)*)]
                async fn value(&self) -> Vec<i32> {
                    Vec::new()
                }
            }

            let sdl = federated(Query);
            assert_eq!(linked(&sdl), ($version, $imports));
        })*};
    }
    check! {
        (tag = "t") "2.5" "";
        (authenticated) "2.5" ", \"@authenticated\"";
        (policy = "p") "2.6" ", \"@policy\"";
        (override_from = "a") "2.5" "";
        (override_from = "a", override_label = "b") "2.7" "";
        (cost = 1) "2.9" ", \"@cost\"";
        (list_size(assumed_size = 1)) "2.9" ", \"@listSize\"";
        (cache_tag = "a") "2.12" ", \"@cacheTag\"";
        (cache_tag = "a", authenticated) "2.12" ", \"@authenticated\", \"@cacheTag\"";
    }
}

#[test]
fn a_version_can_be_asked_for() {
    struct Query;

    #[Object]
    impl Query {
        #[graphql(cost = 1)]
        async fn value(&self) -> i32 {
            1
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let options = SDLExportOptions::new().federation();
    for (version, expected) in [
        // It has no `@cost`.
        (FederationVersion::V2_6, "2.9"),
        (FederationVersion::V2_10, "2.10"),
        (FederationVersion::V2_15, "2.15"),
    ] {
        let sdl = schema.sdl_with_options(options.federation_version(version));
        assert_eq!(linked(&sdl), (expected, ", \"@cost\""));
    }
    let without = SDLExportOptions::new().federation_version(FederationVersion::V2_15);
    assert_eq!(schema.sdl_with_options(without), schema.sdl());
}

/// What is not written needs no version.
#[test]
fn a_type_that_is_left_out_has_no_say() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            1
        }
    }

    struct Subscription;

    #[Subscription]
    impl Subscription {
        async fn count(
            &self,
            #[graphql(cost = 1)] to: i32,
        ) -> impl futures_util::Stream<Item = i32> {
            futures_util::stream::iter(0..to)
        }
    }

    let options = SDLExportOptions::new().federation();
    let schema = Schema::new(Query, EmptyMutation, Subscription).unwrap();
    assert_eq!(linked(&schema.sdl_with_options(options)), ("2.5", ""));
    let schema = Schema::build(Query, EmptyMutation, Subscription)
        .enable_subscription_in_federation()
        .finish()
        .unwrap();
    let sdl = schema.sdl_with_options(options);
    assert_eq!(linked(&sdl), ("2.9", ", \"@cost\""));
    assert!(
        sdl.contains("count(to: Int! @cost(weight: 1)): Int!"),
        "{sdl}"
    );
}

/// A directive of the schema's own and the attribute with its name would both be `@cost`.
#[test]
fn a_directive_of_that_name_is_in_the_way() {
    macro_rules! check {
        ($($name:ident $text:literal $on:tt ($($object:tt)*) ($($argument:tt)*);)*) => {$({
            #[TypeDirective(name = $text, location = "Object")]
            fn $name() {}

            #[derive(SimpleObject)]
            #[graphql(directive = $name::apply())]
            struct Own {
                id: ID,
            }

            struct Query;

            #[Object($($object)*)]
            impl Query {
                async fn own(&self, #[graphql($($argument)*)] _a: Option<i32>) -> Option<Own> {
                    None
                }

                #[graphql $on]
                async fn all(&self) -> Vec<i32> {
                    Vec::new()
                }
            }

            let error = Schema::new(Query, EmptyMutation, EmptySubscription).err();
            let at = concat!("@", $text).to_owned();
            assert_eq!(error, Some(SchemaError::Duplicate { at }));
        })*};
    }
    check! {
        authenticated "authenticated" (authenticated) () ();
        policy "policy" (policy = "a") () ();
        cost "cost" (cost = 1) () ();
        list_size "listSize" (list_size(assumed_size = 1)) () ();
        cache_tag "cacheTag" (cache_tag = "a") () ();
        context "context" () (context = "a") ();
        from_context "fromContext" () () (from_context = "$a { b }");
    }
}

/// It is as it was if the attribute is not used, also beside others of the new ones.
#[test]
fn a_directive_of_that_name_alone_is_left_as_it_is() {
    #[TypeDirective(location = "Object")]
    fn cost(weight: i32) {}

    #[derive(SimpleObject)]
    #[graphql(directive = cost::apply(3))]
    struct Product {
        id: ID,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn product(&self) -> Option<Product> {
            None
        }
    }

    assert_eq!(
        federated(Query),
        concat!(
            "type Product @cost(weight: 3) {\n",
            "\tid: ID!\n",
            "}\n\n",
            "type Query {\n",
            "\tproduct: Product\n",
            "}\n\n",
            "directive @cost(weight: Int!) on OBJECT\n",
            "extend schema @link(\n",
            "\turl: \"https://specs.apollo.dev/federation/v2.5\",\n",
            "\timport: [\"@key\", \"@tag\", \"@shareable\", \"@inaccessible\", \"@override\", ",
            "\"@external\", \"@provides\", \"@requires\", \"@composeDirective\", ",
            "\"@interfaceObject\", \"@requiresScopes\"]\n",
            ")\n",
        )
    );

    struct Other;

    #[Object(name = "Query")]
    impl Other {
        #[graphql(authenticated)]
        async fn product(&self) -> Option<Product> {
            None
        }
    }

    let sdl = federated(Other);
    assert_eq!(linked(&sdl), ("2.5", ", \"@authenticated\""));
    assert!(
        sdl.contains("directive @cost(weight: Int!) on OBJECT\n"),
        "{sdl}"
    );
}

/// The setters of a dynamic schema say the same.
#[cfg(feature = "dynamic-schema")]
#[test]
fn a_dynamic_schema_has_them_too() {
    use graphql_turbo::dynamic::*;

    let field = |name: &str, ty: TypeRef| Field::new(name, ty, |_| FieldFuture::from_value(None));
    let first = InputValue::new("first", TypeRef::named(TypeRef::INT)).cost(1);
    let id = InputValue::new("id", TypeRef::named(TypeRef::ID)).from_context("$user { id }");
    let friends = field("friends", TypeRef::named_nn_list(TypeRef::INT))
        .argument(first)
        .argument(id)
        .authenticated()
        .policy(["a b", "c"])
        .cost(1)
        .cost(2)
        .cache_tag("x")
        .cache_tag("y")
        .list_size(
            ListSize::new()
                .assumed_size(3)
                .slicing_arguments(["first"])
                .sized_fields(["items"])
                .require_one_slicing_argument(false),
        );
    let name = field("name", TypeRef::named(TypeRef::STRING))
        .override_from("old")
        .override_label("percent(1)");
    let user = Object::new("User")
        .field(friends)
        .field(name)
        .field(field("side", TypeRef::named("Side")))
        .field(field("money", TypeRef::named("Money")))
        .implement("Node")
        .authenticated()
        .policy(["p"])
        .cost(4)
        .cache_tag("user")
        .context("user")
        .context("me");
    let node = Interface::new("Node")
        .field(
            InterfaceField::new("name", TypeRef::named(TypeRef::STRING))
                .authenticated()
                .policy(["q"]),
        )
        .authenticated()
        .policy(["r"])
        .context("node");
    let filter = InputObject::new("Filter")
        .field(InputValue::new("text", TypeRef::named(TypeRef::STRING)).cost(5));
    let find = field("find", TypeRef::named("Found"))
        .argument(InputValue::new("filter", TypeRef::named("Filter")));
    let side = Enum::new("Side").item("LEFT").authenticated().policy(["s"]);
    let schema = Schema::build("Query", None, None)
        .register(user)
        .register(node)
        .register(filter)
        .register(side.cost(6))
        .register(Scalar::new("Money").authenticated().policy(["m"]).cost(7))
        .register(Union::new("Found").possible_type("User").context("found"))
        .register(Object::new("Query").field(find))
        .enable_federation()
        .finish()
        .unwrap();
    let sdl = schema.sdl_with_options(SDLExportOptions::new().federation());
    for expected in [
        "type User implements Node @authenticated @policy(policies: [[\"p\"]]) @cost(weight: 4) \
         @cacheTag(format: \"user\") @context(name: \"user\") @context(name: \"me\") {\n",
        "\tfriends(first: Int @cost(weight: 1), id: ID @fromContext(field: \"$user { id }\")): \
         [Int!] @authenticated @policy(policies: [[\"a\", \"b\"], [\"c\"]]) @cost(weight: 2) \
         @cacheTag(format: \"x\") @cacheTag(format: \"y\") @listSize(assumedSize: 3, \
         slicingArguments: [\"first\"], sizedFields: [\"items\"], \
         requireOneSlicingArgument: false)\n",
        "\tname: String @override(from: \"old\", label: \"percent(1)\")\n",
        "interface Node @authenticated @policy(policies: [[\"r\"]]) @context(name: \"node\") {\n\
         \tname: String @authenticated @policy(policies: [[\"q\"]])\n",
        "\ttext: String @cost(weight: 5)\n",
        "enum Side @authenticated @policy(policies: [[\"s\"]]) @cost(weight: 6) {",
        "scalar Money @authenticated @policy(policies: [[\"m\"]]) @cost(weight: 7)\n",
        "union Found @context(name: \"found\") = User",
    ] {
        assert!(sdl.contains(expected), "{expected}\n{sdl}");
    }
    assert_eq!(linked(&sdl).0, "2.12");
    assert!(!schema.sdl().contains("@cost"));
}
