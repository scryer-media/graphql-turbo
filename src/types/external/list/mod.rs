mod array;
mod btree_set;
mod hash_set;
mod linked_list;
mod slice;
mod vec;
mod vec_deque;

use std::borrow::Cow;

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
    mut add: impl FnMut(T),
) -> Result<(), InputValueError<L>> {
    let mut each = |value: &mut Option<Value>| match T::read_value(value) {
        Ok(item) => {
            add(item);
            None
        }
        Err(error) => Some(error),
    };
    match for_each_item(&mut { value }, L::type_name, T::type_name, &mut each) {
        None => Ok(()),
        Some(error) => Err(InputValueError::from_parts(error)),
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
    value: &mut Option<Value>,
    list_name: fn() -> Cow<'static, str>,
    item_name: fn() -> Cow<'static, str>,
    read: &mut dyn FnMut(&mut Option<Value>) -> Option<Box<InputErrorParts>>,
) -> Option<Box<InputErrorParts>> {
    let mut read =
        |value| read(&mut Some(value)).map(|error| error.propagated(item_name(), list_name()));
    match value.take().unwrap_or_default() {
        Value::List(values) => values.into_iter().enumerate().find_map(|(index, value)| {
            let mut error = read(value)?;
            error.push_step(PathSegment::Index(index));
            Some(error)
        }),
        Value::Null => Some(InputErrorParts::expected_type(list_name, Value::Null)),
        value => read(value),
    }
}
