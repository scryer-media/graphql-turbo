mod array;
mod btree_set;
mod hash_set;
mod linked_list;
mod slice;
mod vec;
mod vec_deque;

use std::{borrow::Cow, marker::PhantomData};

use crate::{
    InputType, InputValueError, PathSegment, Value, error::InputErrorParts, registry::Registry,
};

// Every list type has a copy of its methods per type of item, in the crates
// that use it. What does not depend on the item is here, so it has none.

#[inline(never)]
fn list_type_name(item: fn() -> crate::registry::Text) -> Cow<'static, str> {
    Cow::Owned(format!("[{}]", item()))
}

#[inline(never)]
fn list_qualified_type_name(item: fn() -> crate::registry::Text) -> crate::registry::Text {
    crate::registry::Text::Owned(format!("[{}]!", item()))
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
fn parse_list<T: InputType, L: InputType>(
    value: Option<Value>,
    add: impl FnMut(T),
) -> Result<(), InputValueError<L>> {
    let mut each = Each::<T, L, _>(add, PhantomData);
    match for_each_item(value, L::type_name, &mut each) {
        Ok(()) => Ok(()),
        Err(parts) => Err(InputValueError::from_parts(parts)),
    }
}

/// A list as a value, unless there is none for one of its items.
fn list_value<'a, T: InputType + 'a>(
    items: impl IntoIterator<Item = &'a T>,
) -> crate::Result<Value> {
    let items: crate::Result<_> = items.into_iter().map(InputType::to_value).collect();
    items.map(Value::List)
}

/// Where the items of a list are parsed to.
///
/// A trait and not a `dyn FnMut`, for which each type of item would have another
/// function that calls the closure by value.
trait Items {
    fn add(&mut self, value: Value) -> Result<(), Box<InputErrorParts>>;
}

/// The items go to a function, as items of the list type `L`.
struct Each<T, L, F>(F, PhantomData<fn(T) -> L>);

impl<T: InputType, L: InputType, F: FnMut(T)> Items for Each<T, L, F> {
    fn add(&mut self, value: Value) -> Result<(), Box<InputErrorParts>> {
        match T::parse(Some(value)) {
            Ok(item) => {
                self.0(item);
                Ok(())
            }
            Err(err) => Err(err.parts.propagated(T::type_name, L::type_name)),
        }
    }
}

#[inline(never)]
fn for_each_item(
    value: Option<Value>,
    list_name: fn() -> Cow<'static, str>,
    items: &mut dyn Items,
) -> Result<(), Box<InputErrorParts>> {
    match value.unwrap_or_default() {
        Value::List(values) => values
            .into_iter()
            .enumerate()
            .try_for_each(|(index, value)| {
                items.add(value).map_err(|mut parts| {
                    parts.push_step(PathSegment::Index(index));
                    parts
                })
            }),
        Value::Null => Err(InputErrorParts::expected_type(list_name, Value::Null)),
        value => items.add(value),
    }
}
