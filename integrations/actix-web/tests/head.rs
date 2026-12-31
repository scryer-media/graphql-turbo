// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What a server sends to a client that asks for the head of a response only.

use std::net::TcpListener;

use actix_rt::net::TcpStream;
use actix_web::{App, HttpServer, web};
use graphql_turbo::{
    EmptyMutation, EmptySubscription, Object, Result, Schema, http::RequestOptions,
};
use graphql_turbo_actix_web::GraphQL;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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

/// All that the server sends to a request that is the last one, without the date and with the
/// headers in the order of their names.
async fn answer(options: RequestOptions, method: &str, query: &str) -> (Vec<String>, String) {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = HttpServer::new(move || {
        let handler = GraphQL::new(schema.clone()).options(options.clone());
        App::new().service(web::resource("/").to(handler))
    });
    let server = server.workers(1).disable_signals();
    let server = server.listen(listener).unwrap().run();
    let handle = server.handle();
    actix_rt::spawn(server);
    let mut client = TcpStream::connect(address).await.unwrap();
    let request = format!(
        "{method} /?query={query} HTTP/1.1\r\nhost: a\r\nconnection: close\r\n\
         accept: application/graphql-response+json\r\nx-graphql-turbo-preflight: 1\r\n\r\n"
    );
    client.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    client.read_to_string(&mut answer).await.unwrap();
    handle.stop(false).await;
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    let lines = head.split("\r\n");
    let mut lines: Vec<_> = lines
        .filter(|line| !line.starts_with("date:"))
        .map(ToOwned::to_owned)
        .collect();
    lines[1..].sort();
    (lines, body.to_owned())
}

#[actix_rt::test]
async fn head_has_all_of_get_but_the_body() {
    let options = RequestOptions::default()
        .allow_head(true)
        .partial_success_status(true);
    for (query, status, expected) in [
        ("%7Bvalue%7D", "200 OK", r#"{"data":{"value":7}}"#),
        ("%7Bfails%7D", "294 ", r#""data":{"fails":null}}"#),
        ("%7B", "400 Bad Request", "GRAPHQL_PARSE_FAILED"),
    ] {
        let (get, body) = answer(options.clone(), "GET", query).await;
        assert!(get[0].starts_with(&format!("HTTP/1.1 {status}")), "{get:?}");
        assert!(body.contains(expected), "{body}");
        let length = format!("content-length: {}", body.len());
        assert!(get.contains(&length), "{get:?}");
        let head = answer(options.clone(), "HEAD", query).await;
        assert_eq!(head, (get, String::new()));
    }
    let (refused, _) = answer(RequestOptions::default(), "HEAD", "%7Bvalue%7D").await;
    assert!(refused[0].starts_with("HTTP/1.1 405 "), "{refused:?}");
}

#[actix_rt::test]
async fn a_refusal_says_which_methods_there_are() {
    for (allow_head, allow, methods) in [
        (false, "GET, POST", "GET and POST"),
        (true, "GET, HEAD, POST", "GET, HEAD and POST"),
    ] {
        let options = RequestOptions::default().allow_head(allow_head);
        let (lines, body) = answer(options, "PUT", "%7Bvalue%7D").await;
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
