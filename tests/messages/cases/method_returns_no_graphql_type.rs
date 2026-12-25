use graphql_turbo::*;

struct Money(u64);

struct Query;

#[Object]
impl Query {
    async fn total(&self) -> Money {
        Money(1)
    }
}

fn main() {}
