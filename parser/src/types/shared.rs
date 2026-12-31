// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{fmt, ops, slice, sync::Arc, vec};

#[cfg(feature = "serde")]
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A list that copies of a document share until one of them changes it.
///
/// It reads like a slice, and [`Shared::to_mut`] gives a `Vec` to change.
/// Taking a part of a query out of its document, as the executor does to plan
/// it, costs the same however much is below that part.
pub struct Shared<T>(List<T>);

enum List<T> {
    /// As it was read. If it is empty, it was there, such as the `{}` of a field: a list
    /// that was not is the other kind.
    Read(Arc<[T]>),
    /// Changed since, so it may be again, or too long to be copied to where the count of
    /// its copies is. Nothing for an empty list, as most are.
    Changed(Option<Arc<Vec<T>>>),
}

/// More items than this stay in the memory of their `Vec`: with a copy of it, they would
/// be there twice for a moment.
const LONG: usize = 1024;

impl<T: Clone> Shared<T> {
    /// The list to change. This copies it first if it was never changed, or if
    /// another document has it too.
    pub fn to_mut(&mut self) -> &mut Vec<T> {
        if let List::Read(items) = &self.0 {
            self.0 = List::Changed(Some(Arc::new(items.to_vec())));
        }
        match &mut self.0 {
            List::Changed(items) => Arc::make_mut(items.get_or_insert_default()),
            List::Read(_) => unreachable!("changed above"),
        }
    }
}

impl<T> Shared<T> {
    /// An empty list that is there, unlike the default.
    pub(super) fn given_empty() -> Self {
        Self(List::Read(Arc::default()))
    }

    /// Whether the list is there, which one with items always is.
    #[inline]
    pub(super) fn is_given(&self) -> bool {
        match &self.0 {
            List::Read(_) => true,
            List::Changed(items) => items.as_deref().is_some_and(|items| !items.is_empty()),
        }
    }
}

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Self(match &self.0 {
            List::Read(items) => List::Read(items.clone()),
            List::Changed(items) => List::Changed(items.clone()),
        })
    }
}

impl<T> Default for Shared<T> {
    fn default() -> Self {
        Self(List::Changed(None))
    }
}

impl<T: fmt::Debug> fmt::Debug for Shared<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        (**self).fmt(f)
    }
}

impl<T: PartialEq> PartialEq for Shared<T> {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl<T: Eq> Eq for Shared<T> {}

impl<T> ops::Deref for Shared<T> {
    type Target = [T];

    fn deref(&self) -> &Self::Target {
        match &self.0 {
            List::Read(items) => items,
            List::Changed(Some(items)) => items,
            List::Changed(None) => &[],
        }
    }
}

impl<T> From<Vec<T>> for Shared<T> {
    fn from(mut items: Vec<T>) -> Self {
        if items.len() > LONG {
            items.shrink_to_fit();
            return Self(List::Changed(Some(Arc::new(items))));
        }
        items.into_iter().collect()
    }
}

impl<T> FromIterator<T> for Shared<T> {
    fn from_iter<I: IntoIterator<Item = T>>(items: I) -> Self {
        let items = items.into_iter();
        let (least, most) = items.size_hint();
        if most == Some(0) {
            return Self::default();
        }
        if least > LONG {
            // Those of a `Vec` stay where they are.
            return Self::from(items.collect::<Vec<T>>());
        }
        let items: Arc<[T]> = items.collect();
        match items.is_empty() {
            true => Self::default(),
            false => Self(List::Read(items)),
        }
    }
}

impl<T: Clone> IntoIterator for Shared<T> {
    type Item = T;
    type IntoIter = vec::IntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        let items = match self.0 {
            List::Read(items) => items.to_vec(),
            List::Changed(items) => items.map(Arc::unwrap_or_clone).unwrap_or_default(),
        };
        items.into_iter()
    }
}

impl<'a, T> IntoIterator for &'a Shared<T> {
    type Item = &'a T;
    type IntoIter = slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

#[cfg(feature = "serde")]
impl<T: Serialize> Serialize for Shared<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (**self).serialize(serializer)
    }
}

#[cfg(feature = "serde")]
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Shared<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::deserialize(deserializer).map(Self::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_stays_with_the_copy_that_made_it() {
        let first = Shared::from(vec![1, 2]);
        let mut second = first.clone();
        assert!(std::ptr::eq(&*first, &*second));
        second.to_mut().push(3);
        assert_eq!(*first, [1, 2]);
        assert_eq!(*second, [1, 2, 3]);
        #[cfg(feature = "serde")]
        {
            assert_eq!(serde_json::to_string(&second).unwrap(), "[1,2,3]");
            assert_eq!(
                serde_json::from_str::<Shared<i32>>("[1,2,3]").unwrap(),
                second
            );
        }

        let third = second.clone();
        second.to_mut().clear();
        assert!(second.is_empty());
        assert_eq!(*third, [1, 2, 3]);
        assert_eq!(third.into_iter().collect::<Vec<_>>(), [1, 2, 3]);
    }

    #[test]
    fn a_long_list_stays_where_it_is() {
        for len in [LONG + 1, 3 * LONG] {
            let items = || (0..len).collect::<Vec<_>>();
            let (from, collected) = (items(), items());
            let places = [from.as_ptr(), collected.as_ptr()];
            let lists = [Shared::from(from), collected.into_iter().collect()];
            assert_eq!(lists.each_ref().map(|list| list.as_ptr()), places);
            for list in lists {
                assert_eq!(*list, *items());
                let mut changed = list.clone();
                changed.to_mut().pop();
                assert_eq!((list.len(), changed.len()), (len, len - 1));
                assert_eq!(list.into_iter().last(), Some(len - 1));
            }
        }
        // One that is not is in one piece with its count.
        for len in [1, LONG] {
            let list = Shared::from((0..len).collect::<Vec<_>>());
            assert!(matches!(list.0, List::Read(_)), "{len}");
            assert_eq!(*list, *(0..len).collect::<Vec<_>>());
        }
    }

    #[test]
    fn an_empty_list_takes_no_memory() {
        let empty = Shared::<i32>::from(Vec::new());
        assert!(matches!(empty.0, List::Changed(None)));
        assert_eq!(size_of::<Shared<i32>>(), size_of::<&[i32]>());
    }

    #[test]
    fn an_empty_list_is_given_only_if_that_is_said() {
        let given = Shared::<i32>::given_empty();
        assert!(given.is_empty() && given.is_given() && given.clone().is_given());
        assert_eq!(given, Shared::default());
        let mut cleared = Shared::from(vec![1]);
        assert!(cleared.is_given());
        cleared.to_mut().clear();
        for empty in [
            Shared::default(),
            Shared::from(Vec::new()),
            // How many there are is not known before.
            [1, 2].into_iter().filter(|it| *it > 2).collect(),
            cleared,
        ] {
            assert!(!empty.is_given());
        }
    }
}
