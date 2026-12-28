// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How much stack a query takes that is as deep as is safe, with as many directives and
//! with an extension that is told of every field. The defaults are as many. Mostly of
//! interest without optimizations.

#![cfg(feature = "dynamic-schema")]

use std::{
    cell::Cell,
    sync::Arc,
    thread::{self, JoinHandle},
};

use futures_util::{FutureExt, future::BoxFuture};
use graphql_turbo::{
    extensions::{Extension, ExtensionContext, ExtensionFactory, NextResolve, ResolveInfo},
    *,
};

/// What a thread has unless its program says otherwise, and tokio's too.
const STACK: usize = 2 << 20;

/// The most levels that are safe, and directives inside of each other.
const LEVELS: usize = 32;
const DIRECTIVES: usize = 64;

thread_local!(static DEEPEST: Cell<usize> = const { Cell::new(0) });

fn address() -> usize {
    let here = 0u8;
    std::hint::black_box(&raw const here) as usize
}

fn deepest_resolver() -> i32 {
    DEEPEST.set(address());
    1
}

struct Around;

impl CustomDirective for Around {
    fn resolve_field<'a>(
        &'a self,
        _ctx: &'a Context<'_>,
        resolve: ResolveFut<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move { resolve.await })
    }
}

#[Directive(location = "Field", repeatable)]
fn around() -> impl CustomDirective {
    Around
}

struct Told;

impl ExtensionFactory for Told {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Told)
    }
}

impl Extension for Told {
    fn resolve<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        info: ResolveInfo<'a>,
        next: NextResolve<'a>,
    ) -> BoxFuture<'a, ServerResult<Option<Value>>> {
        Box::pin(async move { next.run(ctx, info).await })
    }
}

/// A query as deep as is allowed, with all directives on every level or on the last.
fn query(field: &str, all_last: bool) -> String {
    let directives = |level| match (all_last, level) {
        (true, LEVELS) => "@around ".repeat(DIRECTIVES / 2),
        (true, level) if level == LEVELS - 1 => "@around ".repeat(DIRECTIVES / 2),
        (false, 1..) => "@around ".repeat(DIRECTIVES / LEVELS),
        _ => String::new(),
    };
    (0..LEVELS).rev().fold(
        format!("{{ value {} }}", directives(LEVELS)),
        |inner, level| format!("{{ {field} {} {inner} }}", directives(level)),
    )
}

/// Runs `execute` for each of the queries on a thread of the usual size, and checks how
/// much of its stack was in use below the deepest resolver.
fn check(limit: usize, execute: impl Fn(String) -> Response + Send + 'static) {
    let thread: JoinHandle<()> = thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || {
            let start = address();
            for field in ["plain", "list", "lists"] {
                for all_last in [false, true] {
                    let response = execute(query(field, all_last));
                    assert!(response.is_ok(), "{:?}", response.errors);
                    let used = start - DEEPEST.get();
                    assert!(used < limit, "{field}: {} KiB", used >> 10);
                }
            }
        })
        .unwrap();
    thread.join().unwrap();
}

#[test]
fn a_dynamic_schema_takes_half_of_the_stack_at_most() {
    use dynamic::{Field, FieldFuture, FieldValue, Object, TypeRef};

    let object = || FieldValue::owned_any(());
    let nested = || TypeRef::named("Query");
    let list = |of| TypeRef::List(Box::new(of));
    let query = Object::new("Query")
        .field(Field::new("value", TypeRef::named(TypeRef::INT), |_| {
            FieldFuture::new(async { Ok(Some(Value::from(deepest_resolver()))) })
        }))
        .field(Field::new("plain", nested(), move |_| {
            FieldFuture::new(async move { Ok(Some(object())) })
        }))
        .field(Field::new("list", list(nested()), move |_| {
            FieldFuture::new(async move { Ok(Some(FieldValue::list([object()]))) })
        }))
        .field(Field::new("lists", list(list(nested())), move |_| {
            FieldFuture::new(
                async move { Ok(Some(FieldValue::list([FieldValue::list([object()])]))) },
            )
        }));
    let schema = dynamic::Schema::build("Query", None, None)
        .register(query)
        .directive(around)
        .extension(Told)
        .limit_recursive_depth(LEVELS)
        .limit_nested_directives(DIRECTIVES)
        .finish()
        .unwrap();
    check(STACK / 2, move |query| {
        schema.execute(query).now_or_never().unwrap()
    });
}
