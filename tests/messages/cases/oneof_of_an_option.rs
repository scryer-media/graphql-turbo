use graphql_turbo::*;

#[derive(OneofObject)]
enum By {
    Id(Option<ID>),
    Name(String),
}

fn main() {}
