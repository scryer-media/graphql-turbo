// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The context of a field, for code that takes one and is called outside of a request, as a
//! test does. It is made of a request that passed all checks, so nothing about it is other
//! than when the field is resolved.

use std::{ops::AsyncFnOnce, sync::OnceLock};

use futures_util::future::BoxFuture;

use super::{
    Schema, SchemaInner,
    run::{Refusal, prepare_request},
};
use crate::{
    Context, ErrorCode, ObjectType, QueryEnv, QueryPathNode, QueryPathSegment, Request,
    ServerError, ServerResult, SubscriptionType,
    context::SeenFragments,
    extensions::Extensions,
    int_width::OwnRules,
    parser::{
        Positioned,
        types::{Field, Selection},
    },
};

impl<Query, Mutation, Subscription> Schema<Query, Mutation, Subscription>
where
    Query: ObjectType + 'static,
    Mutation: ObjectType + 'static,
    Subscription: SubscriptionType + 'static,
{
    /// Calls `run` with the context that the first field of the request has, and resolves
    /// nothing. This is for tests of what takes a [`Context`]: a resolver, a guard, a loader
    /// or a function of your own.
    ///
    /// The request brings its data, its variables and the arguments of the field. It is
    /// parsed and validated as for [`execute`](Self::execute). `{ __typename }` does for code
    /// that does not look at the field. The extensions of the schema are not asked, and an
    /// error that is reported with [`add_error`](Context::add_error) goes nowhere.
    ///
    /// Await it where it is called: the compiler does not accept the future of an async
    /// closure in a task that may go to another thread, as `tokio::spawn` asks for.
    ///
    /// # Errors
    ///
    /// Those of the request, if it is not one that would run.
    ///
    /// ```
    /// use graphql_turbo::*;
    ///
    /// struct Query;
    ///
    /// #[Object]
    /// impl Query {
    ///     async fn greeting(&self, ctx: &Context<'_>, name: String) -> Result<String> {
    ///         Ok(format!("{} {name}", ctx.data::<&'static str>()?))
    ///     }
    /// }
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
    /// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    /// let request = Request::new("{ __typename }").data("Hello");
    /// let greeting = schema
    ///     .with_context(request, async |ctx| Query.greeting(ctx, "Ada".into()).await)
    ///     .await
    ///     .unwrap();
    /// assert_eq!(greeting.unwrap(), "Hello Ada");
    /// # });
    /// ```
    pub async fn with_context<T>(
        &self,
        request: impl Into<Request>,
        run: impl AsyncFnOnce(&Context<'_>) -> T,
    ) -> Result<T, Vec<ServerError>> {
        self.0.with_context(request.into(), &[], run).await
    }

    /// The same as [`with_context`](Self::with_context) for a field that is in others. The
    /// `path` has the names of these and its own, or their aliases if they have one, and
    /// nothing for the items of a list. If a query selects a field in several places, it is
    /// the first one.
    ///
    /// # Errors
    ///
    /// Those of the request, and [`ErrorCode::BadRequest`] if it has no such field.
    ///
    /// ```
    /// use graphql_turbo::*;
    ///
    /// struct Query;
    ///
    /// #[derive(SimpleObject)]
    /// struct Movie {
    ///     title: String,
    /// }
    ///
    /// #[Object]
    /// impl Query {
    ///     async fn movie(&self) -> Movie {
    ///         Movie { title: "Alien".into() }
    ///     }
    /// }
    ///
    /// # tokio::runtime::Runtime::new().unwrap().block_on(async move {
    /// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    /// let path = schema
    ///     .with_context_at("{ movie { name: title } }", &["movie", "name"], async |ctx| {
    ///         ctx.path_node.unwrap().to_string()
    ///     })
    ///     .await;
    /// assert_eq!(path.unwrap(), "movie.name");
    /// # });
    /// ```
    ///
    /// [`ErrorCode::BadRequest`]: crate::ErrorCode::BadRequest
    pub async fn with_context_at<T>(
        &self,
        request: impl Into<Request>,
        path: &[&str],
        run: impl AsyncFnOnce(&Context<'_>) -> T,
    ) -> Result<T, Vec<ServerError>> {
        self.0.with_context(request.into(), path, run).await
    }
}

impl SchemaInner {
    /// `path` is that of the field. Without any it is the first one.
    pub(crate) async fn with_context<T>(
        &self,
        request: Request,
        path: &[&str],
        run: impl AsyncFnOnce(&Context<'_>) -> T,
    ) -> Result<T, Vec<ServerError>> {
        let env = self.prepare_alone(request).await?;
        let fields = fields_at(&env, path).map_err(|err| vec![err])?;
        let nodes: Vec<_> = fields.iter().map(|_| OnceLock::new()).collect();
        let Some((node, field)) = path_to(&nodes, &fields) else {
            return Err(vec![no_field("")]);
        };
        let ctx = env.create_context(&self.env, Some(node), field, None);
        Ok(OwnRules::new(run(&ctx)).await)
    }

    /// All that is done before a request runs, for one that has no extensions.
    fn prepare_alone(
        &self,
        mut request: Request,
    ) -> BoxFuture<'_, Result<QueryEnv, Vec<ServerError>>> {
        request.take_one_response();
        Box::pin(OwnRules::new(async move {
            let extensions = Extensions::new(&[], self.env.clone(), Default::default());
            let prepared =
                prepare_request(extensions, &mut request, &self.env, &self.checks, false).await;
            match prepared {
                Ok((env, _)) => Ok(env),
                Err(refusal) => Err(Refusal::into_response(refusal).errors),
            }
        }))
    }
}

/// Every field on the way to the one at `path`, and that one.
fn fields_at<'a>(env: &'a QueryEnv, path: &[&str]) -> ServerResult<Vec<&'a Positioned<Field>>> {
    let mut items = &env.prepared.operation.node.selection_set.node.items[..];
    let first = [None];
    let keys: Vec<_> = path.iter().map(|key| Some(*key)).collect();
    let keys = if keys.is_empty() { &first[..] } else { &keys };
    let mut fields = Vec::with_capacity(keys.len());
    for key in keys {
        let field = first_field(env, items, *key).ok_or_else(|| no_field(key.unwrap_or("")))?;
        items = &field.node.selection_set.node.items;
        fields.push(field);
    }
    Ok(fields)
}

/// The first field with this key, or the first one of all.
fn first_field<'a>(
    env: &'a QueryEnv,
    items: &'a [Positioned<Selection>],
    key: Option<&str>,
) -> Option<&'a Positioned<Field>> {
    let mut seen = SeenFragments::default();
    let mut rest = vec![items.iter()];
    while let Some(items) = rest.last_mut() {
        let Some(item) = items.next() else {
            rest.pop();
            continue;
        };
        let selected = match &item.node {
            Selection::Field(field) => {
                if key.is_none_or(|key| field.node.response_key().node.as_str() == key) {
                    return Some(field);
                }
                continue;
            }
            Selection::InlineFragment(fragment) => &fragment.node.selection_set,
            Selection::FragmentSpread(spread) => {
                match seen.first(&env.prepared.fragments, spread) {
                    Some(fragment) => &fragment.selection_set,
                    None => continue,
                }
            }
        };
        rest.push(selected.node.items.iter());
    }
    None
}

/// The last of the fields, and where it is. Each node says which one it is in, so all of them
/// are put in `nodes`, which has as many.
fn path_to<'a>(
    nodes: &'a [OnceLock<QueryPathNode<'a>>],
    fields: &[&'a Positioned<Field>],
) -> Option<(QueryPathNode<'a>, &'a Positioned<Field>)> {
    let mut last = None;
    for (node, field) in nodes.iter().zip(fields) {
        let parent = last.map(|(node, _)| node);
        let node = node.get_or_init(|| QueryPathNode {
            parent,
            segment: QueryPathSegment::Name(&field.node.response_key().node),
        });
        last = Some((node, *field));
    }
    last.map(|(node, field)| (*node, field))
}

fn no_field(key: &str) -> ServerError {
    let message = format!(
        "The operation has no field \"{}\" there.",
        crate::echo(&key)
    );
    ServerError::coded(ErrorCode::BadRequest, message, None)
}
