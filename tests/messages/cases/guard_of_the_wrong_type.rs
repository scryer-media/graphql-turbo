use graphql_turbo::*;

struct Role(&'static str);

struct Query;

#[Object]
impl Query {
    #[graphql(guard = Role("admin"))]
    async fn count(&self) -> i32 {
        1
    }
}

fn main() {}
