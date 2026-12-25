use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn count(first: i32) -> i32 {
        first
    }
}

fn main() {}
