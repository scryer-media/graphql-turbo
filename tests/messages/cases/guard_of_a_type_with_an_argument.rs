use graphql_turbo::*;

struct Below(i32);

impl Guard for Below {
    async fn check(&self, _: &Context<'_>) -> Result<()> {
        if self.0 < 10 { Ok(()) } else { Err("too many".into()) }
    }
}

struct Query;

#[Object(guard = Below(first))]
impl Query {
    async fn rows(&self, first: i32) -> i32 {
        first
    }
}

fn main() {}
