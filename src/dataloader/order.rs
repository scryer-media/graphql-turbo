// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::hash::Hash;

use crate::hash::HashMap;

/// Puts values into the order of the keys, as [`Loader::load`](super::Loader::load)
/// returns them, with `None` for each key that has none.
///
/// This is for a source that answers in an order of its own, such as a query with
/// `WHERE id = ANY ($1)`, and for values that are in a map. As long as the values
/// come in the order of the keys, nothing is hashed.
///
/// If there are more values for one key, it has the last of them. One for something
/// that is not among the keys is dropped.
///
/// A loader is never asked for a key twice. If `keys` has one more than once, its value
/// is at the first place, and `None` at the others. Only if all values come in the order
/// of the keys, with one for each time that the key is there, does each keep its place.
///
/// ```rust
/// use std::collections::HashMap;
///
/// use graphql_turbo::dataloader::in_order;
///
/// let rows = [(2, "two"), (1, "one"), (7, "seven")];
/// assert_eq!(in_order(&[1, 2, 3], rows), [Some("one"), Some("two"), None]);
///
/// let map = HashMap::from([("a", 1), ("b", 2)]);
/// assert_eq!(in_order(&["b", "c"], map), [Some(2), None]);
/// ```
pub fn in_order<K, V>(keys: &[K], values: impl IntoIterator<Item = (K, V)>) -> Vec<Option<V>>
where
    K: Hash + Eq,
{
    let mut ordered = Vec::new();
    ordered.resize_with(keys.len(), || None);
    let mut places = Places {
        keys,
        next: 0,
        may_repeat: false,
        table: None,
    };
    for (key, value) in values {
        if let Some(place) = places.find(&key).and_then(|at| ordered.get_mut(at)) {
            *place = Some(value);
        }
    }
    ordered
}

/// Finds the places of keys, which mostly are one after the other.
struct Places<'a, K> {
    keys: &'a [K],
    /// The place after the last one that was found.
    next: usize,
    /// Whether a key may be there again before `next`. As long as every key was the
    /// next one, it is not: then there is a value for all of the places before.
    may_repeat: bool,
    /// The first places of all of them, once a key was not the next.
    table: Option<HashMap<&'a K, usize>>,
}

impl<K: Hash + Eq> Places<'_, K> {
    fn find(&mut self, key: &K) -> Option<usize> {
        /// How many keys are compared before they are hashed.
        const FEW: usize = 8;

        let at = if !self.may_repeat && self.keys.get(self.next) == Some(key) {
            self.next
        } else if self.keys.len() <= FEW {
            self.may_repeat = true;
            self.keys.iter().position(|it| it == key)?
        } else {
            let keys = self.keys;
            let table = self.table.get_or_insert_with(|| {
                let mut table = HashMap::with_capacity_and_hasher(keys.len(), Default::default());
                for (at, key) in keys.iter().enumerate() {
                    table.entry(key).or_insert(at);
                }
                table
            });
            self.may_repeat = table.len() < keys.len();
            *table.get(key)?
        };
        self.next = at + 1;
        Some(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_value_is_where_its_key_is() {
        for len in [0, 1, 7, 8, 9, 100_usize] {
            let keys: Vec<_> = (0..len).map(|n| format!("key {n}")).collect();
            let pairs = |numbers: Vec<usize>| {
                numbers
                    .into_iter()
                    .map(|n| (format!("key {n}"), n))
                    .collect::<Vec<_>>()
            };
            let all: Vec<_> = (0..len).map(Some).collect();
            assert_eq!(in_order(&keys, pairs((0..len).collect())), all);
            assert_eq!(in_order(&keys, pairs((0..len).rev().collect())), all);
            let map: std::collections::HashMap<_, _> =
                pairs((0..len).collect()).into_iter().collect();
            assert_eq!(in_order(&keys, map), all);

            // Some have none, and some are not asked for.
            let odd: Vec<_> = (0..len).map(|n| (n % 2 == 1).then_some(n)).collect();
            let numbers = (0..len + 20).filter(|n| n % 2 == 1 || *n >= len);
            assert_eq!(in_order(&keys, pairs(numbers.collect())), odd);
        }
    }

    #[test]
    fn the_last_value_of_a_key_is_the_one() {
        assert_eq!(in_order(&[1, 2], [(1, 'a'), (1, 'b')]), [Some('b'), None]);
    }

    #[test]
    fn a_key_that_is_there_twice_has_its_value_at_the_first_place() {
        for len in [3, 8, 9, 100_usize] {
            // All of the second half are there before.
            let half = len.div_ceil(2);
            let keys: Vec<_> = (0..len).map(|at| at % half).collect();
            let expected: Vec<_> = (0..len).map(|at| (at < half).then_some(at)).collect();
            let pairs = |numbers: Vec<usize>| numbers.into_iter().map(|n| (n, n));
            assert_eq!(in_order(&keys, pairs((0..half).collect())), expected);
            assert_eq!(in_order(&keys, pairs((0..half).rev().collect())), expected);
            // The key after the last one of the first half is there again.
            let turned = (1..half).chain([0]).collect();
            assert_eq!(in_order(&keys, pairs(turned)), expected, "{len}");

            let each = keys.iter().zip(0..).map(|(key, n)| (*key, n));
            let all: Vec<_> = (0..len).map(Some).collect();
            assert_eq!(in_order(&keys, each), all);
        }
    }
}
