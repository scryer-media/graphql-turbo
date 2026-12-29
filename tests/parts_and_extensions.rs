// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What an extension sees of an operation with parts that come later, and what it can do
//! about them in `execute`.
#![cfg(feature = "incremental-delivery")]

use std::sync::{Arc, Mutex};

use futures_util::{FutureExt, StreamExt};
use graphql_turbo::{extensions::*, *};

struct Query;

#[Object]
impl Query {
    async fn name(&self) -> &str {
        "Ada"
    }
    /// Notes that it ran.
    async fn works(&self, ctx: &Context<'_>) -> i32 {
        ctx.data_unchecked::<Ran>().lock().unwrap().push("works");
        3
    }
    async fn nums(&self) -> Vec<i32> {
        vec![0, 1]
    }
}

type Ran = Arc<Mutex<Vec<&'static str>>>;

/// Gives another response in place of the one of the operation.
#[derive(Clone, Copy)]
struct Replace(fn(Response) -> Response);

impl ExtensionFactory for Replace {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(*self)
    }
}

impl Extension for Replace {
    fn execute<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        name: Option<&'a str>,
        next: NextExecute<'a>,
    ) -> BoxFuture<'a, Response> {
        Box::pin(async move { (self.0)(next.run(ctx, name).await) })
    }
}

fn text(response: &Response) -> String {
    String::from_utf8(response.to_json()).unwrap()
}

/// The responses with an extension that does this to the first one.
fn replaced(with: fn(Response) -> Response) -> Vec<String> {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .data(Ran::default())
        .extension(Replace(with))
        .finish()
        .unwrap();
    let query = "{ name nums @stream(initialCount: 1) ... @defer { works } }";
    let all = schema.execute_stream(Request::new(query).accept_parts());
    let all: Vec<_> = all.collect().now_or_never().unwrap();
    all.iter().map(text).collect()
}

#[test]
fn a_response_that_is_kept_has_its_parts() {
    let all = replaced(|response| response.extension("seen", value!(true)));
    assert_eq!(
        all[0],
        r#"{"data":{"name":"Ada","nums":[0]},"pending":[{"id":"0","path":[]},{"id":"1","path":["nums"]}],"hasNext":true,"extensions":{"seen":true}}"#
    );
    assert!(all.len() > 1);
    assert!(all.last().unwrap().ends_with(r#""hasNext":false}"#));
}

/// Whether the response is all of the answer can be told in `execute`.
#[test]
fn execute_tells_a_first_response_from_a_whole_one() {
    fn mark(response: Response) -> Response {
        let more = response.delivery().map(|it| it.has_next);
        response.extension("more", value!(more))
    }
    let run = |request: Request| -> Vec<_> {
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .data(Ran::default())
            .extension(Replace(mark))
            .finish()
            .unwrap();
        let all = schema.execute_stream(request).collect::<Vec<_>>();
        let all = all.now_or_never().unwrap().into_iter();
        all.map(|it| it.extensions.get("more").cloned()).collect()
    };
    let query = "query($if: Boolean = true) { name ... @defer(if: $if) { works } }";
    let parts = Request::new(query).accept_parts();
    assert_eq!(run(parts), [Some(value!(true)), None]);
    assert_eq!(run(Request::new(query)), [Some(Value::Null)]);
    let off = Request::new(query)
        .accept_parts()
        .variables(Variables::from_value(value!({ "if": false })));
    assert_eq!(run(off), [Some(Value::Null)]);
}

/// The parts go on in the data that the extension has made of it.
#[test]
fn an_extension_may_change_the_data() {
    let all = replaced(|mut response| {
        if let Value::Object(data) = &mut response.data {
            data.insert(Name::new("name"), value!("Bob"));
        } else {
            response.data = value!({ "name": "Bob", "nums": [0] });
        }
        response
    });
    assert!(all[0].starts_with(r#"{"data":{"name":"Bob","nums":[0]},"pending":[{"#));
    assert!(all.last().unwrap().ends_with(r#""hasNext":false}"#));
}
