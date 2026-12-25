use graphql_turbo::*;

#[derive(SimpleObject)]
struct Order {
    #[graphql(depracation = "Use `number`.")]
    id: ID,
}

fn main() {}
