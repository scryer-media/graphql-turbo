//! How values are resolved, and what the types of a schema implement for it.

mod container;
mod r#enum;
mod field_return;
mod fields;
mod input;
#[allow(unsafe_code)]
pub(crate) mod layout;
mod list;
#[allow(unsafe_code)]
mod method;
mod object;
mod output;
#[allow(unsafe_code)]
mod pinned;
mod plan;
mod rows;
mod scalar;
#[allow(unsafe_code)]
pub(crate) mod sent;
mod supplied;
mod text;
mod turns;
mod value;

pub use container::ContainerType;
#[doc(hidden)]
pub use container::{ObjectName, ObjectRef, ObjectTable};
#[cfg(feature = "dynamic-schema")]
pub(crate) use container::{create_value_object, resolve_field_with_hooks};
pub(crate) use container::{resolve_entity, resolve_output};
pub use r#enum::*;
#[doc(hidden)]
pub use field_return::*;
pub(crate) use fields::{Root, resolve_object};
#[doc(hidden)]
pub use input::{InputFieldValue, InputFields, input_field, input_object, input_object_value};
#[doc(hidden)]
pub use input::{InputFieldValues, table_value};
#[doc(hidden)]
pub use supplied::{Supplied, read_scalar};
#[rustfmt::skip]
pub use layout::{
    Places0, Places1, Places2, Places3, Places4, Places5, Places6, Places7, Places8, Places9,
    Places10, Places11, Places12, Places13, Places14, Places15, Places16, Places17, Places18,
    Places19, Places20, Places21, Places22, Places23, Places24, Places25, Places26, Places27,
    Places28, Places29, Places30, Places31, Places32, PlacesThen,
};
pub use layout::{
    ArgPlace, Args, Dropped, Fields, Given, HeldColumns, HeldField, HeldFields, HeldMore,
    HeldObject, HeldTable, NotDropped, Options, ReadColumns, ReadField, ReadFields, ReadTable,
    Reads, Refusal, Shows, args, from_read, held, held_fields, plain, plain_coded, read_fields,
    read_object, refusal, rejected, write_object,
};
#[cfg(feature = "resolvers")]
pub(crate) use list::Told;
#[doc(hidden)]
pub use method::{
    later_0, later_1, later_2, later_3, later_4, later_5, later_6, later_7, later_8, now_0, now_1,
    now_2, now_3, now_4, now_5, now_6, now_7, now_8, try_later_0, try_later_1, try_later_2,
    try_later_3, try_later_4, try_later_5, try_later_6, try_later_7, try_later_8, try_now_0,
    try_now_1, try_now_2, try_now_3, try_now_4, try_now_5, try_now_6, try_now_7, try_now_8,
};
pub(crate) use object::find_entity_params;
#[doc(hidden)]
pub use object::{batch_objects, entity_param, has_keys};
pub(crate) use output::Viewed;
#[doc(hidden)]
pub use output::{Call, Leaf, List, arg_or, now, object, try_now};
pub use output::{Output, Returned, View};
#[cfg(any(feature = "resolvers", feature = "dynamic-schema"))]
pub(crate) use pinned::pin;
pub use pinned::{later, try_later};
pub(crate) use plan::WriteScope;
pub use scalar::*;
#[doc(hidden)]
pub(crate) use sent::Assured;
#[doc(hidden)]
pub use sent::{
    Sent, sent, sent_1, sent_2, sent_3, sent_4, sent_5, sent_6, sent_7, sent_8, sent_9, sent_10,
    sent_11, sent_12, sent_13, sent_14, sent_15, sent_16,
};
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
pub use crate::schema_only::{pending, schema_only, schema_only_error, schema_only_input};
#[doc(hidden)]
pub use crate::subscription::{Subscribed, subscribe, try_subscribe};
#[doc(hidden)]
pub use futures_util::stream::Stream;
