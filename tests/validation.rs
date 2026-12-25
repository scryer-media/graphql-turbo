use std::fmt::Write;

use graphql_turbo::*;

struct Query;

#[Object]
impl Query {
    async fn value(&self) -> i32 {
        1
    }
}

fn messages(response: Response) -> Vec<String> {
    let errors = response.errors.into_iter();
    errors
        .map(|error| {
            let mut message = String::new();
            for pos in error.locations {
                write!(message, "{}:{} ", pos.line, pos.column).unwrap();
            }
            message + &error.message
        })
        .collect()
}

/// Fragments that spread one another, from `F0` to the last, which has `last`.
fn chain(length: usize, last: &str) -> String {
    let mut fragments = String::new();
    for n in 1..length {
        writeln!(
            fragments,
            "fragment F{} on Query {{ value ...F{n} }}",
            n - 1
        )
        .unwrap();
    }
    fragments + &format!("fragment F{} on Query {{ value {last} }}", length - 1)
}

/// More fragments than there can be calls on the stack.
const LONG: usize = 20_000;

#[tokio::test]
async fn a_long_chain_of_unused_fragments() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);

    let query = "{ value }\n".to_string() + &chain(LONG, "");
    let errors = messages(schema.execute(&query).await);
    assert_eq!(errors.len(), LONG);
    assert_eq!(errors[0], "2:1 Fragment \"F0\" is never used");
    assert_eq!(errors[1], "3:1 Fragment \"F1\" is never used");

    let query = "{ value }\n".to_string() + &chain(LONG, "...F0");
    let errors = messages(schema.execute(&query).await);
    assert_eq!(errors.len(), LONG + 1);
    assert_eq!(errors[LONG], "2:30 Cannot spread fragment \"F0\"");
}

#[tokio::test]
async fn errors_are_in_the_order_of_the_document() {
    let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
    let response = schema
        .execute(
            r#"query Z($c: Int, $b: Int, $a: Int) { value ...F }
query A { value @skip(if: $y) @include(if: $x) ...F }
fragment F on Query { a: value @skip(if: $z) b: value @skip(if: $z) }"#,
        )
        .await;
    assert_eq!(
        messages(response),
        [
            "1:9 Variable \"$c\" is not used by operation \"Z\"",
            "1:18 Variable \"$b\" is not used by operation \"Z\"",
            "1:27 Variable \"$a\" is not used by operation \"Z\"",
            "1:1 3:61 Variable \"$z\" is not defined by operation \"Z\"",
            "2:1 2:23 Variable \"$y\" is not defined by operation \"A\"",
            "2:1 2:40 Variable \"$x\" is not defined by operation \"A\"",
            "2:1 3:61 Variable \"$z\" is not defined by operation \"A\"",
        ]
    );
}
