use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn count(&self, first: i32, ctx: &Context<'_>) -> i32 {
        first + ctx.data_unchecked::<i32>()
    }
}

fn main() {}
