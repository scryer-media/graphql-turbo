use graphql_turbo::*;

use std::rc::Rc;

struct Query;

#[Object]
impl Query {
    async fn count(&self) -> i32 {
        let shared = Rc::new(1);
        std::future::ready(()).await;
        *shared
    }
}

fn main() {}
