use graphql_turbo::*;

#[derive(SimpleObject)]
#[graphql(concrete(name = "Numbers", params(i32)))]
struct Page<T> {
    items: Vec<T>,
}

fn main() {}
