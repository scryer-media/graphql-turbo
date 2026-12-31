// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What fields with one name in the response have to share, so that they can be one.

use graphql_turbo_value::{Name, Value};

use crate::parser::__private::plan::Difference;
use crate::{
    ErrorCode, PathSegment, Positioned, ServerError,
    hash::HashMap,
    parser::types::{Directive, Field},
};

/// The steps to compare a text, which are more for a long one.
fn steps_of(text: &[u8]) -> usize {
    1 + text.len() / 64
}

type Arguments = [(Positioned<Name>, Positioned<Value>)];

/// Whether the arguments of two fields or directives are the same, in any order.
/// `spend` is asked before anything is compared, and if it says no, so does this.
pub(crate) fn same_arguments(
    a: &Arguments,
    b: &Arguments,
    spend: &mut dyn FnMut(usize) -> bool,
) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut in_order = a.iter().zip(b);
    if in_order.all(|((a, _), (b, _))| spend(steps_of(a.node.as_bytes())) && a.node == b.node) {
        return a
            .iter()
            .zip(b)
            .all(|((_, a), (_, b))| same_value(&a.node, &b.node, spend));
    }
    if !spend(b.len()) {
        return false;
    }
    let b = b
        .iter()
        .map(|(name, value)| (&name.node, &value.node))
        .collect::<HashMap<_, _>>();
    a.iter().all(|(name, a)| {
        spend(steps_of(name.node.as_bytes()))
            && b.get(&name.node)
                .is_some_and(|b| same_value(&a.node, b, spend))
    })
}

fn same_value(a: &Value, b: &Value, spend: &mut dyn FnMut(usize) -> bool) -> bool {
    let steps = match a {
        Value::Variable(text) | Value::Enum(text) => steps_of(text.as_bytes()),
        Value::String(text) => steps_of(text.as_bytes()),
        Value::Binary(bytes) => steps_of(bytes),
        Value::Null | Value::Number(_) | Value::Boolean(_) | Value::List(_) | Value::Object(_) => 1,
    };
    if !spend(steps) {
        return false;
    }
    match (a, b) {
        (Value::List(a), Value::List(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_value(a, b, spend))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter().all(|(name, a)| {
                    spend(steps_of(name.as_bytes()))
                        && b.get(name).is_some_and(|b| same_value(a, b, spend))
                })
        }
        _ => a == b,
    }
}

/// The directives that run around a field. The other two say whether it is there, each
/// for its own place in the document.
fn custom_directives(field: &Field) -> impl Iterator<Item = &Directive> {
    let directives = field.directives.iter().map(|it| &it.node);
    directives.filter(|it| !matches!(it.name.node.as_str(), "include" | "skip"))
}

/// Whether two fields have the same custom directives, in the same order. `spend` is as
/// for [`same_arguments`], and is not asked if there are no directives.
pub(crate) fn same_directives(a: &Field, b: &Field, spend: &mut dyn FnMut(usize) -> bool) -> bool {
    let count = a.directives.len() + b.directives.len();
    if count == 0 {
        return true;
    }
    if !spend(count) {
        return false;
    }
    let (mut a, mut b) = (custom_directives(a), custom_directives(b));
    loop {
        match (a.next(), b.next()) {
            (None, None) => return true,
            (Some(a), Some(b))
                if spend(steps_of(a.name.node.as_bytes()))
                    && a.name.node == b.name.node
                    && same_arguments(&a.arguments, &b.arguments, spend) => {}
            _ => return false,
        }
    }
}

#[cfg(test)]
thread_local! {
    /// How often two fields were compared.
    pub(crate) static COMPARED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// What keeps two fields from being one, while they are merged. It takes no longer than
/// to go over the second one, which would run otherwise.
pub(crate) fn difference(first: &Field, other: &Field) -> Option<Difference> {
    #[cfg(test)]
    COMPARED.with(|compared| compared.set(compared.get() + 1));
    if first.name.node != other.name.node {
        Some(Difference::Name)
    } else if !same_arguments(&first.arguments, &other.arguments, &mut |_| true) {
        Some(Difference::Arguments)
    } else if !same_directives(first, other, &mut |_| true) {
        Some(Difference::Directives)
    } else {
        None
    }
}

/// The error for a field that is there again in another way, where the document was not
/// checked for it.
#[cold]
pub(crate) fn differing(field: &Positioned<Field>, difference: Difference) -> ServerError {
    let key = &field.node.response_key().node;
    let message = conflict(
        key,
        match difference {
            Difference::Name => "they are different fields",
            Difference::Arguments => "they have differing arguments",
            Difference::Directives => "they have differing directives",
        },
    );
    ServerError::coded(ErrorCode::ValidationFailed, message, Some(field.pos))
}

/// The same for a field of a subscription, which does not start then.
#[cold]
pub(crate) fn differing_root(field: &Positioned<Field>, difference: Difference) -> ServerError {
    let key = &field.node.response_key().node;
    differing(field, difference).with_path(vec![PathSegment::Field(key.to_string())])
}

pub(crate) fn conflict(name: &str, reason: &str) -> String {
    format!(
        "Fields \"{}\" conflict because {reason}. Use different aliases on the fields to fetch \
         both if this was intentional.",
        crate::echo(&name)
    )
}

#[cfg(all(test, feature = "resolvers", feature = "incremental-delivery"))]
mod tests {
    use futures_util::StreamExt;

    use super::COMPARED;
    use crate::*;

    struct Query;

    #[Object(internal)]
    impl Query {
        async fn sum(&self, of: Vec<i32>) -> i32 {
            of.into_iter().sum()
        }
    }

    /// Each fragment that comes later goes through the same field, which is compared with the
    /// first one of its name: a field of the document once, however often it is asked for.
    #[tokio::test]
    async fn a_field_is_compared_once_for_all_that_defer_it() {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        let spreads: String = (0..50)
            .map(|at| format!(r#"...F @defer(label: "{at}") "#))
            .collect();
        let query =
            format!("{{ sum(of: [1, 2]) {spreads} }} fragment F on Query {{ sum(of: [1, 2]) }}");
        COMPARED.with(|compared| compared.set(0));
        let request = Request::new(query).accept_parts();
        let all: Vec<_> = schema.execute_stream(request).collect().await;
        assert!(all.iter().all(|response| response.errors.is_empty()));
        assert_eq!(COMPARED.with(std::cell::Cell::get), 1);
    }
}
