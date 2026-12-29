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
    /// Notes that it was called.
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
#[derive(Clone)]
struct Replace(fn(Response) -> Response, Ran);

impl ExtensionFactory for Replace {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(self.clone())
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

    fn wants_limits_used(&self, _: &ExtensionContext<'_>) -> bool {
        true
    }

    fn limits_used(&self, _: &ExtensionContext<'_>, _: &LimitUsage<'_>) {
        self.1.lock().unwrap().push("limits");
    }
}

fn text(response: &Response) -> String {
    String::from_utf8(response.to_json()).unwrap()
}

/// The responses with an extension that does this to the first one.
fn replaced(with: fn(Response) -> Response) -> Vec<String> {
    let told = Ran::default();
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .data(Ran::default())
        .extension(Replace(with, told.clone()))
        .finish()
        .unwrap();
    let query = "{ name nums @stream(initialCount: 1) ... @defer { works } }";
    let all = schema.execute_stream(Request::new(query).accept_parts());
    let all: Vec<_> = all.collect().now_or_never().unwrap();
    assert_eq!(*told.lock().unwrap(), ["limits"]);
    all.iter().map(text).collect()
}

fn error() -> Vec<ServerError> {
    vec![ServerError::new("withheld", None)]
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

#[test]
fn a_response_in_place_of_the_first_is_the_only_one() {
    let failed = replaced(|_| Response::from_errors(error()));
    assert_eq!(
        failed,
        [r#"{"errors":[{"message":"withheld"}],"data":null}"#]
    );
    let refused = replaced(|_| Response::from_request_errors(error()));
    assert_eq!(refused, [r#"{"errors":[{"message":"withheld"}]}"#]);
    let other = replaced(|_| Response::new(value!({ "name": "Bob" })));
    assert_eq!(other, [r#"{"data":{"name":"Bob"}}"#]);
}

/// Whether the response is all of the answer can be told in `execute`.
#[test]
fn execute_tells_a_first_response_from_a_whole_one() {
    fn mark(response: Response) -> Response {
        let more = response.has_next();
        response.extension("more", value!(more))
    }
    let run = |request: Request| -> Vec<_> {
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .data(Ran::default())
            .extension(Replace(mark, Ran::default()))
            .finish()
            .unwrap();
        let all = schema.execute_stream(request).collect::<Vec<_>>();
        let all = all.now_or_never().unwrap().into_iter();
        all.map(|it| it.extensions.get("more").cloned()).collect()
    };
    let query = "query($if: Boolean = true) { name ... @defer(if: $if) { works } }";
    let parts = Request::new(query).accept_parts();
    assert_eq!(run(parts), [Some(value!(true)), None]);
    assert_eq!(run(Request::new(query)), [Some(value!(false))]);
    let off = Request::new(query)
        .accept_parts()
        .variables(Variables::from_value(value!({ "if": false })));
    assert_eq!(run(off), [Some(value!(false))]);
}

/// The parts are dropped then, and not only kept from the client.
#[test]
fn no_part_is_resolved_for_a_response_that_was_replaced() {
    let ran = Ran::default();
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .data(ran.clone())
        .extension(Replace(|_| Response::from_errors(error()), Ran::default()))
        .finish()
        .unwrap();
    let query = "{ name ... @defer { works } }";
    let all = schema.execute_stream(Request::new(query).accept_parts());
    assert_eq!(all.count().now_or_never(), Some(1));
    assert!(ran.lock().unwrap().is_empty());
}

/// There is nothing for the parts to be in, whatever else is left of the response.
#[test]
fn a_response_without_its_data_is_the_only_one() {
    let all = replaced(|mut response| {
        response.data = Value::Null;
        response.errors = error();
        response
    });
    assert_eq!(all, [r#"{"errors":[{"message":"withheld"}],"data":null}"#]);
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

/// Whether there is another response is not a part of what an extension can change.
#[test]
fn a_changed_delivery_does_not_end_the_responses() {
    let query = "{ name ... @defer { works } }";
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .data(Ran::default())
        .finish()
        .unwrap();
    let all = schema.execute_stream(Request::new(query).accept_parts());
    let all = all.map(|mut response| {
        if let Some(delivery) = response.delivery_mut() {
            *delivery = delivery::Delivery::default();
        }
        (response.has_next(), text(&response))
    });
    let all: Vec<_> = all.collect().now_or_never().unwrap();
    let first = r#"{"data":{"name":"Ada"},"hasNext":true}"#.to_string();
    assert_eq!(all, [(true, first), (false, r#"{"hasNext":false}"#.into())]);
}
