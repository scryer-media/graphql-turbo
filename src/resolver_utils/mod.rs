//! How values are resolved, and what the types of a schema implement for it.

mod container;
mod r#enum;
mod field_return;
mod fields;
mod input;
#[allow(unsafe_code)]
pub(crate) mod layout;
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
#[cfg(feature = "dynamic-schema")]
pub(crate) use container::create_value_object;
pub(crate) use container::resolve_entity;
#[doc(hidden)]
pub use container::{ObjectName, ObjectRef, ObjectTable, resolve_output};
pub use r#enum::*;
#[doc(hidden)]
pub use field_return::*;
pub(crate) use fields::{Root, resolve_object};
#[doc(hidden)]
pub use input::{InputFieldValue, InputFields, input_field, input_object, input_object_value};
pub use layout::{
    EnumTable, Fields, HeldField, HeldFields, HeldObject, HeldTable, Options, ReadField,
    ReadFields, ReadTable, Reads, Refusal, Shows, from_read, held, held_field, plain, plain_coded,
    read_field, read_object, refusal, rejected, show, skipped_field, write_object,
};
pub(crate) use object::find_entity_params;
#[doc(hidden)]
pub use object::{batch_objects, entity_param, has_keys};
#[doc(hidden)]
pub use output::{Call, Leaf, List, arg, arg_or, now, object, try_now};
pub use output::{Output, Returned, View};
pub use pinned::{later, try_later};
pub(crate) use plan::WriteScope;
pub use scalar::*;
#[doc(hidden)]
pub use text::{BorrowedText, text, text_opt, text_opt_or, text_or};
#[cfg(feature = "dynamic-schema")]
pub(crate) use value::INT_TOO_WIDE;
#[cfg(feature = "resolvers")]
pub(crate) use value::resolve_returned;

/// What the macros need of `std`, whose name may be that of another crate where they
/// are used.
#[doc(hidden)]
pub mod mem {
    pub use std::{
        concat,
        mem::{MaybeUninit, align_of},
        module_path,
        option::Option,
    };
}
#[doc(hidden)]
pub use crate::error::InputErrorParts;
#[doc(hidden)]
pub use crate::schema_only::{schema_only, schema_only_error, schema_only_input};
#[doc(hidden)]
pub use crate::subscription::{Subscribed, subscribe, try_subscribe};
