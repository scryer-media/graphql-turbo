#![cfg(feature = "resolvers")]

use graphql_turbo::{connection::*, *};

#[tokio::test]
pub async fn test_connection_additional_fields() {
    struct Query;

    #[derive(SimpleObject)]
    struct ConnectionFields {
        total_count: i32,
    }

    #[derive(SimpleObject)]
    struct Diff {
        diff: i32,
    }

    #[Object]
    impl Query {
        async fn numbers(
            &self,
            after: Option<String>,
            before: Option<String>,
            first: Option<i32>,
            last: Option<i32>,
        ) -> Result<Connection<usize, i32, ConnectionFields, Diff>> {
            connection::query(
                after,
                before,
                first,
                last,
                |after, before, first, last| async move {
                    let mut start = after.map(|after| after + 1).unwrap_or(0);
                    let mut end = before.unwrap_or(10000);
                    if let Some(first) = first {
                        end = (start + first).min(end);
                    }
                    if let Some(last) = last {
                        start = if last > end - start { end } else { end - last };
                    }
                    let mut connection = Connection::with_additional_fields(
                        start > 0,
                        end < 10000,
                        ConnectionFields { total_count: 10000 },
                    );
                    connection.edges.extend((start..end).map(|n| {
                        Edge::with_additional_fields(
                            n,
                            n as i32,
                            Diff {
                                diff: (10000 - n) as i32,
                            },
                        )
                    }));
                    Ok::<_, Error>(connection)
                },
            )
            .await
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();

    assert_eq!(
        schema
            .execute(
                "{ numbers(first: 2) { __typename totalCount edges { __typename node diff } } }"
            )
            .await
            .data,
        value!({
            "numbers": {
                "__typename": "IntConnection",
                "totalCount": 10000,
                "edges": [
                    {"__typename": "IntEdge", "node": 0, "diff": 10000},
                    {"__typename": "IntEdge", "node": 1, "diff": 9999},
                ]
            },
        })
    );

    assert_eq!(
        schema
            .execute("{ numbers(last: 2) { edges { node diff } } }")
            .await
            .data,
        value!({
            "numbers": {
                "edges": [
                    {"node": 9998, "diff": 2},
                    {"node": 9999, "diff": 1},
                ]
            },
        })
    );
}

#[tokio::test]
pub async fn test_connection_nodes() {
    struct Query;

    #[Object]
    impl Query {
        async fn numbers(
            &self,
            after: Option<String>,
            before: Option<String>,
            first: Option<i32>,
            last: Option<i32>,
        ) -> Result<Connection<usize, i32>> {
            connection::query(
                after,
                before,
                first,
                last,
                |after, before, first, last| async move {
                    let mut start = after.map(|after| after + 1).unwrap_or(0);
                    let mut end = before.unwrap_or(10000);
                    if let Some(first) = first {
                        end = (start + first).min(end);
                    }
                    if let Some(last) = last {
                        start = if last > end - start { end } else { end - last };
                    }
                    let mut connection = Connection::new(start > 0, end < 10000);
                    connection
                        .edges
                        .extend((start..end).map(|n| Edge::new(n, n as i32)));
                    Ok::<_, Error>(connection)
                },
            )
            .await
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();

    assert_eq!(
        schema
            .execute("{ numbers(first: 2) { __typename edges { __typename node } nodes } }")
            .await
            .data,
        value!({
            "numbers": {
                "__typename": "IntConnection",
                "edges": [
                    {"__typename": "IntEdge", "node": 0},
                    {"__typename": "IntEdge", "node": 1},
                ],
                "nodes": [
                    0,
                    1,
                ],
            },
        })
    );

    assert_eq!(
        schema.execute("{ numbers(last: 2) { nodes } }").await.data,
        value!({
            "numbers": {
                "nodes": [
                    9998,
                    9999,
                ],
            },
        })
    );
}

#[tokio::test]
pub async fn test_connection_nodes_disabled() {
    struct Query;

    #[Object]
    impl Query {
        async fn numbers(
            &self,
            after: Option<String>,
            before: Option<String>,
            first: Option<i32>,
            last: Option<i32>,
        ) -> Result<
            Connection<
                usize,
                i32,
                EmptyFields,
                EmptyFields,
                DefaultConnectionName,
                DefaultEdgeName,
                DisableNodesField,
            >,
        > {
            connection::query(
                after,
                before,
                first,
                last,
                |after, before, first, last| async move {
                    let mut start = after.map(|after| after + 1).unwrap_or(0);
                    let mut end = before.unwrap_or(10000);
                    if let Some(first) = first {
                        end = (start + first).min(end);
                    }
                    if let Some(last) = last {
                        start = if last > end - start { end } else { end - last };
                    }
                    let mut connection = Connection::new(start > 0, end < 10000);
                    connection
                        .edges
                        .extend((start..end).map(|n| Edge::new(n, n as i32)));
                    Ok::<_, Error>(connection)
                },
            )
            .await
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();

    let r = schema.execute("{ numbers(last: 2) { nodes } }").await;

    assert_eq!(
        r.errors[0].message,
        "Unknown field \"nodes\" on type \"IntConnection\"."
    );
}

#[tokio::test]
pub async fn test_connection_in_the_schema() {
    #[derive(SimpleObject)]
    struct Total {
        total: i32,
    }

    #[derive(SimpleObject)]
    struct Weight {
        weight: i32,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn numbers(&self) -> Connection<i32, Option<i32>, Total, Weight> {
            let mut connection =
                Connection::with_additional_fields(false, true, Total { total: 9 });
            for number in 1..=2 {
                connection.edges.push(Edge::with_additional_fields(
                    number,
                    (number == 1).then_some(number),
                    Weight { weight: 5 },
                ));
            }
            connection
        }

        async fn no_nodes(
            &self,
        ) -> Connection<
            i32,
            bool,
            EmptyFields,
            EmptyFields,
            DefaultConnectionName,
            DefaultEdgeName,
            DisableNodesField,
        > {
            Connection::new(false, false)
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let sdl = schema.sdl();
    for part in [
        r#"type BooleanConnection {
	"""
	Information to aid in pagination.
	"""
	pageInfo: PageInfo!
	"""
	A list of edges.
	"""
	edges: [BooleanEdge!]!
}"#,
        r#"type IntConnection {
	"""
	Information to aid in pagination.
	"""
	pageInfo: PageInfo!
	"""
	A list of edges.
	"""
	edges: [IntEdge!]!
	"""
	A list of nodes.
	"""
	nodes: [Int]!
	total: Int!
}"#,
        r#""""
An edge in a connection.
"""
type IntEdge {
	"""
	The item at the end of the edge
	"""
	node: Int
	weight: Int!
	"""
	A cursor for use in pagination
	"""
	cursor: String!
}"#,
    ] {
        assert!(sdl.contains(part), "{part}\nis not in\n{sdl}");
    }

    let query = "{ numbers {
        __typename total nodes
        pageInfo { hasPreviousPage hasNextPage startCursor endCursor }
        edges { __typename node weight cursor }
    } }";
    assert_eq!(
        schema.execute(query).await.into_result().unwrap().data,
        value!({ "numbers": {
            "__typename": "IntConnection",
            "total": 9,
            "nodes": [1, null],
            "pageInfo": {
                "hasPreviousPage": false,
                "hasNextPage": true,
                "startCursor": "1",
                "endCursor": "2",
            },
            "edges": [
                { "__typename": "IntEdge", "node": 1, "weight": 5, "cursor": "1" },
                { "__typename": "IntEdge", "node": null, "weight": 5, "cursor": "2" },
            ],
        }})
    );
}
