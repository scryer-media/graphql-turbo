// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Sorts by name. The sort of the standard library is a lot of code, which the
//! compiler makes again for each type. This has it once.

use crate::{hash::IndexMap, registry::Text};

/// Where each item was before, in the order of the names. Those with one name stay
/// in their order.
fn order(names: &mut dyn ExactSizeIterator<Item = &str>) -> Vec<usize> {
    let mut order = Vec::with_capacity(names.len());
    order.extend(names.enumerate().map(|(index, name)| (name, index)));
    order.sort_unstable();
    order.into_iter().map(|(_, index)| index).collect()
}

pub(crate) fn sort_by_name<'a, T: Copy>(items: &mut [T], name: impl Fn(T) -> &'a str) {
    let order = order(&mut items.iter().map(|item| name(*item)));
    let before = items.to_vec();
    for (item, index) in items.iter_mut().zip(order) {
        *item = before[index];
    }
}

/// Returns where each item was before.
pub(crate) fn sort_map<V>(map: &mut IndexMap<Text, V>) -> Vec<usize> {
    let order = order(&mut map.keys().map(AsRef::as_ref));
    for to in 0..order.len() {
        // What was there may have been swapped with one before this.
        let mut from = order[to];
        while from < to {
            from = order[from];
        }
        if from != to {
            map.swap_indices(from, to);
        }
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_by_name() {
        let mut items = [("b", 1), ("a", 2), ("b", 0), ("", 3), ("ab", 4)];
        sort_by_name(&mut items, |(name, _)| name);
        assert_eq!(items, [("", 3), ("a", 2), ("ab", 4), ("b", 1), ("b", 0)]);
    }

    #[test]
    fn sorts_maps() {
        for step in [1, 3, 7, 11, 58, 59] {
            let names = (0..60).map(|index| format!("{:02}", index * step % 60 + index / 60));
            let mut map = names
                .map(|name| (Text::from(name.clone()), name))
                .collect::<IndexMap<_, _>>();
            let mut expected = map.values().cloned().collect::<Vec<_>>();
            expected.sort();
            sort_map(&mut map);
            assert!(map.values().eq(&expected));
            for (index, name) in expected.iter().enumerate() {
                assert_eq!(map.get_index_of(name.as_str()), Some(index));
            }
        }
    }
}
