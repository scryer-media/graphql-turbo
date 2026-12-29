// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A client gets the answer to a request that is refused before its body was read, however
//! much of the body it still sends.

use std::{
    future::Future,
    io,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll},
    time::Duration,
};

use actix_http::{HttpService, Response};
use actix_rt::net::{ActixStream, Ready};
use actix_web::{
    App,
    dev::{Service, ServiceFactory, fn_service},
    test::init_service,
    web,
};
use graphql_turbo::{
    EmptyMutation, EmptySubscription, Object, Schema,
    http::{MultipartOptions, RequestOptions},
};
use graphql_turbo_actix_web::{GraphQL, GraphQLRequest, GraphQLResponse};
use tokio::io::{
    AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf, duplex,
};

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

/// The end of the server of a connection in memory. Once it is dropped, the client cannot
/// write.
struct Io(DuplexStream);

impl AsyncRead for Io {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl AsyncWrite for Io {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

impl ActixStream for Io {
    fn poll_read_ready(&self, _: &mut Context<'_>) -> Poll<io::Result<Ready>> {
        Poll::Ready(Ok(Ready::READABLE))
    }

    fn poll_write_ready(&self, _: &mut Context<'_>) -> Poll<io::Result<Ready>> {
        Poll::Ready(Ok(Ready::WRITABLE))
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
    async fn connect() -> Self {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        let service = GraphQL::new(schema.clone());
        let extractor = move |request: GraphQLRequest| {
            let schema = schema.clone();
            async move { GraphQLResponse::from(schema.execute(request.into_inner()).await) }
        };
        let options = RequestOptions::default()
            .max_json_size(MOST)
            .multipart(MultipartOptions::default().max_file_size(MOST));
        let app = App::new()
            .app_data(options)
            .route(PATHS[0], web::to(service))
            .route(PATHS[1], web::post().to(extractor));
        let app = Rc::new(init_service(app).await);
        let handler = move |request| {
            let app = app.clone();
            async move { app.call(request).await.map(Response::from) }
        };
        let server = HttpService::build()
            // As with `HttpServer`.
            .client_disconnect_timeout(Duration::from_secs(1))
            .h1(fn_service(handler));
        let server = server.new_service(()).await.unwrap();
        let (client, connection) = duplex(ON_THE_WAY);
        actix_web::rt::spawn(async move { server.call((Io(connection), None)).await });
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

#[actix_rt::test]
async fn an_answer_comes_whole_while_the_client_sends() {
    tokio::time::pause();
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
                let mut client = Client::connect().await;
                let first = head(path, content_type, body.len(), "") + &body[..sent];
                client.write(&first, &case).await;
                let (answered, error) = client.answer().await;
                assert_eq!(answered, *status, "{case}");
                assert!(error.starts_with(r#"{"errors":[{"message":"#), "{error}");
                assert!(error.ends_with("}]}"), "{case}: {error}");
                client.write(&body[sent..], &case).await;
            }
        }
    }
}
