use std::borrow::Cow;

use crate::{
    ContextSelectionSet, JsonWriter, OutputType, Positioned, ServerResult, Value,
    parser::types::Field,
    registry::{Registry, TypeRef},
    resolver_utils::{BoxColumn, Rows, WriteScope, resolve_made_rows},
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

    fn qualified_type_name() -> String {
        M::Output::qualified_type_name()
    }

    fn introspection_type_name(&self) -> Cow<'static, str> {
        self.0.make().introspection_type_name()
    }

    fn create_type_info(registry: &mut Registry) -> String {
        M::Output::create_type_info(registry)
    }

    const MAY_BATCH: bool = M::Output::MAY_BATCH;

    fn batches(&self, scope: WriteScope<'_>, field: &Positioned<Field>) -> Option<bool> {
        self.0.make().batches(scope, field)
    }

    fn resolve_rows<'a>(rows: Rows<'a, Self>) -> BoxColumn<'a> {
        resolve_made_rows(rows)
    }

    fn write_now(
        &self,
        scope: WriteScope<'_>,
        field: &Positioned<Field>,
        out: &mut JsonWriter,
    ) -> bool {
        self.0.make().write_now(scope, field, out)
    }

    async fn resolve(
        &self,
        ctx: &ContextSelectionSet<'_>,
        field: &Positioned<Field>,
    ) -> ServerResult<Value> {
        self.0.make().resolve(ctx, field).await
    }
}
