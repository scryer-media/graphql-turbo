// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Arguments that a resolver borrows from the request.
//!
//! The text of an argument is in the document or in the variables, and both are
//! there for as long as the resolver runs. A `&str` is that text, where a
//! `String` is a copy of it. Whatever is not text goes the way of a `String`, so
//! that both have the same errors.

use std::borrow::Cow;

use graphql_turbo_value::Value as InputValue;

use crate::{
    Context, ErrorCode, ServerError, Value, context::is_same_name, parser::types::Field,
    resolver_utils::some_args,
};

/// What a query gives for an argument.
enum Given<'a> {
    Text(&'a str),
    Null,
    /// The query, or the variable that it names, leaves it out.
    Nothing,
    /// Something else, a variable that there is not, or more than the request may read.
    Other,
}

/// Text counts each time that it is read, as the copy of a `String` does: a validator
/// may look at all of it.
fn given<'a>(ctx: &Context<'a>, name: &str) -> Given<'a> {
    let field: &'a Field = &ctx.item.node;
    let argument = field
        .arguments
        .iter()
        .find(|(it, _)| is_same_name(it.node.as_str(), name));
    let counted = |text: Option<&'a str>| {
        if !ctx.query_env.lend_text(ctx.limits(), text) {
            return Given::Other;
        }
        text.map_or(Given::Null, Given::Text)
    };
    let of_value = |value: &'a Value| match value {
        Value::String(text) => counted(Some(text)),
        Value::Null => counted(None),
        _ => Given::Other,
    };
    match argument.map(|(_, value)| &value.node) {
        None => Given::Nothing,
        Some(InputValue::String(text)) => counted(Some(text)),
        Some(InputValue::Null) => counted(None),
        Some(InputValue::Variable(name)) => {
            let env = ctx.query_env;
            let Some(definition) = env.prepared.variable(name) else {
                return Given::Other;
            };
            let definition = &definition.node;
            let default = || definition.default_value.as_ref().map(|it| &it.node);
            match env.variables.get(&definition.name.node).or_else(default) {
                Some(value) => of_value(value),
                None => Given::Nothing,
            }
        }
        Some(_) => Given::Other,
    }
}

#[cold]
#[inline(never)]
fn refused(ctx: &Context<'_>, name: &str) -> Box<ServerError> {
    // It is counted once more, so what was refused for that is refused again.
    some_args::<(String,)>(ctx, &[name])
        .err()
        .unwrap_or_else(|| {
            let message = "The argument is not what it was";
            let pos = Some(ctx.item.pos);
            Box::new(ServerError::coded(
                ErrorCode::InternalServerError,
                message,
                pos,
            ))
        })
}

/// A `&str` argument.
#[doc(hidden)]
pub fn text<'a>(ctx: &Context<'a>, name: &str) -> Result<&'a str, Box<ServerError>> {
    match given(ctx, name) {
        Given::Text(text) => Ok(text),
        _ => Err(refused(ctx, name)),
    }
}

/// One that has a default. `None` if the query leaves it out.
#[doc(hidden)]
pub fn text_or<'a>(ctx: &Context<'a>, name: &str) -> Result<Option<&'a str>, Box<ServerError>> {
    match given(ctx, name) {
        Given::Text(text) => Ok(Some(text)),
        Given::Nothing => Ok(None),
        _ => Err(refused(ctx, name)),
    }
}

/// An `Option<&str>` argument.
#[doc(hidden)]
pub fn text_opt<'a>(ctx: &Context<'a>, name: &str) -> Result<Option<&'a str>, Box<ServerError>> {
    text_opt_or(ctx, name).map(Option::flatten)
}

/// One that has a default. `None` if the query leaves it out.
#[doc(hidden)]
#[allow(clippy::option_option)]
pub fn text_opt_or<'a>(
    ctx: &Context<'a>,
    name: &str,
) -> Result<Option<Option<&'a str>>, Box<ServerError>> {
    match given(ctx, name) {
        Given::Text(text) => Ok(Some(Some(text))),
        Given::Null => Ok(Some(None)),
        Given::Nothing => Ok(None),
        Given::Other => Err(refused(ctx, name)),
    }
}

/// What the validators of such an argument look at.
#[doc(hidden)]
pub trait BorrowedText {
    fn text(&self) -> Option<&str>;
}

impl BorrowedText for &str {
    fn text(&self) -> Option<&str> {
        Some(self)
    }
}

impl BorrowedText for Cow<'_, str> {
    fn text(&self) -> Option<&str> {
        Some(self)
    }
}

impl<T: BorrowedText> BorrowedText for Option<T> {
    fn text(&self) -> Option<&str> {
        self.as_ref().and_then(T::text)
    }
}
