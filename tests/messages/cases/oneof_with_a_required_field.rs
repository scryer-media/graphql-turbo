use graphql_turbo::*;

#[derive(InputObject)]
#[graphql(oneof)]
struct By {
    id: Option<ID>,
    name: String,
}

fn main() {}
