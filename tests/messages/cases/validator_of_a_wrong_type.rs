use graphql_turbo::*;

#[derive(InputObject)]
struct Filter {
    #[graphql(validator(min_length = 2))]
    first: i32,
}

fn main() {}
