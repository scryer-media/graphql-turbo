// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A client gets the answer to a request that is refused before its body was read, however
//! much of the body it still sends.

use std::{future::Future, time::Duration};

use axum::{
    Router,
    routing::{any_service, post},
    serve::Listener,
};
use graphql_turbo::{
    EmptyMutation, EmptySubscription, Object, Schema,
    http::{MultipartOptions, RequestOptions},
};
use graphql_turbo_axum::{GraphQL, GraphQLOptions, GraphQLRequest, GraphQLResponse};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};

/// The most bytes of a body, and of a file.
const MOST: usize = 16 * 1024;
/// How much is on its way at most.
const ON_THE_WAY: usize = 1024;

/// The service of this crate, and a handler with its extractor.
const PATHS: [&str; 2] = ["/service", "/extractor"];

struct Query;

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        7
    }
}

/// One connection in memory. Once the server has dropped it, the client cannot write.
struct Once(Option<DuplexStream>);

impl Listener for Once {
    type Io = DuplexStream;
    type Addr = ();

    async fn accept(&mut self) -> (DuplexStream, ()) {
        match self.0.take() {
            Some(stream) => (stream, ()),
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Client(DuplexStream);

/// What has to come. The clock is paused, so it stands still while anything happens.
async fn soon<T>(what: &str, future: impl Future<Output = T>) -> T {
    let limit = Duration::from_secs(5);
    let Ok(done) = tokio::time::timeout(limit, future).await else {
        panic!("there is no {what}");
    };
    done
}

impl Client {
    fn connect() -> Self {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        let service = GraphQL::new(schema.clone());
        let extractor = move |request: GraphQLRequest| async move {
            GraphQLResponse::from(schema.execute(request.into_inner()).await)
        };
        let options = RequestOptions::default()
            .max_json_size(MOST)
            .multipart(MultipartOptions::default().max_file_size(MOST));
        let app = Router::new()
            .route(PATHS[0], any_service(service))
            .route(PATHS[1], post(extractor))
            .layer(GraphQLOptions(options));
        let (client, server) = duplex(ON_THE_WAY);
        tokio::spawn(async move { axum::serve(Once(Some(server)), app).await });
        Self(client)
    }

    async fn write(&mut self, text: &str, case: &str) {
        let written = soon("place", self.0.write_all(text.as_bytes())).await;
        assert!(written.is_ok(), "{case}: the server does not read any more");
    }

    /// The status of the answer, and its body.
    async fn answer(&mut self) -> (String, String) {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(soon("answer", self.0.read_u8()).await.unwrap());
        }
        let head = String::from_utf8(head).unwrap();
        let (_, status) = head.lines().next().unwrap().split_once(' ').unwrap();
        let length = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "));
        let mut body = vec![0; length.map_or(0, |length| length.parse().unwrap())];
        soon("body", self.0.read_exact(&mut body)).await.unwrap();
        (status.to_owned(), String::from_utf8(body).unwrap())
    }
}

fn head(path: &str, content_type: &str, length: usize, more: &str) -> String {
    format!(
        "POST {path} HTTP/1.1\r\nhost: a\r\ncontent-type: {content_type}\r\n\
         content-length: {length}\r\nx-graphql-turbo-preflight: 1\r\n{more}\r\n"
    )
}

#[tokio::test(start_paused = true)]
async fn an_answer_comes_whole_while_the_client_sends() {
    let part = |name: &str, text: &str| {
        format!("--B\r\ncontent-disposition: form-data; name=\"{name}\"\r\n\r\n{text}\r\n")
    };
    let long = "x".repeat(MOST - 1024);
    // A file that has no place in the request is refused before it is read.
    let form = part("operations", r#"{"query":"{ value }"}"#)
        + &part("map", "{}")
        + &part("0\"; filename=\"a", &long)
        + "--B--\r\n";
    let refused = [
        // More than is allowed.
        (
            "application/json",
            " ".repeat(MOST + 1) + &long,
            "413 Payload Too Large",
        ),
        // Of this not a byte was looked at.
        ("text/plain", long.clone(), "415 Unsupported Media Type"),
        ("multipart/form-data; boundary=B", form, "400 Bad Request"),
    ];
    for path in PATHS {
        for (content_type, body, status) in &refused {
            // The client reads the answer when it has sent this much of the body.
            for sent in [body.len(), body.len() - 4 * ON_THE_WAY] {
                let case = format!("{path} {content_type} {sent}");
                let mut client = Client::connect();
                let first = head(path, content_type, body.len(), "") + &body[..sent];
                client.write(&first, &case).await;
                let (answered, error) = client.answer().await;
                assert_eq!(answered, *status, "{case}");
                assert!(error.starts_with(r#"{"errors":[{"message":"#), "{error}");
                assert!(error.ends_with("}]}"), "{case}: {error}");
                client.write(&body[sent..], &case).await;

                // The connection is as good as before.
                let next = r#"{"query":"{ value }"}"#;
                let next = head(path, "application/json", next.len(), "") + next;
                client.write(&next, &case).await;
                let (status, answer) = client.answer().await;
                assert_eq!(status, "200 OK", "{case}");
                assert_eq!(answer, r#"{"data":{"value":7}}"#, "{case}");
            }
        }
    }
}

/// Such a client sends the body only when the server wants it, and here it does not.
#[tokio::test(start_paused = true)]
async fn a_client_that_waits_is_not_asked_for_a_refused_body() {
    for path in PATHS {
        for (content_type, refused) in [
            ("text/plain", "415 Unsupported Media Type"),
            // The boundary is not there.
            ("multipart/form-data", "400 Bad Request"),
        ] {
            let case = format!("{path} {content_type}");
            let mut client = Client::connect();
            let waits = "expect: 100-continue\r\n";
            client
                .write(&head(path, content_type, MOST, waits), &case)
                .await;
            let (status, _) = client.answer().await;
            assert_eq!(status, refused, "{case}");
            let mut rest = Vec::new();
            soon("end", client.0.read_to_end(&mut rest)).await.unwrap();
            assert_eq!(rest, b"", "{case}");
        }
    }
}
