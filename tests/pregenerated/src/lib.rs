//! A schema whose macro output is committed in `graphql_generated`.
//!
//! After a change here or in the code generator, run
//! `cargo run -p graphql-turbo-generator -- --manifest-dir tests/pregenerated`.

pub mod inputs;
pub mod objects;
pub mod query;

use graphql_turbo::{EmptyMutation, Schema};

pub type TestSchema = Schema<query::Query, EmptyMutation, query::Events>;

pub fn schema() -> TestSchema {
    Schema::build(query::Query::default(), EmptyMutation, query::Events)
        .directive(query::shout)
        .finish()
}
