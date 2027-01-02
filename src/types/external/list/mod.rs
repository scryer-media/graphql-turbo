// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

mod array;
mod btree_set;
mod hash_set;
mod linked_list;
mod slice;
mod vec;
mod vec_deque;

use std::{borrow::Cow, mem::take};

use crate::{
    InputType, Value,
    error::InputErrorParts,
    registry::Registry,
    resolver_utils::{Source, Supplied},
};

// Every list type has a copy of its methods per type of item, in the crates
// that use it. What does not depend on the item is here, so it has none.

#[inline(never)]
fn list_type_name(item: fn() -> crate::registry::Text) -> Cow<'static, str> {
    Cow::Owned(format!("[{}]", item()))
}

#[inline(never)]
fn list_qualified_type_name(item: fn() -> crate::registry::Text) -> crate::registry::Text {
    crate::registry::list_name(&item())
}

#[inline(never)]
fn list_type_info(
    registry: &mut Registry,
    create_item: fn(&mut Registry) -> crate::registry::Text,
    item: fn() -> crate::registry::Text,
) -> crate::registry::Text {
    create_item(registry);
    list_qualified_type_name(item)
}

/// Parses the items of the list type `L`. A value that is neither a list nor null
/// stands for a list of one.
fn read_list<T: InputType, L: InputType>(
    value: &mut Supplied<'_>,
    mut add: impl FnMut(T),
) -> Result<(), Box<InputErrorParts>> {
    let mut each = |value: &mut Supplied<'_>| match T::read_value(value) {
        Ok(item) => {
            add(item);
            None
        }
        Err(error) => Some(error),
    };
    match for_each_item(value, size_of::<T>(), L::type_name, T::type_name, &mut each) {
        None => Ok(()),
        Some(error) => Err(error),
    }
}

/// A list as a value, unless there is none for one of its items.
fn list_value<'a, T: InputType + 'a>(
    items: impl IntoIterator<Item = &'a T>,
) -> crate::Result<Value> {
    let items: crate::Result<_> = items.into_iter().map(InputType::to_value).collect();
    items.map(Value::List)
}

/// Not generic, so what it does for an item is compiled once.
#[inline(never)]
fn for_each_item(
    value: &mut Supplied<'_>,
    item_size: usize,
    list_name: fn() -> Cow<'static, str>,
    item_name: fn() -> Cow<'static, str>,
    read: &mut dyn FnMut(&mut Supplied<'_>) -> Option<Box<InputErrorParts>>,
) -> Option<Box<InputErrorParts>> {
    // Whatever kind of list it is, it takes at least that.
    let error = value.spend_room(item_size, value.items());
    if error.is_some() {
        return error;
    }
    let mut read = |index, value: &mut Supplied<'_>| {
        read(value).map(|error| error.in_list(index, item_name(), list_name()))
    };
    let read_at = |(index, mut value): (usize, Supplied<'_>)| read(Some(index), &mut value);
    let (counted, charged) = (value.values(), value.charged());
    let supplied = |from| Supplied::new(from, counted, charged.part());
    match &mut value.from {
        Source::Lent(Value::List(values)) => values
            .iter()
            .map(|value| supplied(Source::Lent(value)))
            .enumerate()
            .find_map(read_at),
        Source::Owned(Value::List(values)) => take(values)
            .into_iter()
            .map(|value| supplied(Source::Owned(value)))
            .enumerate()
            .find_map(read_at),
        Source::WrittenList(values, env) => values
            .iter()
            .map(|value| supplied(Source::written_item(value, env)))
            .enumerate()
            .find_map(read_at),
        Source::Json(node) if node.is_list() => node
            .items()
            .map(|node| supplied(Source::Json(node)))
            .enumerate()
            .find_map(read_at),
        Source::Absent | Source::Lent(Value::Null) | Source::Owned(Value::Null) => {
            Some(value.unexpected(list_name()))
        }
        Source::Json(node) if node.is_null() => Some(value.unexpected(list_name())),
        _ => match value.spend_list_of_one() {
            Ok(_) => read(None, value),
            Err(error) => Some(error),
        },
    }
}
