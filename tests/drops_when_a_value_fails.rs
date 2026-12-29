// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Lists and wrappers that fail at every place there is, and by a panic. Each value that
//! was read is dropped once, and Miri says if memory stays or is given back in a wrong way.
#![cfg(feature = "resolvers")]

use std::{
    borrow::Cow,
    cell::Cell,
    collections::VecDeque,
    mem::MaybeUninit,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

use graphql_turbo::{
    __private::Reads,
    registry::{Registry, Text},
    resolver_utils::{EnumType, Output, View},
    *,
};

thread_local! {
    static MADE: Cell<usize> = const { Cell::new(0) };
    static GONE: Cell<usize> = const { Cell::new(0) };
}

/// `run` reads something in vain. How many values there were on the way.
fn in_vain(run: impl FnOnce() -> bool) -> usize {
    MADE.set(0);
    GONE.set(0);
    // `true` if it could be read.
    let read = catch_unwind(AssertUnwindSafe(run)).unwrap_or(false);
    assert!(!read);
    assert_eq!(MADE.get(), GONE.get());
    MADE.get()
}

fn one(value: Value) -> InputValueResult<i32> {
    match value {
        Value::Number(_) => {
            MADE.set(MADE.get() + 1);
            Ok(1)
        }
        Value::Boolean(_) => panic!("asked for"),
        value => Err(InputValueError::expected_type(value)),
    }
}

macro_rules! items {
    ($($(#[$with:meta])* $name:ident ($ty:ty) $value:expr;)*) => {$(
        $(#[$with])*
        struct $name($ty);

        #[Scalar]
        impl ScalarType for $name {
            fn parse(value: Value) -> InputValueResult<Self> {
                one(value).map(|_| Self($value)).map_err(InputValueError::propagate)
            }

            fn to_value(&self) -> Value {
                Value::Null
            }
        }

        impl Drop for $name {
            fn drop(&mut self) {
                assert_eq!(self.0, $value);
                GONE.set(GONE.get() + 1);
            }
        }
    )*};
}

items! {
    Held(Box<u32>) Box::new(7);
    /// It has no size, but something happens when it is dropped.
    Empty(()) ();
    /// An `Option` of it is larger than it is.
    Bare(u8) 3;
    #[repr(align(64))]
    Wide(u8) 5;
}

/// What stands for a value that fails: one of the wrong type, and one that panics.
fn wrong() -> [Value; 2] {
    [value!("no"), value!(true)]
}

fn fails<T: InputType>(value: &Value) -> usize {
    let value = value.clone();
    in_vain(|| T::parse(Some(value)).is_ok())
}

/// A list of `len` that fails at `at`, for each of these.
fn lists(mut check: impl FnMut(Value, usize)) {
    // The room grows at 4 and at 8. Miri takes minutes for all of them.
    for len in 1..if cfg!(miri) { 6 } else { 10 } {
        for at in 0..len {
            for bad in wrong() {
                let mut items = vec![value!(1); len];
                items[at] = bad;
                check(Value::List(items), at);
            }
        }
    }
}

fn every_list_of<T: InputType>() {
    lists(|list, at| {
        assert_eq!(fails::<Vec<T>>(&list), at);
        assert_eq!(fails::<Option<Vec<Option<T>>>>(&list), at);
        assert_eq!(fails::<Vec<Option<Box<T>>>>(&list), at);
        assert_eq!(fails::<Vec<Box<Option<T>>>>(&list), at);
        assert_eq!(fails::<Vec<Arc<T>>>(&list), at);
        assert_eq!(fails::<Arc<Vec<Option<Arc<T>>>>>(&list), at);
        assert_eq!(fails::<Box<[T]>>(&list), at);
        assert_eq!(fails::<VecDeque<T>>(&list), at);
        // Three before it, with no items, and with one and with a null.
        let nested = value!([[], [1], [1, null], list, [1]]);
        assert_eq!(fails::<Vec<Vec<Option<T>>>>(&nested), 2 + at);
        assert_eq!(
            fails::<Option<Vec<Option<Vec<Option<T>>>>>>(&nested),
            2 + at
        );
        assert_eq!(fails::<Vec<Arc<Vec<Option<Box<T>>>>>>(&nested), 2 + at);
    });
    for bad in wrong() {
        assert_eq!(fails::<T>(&bad), 0);
        assert_eq!(fails::<Option<Box<T>>>(&bad), 0);
        assert_eq!(fails::<Box<Arc<Box<T>>>>(&bad), 0);
        // It stands for a list of one.
        assert_eq!(fails::<Vec<Vec<T>>>(&bad), 0);
    }
}

#[test]
fn at_every_item() {
    every_list_of::<Held>();
}

#[test]
fn at_every_item_without_a_size() {
    every_list_of::<Empty>();
}

#[test]
fn at_every_item_without_a_niche() {
    every_list_of::<Bare>();
}

#[test]
fn at_every_item_that_is_aligned_to_more() {
    every_list_of::<Wide>();
}

fn roomy<T: InputType>() -> Vec<T> {
    let mut items = Vec::with_capacity(17);
    items.extend((0..3).map(|_| T::parse(Some(value!(1))).ok().unwrap()));
    items
}

fn no_items<T>() -> Vec<T> {
    Vec::with_capacity(9)
}

/// Neither its room nor how its memory came to be is what reading a list makes.
fn from_a_box<T: InputType>() -> Vec<T> {
    roomy().into_boxed_slice().into_vec()
}

fn swap(items: &mut Vec<Held>) {
    items.reserve_exact(40);
    items.swap_remove(0);
}

fn no_more(items: &mut Vec<Held>) {
    items.clear();
}

#[derive(InputObject)]
struct Inner {
    a: Held,
    b: Option<Vec<Held>>,
}

/// It is dropped by code of its own, and not field by field.
#[derive(InputObject)]
struct Own {
    a: Held,
    b: Vec<Held>,
}

impl Drop for Own {
    fn drop(&mut self) {
        assert_eq!(self.b.len(), 1);
        MADE.set(MADE.get() + 1);
        GONE.set(GONE.get() + 1);
    }
}

#[derive(InputObject)]
struct Made {
    #[graphql(default_with = "roomy()")]
    roomy: Vec<Held>,
    #[graphql(default_with = "roomy()")]
    empty: Vec<Empty>,
    #[graphql(default_with = "Some(roomy())")]
    wide: Option<Vec<Wide>>,
    #[graphql(default_with = "no_items()")]
    none: Vec<Held>,
    #[graphql(default_with = "Vec::new()")]
    new: Vec<Held>,
    #[graphql(default_with = "Box::new(from_a_box())")]
    boxed: Box<Vec<Held>>,
    #[graphql(default_with = "Arc::new(roomy())")]
    shared: Arc<Vec<Bare>>,
    #[graphql(process_with = "swap")]
    swapped: Vec<Held>,
    #[graphql(process_with = "no_more")]
    cleared: Vec<Held>,
    #[graphql(skip)]
    skipped: Vec<Box<u8>>,
    #[graphql(flatten)]
    inner: Inner,
    own: Own,
    last: Held,
}

/// What fails is after vectors that have room for more, or that others made.
#[test]
fn after_vectors_with_more_room() {
    let input = |last: Value| {
        value!({
            "swapped": [1, 1, 1, 1, 1], "cleared": [1, 1], "a": 1, "b": [1, 1],
            "own": {"a": 1, "b": [1]}, "last": last
        })
    };
    MADE.set(0);
    GONE.set(0);
    let made = Made::parse(Some(input(value!(1)))).ok().unwrap();
    assert_eq!((made.roomy.len(), made.roomy.capacity()), (3, 17));
    assert_eq!((made.empty.len(), made.none.capacity()), (3, 9));
    assert_eq!((made.swapped.len(), made.cleared.len()), (4, 0));
    assert_eq!((made.boxed.len(), made.shared.len()), (3, 3));
    assert_eq!(made.wide.as_ref().map(Vec::len), Some(3));
    assert!(made.new.is_empty() && made.skipped.is_empty());
    assert_eq!(made.inner.b.as_ref().map(Vec::len), Some(2));
    assert_eq!((*made.inner.a.0, *made.own.a.0, *made.last.0), (7, 7, 7));
    drop(made);
    let all = MADE.get();
    assert_eq!(all, GONE.get());
    for bad in wrong() {
        // All but the last one.
        assert_eq!(fails::<Made>(&input(bad.clone())), all - 1);
        let list = value!([input(value!(1)), input(bad)]);
        assert_eq!(fails::<Vec<Option<Box<Made>>>>(&list), 2 * all - 1);
    }
}

fn too_many(_: &Vec<Held>) -> Result<(), InputValueError<Vec<Held>>> {
    panic!("asked for")
}

fn refuse(_: &Vec<Held>) -> Result<(), InputValueError<Vec<Held>>> {
    Err("no".into())
}

fn no_default() -> Held {
    panic!("asked for")
}

#[derive(InputObject)]
struct Checked {
    #[graphql(validator(custom = "refuse"))]
    refused: Vec<Held>,
    after: Option<Held>,
}

#[derive(InputObject)]
struct Panics {
    before: Vec<Held>,
    #[graphql(validator(custom = "too_many"))]
    checked: Vec<Held>,
    after: Option<Held>,
}

#[derive(InputObject)]
struct NoDefault {
    before: Vec<Held>,
    #[graphql(default_with = "no_default()")]
    none: Held,
    after: Option<Held>,
}

/// The field that is looked at is there, and the one whose default fails is not.
#[test]
fn by_a_validator_or_a_default() {
    let lists = value!({"refused": [1, 1], "after": 1});
    assert_eq!(fails::<Checked>(&lists), 2);
    let lists = value!({"before": [1], "checked": [1, 1], "after": 1});
    assert_eq!(fails::<Panics>(&lists), 3);
    assert_eq!(
        fails::<NoDefault>(&value!({"before": [1, 1], "after": 1})),
        2
    );
}

/// Fields that are never read, but have to be dropped.
#[test]
fn the_types_are_used() {
    let held = || Held(Box::new(7));
    let checked = Checked {
        refused: vec![held()],
        after: None,
    };
    let panics = Panics {
        before: vec![],
        checked: vec![held()],
        after: None,
    };
    let none = NoDefault {
        before: vec![],
        none: held(),
        after: None,
    };
    assert_eq!(checked.refused.len() + panics.checked.len(), 2);
    assert!(checked.after.is_none() && panics.after.is_none() && none.after.is_none());
    assert!(panics.before.is_empty() && none.before.is_empty() && *none.none.0 == 7);
}

/// An enum in code, with a byte that nobody wrote.
#[derive(Clone, Copy)]
struct Unwritten(#[allow(dead_code)] MaybeUninit<u8>);

impl PartialEq for Unwritten {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Unwritten {}

impl EnumType for Unwritten {
    const NAMES: &'static [&'static str] = &["ONLY"];
    const VALUES: &'static [Self] = &[Self(MaybeUninit::uninit())];
}

impl Output for Unwritten {
    fn view(&self) -> View<'_> {
        View::enumeration("ONLY")
    }
}

impl InputType for Unwritten {
    type RawValueType = Self;

    const READS: Reads<Self> = Reads::enumeration();

    fn type_name() -> Cow<'static, str> {
        "Unwritten".into()
    }

    fn create_type_info(registry: &mut Registry) -> Text {
        <bool as InputType>::create_type_info(registry)
    }
}

#[test]
fn an_enum_is_copied_as_it_is() {
    let read = <Vec<Unwritten>>::parse(Some(value!(["ONLY", "ONLY"])));
    assert_eq!(read.ok().unwrap().len(), 2);
}

thread_local! {
    static PANIC_AT: Cell<Option<usize>> = const { Cell::new(None) };
}

/// The one that is dropped as number `PANIC_AT` panics.
struct Panicky(#[allow(dead_code)] Box<u8>);

#[Scalar]
impl ScalarType for Panicky {
    fn parse(value: Value) -> InputValueResult<Self> {
        one(value)
            .map(|_| Self(Box::new(1)))
            .map_err(InputValueError::propagate)
    }

    fn to_value(&self) -> Value {
        Value::Null
    }
}

impl Drop for Panicky {
    fn drop(&mut self) {
        let gone = GONE.get();
        GONE.set(gone + 1);
        if PANIC_AT.get() == Some(gone) {
            panic!("asked for");
        }
    }
}

#[derive(InputObject)]
#[allow(dead_code)]
struct Three {
    a: Panicky,
    b: Option<Box<Vec<Panicky>>>,
    c: Panicky,
}

/// The rest is dropped if one of them panics when it is, as everywhere in Rust.
#[test]
fn a_drop_that_panics() {
    let object = value!({"a": 1, "b": [1, 1, 1], "c": 1});
    let last = value!({"a": 1, "b": [1, 1, 1], "c": "no"});
    let list = value!([object, last]);
    for at in 0..9 {
        PANIC_AT.set(Some(at));
        assert_eq!(fails::<Vec<Three>>(&list), 9);
        assert_eq!(fails::<Option<Vec<Option<Box<Three>>>>>(&list), 9);
    }
    PANIC_AT.set(None);
}
