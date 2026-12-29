// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The hash tables of the library.
//!
//! All of them hash with [`HashState`], whatever the features are, so a type
//! that has one in it does not depend on them. The features choose what is
//! inside:
//!
//! - `hash-siphash`: the hasher of the standard library.
//! - `hash-rapidhash`: [`rapidhash`](https://crates.io/crates/rapidhash).
//! - Neither: [`foldhash`](https://crates.io/crates/foldhash), which `indexmap`
//!   needs anyway.
//!
//! The first one that is enabled is used. Each of them has a random seed, which
//! is another one in each process. The answer to a query does not depend on the
//! choice.

use std::{
    fmt::{self, Debug, Formatter},
    hash::{BuildHasher, Hasher},
};

#[cfg(all(not(feature = "hash-siphash"), not(feature = "hash-rapidhash")))]
use foldhash::fast::RandomState;
#[cfg(all(not(feature = "hash-siphash"), feature = "hash-rapidhash"))]
use rapidhash::fast::RandomState;
#[cfg(feature = "hash-siphash")]
use std::hash::RandomState;

/// What only the crates of the library use.
pub(crate) mod private {
    #[cfg(not(all(not(feature = "hash-siphash"), feature = "hash-rapidhash")))]
    use std::hash::Hasher;

    use super::{HashState, IndexMap, IndexSet};

    // The macros write the first three for a new table, which is less to compile than
    // its type with the hasher.

    /// An empty map.
    #[must_use]
    pub fn map<K, V>() -> IndexMap<K, V> {
        IndexMap::default()
    }

    /// An empty map with room for `len` entries.
    #[must_use]
    pub fn map_for<K, V>(len: usize) -> IndexMap<K, V> {
        IndexMap::with_capacity_and_hasher(len, HashState::default())
    }

    /// An empty set.
    #[must_use]
    pub fn set<T>() -> IndexSet<T> {
        IndexSet::default()
    }

    /// The hash of some bytes, which is the same in each process that has the same seed,
    /// unlike that of a table. It takes the hash function of the tables, and is no
    /// cryptographic one.
    #[must_use]
    pub fn seeded(seed: u64, bytes: &[u8]) -> u64 {
        #[cfg(feature = "hash-siphash")]
        {
            let mut hasher = std::hash::DefaultHasher::new();
            hasher.write_u64(seed);
            hasher.write(bytes);
            hasher.finish()
        }
        #[cfg(all(not(feature = "hash-siphash"), feature = "hash-rapidhash"))]
        {
            use rapidhash::v3::{RapidSecrets, rapidhash_v3_seeded};
            rapidhash_v3_seeded(bytes, &RapidSecrets::seed(seed))
        }
        #[cfg(all(not(feature = "hash-siphash"), not(feature = "hash-rapidhash")))]
        {
            let shared = foldhash::SharedSeed::from_u64(seed);
            let mut hasher = foldhash::quality::FoldHasher::with_seed(seed, &shared);
            hasher.write(bytes);
            hasher.finish()
        }
    }
}

/// A map in the order of its insertions.
pub type IndexMap<K, V> = indexmap::IndexMap<K, V, HashState>;
/// A set in the order of its insertions.
pub type IndexSet<T> = indexmap::IndexSet<T, HashState>;
/// A map without an order.
pub type HashMap<K, V> = std::collections::HashMap<K, V, HashState>;
/// A set without an order.
pub type HashSet<T> = std::collections::HashSet<T, HashState>;

/// Makes the hashers of the library's hash tables.
#[derive(Clone, Default)]
pub struct HashState(RandomState);

impl BuildHasher for HashState {
    type Hasher = TableHasher;

    #[inline]
    fn build_hasher(&self) -> TableHasher {
        TableHasher(self.0.build_hasher())
    }
}

impl Debug for HashState {
    // The seed is nobody's business.
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("HashState")
    }
}

/// The hasher of the library's hash tables.
#[derive(Clone)]
pub struct TableHasher(<RandomState as BuildHasher>::Hasher);

macro_rules! forward {
    ($($method:ident: $ty:ty),*) => {$(
        #[inline]
        fn $method(&mut self, value: $ty) {
            self.0.$method(value);
        }
    )*};
}

impl Hasher for TableHasher {
    forward!(
        write: &[u8], write_u8: u8, write_u16: u16, write_u32: u32, write_u64: u64,
        write_u128: u128, write_usize: usize, write_i8: i8, write_i16: i16, write_i32: i32,
        write_i64: i64, write_i128: i128, write_isize: isize
    );

    #[inline]
    fn finish(&self) -> u64 {
        self.0.finish()
    }
}

impl Debug for TableHasher {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("TableHasher")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Several servers have to come to the same one.
    #[test]
    fn a_seeded_hash_is_the_same_in_each_process() {
        let expected = if cfg!(feature = "hash-siphash") {
            3605406560926305033
        } else if cfg!(feature = "hash-rapidhash") {
            40267514590574689
        } else {
            7108623394475243914
        };
        assert_eq!(
            super::private::seeded(7, b"{\"data\":{\"value\":1}}"),
            expected
        );
        assert_ne!(
            super::private::seeded(7, b"{\"data\":{\"value\":2}}"),
            expected
        );
        assert_ne!(
            super::private::seeded(8, b"{\"data\":{\"value\":1}}"),
            expected
        );
    }

    #[test]
    fn a_key_is_found_whatever_it_is_borrowed_as() {
        let mut map = HashMap::<String, i32>::default();
        let mut ordered = IndexMap::<crate::Name, i32>::default();
        for (n, key) in ["b", "a", "", "a longer one than the others are"]
            .into_iter()
            .enumerate()
        {
            map.insert(key.to_string(), n as i32);
            ordered.insert(crate::Name::new(key), n as i32);
        }
        assert_eq!(map["a"], 1);
        assert_eq!(map["a longer one than the others are"], 3);
        assert_eq!(map.get("c"), None);
        assert_eq!(ordered["a"], 1);
        assert_eq!(ordered.values().copied().collect::<Vec<_>>(), [0, 1, 2, 3]);
    }

    #[test]
    fn hashes_depend_on_the_whole_key_and_on_the_seed() {
        let state = HashState::default();
        assert_eq!(state.hash_one("name"), state.clone().hash_one("name"));
        for other in ["namf", "nam", "name ", "Name"] {
            assert_ne!(state.hash_one("name"), state.hash_one(other), "{other}");
        }
        assert_ne!(state.hash_one([1_u8; 32]), state.hash_one([2_u8; 32]));
        // One in 2^64 that two seeds agree on a key, so not on three.
        let other = HashState::default();
        assert!(
            ["a", "b", "c"]
                .iter()
                .any(|key| state.hash_one(key) != other.hash_one(key))
        );
    }

    #[test]
    fn the_seed_is_not_shown() {
        assert_eq!(format!("{:?}", HashState::default()), "HashState");
        let hasher = HashState::default().build_hasher();
        assert_eq!(format!("{hasher:?}"), "TableHasher");
    }
}
