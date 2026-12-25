// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use graphql_turbo::*;

/// One type for both ways, with a table for each.
#[derive(SimpleObject, InputObject, Debug, Clone, PartialEq)]
#[graphql(input_name = "SizeInput")]
struct Size {
    width: i32,
    height: Option<i32>,
}

#[test]
fn a_type_for_both_ways() {
    let size = Size {
        width: 1,
        height: None,
    };
    assert_eq!(<Size as OutputType>::type_name(), "Size");
    assert_eq!(<Size as InputType>::type_name(), "SizeInput");
    assert_eq!(
        InputType::to_value(&size).unwrap(),
        value!({"width": 1, "height": null})
    );
}

/// Values that were read in vain are gone after an error, each one once. Miri says if one
/// is not, or if its memory stays.
#[cfg(feature = "resolvers")]
mod read_in_vain {
    use std::{cell::Cell, sync::Arc};

    use graphql_turbo::*;

    thread_local!(static DROPS: Cell<usize> = const { Cell::new(0) });

    fn drops(run: impl FnOnce()) -> usize {
        DROPS.set(0);
        run();
        DROPS.get()
    }

    /// It is dropped by its own code, and then what is in it.
    #[derive(InputObject)]
    struct Counted {
        text: String,
        more: Option<Box<Counted>>,
    }

    impl Drop for Counted {
        fn drop(&mut self) {
            assert!(!self.text.is_empty());
            DROPS.set(DROPS.get() + 1);
        }
    }

    #[derive(InputObject)]
    struct Plain {
        text: String,
        texts: Vec<Option<String>>,
        counted: Option<Counted>,
    }

    #[derive(Clone, Copy)]
    #[repr(align(64))]
    struct Wide(i32);

    #[Scalar]
    impl ScalarType for Wide {
        fn parse(value: Value) -> InputValueResult<Self> {
            <i32 as ScalarType>::parse(value)
                .map(Self)
                .map_err(InputValueError::propagate)
        }

        fn to_value(&self) -> Value {
            ScalarType::to_value(&self.0)
        }
    }

    fn many(texts: &mut Vec<String>) {
        for index in 0..100 {
            texts.push(index.to_string());
        }
    }

    fn nothing(texts: &mut Vec<String>) {
        *texts = Vec::new();
    }

    #[derive(InputObject)]
    struct All {
        list: Vec<Counted>,
        plain: Vec<Plain>,
        boxed: Option<Box<Plain>>,
        shared: Arc<Counted>,
        texts: Arc<Vec<String>>,
        wide: Arc<Wide>,
        wides: Vec<Wide>,
        numbers: Vec<i32>,
        #[graphql(process_with = "many")]
        grown: Vec<String>,
        #[graphql(process_with = "nothing")]
        emptied: Vec<String>,
        #[graphql(skip)]
        skipped: Option<Box<String>>,
        last: i32,
    }

    fn input(last: Value) -> Value {
        let counted = value!({"text": "a", "more": {"text": "b"}});
        let plain = value!({"text": "c", "texts": ["d", null, "e"], "counted": counted.clone()});
        value!({
            "list": [counted.clone(), counted.clone()],
            "plain": [plain.clone(), {"text": "f", "texts": []}],
            "boxed": plain.clone(),
            "shared": counted.clone(),
            "texts": ["g", "h"],
            "wide": 1,
            "wides": [1, 2, 3],
            "numbers": [1, 2],
            "grown": ["i"],
            "emptied": ["j", "k"],
            "last": last
        })
    }

    /// How many there are in `input`.
    const COUNTED: usize = 2 * 2 + 2 + 2 + 2;

    #[test]
    fn by_a_field_after_them() {
        let count = drops(|| {
            let all = All::parse(Some(input(value!(1)))).ok().unwrap();
            assert_eq!(DROPS.get(), 0);
            assert_eq!(all.grown.len(), 101);
            assert_eq!(all.wides.iter().map(|wide| wide.0).sum::<i32>(), 6);
            assert_eq!((all.wide.0, all.last), (1, 1));
            assert_eq!(std::ptr::from_ref(&*all.wide) as usize % 64, 0);
            assert!(all.emptied.is_empty() && all.skipped.is_none());
            assert_eq!((all.texts.len(), all.numbers.len()), (2, 2));
            assert_eq!((all.list.len(), all.plain.len()), (2, 2));
            assert!(all.boxed.is_some() && all.shared.more.is_some());
            assert_eq!(all.plain[0].texts.len(), 3);
            assert!(all.plain[0].counted.is_some() && all.plain[0].text == "c");
        });
        assert_eq!(count, COUNTED);
        assert_eq!(
            drops(|| assert!(All::parse(Some(input(value!("no")))).is_err())),
            COUNTED
        );
    }

    #[test]
    fn by_an_item_after_them() {
        let one = value!({"text": "a", "more": {"text": "b"}});
        let failing = |bad: Value| value!([one.clone(), one.clone(), bad]);
        // A part of the last one was read as well.
        let half = value!({"text": "c", "more": {"text": 1}});
        for (value, count) in [(failing(value!(1)), 4), (failing(half), 4)] {
            let list = value.clone();
            assert_eq!(
                drops(|| assert!(<Vec<Counted>>::parse(Some(list)).is_err())),
                count
            );
            let list = value.clone();
            assert_eq!(
                drops(|| assert!(<Vec<Option<Counted>>>::parse(Some(list)).is_err())),
                count
            );
            let list = value.clone();
            assert_eq!(
                drops(|| assert!(<Vec<Arc<Counted>>>::parse(Some(list)).is_err())),
                count
            );
            let lists = value!([[one.clone()], value]);
            assert_eq!(
                drops(|| assert!(<Vec<Box<Vec<Counted>>>>::parse(Some(lists)).is_err())),
                count + 2
            );
        }
    }
}
