// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Types for Relay-compliant server

mod connection_type;
mod cursor;
mod edge;
mod page_info;

use std::{borrow::Cow, fmt::Display, future::Future};

pub use connection_type::Connection;
pub use cursor::{CursorType, FloatCursorError, OpaqueCursor, OpaqueCursorError};
pub use edge::Edge;
pub use page_info::PageInfo;

use crate::{
    Error, ErrorCode, ObjectType, Output, OutputType, Result,
    registry::{MetaTypeId, ObjectBuilder, Registry, Text},
    resolver_utils::{ContainerType, ObjectName, ObjectTable, View},
};

/// Empty additional fields
#[derive(Default, Copy, Clone)]
pub struct EmptyFields;

impl ContainerType for EmptyFields {
    fn table(&self) -> &'static ObjectTable {
        const {
            &ObjectTable {
                name: ObjectName::Static("EmptyFields"),
                ..ObjectTable::EMPTY
            }
        }
    }
}

impl Output for EmptyFields {
    fn view(&self) -> View<'_> {
        View::object(self)
    }
}

impl OutputType for EmptyFields {
    fn type_name() -> Cow<'static, str> {
        Cow::Borrowed("EmptyFields")
    }

    fn create_type_info(registry: &mut Registry) -> Text {
        registry.create_output_type::<Self, _>(MetaTypeId::Object, |_| {
            ObjectBuilder::new("EmptyFields", Default::default())
                .rust_typename(std::any::type_name::<Self>())
                .build()
        })
    }
}

impl ObjectType for EmptyFields {
    const NO_FIELDS: bool = true;
}

/// Used to specify the name and the description of the edge type.
pub trait EdgeNameType: Send + Sync {
    /// Returns the edge type name.
    fn type_name<T: OutputType>() -> String;

    /// Returns the description of the edge type, or `None` for a type without
    /// one. `T` is the type of the node.
    fn description<T: OutputType>() -> Option<Cow<'static, str>> {
        Some("An edge in a connection.".into())
    }
}

/// Name the edge type by default with the default format.
pub struct DefaultEdgeName;

impl EdgeNameType for DefaultEdgeName {
    fn type_name<T: OutputType>() -> String {
        named(T::type_name(), "Edge")
    }
}

/// Not generic, so every type of node shares it.
fn named(node: Cow<'static, str>, what: &str) -> String {
    let mut name = node.into_owned();
    name.push_str(what);
    name
}

/// Used to specify the name and the description of the connection type.
pub trait ConnectionNameType: Send + Sync {
    /// Returns the connection type name.
    fn type_name<T: OutputType>() -> String;

    /// Returns the description of the connection type, or `None` for a type
    /// without one. `T` is the type of the node.
    fn description<T: OutputType>() -> Option<Cow<'static, str>> {
        Some("One page of a list.".into())
    }
}

/// Name the connection type by default with the default format.
pub struct DefaultConnectionName;

impl ConnectionNameType for DefaultConnectionName {
    fn type_name<T: OutputType>() -> String {
        named(T::type_name(), "Connection")
    }
}

mod private {
    pub trait NodesFieldSwitcher: Send + Sync {
        const NODES: bool;
    }

    impl NodesFieldSwitcher for super::DisableNodesField {
        const NODES: bool = false;
    }

    impl NodesFieldSwitcher for super::EnableNodesField {
        const NODES: bool = true;
    }
}

/// Allow switch if [`Connection`] contains `nodes` field in GQL output
///
/// This trait is sealed and can not be implemented outside of this crate.
pub trait NodesFieldSwitcherSealed: private::NodesFieldSwitcher {}

impl NodesFieldSwitcherSealed for DisableNodesField {}
impl NodesFieldSwitcherSealed for EnableNodesField {}

/// Enable (at compile time) `nodes` field in GQL output of [`Connection`]
///
/// The Relay specification allows this field and does not ask for it. It is
/// there by default.
pub struct EnableNodesField;

/// Disable (at compile time) `nodes` field in GQL output of [`Connection`]
///
/// What is left is what the Relay specification asks for: `pageInfo` and
/// `edges`, and any additional fields.
pub struct DisableNodesField;

/// Parses the parameters and executes the query.
///
/// # Examples
///
/// ```rust
/// use std::borrow::Cow;
///
/// use graphql_turbo::*;
/// use graphql_turbo::types::connection::*;
///
/// struct Query;
///
/// struct Numbers;
///
/// #[derive(SimpleObject)]
/// struct Diff {
///     diff: i32,
/// }
///
/// #[Object]
/// impl Query {
///     async fn numbers(&self,
///         after: Option<String>,
///         before: Option<String>,
///         first: Option<i32>,
///         last: Option<i32>
///     ) -> Result<Connection<usize, i32, EmptyFields, Diff>> {
///         query(after, before, first, last, |after, before, first, last| async move {
///             let mut start = after.map(|after| after + 1).unwrap_or(0);
///             let mut end = before.unwrap_or(10000);
///             if let Some(first) = first {
///                 end = (start + first).min(end);
///             }
///             if let Some(last) = last {
///                 start = if last > end - start {
///                     end
///                 } else {
///                     end - last
///                 };
///             }
///             let mut connection = Connection::new(start > 0, end < 10000);
///             connection.edges.extend(
///                 (start..end).into_iter().map(|n|
///                     Edge::with_additional_fields(n, n as i32, Diff{ diff: (10000 - n) as i32 })),
///             );
///             Ok::<_, Error>(connection)
///         }).await
///     }
/// }
///
/// # tokio::runtime::Runtime::new().unwrap().block_on(async {
/// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
///
/// assert_eq!(schema.execute("{ numbers(first: 2) { edges { node diff } } }").await.into_result().unwrap().data, value!({
///     "numbers": {
///         "edges": [
///             {"node": 0, "diff": 10000},
///             {"node": 1, "diff": 9999},
///         ]
///     },
/// }));
///
/// assert_eq!(schema.execute("{ numbers(last: 2) { edges { node diff } } }").await.into_result().unwrap().data, value!({
///     "numbers": {
///         "edges": [
///             {"node": 9998, "diff": 2},
///             {"node": 9999, "diff": 1},
///         ]
///     },
/// }));
/// # });
/// ```
///
/// # Custom connection and edge type names
///
/// ```
/// use graphql_turbo::{connection::*, *};
///
/// #[derive(SimpleObject)]
/// struct MyObj {
///     a: i32,
///     b: String,
/// }
///
/// // Use to custom connection name
/// struct MyConnectionName;
///
/// impl ConnectionNameType for MyConnectionName {
///     fn type_name<T: OutputType>() -> String {
///         "MyConnection".to_string()
///     }
/// }
///
/// // Use to custom edge name
/// struct MyEdgeName;
///
/// impl EdgeNameType for MyEdgeName {
///     fn type_name<T: OutputType>() -> String {
///         "MyEdge".to_string()
///     }
/// }
///
/// struct Query;
///
/// #[Object]
/// impl Query {
///     async fn numbers(
///         &self,
///         after: Option<String>,
///         before: Option<String>,
///         first: Option<i32>,
///         last: Option<i32>,
///     ) -> Connection<usize, MyObj, EmptyFields, EmptyFields, MyConnectionName, MyEdgeName> {
///         let mut connection = Connection::new(false, false);
///         connection.edges.push(Edge::new(1, MyObj { a: 100, b: "abc".to_string() }));
///         connection
///     }
/// }
///
/// # tokio::runtime::Runtime::new().unwrap().block_on(async {
/// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
///
/// let query = r#"{
///     numbers(first: 2) {
///         __typename
///         edges { __typename node { a b } }
///     }
/// }"#;
/// let data = schema.execute(query).await.into_result().unwrap().data;
/// assert_eq!(data, value!({
///     "numbers": {
///         "__typename": "MyConnection",
///         "edges": [
///             {"__typename": "MyEdge", "node": { "a": 100, "b": "abc" }},
///         ]
///     },
/// }));
/// # });
/// ```
pub fn query<Name, EdgeName, Cursor, Node, NodesVersion, ConnectionFields, EdgeFields, F, R, E>(
    after: Option<String>,
    before: Option<String>,
    first: Option<i32>,
    last: Option<i32>,
    f: F,
) -> impl Future<
    Output = Result<
        Connection<Cursor, Node, ConnectionFields, EdgeFields, Name, EdgeName, NodesVersion>,
    >,
>
where
    Name: ConnectionNameType,
    EdgeName: EdgeNameType,
    Cursor: CursorType + Send + Sync,
    <Cursor as CursorType>::Error: Display + Send + Sync + 'static,
    Node: OutputType,
    NodesVersion: NodesFieldSwitcherSealed,
    ConnectionFields: ObjectType,
    EdgeFields: ObjectType,
    F: FnOnce(Option<Cursor>, Option<Cursor>, Option<usize>, Option<usize>) -> R,
    R: Future<
        Output = Result<
            Connection<Cursor, Node, ConnectionFields, EdgeFields, Name, EdgeName, NodesVersion>,
            E,
        >,
    >,
    E: Into<Error>,
{
    query_with(after, before, first, last, f)
}

/// Parses the parameters and executes the query and return a custom
/// `Connection` type.
///
/// `Connection<T>` and `Edge<T>` have certain limitations. For example, you
/// cannot customize the name of the type, so you can use this function to
/// execute the query and return a customized `Connection` type.
///
/// # Examples
///
/// ```rust
///
/// use graphql_turbo::*;
/// use graphql_turbo::types::connection::*;
///
/// #[derive(SimpleObject)]
/// struct MyEdge {
///     cursor: usize,
///     node: i32,
///     diff: i32,
/// }
///
/// #[derive(SimpleObject)]
/// struct MyConnection {
///     edges: Vec<MyEdge>,
///     page_info: PageInfo,
/// }
///
/// struct Query;
///
/// #[Object]
/// impl Query {
///     async fn numbers(&self,
///         after: Option<String>,
///         before: Option<String>,
///         first: Option<i32>,
///         last: Option<i32>
///     ) -> Result<MyConnection> {
///         query_with(after, before, first, last, |after, before, first, last| async move {
///             let mut start = after.map(|after| after + 1).unwrap_or(0);
///             let mut end = before.unwrap_or(10000);
///             if let Some(first) = first {
///                 end = (start + first).min(end);
///             }
///             if let Some(last) = last {
///                 start = if last > end - start {
///                     end
///                 } else {
///                     end - last
///                 };
///             }
///             let connection = MyConnection {
///                 edges: (start..end).into_iter().map(|n| MyEdge {
///                     cursor: n,
///                     node: n as i32,
///                     diff: (10000 - n) as i32,
///                 }).collect(),
///                 page_info: PageInfo {
///                     has_previous_page: start > 0,
///                     has_next_page: end < 10000,
///                     start_cursor: Some(start.encode_cursor()?),
///                     end_cursor: Some(end.encode_cursor()?),
///                 },
///             };
///             Ok::<_, Error>(connection)
///         }).await
///     }
/// }
///
/// # tokio::runtime::Runtime::new().unwrap().block_on(async {
/// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
///
/// assert_eq!(schema.execute("{ numbers(first: 2) { edges { node diff } } }").await.into_result().unwrap().data, value!({
///     "numbers": {
///         "edges": [
///             {"node": 0, "diff": 10000},
///             {"node": 1, "diff": 9999},
///         ]
///     },
/// }));
///
/// assert_eq!(schema.execute("{ numbers(last: 2) { edges { node diff } } }").await.into_result().unwrap().data, value!({
///     "numbers": {
///         "edges": [
///             {"node": 9998, "diff": 2},
///             {"node": 9999, "diff": 1},
///         ]
///     },
/// }));
/// # });
/// ```
pub fn query_with<Cursor, T, F, R, E>(
    after: Option<String>,
    before: Option<String>,
    first: Option<i32>,
    last: Option<i32>,
    f: F,
) -> impl Future<Output = Result<T>>
where
    Cursor: CursorType + Send + Sync,
    <Cursor as CursorType>::Error: Display + Send + Sync + 'static,
    F: FnOnce(Option<Cursor>, Option<Cursor>, Option<usize>, Option<usize>) -> R,
    R: Future<Output = Result<T, E>>,
    E: Into<Error>,
{
    // The future is compiled for every connection, so all there is in it is `f`.
    let arguments = arguments(after, before, first, last);
    async move {
        let (after, before, first, last) = arguments?;
        f(after, before, first, last).await.map_err(Into::into)
    }
}

type Arguments<Cursor> = (Option<Cursor>, Option<Cursor>, Option<usize>, Option<usize>);

/// Compiled once for a type of cursor and not again for every connection.
fn arguments<Cursor>(
    after: Option<String>,
    before: Option<String>,
    first: Option<i32>,
    last: Option<i32>,
) -> Result<Arguments<Cursor>>
where
    Cursor: CursorType,
    <Cursor as CursorType>::Error: Display + Send + Sync + 'static,
{
    let decode = |cursor: Option<String>| {
        cursor
            .map(|cursor| Cursor::decode_cursor(&cursor))
            .transpose()
            .map_err(|err| Error::new_with_source(err).with_code(ErrorCode::BadUserInput))
    };
    let first = limit("first", first)?;
    let last = limit("last", last)?;
    let before = decode(before)?;
    let after = decode(after)?;
    Ok((after, before, first, last))
}

fn limit(name: &str, limit: Option<i32>) -> Result<Option<usize>> {
    limit
        .map(|limit| {
            usize::try_from(limit).map_err(|_| {
                Error::coded(
                    ErrorCode::BadUserInput,
                    format!("The \"{name}\" parameter must be a non-negative number"),
                )
            })
        })
        .transpose()
}
