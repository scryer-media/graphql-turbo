use graphql_turbo::*;

#[derive(SimpleObject)]
struct Order {
    id: ID,
    #[graphql(flatten)]
    total: i32,
}

fn main() {}
