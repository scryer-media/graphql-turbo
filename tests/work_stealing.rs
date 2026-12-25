// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Requests with resolvers that wait, on a runtime that moves tasks between its
//! threads: what one thread began, another one goes on with, and drops.

#![cfg(feature = "resolvers")]

use graphql_turbo::*;

struct Item(usize);

#[Object]
impl Item {
    async fn id(&self) -> usize {
        self.0
    }

    /// Waits a few times, not the same number for each.
    async fn slow(&self) -> String {
        for _ in 0..self.0 % 4 {
            tokio::task::yield_now().await;
        }
        format!("item {}", self.0)
    }

    async fn blocked(&self) -> Result<usize> {
        let id = self.0;
        Ok(tokio::task::spawn_blocking(move || id * 2).await?)
    }

    async fn next(&self) -> Self {
        tokio::task::yield_now().await;
        Self(self.0 + 1)
    }

    /// The future of this one is large.
    async fn large(&self) -> usize {
        let filler = [1_usize; 1000];
        tokio::task::yield_now().await;
        filler.iter().sum::<usize>() + self.0
    }
}

struct Query;

#[Object]
impl Query {
    async fn items(&self, from: usize, count: usize) -> Vec<Item> {
        tokio::task::yield_now().await;
        (from..from + count).map(Item).collect()
    }
}

fn item(id: usize) -> String {
    let next = id + 1;
    format!(
        concat!(
            r#"{{"id":{id},"slow":"item {id}","blocked":{twice},"large":{large},"#,
            r#""next":{{"slow":"item {next}","next":{{"id":{after}}}}}}}"#
        ),
        id = id,
        twice = 2 * id,
        large = 1000 + id,
        next = next,
        after = next + 1
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resolvers_go_on_in_other_threads() {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .document_cache(DocumentCacheOptions::default())
        .finish()
        .unwrap();
    let tasks: Vec<_> = (0..200)
        .map(|number| {
            let schema = schema.clone();
            tokio::spawn(async move {
                let query = "query($from: Int!, $count: Int!) {
                    items(from: $from, count: $count) {
                        id slow blocked large next { slow next { id } }
                    }
                }";
                let count = number % 7;
                let request = Request::new(query).variables(Variables::from_value(
                    value!({ "from": number, "count": count }),
                ));
                let response = schema.execute(request).await;
                assert!(response.errors.is_empty(), "{:?}", response.errors);
                let items: Vec<_> = (number..number + count).map(item).collect();
                assert_eq!(
                    json::to_string(&response.data).unwrap(),
                    format!(r#"{{"items":[{}]}}"#, items.join(","))
                );
            })
        })
        .collect();
    // Some are given up while they wait.
    for (number, task) in tasks.into_iter().enumerate() {
        if number % 5 == 0 {
            task.abort();
            if let Err(err) = task.await {
                assert!(err.is_cancelled(), "{err}");
            }
        } else {
            task.await.unwrap();
        }
    }
}
