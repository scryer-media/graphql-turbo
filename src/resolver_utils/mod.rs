// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How values are resolved, and what the types of a schema implement for it.

mod container;
mod r#enum;
mod field_return;
mod fields;
mod input;
#[cfg(feature = "incremental-delivery")]
pub(crate) mod later;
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
pub(crate) mod stage;
mod supplied;
mod text;
mod value;

#[doc(hidden)]
pub use container::{ContainerType, ObjectName, ObjectRef, ObjectTable};
pub(crate) use container::{resolve_entity, resolve_event_with_hooks, resolve_output};
pub use r#enum::*;
#[cfg(feature = "dynamic-schema")]
pub(crate) use r#enum::{name_of, unknown_name};
#[doc(hidden)]
pub use field_return::*;
pub(crate) use fields::{Root, resolve_object};
#[doc(hidden)]
pub use input::{InputFieldValue, InputFields, input_field, input_object, input_object_value};
#[cfg(not(feature = "resolvers"))]
#[doc(hidden)]
pub use input::{InputFieldValues, table_value};
#[doc(hidden)]
pub(crate) use supplied::Source;
pub use supplied::{Supplied, read_scalar};
#[rustfmt::skip]
pub use layout::{
    Places0, Places1, Places2, Places3, Places4, Places5, Places6, Places7, Places8, Places9,
    Places10, Places11, Places12, Places13, Places14, Places15, Places16, PlacesThen,
};
/// These alone, for the macros to import, with names that a type of the user has not.
/// Nothing that is `unsafe` may be in here.
#[doc(hidden)]
pub mod places {
    pub use super::layout::{
        Places0 as __Places0, Places1 as __Places1, Places2 as __Places2, Places3 as __Places3,
        Places4 as __Places4, Places5 as __Places5, Places6 as __Places6, Places7 as __Places7,
        Places8 as __Places8, Places9 as __Places9, Places10 as __Places10, Places11 as __Places11,
        Places12 as __Places12, Places13 as __Places13, Places14 as __Places14,
        Places15 as __Places15, Places16 as __Places16, PlacesThen as __PlacesThen,
    };
}
#[cfg(feature = "dynamic-schema")]
pub(crate) use container::finish;
#[cfg(feature = "incremental-delivery")]
pub(crate) use later::{count_of, initial_count};
pub use layout::{
    ArgPlace, Args, Dropped, Fields, Given, HeldColumns, HeldField, HeldFields, HeldMore,
    HeldObject, HeldTable, NotDropped, Options, ReadColumns, ReadField, ReadFields, ReadTable,
    Readable, Reads, Refusal, Shown, Shows, args, from_read, held, held_fields, held_table, plain,
    plain_coded, read_fields, read_object, read_table, readable, refusal, rejected, write_object,
};
#[cfg(feature = "resolvers")]
pub(crate) use list::{About, Told};
#[doc(hidden)]
pub use method::{
    later_0, later_1, later_2, later_3, later_4, now_0, now_1, now_2, now_3, now_4, try_later_0,
    try_later_1, try_later_2, try_later_3, try_later_4, try_now_0, try_now_1, try_now_2, try_now_3,
    try_now_4,
};
pub(crate) use object::find_entity_params;
#[doc(hidden)]
pub use object::{batch_objects, entity_param, has_keys};
pub(crate) use output::Viewed;
#[doc(hidden)]
pub use output::{Call, Leaf, List, arg_or, now, object, try_now};
#[cfg(feature = "dynamic-schema")]
pub(crate) use output::{Fallible, Outcome, ToKeep, Wait};
pub use output::{Output, Returned, View};
#[cfg(any(feature = "resolvers", feature = "dynamic-schema"))]
pub(crate) use pinned::pin;
#[cfg(feature = "dynamic-schema")]
pub(crate) use pinned::pin_waiter;
pub use pinned::{later, try_later};
pub(crate) use plan::WriteScope;
pub use scalar::*;
#[doc(hidden)]
pub(crate) use sent::{Assured, AssuredThen};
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
        stringify,
    };
}
#[doc(hidden)]
pub use crate::base::{EventStream, ResolverError};
#[doc(hidden)]
pub use crate::error::InputErrorParts;
#[doc(hidden)]
pub use crate::schema_only::{pending, schema_only, schema_only_error, schema_only_input};
#[doc(hidden)]
pub use crate::subscription::{
    NotStarted, Subscribed, subscribe, subscribe_guarded, try_subscribe,
};
#[doc(hidden)]
pub use futures_util::stream::Stream;
