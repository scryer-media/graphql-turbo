use graphql_turbo::*;

#[derive(SimpleObject)]
struct Order {
    id: ID,
}

#[derive(Union)]
enum Found {
    Order(Order),
    Number(i32),
}

fn main() {}
