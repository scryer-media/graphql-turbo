use graphql_turbo::*;

struct Subscription;

#[graphql_turbo::Subscription]
impl Subscription {
    async fn ticks(&self) -> i32 {
        1
    }
}

fn main() {}
