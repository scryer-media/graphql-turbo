// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a server sends to a client that asks for the head of a response only.

use axum::Router;
use graphql_turbo::{
    EmptyMutation, EmptySubscription, Object, Result, Schema, http::RequestOptions,
};
use graphql_turbo_axum::GraphQL;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

struct Query;

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        7
    }

    async fn fails(&self) -> Result<Option<i32>> {
        Err("no".into())
    }
}

/// All that the server sends to a request that is the last one, without the date.
async fn answer(options: RequestOptions, method: &str, query: &str) -> String {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let app = Router::new().route_service("/", GraphQL::new(schema).options(options));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let request = format!(
        "{method} /?query={query} HTTP/1.1\r\nhost: a\r\nconnection: close\r\n\
         accept: application/graphql-response+json\r\nx-graphql-turbo-preflight: 1\r\n\r\n"
    );
    client.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    client.read_to_string(&mut answer).await.unwrap();
    server.abort();
    let lines = answer.split_inclusive("\r\n");
    lines.filter(|line| !line.starts_with("date:")).collect()
}

#[tokio::test]
async fn head_has_all_of_get_but_the_body() {
    let options = RequestOptions::default()
        .allow_head(true)
        .partial_success_status(true);
    for (query, status, body) in [
        ("%7Bvalue%7D", "200 OK", r#"{"data":{"value":7}}"#),
        ("%7Bfails%7D", "294 ", r#""data":{"fails":null}}"#),
        ("%7B", "400 Bad Request", "GRAPHQL_PARSE_FAILED"),
    ] {
        let get = answer(options.clone(), "GET", query).await;
        assert!(get.starts_with(&format!("HTTP/1.1 {status}")), "{get}");
        let (head, sent) = get.split_once("\r\n\r\n").unwrap();
        assert!(sent.contains(body), "{sent}");
        assert!(head.contains(&format!("content-length: {}", sent.len())));
        let without = answer(options.clone(), "HEAD", query).await;
        assert_eq!(without, format!("{head}\r\n\r\n"));
    }
    let refused = answer(RequestOptions::default(), "HEAD", "%7Bvalue%7D").await;
    assert!(refused.starts_with("HTTP/1.1 405 "), "{refused}");
}

#[tokio::test]
async fn a_refusal_says_which_methods_there_are() {
    for (allow_head, allow, methods) in [
        (false, "GET, POST", "GET and POST"),
        (true, "GET, HEAD, POST", "GET, HEAD and POST"),
    ] {
        let options = RequestOptions::default().allow_head(allow_head);
        let refused = answer(options, "PUT", "%7Bvalue%7D").await;
        let (head, body) = refused.split_once("\r\n\r\n").unwrap();
        let mut lines: Vec<_> = head.split("\r\n").collect();
        lines[1..].sort_unstable();
        let expected = format!(
            r#"{{"errors":[{{"message":"GraphQL only supports {methods} requests","extensions":{{"code":"METHOD_NOT_ALLOWED"}}}}]}}"#
        );
        assert_eq!(body, expected);
        let length = format!("content-length: {}", expected.len());
        let allow = format!("allow: {allow}");
        assert_eq!(
            lines,
            [
                "HTTP/1.1 405 Method Not Allowed",
                &allow,
                "cache-control: no-store",
                "connection: close",
                &length,
                "content-type: application/graphql-response+json; charset=utf-8",
                "vary: accept",
            ]
        );
    }
}
