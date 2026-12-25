use graphql_turbo::*;

#[derive(SimpleObject)]
struct Filter {
    name: String,
}

struct Query;

#[Object]
impl Query {
    async fn count(&self, filter: Filter) -> usize {
        filter.name.len()
    }
}

fn main() {}
