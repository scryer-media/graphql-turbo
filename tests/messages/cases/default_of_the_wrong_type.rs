use graphql_turbo::*;

#[derive(InputObject)]
struct Filter {
    #[graphql(default = "ten")]
    first: i32,
}

fn main() {}
