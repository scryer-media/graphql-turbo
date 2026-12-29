// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

/// Has types and modules with the names of those that code usually finds without a
/// path, and nothing else.
#[allow(non_camel_case_types)]
#[no_implicit_prelude]
pub mod shadow {
    use ::gql::{
        ComplexObject, Description, Directive, Enum, InputObject, Interface, MergedObject,
        MergedSubscription, NewType, Object, OneofObject, Scalar, SimpleObject, Subscription,
        TypeDirective, Union,
    };

    type Int = ::std::primitive::i32;
    type Text = ::std::string::String;

    macro_rules! shadow {
        ($($name:ident)*) => {
            $(
                /// Is in the way.
                #[derive(::std::fmt::Debug)]
                pub struct $name;
            )*
        };
    }

    shadow! {
        Result Vec String Box Some None Ok Err Context Default Clone From Into Iterator
        ToString Send Sync Cow Arc Future Stream Value Error Schema Registry InputType
        OutputType ObjectType ContainerType Guard ScalarType
        str bool usize u8 u32 u64 i64 f64 char
    }

    /// Is in the way.
    #[derive(::std::fmt::Debug)]
    pub struct Option<T>(pub T);

    /// Is in the way.
    pub mod std {}
    /// Is in the way.
    pub mod core {}
    /// Is in the way.
    pub mod alloc {}
    /// Is in the way.
    pub mod gql {}
    /// Is in the way.
    pub mod graphql_turbo {}
    /// Is in the way.
    pub mod futures_util {}

    #[allow(unused_macros)]
    macro_rules! vec {
        ($($any:tt)*) => {
            compile_error!("Not this one")
        };
    }
    #[allow(unused_macros)]
    macro_rules! format {
        ($($any:tt)*) => {
            compile_error!("Not this one")
        };
    }
    #[allow(unused_macros)]
    macro_rules! matches {
        ($($any:tt)*) => {
            compile_error!("Not this one")
        };
    }
    #[allow(unused_macros)]
    macro_rules! assert {
        ($($any:tt)*) => {
            compile_error!("Not this one")
        };
    }
    #[allow(unused_imports)]
    use {assert, format, matches, vec};

    /// 1
    #[derive(
        ::std::clone::Clone,
        ::std::marker::Copy,
        ::std::fmt::Debug,
        ::std::cmp::PartialEq,
        ::std::cmp::Eq,
        Enum,
    )]
    #[graphql(display)]
    pub enum Kind {
        /// 1
        A,
        /// 2
        #[graphql(deprecation = "b")]
        B,
    }

    /// 2
    #[derive(::std::fmt::Debug, SimpleObject, InputObject)]
    #[graphql(input_name = "ShadowInput", getters)]
    pub struct Simple {
        /// 1
        #[graphql(
            default = 3,
            validator(minimum = 1, maximum = 5, multiple_of = 1, custom = "check")
        )]
        pub a: Int,
        /// 2
        #[graphql(
            default = "b",
            validator(min_length = 1, chars_max_length = 9, regex = "^b")
        )]
        pub b: Text,
        /// 3
        #[graphql(default, validator(max_items = 2, list, max_length = 2))]
        pub c: ::std::vec::Vec<Text>,
        /// 4
        #[graphql(secret)]
        pub d: ::std::option::Option<Kind>,
        /// 5
        #[graphql(default = true)]
        pub e: ::std::primitive::bool,
        /// 6
        #[graphql(default = 1.5)]
        pub f: ::std::primitive::f64,
    }

    fn check(_: &Int) -> ::std::result::Result<(), Text> {
        ::std::result::Result::Ok(())
    }

    fn check_all(_: &All) -> ::std::result::Result<(), Text> {
        ::std::result::Result::Ok(())
    }

    /// 3
    #[derive(::std::fmt::Debug, InputObject)]
    #[graphql(validator = "check_all")]
    pub struct All {
        /// 1
        #[graphql(flatten)]
        pub simple: Simple,
        /// 2
        #[graphql(skip)]
        pub skipped: Int,
        /// 3
        pub choice: Choice,
    }

    /// 4
    #[derive(::std::fmt::Debug, OneofObject)]
    pub enum Choice {
        /// 1
        #[graphql(validator(max_length = 2))]
        A(Text),
        /// 2
        #[graphql(secret)]
        B(Int),
    }

    /// 5
    #[derive(::std::fmt::Debug)]
    pub struct Day;

    /// 5
    #[Scalar(specified_by_url = "https://example.com")]
    impl ::gql::ScalarType for Day {
        fn parse(_: ::gql::Value) -> ::gql::InputValueResult<Self> {
            ::std::result::Result::Ok(Self)
        }

        fn to_value(&self) -> ::gql::Value {
            ::gql::Value::Null
        }
    }

    /// 6
    #[derive(::std::fmt::Debug, NewType)]
    #[graphql(name)]
    pub struct Wrapped(Int);

    /// 7
    #[derive(::std::fmt::Debug, NewType)]
    pub struct Same(Text);

    /// 8
    #[derive(::std::fmt::Debug, SimpleObject)]
    #[graphql(complex, guard = "Pass")]
    pub struct Thing {
        /// 1
        #[graphql(guard = "Pass", owned, derived(name = "other", into = "Longer"))]
        pub id: Int,
        /// 2
        #[graphql(flatten)]
        pub part: Part,
    }

    /// 9
    #[derive(::std::fmt::Debug, SimpleObject)]
    #[graphql(getters)]
    pub struct Part {
        /// 1
        pub part: Text,
    }

    /// 10
    #[derive(::std::fmt::Debug, SimpleObject)]
    pub struct Longer {
        /// 1
        pub it: Int,
    }

    impl ::std::convert::From<Int> for Longer {
        fn from(it: Int) -> Self {
            Self { it }
        }
    }

    /// 11
    #[derive(::std::fmt::Debug)]
    pub struct Pass;

    impl ::gql::Guard for Pass {
        async fn check(&self, _: &::gql::Context<'_>) -> ::gql::Result<()> {
            ::std::result::Result::Ok(())
        }
    }

    #[ComplexObject(guard = "Pass")]
    impl Thing {
        /// 1
        #[graphql(complexity = "a + child_complexity")]
        async fn more(&self, a: ::std::primitive::usize, #[graphql(default)] b: Text) -> Part {
            _ = a;
            Part { part: b }
        }

        /// 2
        #[graphql(batch)]
        async fn all(
            them: &[&Self],
            text: &::std::primitive::str,
        ) -> ::std::vec::Vec<::std::primitive::usize> {
            ::std::iter::Iterator::collect(::std::iter::Iterator::map(them.iter(), |_| text.len()))
        }

        /// 3
        #[graphql(skip_object_guard)]
        fn now(&self) -> ::gql::Result<Kind> {
            ::std::result::Result::Ok(Kind::A)
        }
    }

    /// 12
    #[derive(::std::fmt::Debug, Interface)]
    #[graphql(field(name = "part", ty = "&::std::string::String", desc = "1"))]
    pub enum Node {
        /// 1
        Some(Part),
        /// 2
        None(PartToo),
    }

    /// 13
    #[derive(::std::fmt::Debug, SimpleObject)]
    #[graphql(getters)]
    pub struct PartToo {
        /// 1
        pub part: Text,
    }

    /// 14
    #[derive(::std::fmt::Debug, Union)]
    pub enum Either {
        /// 1
        Ok(Thing),
        /// 2
        Err(Part),
    }

    /// 15
    #[derive(::std::fmt::Debug, SimpleObject)]
    #[graphql(concrete(name = "ListOfParts", params(Part)))]
    pub struct List<T: ::gql::OutputType> {
        /// 1
        pub items: ::std::vec::Vec<T>,
    }

    /// 16
    #[Directive(location = "Field")]
    pub fn nothing(
        #[graphql(default = 2, validator(maximum = 3))] a: Int,
        b: ::std::option::Option<Text>,
    ) -> impl ::gql::CustomDirective {
        _ = (a, b);
        Nothing
    }

    struct Nothing;
    impl ::gql::CustomDirective for Nothing {}

    /// 17
    #[TypeDirective(location = "Object", location = "FieldDefinition")]
    pub fn note(text: Text, number: ::std::option::Option<Int>) {}

    /// 18
    #[derive(::std::fmt::Debug, ::std::default::Default, Description)]
    pub struct Queries;

    #[Object(use_type_description, guard = "Pass", directive = note::apply(::std::string::String::new(), ::std::option::Option::None))]
    impl Queries {
        /// 1
        async fn thing(
            &self,
            ctx: &::gql::Context<'_>,
            all: All,
            day: Day,
            wrapped: Wrapped,
            same: Same,
        ) -> ::gql::Result<::std::option::Option<Thing>> {
            _ = (ctx.field(), all, day, wrapped, same);
            ::std::result::Result::Ok(::std::option::Option::None)
        }

        /// 2
        #[graphql(guard = "Pass", skip_object_guard)]
        async fn text<'a>(
            &self,
            #[graphql(validator(
                max_length = 9,
                chars_min_length = 1,
                regex = "a",
                custom = "check_text"
            ))]
            a: &'a ::std::primitive::str,
            #[graphql(default = "b")] b: ::std::borrow::Cow<'_, ::std::primitive::str>,
            #[graphql(default_with = "::std::option::Option::None")] c: ::std::option::Option<
                &::std::primitive::str,
            >,
        ) -> &'a ::std::primitive::str {
            _ = (b, c);
            a
        }

        /// 2
        #[graphql(derived(name = "other", into = "Longer"))]
        async fn base(&self, a: Int) -> Int {
            a
        }

        /// 3
        async fn any(&self) -> ::std::option::Option<Node> {
            ::std::option::Option::None
        }

        /// 4
        async fn either(&self) -> ::std::option::Option<Either> {
            ::std::option::Option::None
        }

        /// 5
        async fn list(&self) -> List<Part> {
            List {
                items: ::std::vec::Vec::new(),
            }
        }

        /// 6
        #[graphql(entity)]
        async fn find(&self, a: Int) -> PartToo {
            PartToo {
                part: ::std::string::ToString::to_string(&a),
            }
        }
    }

    fn check_text(_: &Text) -> ::std::result::Result<(), Text> {
        ::std::result::Result::Ok(())
    }

    /// 19
    #[derive(::std::fmt::Debug, ::std::default::Default, MergedObject)]
    pub struct Query(Queries);

    /// 20
    #[derive(::std::fmt::Debug, ::std::default::Default)]
    pub struct Events;

    /// 20
    #[Subscription(guard = "Pass")]
    impl Events {
        /// 1
        async fn numbers(
            &self,
            a: Int,
            #[graphql(default)] b: &::std::primitive::str,
        ) -> impl ::futures_core::Stream<Item = Int> {
            _ = b;
            ::gql::futures_util::stream::iter([a])
        }

        /// 2
        async fn maybe(
            &self,
        ) -> ::gql::Result<impl ::futures_core::Stream<Item = ::gql::Result<Int>>> {
            ::std::result::Result::Ok(::gql::futures_util::stream::iter([
                ::std::result::Result::Ok(1),
            ]))
        }
    }

    /// 21
    #[derive(::std::fmt::Debug, ::std::default::Default, MergedSubscription)]
    pub struct Subscriptions(Events);

    /// 22
    ///
    /// # Errors
    /// None.
    pub fn schema() -> ::std::result::Result<
        ::gql::Schema<Query, ::gql::EmptyMutation, Subscriptions>,
        ::gql::SchemaError,
    > {
        ::gql::Schema::build(
            <Query as ::std::default::Default>::default(),
            ::gql::EmptyMutation,
            <Subscriptions as ::std::default::Default>::default(),
        )
        .directive(nothing)
        .finish()
    }
}
