use graphql_turbo::*;

#[derive(SimpleObject)]
struct Order {
    id: ID,
    #[graphql(name = "id")]
    number: i32,
}

fn main() {}
