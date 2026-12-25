use graphql_turbo::*;

struct Money(u64);

#[derive(SimpleObject)]
struct Order {
    id: ID,
    total: Money,
}

fn main() {}
