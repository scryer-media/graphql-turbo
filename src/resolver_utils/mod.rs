//! How values are resolved, and what the types of a schema implement for it.

mod container;
mod r#enum;
mod field_return;
mod fields;
mod input;
mod list;
mod object;
mod output;
#[allow(unsafe_code)]
mod pinned;
mod plan;
mod rows;
mod scalar;
mod text;
mod turns;
mod value;

pub use container::ContainerType;
pub(crate) use container::resolve_entity;
#[doc(hidden)]
pub use container::{ObjectName, ObjectTable, resolve_output};
#[cfg(feature = "dynamic-schema")]
pub(crate) use container::{create_value_object, resolve_field_with_hooks};
pub use r#enum::*;
#[doc(hidden)]
pub use field_return::*;
pub(crate) use fields::{Root, resolve_object};
#[doc(hidden)]
pub use input::{
    InputFieldValue, InputFields, input_field, input_flatten, input_object, input_object_value,
};
pub(crate) use object::find_entity_params;
#[doc(hidden)]
pub use object::{batch_objects, entity_param, has_keys};
#[doc(hidden)]
pub use output::{Call, Leaf, List, arg, arg_or, now, object, try_now};
pub use output::{Output, Returned, View};
#[cfg(any(feature = "resolvers", feature = "dynamic-schema"))]
pub(crate) use pinned::pin;
pub use pinned::{later, try_later};
pub(crate) use plan::WriteScope;
pub use scalar::*;
#[doc(hidden)]
pub use text::{BorrowedText, text, text_opt, text_opt_or, text_or};
#[cfg(feature = "dynamic-schema")]
pub(crate) use value::INT_TOO_WIDE;
#[cfg(feature = "resolvers")]
pub(crate) use value::resolve_returned;

#[doc(hidden)]
pub use crate::schema_only::{schema_only, schema_only_error, schema_only_input};
#[doc(hidden)]
pub use crate::subscription::{Subscribed, subscribe, try_subscribe};
