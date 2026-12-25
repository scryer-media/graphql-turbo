mod array;
mod btree_set;
mod hash_set;
mod linked_list;
mod slice;
mod vec;
mod vec_deque;

use std::borrow::Cow;

use crate::{InputType, InputValueError, Value, error::InputErrorParts, registry::Registry};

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

/// Parses the items of the list type `L`. A value that is not a list stands for
/// a list of one.
fn parse_list<T: InputType, L: InputType>(
    value: Option<Value>,
    mut add: impl FnMut(T),
) -> Result<(), InputValueError<L>> {
    let result = for_each_item(value, &mut |value| match T::parse(Some(value)) {
        Ok(item) => {
            add(item);
            Ok(())
        }
        Err(err) => Err(err.propagate::<L>().parts),
    });
    match result {
        Ok(()) => Ok(()),
        Err(parts) => Err(InputValueError::from_parts(parts)),
    }
}

#[inline(never)]
fn for_each_item(
    value: Option<Value>,
    parse: &mut dyn FnMut(Value) -> Result<(), Box<InputErrorParts>>,
) -> Result<(), Box<InputErrorParts>> {
    match value.unwrap_or_default() {
        Value::List(values) => values.into_iter().try_for_each(parse),
        value => parse(value),
    }
}
