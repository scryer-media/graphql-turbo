use graphql_turbo::*;

#[derive(InputObject)]
struct Filter<'a> {
    name: &'a str,
}

fn main() {}
