// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A type without parameters is described by a table, and one with parameters by code that
//! puts it in the schema. What its attributes say is the same in both.

#![cfg(feature = "resolvers")]

use std::marker::PhantomData;

use futures_util::stream::{self, Stream, StreamExt};
use graphql_turbo::*;

/// What a type may be made of in these.
pub trait Anything: Send + Sync + 'static {}

impl Anything for () {}

fn nobody(_: &Context<'_>) -> bool {
    false
}

/// The types, with these parameters, and these arguments in themselves and in the roots.
macro_rules! types {
    ($module:ident, [$($params:tt)*], [$($own:tt)*], [$($given:tt)*], $of:ty) => {
        mod $module {
            #![allow(dead_code)]

            use super::*;

            #[derive(Enum, Copy, Clone, Eq, PartialEq)]
            pub enum Side {
                Left,
                Right,
            }

            /// Has all that a type can say.
            #[derive(SimpleObject)]
            #[graphql(
                complex,
                getters,
                name = "Everything",
                shareable,
                tag = "one",
                tag = "two",
                requires_scopes = "a b",
                requires_scopes = "c",
                cache_control(max_age = 60, private)
            )]
            pub struct Everything $($params)* {
                #[graphql(skip)]
                pub of: PhantomData<$of>,
                /// The first.
                ///
                /// It has "quotes" and a \ in it.
                #[graphql(external)]
                pub first: i32,
                #[graphql(deprecation = "old \"one\"", inaccessible, tag = "three")]
                pub second: Option<String>,
                #[graphql(deprecation, provides = "first", requires = "first")]
                pub third: Vec<Option<i64>>,
                #[graphql(name = "theFourth", override_from = "elsewhere", shareable)]
                pub fourth: ID,
                #[graphql(requires_scopes = "d", cache_control(max_age = 5))]
                pub fifth: Side,
                #[graphql(visible = false)]
                pub never: i32,
                #[graphql(visible = "nobody")]
                pub hidden: i32,
                pub silent: i32,
            }

            #[ComplexObject(rename_fields = "SCREAMING_SNAKE_CASE", rename_args = "PascalCase")]
            impl $($params)* Everything $($own)* {
                /// Takes a lot.
                #[graphql(deprecation = "never", tag = "four")]
                #[allow(clippy::too_many_arguments)]
                async fn takes_much(
                    &self,
                    #[graphql(desc = "How many.", default = 3, validator(maximum = 9))]
                    how_many: i32,
                    #[graphql(default_with = "Side::Right", desc = "which")] side: Side,
                    #[graphql(name = "or", deprecation = "no", tag = "five")] other: Option<String>,
                    #[graphql(inaccessible)] hers: Option<Vec<i32>>,
                    #[graphql(visible = false)] mine: Option<i32>,
                    #[graphql(secret, default)] pin: i32,
                ) -> i32 {
                    let _ = (side, other, hers, mine, pin);
                    how_many
                }
            }

            /// What is sent.
            #[derive(InputObject)]
            #[graphql(name = "Sent", rename_fields = "snake_case", inaccessible, tag = "in")]
            pub struct Sent $($params)* {
                #[graphql(skip)]
                pub of: PhantomData<$of>,
                /// The size.
                #[graphql(default = 4, validator(minimum = 1), tag = "size")]
                pub how_big: i32,
                #[graphql(default_with = "vec![1, 2]", name = "listOf")]
                pub list: Vec<i32>,
                #[graphql(secret, deprecation = "said")]
                pub pin: Option<String>,
                #[graphql(inaccessible, deprecation)]
                pub gone: Option<Side>,
                #[graphql(visible = false)]
                pub never: Option<i32>,
                #[graphql(visible = "nobody")]
                pub hidden: Option<i32>,
                pub silent: Option<bool>,
            }

            /// One of these.
            #[derive(OneofObject)]
            #[graphql(name = "Pick", rename_fields = "UPPERCASE", tag = "pick")]
            pub enum Pick $($params)* {
                /// By number.
                #[graphql(validator(maximum = 5), deprecation = "count", tag = "nr")]
                Number(i32),
                #[graphql(name = "text", secret, inaccessible)]
                Name(String),
                #[graphql(visible = false)]
                Never(bool),
                Whole(Sent $($own)*),
            }

            /// It has its cost in code, so none of these has a table.
            #[derive(SimpleObject)]
            #[graphql(complex, name = "Priced")]
            pub struct Priced $($params)* {
                #[graphql(skip)]
                pub of: PhantomData<$of>,
                #[graphql(complexity = 7, requires_scopes = "e", tag = "price")]
                pub dear: i32,
                #[doc = ""]
                pub cheap: i32,
            }

            #[ComplexObject]
            impl $($params)* Priced $($own)* {
                /// As many as are asked for.
                #[graphql(complexity = "3 + times as usize", deprecation = "dear")]
                async fn often(&self, #[graphql(default = 2)] times: i32) -> i32 {
                    times
                }
            }

            pub struct Keyed $($params)* {
                pub of: PhantomData<$of>,
            }

            /// An object of methods.
            #[Object(
                name = "Keyed",
                extends,
                unresolvable = "id other",
                interface_object,
                cache_control(no_cache),
                tag = "keyed"
            )]
            impl $($params)* Keyed $($own)* {
                /// The key.
                #[graphql(shareable, cache_control(private))]
                async fn id(&self) -> i32 {
                    1
                }

                #[graphql(name = "other", external)]
                async fn another(&self) -> i32 {
                    2
                }

                #[graphql(skip)]
                #[allow(dead_code)]
                async fn skipped(&self) -> i32 {
                    3
                }
            }

            /// Either.
            #[derive(Union)]
            #[graphql(name = "Either", inaccessible, tag = "either")]
            pub enum Either $($params)* {
                Everything(Everything $($own)*),
                Keyed(Keyed $($own)*),
            }

            /// What both have.
            #[derive(Interface)]
            #[graphql(
                name = "Numbered",
                tag = "face",
                field(
                    name = "first",
                    ty = "&i32",
                    desc = "In front.",
                    deprecation = "last",
                    tag = "f",
                    inaccessible
                )
            )]
            pub enum Numbered $($params)* {
                Everything(Everything $($own)*),
            }

            /// Two in one.
            #[derive(MergedObject)]
            #[graphql(name = "Both", shareable, tag = "both", cache_control(max_age = 9))]
            pub struct Both $($params)* (Keyed $($own)*, Everything $($own)*);

            pub struct Query;

            #[Object]
            impl Query {
                async fn everything(&self) -> Everything $($given)* {
                    everything()
                }

                async fn priced(&self) -> Priced $($given)* {
                    Priced {
                        of: PhantomData,
                        dear: 7,
                        cheap: 1,
                    }
                }

                async fn give(&self, sent: Sent $($given)*, pick: Pick $($given)*) -> i32 {
                    let picked = match pick {
                        Pick::Number(number) => number,
                        Pick::Name(name) => name.len() as i32,
                        Pick::Never(_) => 0,
                        Pick::Whole(sent) => sent.how_big,
                    };
                    sent.how_big + sent.list.iter().sum::<i32>() + picked
                }

                async fn either(&self) -> Either $($given)* {
                    Either::Everything(everything())
                }

                async fn numbered(&self) -> Numbered $($given)* {
                    Numbered::Everything(everything())
                }

                async fn both(&self) -> Both $($given)* {
                    Both(Keyed { of: PhantomData }, everything())
                }
            }

            fn everything() -> Everything $($given)* {
                Everything {
                    of: PhantomData,
                    first: 1,
                    second: None,
                    third: vec![Some(3), None],
                    fourth: "4".into(),
                    fifth: Side::Left,
                    never: 0,
                    hidden: 0,
                    silent: 8,
                }
            }

            pub struct Events $($params)* {
                of: PhantomData<$of>,
            }

            /// What happens.
            #[Subscription(name = "Events", rename_fields = "snake_case")]
            impl $($params)* Events $($own)* {
                /// Counts.
                #[graphql(deprecation = "enough", complexity = 2)]
                async fn count_up(
                    &self,
                    #[graphql(default = 2, desc = "until")] up_to: i32,
                ) -> impl Stream<Item = i32> {
                    stream::iter(0..up_to)
                }
            }

            pub fn schema() -> Schema<Query, EmptyMutation, Events $($given)*> {
                schema_with(1000)
            }

            pub fn schema_with(
                complexity: usize,
            ) -> Schema<Query, EmptyMutation, Events $($given)*> {
                Schema::build(Query, EmptyMutation, Events { of: PhantomData })
                    .limit_complexity(complexity)
                    .finish()
                    .unwrap()
            }
        }
    };
}

types!(plain, [], [], [], ());
types!(generic, [<T: Anything>], [<T>], [<()>], T);

#[test]
fn the_plain_ones_have_a_table_and_the_others_do_not() {
    assert!(<plain::Everything as OutputType>::TYPE_REF.is_desc());
    assert!(<plain::Sent as InputType>::TYPE_REF.is_desc());
    assert!(<plain::Pick as InputType>::TYPE_REF.is_desc());
    assert!(<plain::Keyed as OutputType>::TYPE_REF.is_desc());
    assert!(<plain::Either as OutputType>::TYPE_REF.is_desc());
    assert!(!<generic::Everything<()> as OutputType>::TYPE_REF.is_desc());
    assert!(!<generic::Sent<()> as InputType>::TYPE_REF.is_desc());
    assert!(!<generic::Pick<()> as InputType>::TYPE_REF.is_desc());
    assert!(!<generic::Keyed<()> as OutputType>::TYPE_REF.is_desc());
    assert!(!<generic::Either<()> as OutputType>::TYPE_REF.is_desc());
}

const SDL: &str = r##""""
Two in one.
"""
type Both @shareable @tag(name: "both") {
	"""
	The key.
	"""
	id: Int! @shareable
	other: Int! @external
	"""
	The first.
	
	It has "quotes" and a \ in it.
	"""
	first: Int! @external
	second: String @deprecated(reason: "old \"one\"") @inaccessible @tag(name: "three")
	third: [Int]! @deprecated @requires(fields: "first") @provides(fields: "first")
	theFourth: ID! @shareable @override(from: "elsewhere")
	fifth: Side! @requiresScopes(scopes: [["d"]])
	never: Int!
	hidden: Int!
	silent: Int!
	"""
	Takes a lot.
	"""
	TAKES_MUCH(
		"""
		How many.
		"""
		HowMany: Int! = 3,
		"""
		which
		"""
		Side: Side! = RIGHT,
		or: String @deprecated(reason: "no") @tag(name: "five"),
		Hers: [Int!] @inaccessible,
		Mine: Int,
		Pin: Int! = 0
	): Int! @deprecated(reason: "never") @tag(name: "four")
}

"""
Either.
"""
union Either @inaccessible @tag(name: "either") = Everything | Keyed

"""
Has all that a type can say.
"""
type Everything implements Numbered @shareable @tag(name: "one") @tag(name: "two") @requiresScopes(scopes: [["a", "b"], ["c"]]) {
	"""
	The first.
	
	It has "quotes" and a \ in it.
	"""
	first: Int! @external
	second: String @deprecated(reason: "old \"one\"") @inaccessible @tag(name: "three")
	third: [Int]! @deprecated @requires(fields: "first") @provides(fields: "first")
	theFourth: ID! @shareable @override(from: "elsewhere")
	fifth: Side! @requiresScopes(scopes: [["d"]])
	never: Int!
	hidden: Int!
	silent: Int!
	"""
	Takes a lot.
	"""
	TAKES_MUCH(
		"""
		How many.
		"""
		HowMany: Int! = 3,
		"""
		which
		"""
		Side: Side! = RIGHT,
		or: String @deprecated(reason: "no") @tag(name: "five"),
		Hers: [Int!] @inaccessible,
		Mine: Int,
		Pin: Int! = 0
	): Int! @deprecated(reason: "never") @tag(name: "four")
}

"""
An object of methods.
"""
extend type Keyed @key(fields: "id other", resolvable: false) @interfaceObject @tag(name: "keyed") {
	"""
	The key.
	"""
	id: Int! @shareable
	other: Int! @external
}

"""
What both have.
"""
interface Numbered @tag(name: "face") {
	"""
	In front.
	"""
	first: Int! @deprecated(reason: "last") @inaccessible @tag(name: "f")
}

"""
One of these.
"""
input Pick @oneOf @tag(name: "pick") {
	"""
	By number.
	"""
	NUMBER: Int @deprecated(reason: "count") @tag(name: "nr")
	text: String @inaccessible
	NEVER: Boolean
	WHOLE: Sent
}

"""
It has its cost in code, so none of these has a table.
"""
type Priced {
	dear: Int! @tag(name: "price") @requiresScopes(scopes: [["e"]])
	""
	cheap: Int!
	"""
	As many as are asked for.
	"""
	often(times: Int! = 2): Int! @deprecated(reason: "dear")
}

type Query {
	everything: Everything!
	priced: Priced!
	give(sent: Sent!, pick: Pick!): Int!
	either: Either!
	numbered: Numbered!
	both: Both!
}

"""
What is sent.
"""
input Sent @inaccessible @tag(name: "in") {
	"""
	The size.
	"""
	how_big: Int! = 4 @tag(name: "size")
	listOf: [Int!]! = [1, 2]
	pin: String @deprecated(reason: "said")
	gone: Side @deprecated @inaccessible
	never: Int
	hidden: Int
	silent: Boolean
}

enum Side {
	LEFT
	RIGHT
}

extend schema @link(
	url: "https://specs.apollo.dev/federation/v2.5",
	import: ["@key", "@tag", "@shareable", "@inaccessible", "@override", "@external", "@provides", "@requires", "@composeDirective", "@interfaceObject", "@requiresScopes"]
)

"##;

#[test]
fn the_sdl_is_the_same() {
    let options = SDLExportOptions::new;
    let sdl = plain::schema().sdl_with_options(options().federation().compose_directive());
    assert_eq!(sdl, SDL);
    for options in [
        options(),
        options().federation().compose_directive(),
        options().include_builtin_directives().sorted_fields(),
    ] {
        let plain = plain::schema().sdl_with_options(options);
        let generic = generic::schema().sdl_with_options(options);
        assert_eq!(plain, generic);
    }
}

#[tokio::test]
async fn the_introspection_is_the_same() {
    let query = "{ __schema { types { kind name description specifiedByURL isOneOf \
        interfaces { name } possibleTypes { name } \
        enumValues(includeDeprecated: true) { name description isDeprecated deprecationReason } \
        inputFields(includeDeprecated: true) { ...input } \
        fields(includeDeprecated: true) { name description isDeprecated deprecationReason \
            type { ...type } args(includeDeprecated: true) { ...input } } } } } \
        fragment input on __InputValue { \
            name description defaultValue isDeprecated deprecationReason type { ...type } } \
        fragment type on __Type { kind name ofType { kind name ofType { kind name ofType { \
            kind name } } } }";
    let plain = plain::schema().execute(query).await.into_result().unwrap();
    let generic = generic::schema()
        .execute(query)
        .await
        .into_result()
        .unwrap();
    assert_eq!(plain.data, generic.data);
}

/// What the answer is, how long it may be kept, and what is wrong.
fn said(response: &Response) -> (Value, CacheControl, Vec<String>) {
    let errors = response.errors.iter().map(|error| error.message.clone());
    (
        response.data.clone(),
        response.cache_control,
        errors.collect(),
    )
}

/// Both answer with this.
#[track_caller]
fn both(query: &str) -> (Value, CacheControl, Vec<String>) {
    use futures_util::FutureExt;

    let plain = plain::schema().execute(query).now_or_never().unwrap();
    let generic = generic::schema().execute(query).now_or_never().unwrap();
    assert_eq!(said(&plain), said(&generic), "{query}");
    said(&plain)
}

#[test]
fn the_answers_are_the_same() {
    let (data, cache, errors) = both(
        "{ everything { first second third theFourth fifth silent \
         TAKES_MUCH(HowMany: 9) } }",
    );
    assert_eq!(errors, Vec::<String>::new());
    assert_eq!(
        data,
        value!({ "everything": {
            "first": 1, "second": null, "third": [3, null], "theFourth": "4",
            "fifth": "LEFT", "silent": 8, "TAKES_MUCH": 9,
        } })
    );
    let expected = CacheControl {
        public: false,
        max_age: 5,
    };
    assert_eq!(cache, expected);

    let (data, _, errors) = both("{ give(sent: { how_big: 1 }, pick: { NUMBER: 5 }) }");
    assert_eq!((data, errors), (value!({ "give": 9 }), Vec::new()));
    let (data, _, errors) = both("{ give(sent: {}, pick: { WHOLE: { listOf: [] } }) }");
    assert_eq!((data, errors), (value!({ "give": 11 }), Vec::new()));
}

#[test]
fn the_errors_are_the_same() {
    for (query, error) in [
        (
            "{ everything { TAKES_MUCH(HowMany: 10) } }",
            "Failed to parse \"Int\": the value is 10, must be less than or equal to 9",
        ),
        (
            "{ give(sent: { how_big: 0 }, pick: { NUMBER: 5 }) }",
            "Failed to parse \"Int\": the value is 0, must be greater than or equal to 1 \
             (occurred while parsing \"Sent\")",
        ),
        (
            "{ give(sent: {}, pick: { NUMBER: 6 }) }",
            "Failed to parse \"Int\": the value is 6, must be less than or equal to 5 \
             (occurred while parsing \"Pick\")",
        ),
        (
            "{ give(sent: { pin: 7 }, pick: { NUMBER: 5 }) }",
            "Invalid value for argument \"sent.pin\", expected type \"String\"",
        ),
        (
            "{ give(sent: {}, pick: { NUMBER: 1, text: \"a\" }) }",
            "Invalid value for argument \"pick\", Oneof input objects require exactly one field",
        ),
    ] {
        let (_, _, errors) = both(query);
        assert_eq!(errors, [error], "{query}");
    }
}

#[test]
fn a_field_costs_the_same() {
    for (query, cost) in [
        ("{ priced { dear } }", 8),
        ("{ priced { dear cheap } }", 9),
        ("{ priced { often } }", 6),
        ("{ priced { often(times: 5) } }", 9),
    ] {
        for limit in [cost - 1, cost] {
            let plain = plain::schema_with(limit);
            let generic = generic::schema_with(limit);
            use futures_util::FutureExt;
            let plain = plain.execute(query).now_or_never().unwrap();
            let generic = generic.execute(query).now_or_never().unwrap();
            assert_eq!(plain.is_ok(), limit == cost, "plain, {limit}: {query}");
            assert_eq!(generic.is_ok(), limit == cost, "generic, {limit}: {query}");
        }
    }
}

#[tokio::test]
async fn the_events_are_the_same() {
    let query = "subscription { count_up(upTo: 2) }";
    let plain: Vec<_> = plain::schema().execute_stream(query).collect().await;
    let generic: Vec<_> = generic::schema().execute_stream(query).collect().await;
    let data = [value!({ "count_up": 0 }), value!({ "count_up": 1 })];
    for responses in [plain, generic] {
        let responses = responses
            .into_iter()
            .map(|it| it.into_result().unwrap().data);
        assert_eq!(responses.collect::<Vec<_>>(), data);
    }
}
