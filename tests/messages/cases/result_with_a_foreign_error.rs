use graphql_turbo::*;

struct Failure;

struct Query;

#[Object]
impl Query {
    async fn count(&self) -> std::result::Result<i32, Failure> {
        Err(Failure)
    }
}

fn main() {}
