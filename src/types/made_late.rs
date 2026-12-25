// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::borrow::Cow;

use crate::{
    Output, OutputType,
    registry::{Registry, TypeRef},
    resolver_utils::{Returned, View},
};

/// Something a GraphQL value can be made from, such as a database row.
///
/// See [`MadeLate`].
pub trait MakeOutput: Send + Sync {
    /// The value that is made. A `Result` when making it can fail.
    type Output: OutputType;

    /// Makes the value. It may be called more than once, such as for a value
    /// that is selected twice.
    fn make(&self) -> Self::Output;
}

/// A value that is only made when it is written, and is gone right after.
///
/// A list of thousands of objects is much faster to answer this way. When they
/// are all made first, every one gets memory of its own, which has to be found,
/// filled, read back once it has left the processor's caches, and freed. When
/// one is made after the other, they all use the same little memory.
///
/// To the schema it is the value that is made:
///
/// ```
/// use graphql_turbo::*;
///
/// #[derive(SimpleObject)]
/// struct User {
///     name: String,
/// }
///
/// struct UserRow(&'static str);
///
/// impl MakeOutput for UserRow {
///     type Output = User;
///
///     fn make(&self) -> User {
///         User {
///             name: self.0.to_uppercase(),
///         }
///     }
/// }
///
/// struct Query;
///
/// #[Object]
/// impl Query {
///     async fn users(&self) -> Vec<MadeLate<UserRow>> {
///         vec![MadeLate(UserRow("ada")), MadeLate(UserRow("bo"))]
///     }
/// }
///
/// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
/// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
/// let answer = schema.execute("{ users { name } }").await;
/// assert_eq!(
///     answer.data,
///     value!({ "users": [{ "name": "ADA" }, { "name": "BO" }] })
/// );
/// # });
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MadeLate<M>(pub M);

impl<M: MakeOutput> OutputType for MadeLate<M> {
    const TYPE_REF: TypeRef = M::Output::TYPE_REF;

    fn type_name() -> Cow<'static, str> {
        M::Output::type_name()
    }

    fn qualified_type_name() -> crate::registry::Text {
        M::Output::qualified_type_name()
    }

    fn create_type_info(registry: &mut Registry) -> crate::registry::Text {
        M::Output::create_type_info(registry)
    }
}

impl<M: MakeOutput> Output for MadeLate<M> {
    fn view(&self) -> View<'_> {
        View::made(self.0.make())
    }

    fn into_returned<'a>(self) -> Returned<'a>
    where
        Self: 'a,
    {
        self.0.make().into_returned()
    }
}
