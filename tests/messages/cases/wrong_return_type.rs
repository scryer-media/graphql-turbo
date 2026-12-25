use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn count(&self) -> i32 {
        "seven"
    }
}

fn main() {}
