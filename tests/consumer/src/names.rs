//! Names that the macros could use themselves.

// Of the names, and of functions for the attribute `custom`, which get a reference.
#![allow(clippy::pub_underscore_fields, clippy::trivially_copy_pass_by_ref)]

use futures_core::Stream;
use gql::{
    ComplexObject, Context, CustomDirective, Directive, Enum, InputObject, Interface, Object,
    OneofObject, SimpleObject, Subscription, TypeDirective, Union,
};

/// Keywords, and what a macro may call its variables.
#[derive(Clone, Debug, SimpleObject)]
#[graphql(complex, getters)]
pub struct Odd {
    /// 1
    pub ctx: i32,
    /// 2
    pub self_: i32,
    /// 3
    pub value: String,
    /// 4
    pub __gql: i32,
    /// 5
    pub r#type: Option<Box<Odd>>,
    /// 6
    pub registry: i32,
    /// 7
    pub fields: Vec<i32>,
    /// 8
    pub field: bool,
    /// 9
    pub err: i32,
    /// 10
    pub result: i32,
    /// 11
    pub out: i32,
    /// 12
    pub parent: i32,
    /// 13
    pub items: i32,
    /// 14
    pub index: i32,
}

#[ComplexObject]
impl Odd {
    /// A
    async fn this(&self, ctx: i32, value: &str, registry: Option<i32>) -> usize {
        value.len() + usize::from(registry.is_some()) + usize::from(ctx == self.ctx)
    }

    /// B
    #[graphql(batch)]
    async fn parents(parents: &[&Self], ctx: i32, value: String) -> Vec<String> {
        parents
            .iter()
            .map(|it| format!("{value}{ctx}{}", it.parent))
            .collect()
    }
}

/// The same for input.
#[derive(Clone, Debug, InputObject)]
pub struct OddInput {
    /// 1
    pub ctx: Option<i32>,
    /// 2
    pub self_: Option<i32>,
    /// 3
    #[graphql(default, validator(max_length = 3))]
    pub value: String,
    /// 4
    pub __gql: Option<i32>,
    /// 5
    #[graphql(default = 1)]
    pub r#type: i32,
    /// 6
    pub registry: Option<i32>,
    /// 7
    #[graphql(default_with = "vec![1]")]
    pub fields: Vec<i32>,
    /// 8
    pub obj: Option<i32>,
    /// 9
    pub map: Option<i32>,
    /// 10
    pub object: Option<i32>,
    /// 11
    pub err: Option<i32>,
    /// 12
    pub values: Option<i32>,
    /// 13
    pub name: Option<i32>,
    /// 14
    pub __raw_value: Option<i32>,
    /// 15
    pub input: Option<i32>,
}

/// Values that are called like what is always there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Enum)]
pub enum OddKind {
    /// 1
    Some,
    /// 2
    None,
    /// 3
    Ok,
    /// 4
    Err,
    /// 5
    Self_,
}

/// The same with values inside.
#[derive(Clone, Debug, OneofObject)]
pub enum OddChoice {
    /// 1
    Some(i32),
    /// 2
    None(String),
    /// 3
    Ok(bool),
    /// 4
    Err(OddInput),
}

/// One type of two.
#[derive(Clone, Debug, Union)]
pub enum OddUnion {
    /// 1
    Some(Odd),
    /// 2
    None(Other),
}

/// What both have.
#[derive(Clone, Debug, Interface)]
#[graphql(
    field(name = "ctx", ty = "&i32", desc = "1"),
    field(
        name = "type",
        method = "type_",
        ty = "bool",
        desc = "2",
        arg(name = "ctx", ty = "i32", desc = "3")
    )
)]
pub enum OddInterface {
    /// 1
    Ok(Other),
}

/// Another one.
#[derive(Clone, Copy, Debug)]
pub struct Other(pub i32);

/// Another one.
#[Object]
impl Other {
    /// 1
    async fn ctx(&self) -> &i32 {
        &self.0
    }

    /// 2
    #[graphql(name = "type")]
    async fn type_(&self, ctx: i32) -> bool {
        ctx == self.0
    }

    /// 3
    #[allow(clippy::too_many_arguments)]
    async fn odd(
        &self,
        context: &Context<'_>,
        ctx: Option<i32>,
        value: OddInput,
        r#type: OddKind,
        name: OddChoice,
        #[graphql(validator(custom = "even"))] err: i32,
        #[graphql(name = "self", validator(max_length = 3), default = "a")] this: &str,
        parent: i32,
        registry: i32,
        result: Option<String>,
        __gql: i32,
        __raw_value: Vec<i32>,
    ) -> Option<OddUnion> {
        let _ = (
            context.field(),
            ctx,
            value,
            r#type,
            name,
            err,
            this,
            parent,
            registry,
            result,
        );
        let _ = (__gql, __raw_value);
        None
    }

    /// 4
    #[graphql(derived(name = "size", into = "i64"))]
    async fn derived(&self, ctx: i32) -> i32 {
        ctx
    }

    /// 4
    async fn r#loop(&self) -> Option<OddInterface> {
        Some(Self(self.0).into())
    }
}

/// Events.
#[derive(Clone, Copy, Debug)]
pub struct OddEvents;

/// Events.
#[Subscription]
impl OddEvents {
    /// 1
    async fn r#match(
        &self,
        ctx: i32,
        #[graphql(validator(minimum = 1))] value: i32,
        result: Option<i32>,
        stream: Option<i32>,
        name: Option<&str>,
    ) -> impl Stream<Item = i32> {
        gql::futures_util::stream::iter(
            [ctx, value, result.or(stream).unwrap_or(0)]
                .into_iter()
                .take(name.map_or(1, str::len)),
        )
    }
}

fn even(number: &i32) -> Result<(), String> {
    if number % 2 == 0 {
        Ok(())
    } else {
        Err(format!("{number} is odd"))
    }
}

/// Does nothing with arguments that have odd names.
#[Directive(location = "Field")]
pub fn odd(ctx: i32, directive: Option<i32>, registry: String) -> impl CustomDirective {
    let _ = (ctx, directive, registry);
    Nothing
}

/// Has the name of a keyword.
#[Directive(location = "Field")]
pub fn r#final() -> impl CustomDirective {
    Nothing
}

struct Nothing;

impl CustomDirective for Nothing {}

/// Has arguments with odd names.
#[TypeDirective(location = "Object")]
pub fn oddly(directive: String, args: Option<i32>, registry: i32) {}

/// Has the name of a keyword.
#[TypeDirective(location = "FieldDefinition")]
pub fn r#static() {}

/// Entities.
#[derive(Clone, Copy, Debug)]
pub struct Entities;

/// Entities.
#[Object(directive = oddly::apply("a".to_owned(), None, 1))]
impl Entities {
    /// 1
    #[graphql(directive = r#static::apply())]
    async fn count(&self) -> i32 {
        Other(1).0
    }

    /// 1
    #[graphql(entity)]
    async fn find(&self, params: i32, typename: String, ctx: i32) -> Other {
        let _ = typename;
        Other(params + ctx)
    }
}
