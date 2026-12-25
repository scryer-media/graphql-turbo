use graphql_turbo::*;

#[derive(SimpleObject)]
struct Order {
    id: ID,
}

#[ComplexObject]
impl Order {
    async fn total(&self) -> i32 {
        1
    }
}

fn main() {}
