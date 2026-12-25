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
    /// As it was read.
    Read(Arc<[T]>),
    /// Changed since, so it may be again. Nothing for an empty list, as most
    /// are.
    Changed(Option<Arc<Vec<T>>>),
}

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
    fn from(items: Vec<T>) -> Self {
        items.into_iter().collect()
    }
}

impl<T> FromIterator<T> for Shared<T> {
    fn from_iter<I: IntoIterator<Item = T>>(items: I) -> Self {
        let items = items.into_iter();
        if items.size_hint().1 == Some(0) {
            return Self::default();
        }
        Self(List::Read(items.collect()))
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
    fn an_empty_list_takes_no_memory() {
        let empty = Shared::<i32>::from(Vec::new());
        assert!(matches!(empty.0, List::Changed(None)));
        assert_eq!(size_of::<Shared<i32>>(), size_of::<&[i32]>());
    }
}
