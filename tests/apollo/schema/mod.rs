// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the servers of `cargo xtask apollo` serve: one schema, once of Rust types and once
//! built at run time. The tests hold for both.
//!
//! What a resolver waits for is a gate with a name, which a test opens.

mod dynamic_schema;
mod static_schema;

use std::{
    collections::HashMap,
    error::Error,
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use graphql_turbo::{AnyExecutor, Result};
use tokio::sync::watch;

/// The length of a response that the schema `limited` allows. Two of the texts `long` fit,
/// and three do not.
const LIMIT: usize = 25_000;

/// The most items that a list has.
const MOST: i32 = 1_000;

/// Whether each gate is open. A resolver that waits at one has a receiver of it.
#[derive(Clone, Default)]
pub struct Gates(Arc<Mutex<HashMap<String, watch::Sender<bool>>>>);

impl Gates {
    fn with<T>(&self, name: &str, act: impl FnOnce(&watch::Sender<bool>) -> T) -> T {
        let mut gates = self.0.lock().expect("no thread panics with the lock");
        act(gates.entry(name.to_owned()).or_default())
    }

    pub fn open(&self, name: &str) {
        self.with(name, |gate| gate.send_replace(true));
    }

    /// How many resolvers wait at a gate.
    pub fn running(&self, name: &str) -> usize {
        self.with(name, watch::Sender::receiver_count)
    }

    /// Waits at the gate that a field with the argument `gate` has for one object.
    async fn wait(&self, name: &str, id: i32) -> Result<()> {
        let mut gate = self.with(&format!("{name}-{id}"), watch::Sender::subscribe);
        gate.wait_for(|is_open| *is_open).await?;
        Ok(())
    }
}

/// How many requests with GraphQL came.
#[derive(Clone, Default)]
pub struct Requests(Arc<AtomicUsize>);

impl Requests {
    pub fn add(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    pub fn count(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

/// One of the two schemas, below a path of its own.
#[derive(Clone)]
pub struct Place {
    pub path: &'static str,
    pub gates: Gates,
    pub requests: Requests,
    pub usual: AnyExecutor,
    pub limited: AnyExecutor,
}

pub fn places() -> Result<[Place; 2], Box<dyn Error>> {
    let place = |path, gates, (usual, limited)| Place {
        path,
        gates,
        requests: Requests::default(),
        usual,
        limited,
    };
    let (one, other) = (Gates::default(), Gates::default());
    let schemas = (
        static_schema::schemas(&one)?,
        dynamic_schema::schemas(&other)?,
    );
    Ok([
        place("/static", one, schemas.0),
        place("/dynamic", other, schemas.1),
    ])
}

/// Ends the program when its standard input ends, so also when the tests crash.
pub fn end_with_input() {
    thread::spawn(|| {
        // Whatever becomes of it, there is nobody left to serve.
        let _ = io::copy(&mut io::stdin(), &mut io::sink());
        std::process::exit(0);
    });
}

/// The numbers of the objects in a list.
fn numbers(count: i32) -> impl Iterator<Item = i32> {
    1..=count.clamp(0, MOST)
}

fn long() -> String {
    "x".repeat(10_000)
}

/// A text `times` times, up to 8 MiB.
fn repeated(text: &str, times: i32) -> String {
    let most = 8 * 1024 * 1024 / text.len().max(1);
    text.repeat(usize::try_from(times).unwrap_or(0).min(most))
}
