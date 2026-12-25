// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What decides whether a field is resolved, and the guards that are made of others.

use std::future::Future;

use crate::{Context, Result};

/// Field guard
///
/// Guard is a pre-condition for a field that is resolved if `Ok(())` is
/// returned, otherwise an error is returned.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is no guard",
    label = "this has to be a guard",
    note = "implement `Guard` for it, or give a function that takes `&Context<'_>` and returns a `Result<()>`"
)]
pub trait Guard {
    /// Check whether the guard will allow access to the field.
    ///
    /// The compiler copies an `async fn check` into each crate with a field that
    /// has the guard. To compile it once, return the future of a `pub async fn` that
    /// is not in an `impl`.
    fn check(&self, ctx: &Context<'_>) -> impl Future<Output = Result<()>> + Send;
}

impl<T> Guard for T
where
    T: Fn(&Context<'_>) -> Result<()> + Send + Sync + 'static,
{
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        self(ctx)
    }
}

/// An extension trait for `Guard`.
pub trait GuardExt: Guard + Sized {
    /// Perform `and` operator on two rules
    fn and<R: Guard>(self, other: R) -> And<Self, R> {
        And(self, other)
    }

    /// Perform `or` operator on two rules
    fn or<R: Guard>(self, other: R) -> Or<Self, R> {
        Or(self, other)
    }
}

impl<T: Guard> GuardExt for T {}

/// What [`GuardExt::and`] returns.
pub struct And<A: Guard, B: Guard>(A, B);

impl<A: Guard + Send + Sync, B: Guard + Send + Sync> Guard for And<A, B> {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        self.0.check(ctx).await?;
        self.1.check(ctx).await
    }
}

/// What [`GuardExt::or`] returns.
pub struct Or<A: Guard, B: Guard>(A, B);

impl<A: Guard + Send + Sync, B: Guard + Send + Sync> Guard for Or<A, B> {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        if self.0.check(ctx).await.is_ok() {
            return Ok(());
        }
        self.1.check(ctx).await
    }
}
