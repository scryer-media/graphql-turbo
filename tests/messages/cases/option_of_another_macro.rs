use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    #[graphql(skip_output)]
    async fn count(&self) -> i32 {
        1
    }
}

fn main() {}
