use graphql_turbo::*;

#[derive(Enum, Clone, Copy, PartialEq, Eq)]
enum Status {
    Open,
    Closed(i32),
}

fn main() {}
