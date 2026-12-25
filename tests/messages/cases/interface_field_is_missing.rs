use graphql_turbo::*;

#[derive(SimpleObject)]
struct Order {
    number: i32,
}

#[derive(Interface)]
#[graphql(field(name = "id", ty = "&ID"))]
enum Node {
    Order(Order),
}

fn main() {}
