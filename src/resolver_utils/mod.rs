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
#[doc(hidden)]
pub use input::{InputFieldValues, table_value};
#[rustfmt::skip]
pub use layout::{
    Places0, Places1, Places2, Places3, Places4, Places5, Places6, Places7, Places8, Places9,
    Places10, Places11, Places12, Places13, Places14, Places15, Places16, Places17, Places18,
    Places19, Places20, Places21, Places22, Places23, Places24, Places25, Places26, Places27,
    Places28, Places29, Places30, Places31, Places32, PlacesThen,
};
pub use layout::{
    Dropped, Fields, Given, HeldColumns, HeldField, HeldFields, HeldMore, HeldObject, HeldTable,
    NotDropped, Options, ReadColumns, ReadField, ReadFields, ReadTable, Reads, Refusal, Shows,
    from_read, held, held_fields, plain, plain_coded, read_fields, read_object, refusal, rejected,
    show, write_object,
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
