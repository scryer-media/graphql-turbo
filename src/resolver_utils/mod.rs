// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How values are resolved, and what the types of a schema implement for it.

mod container;
#[cfg(feature = "incremental-delivery")]
mod deferred;
mod entities;
mod r#enum;
mod field_return;
mod fields;
mod input;
mod input_guards;
#[cfg(feature = "incremental-delivery")]
pub(crate) mod later;
#[allow(unsafe_code)]
pub(crate) mod layout;
mod list;
#[allow(unsafe_code)]
mod method;
mod object;
#[cfg(feature = "incremental-delivery")]
pub(crate) mod outbox;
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

#[cfg(feature = "dynamic-schema")]
pub(crate) use container::{OBJECT_GUARD, finish};
pub(crate) use container::{resolve_entity, resolve_event_with_hooks, resolve_output};
pub(crate) use entities::{Batches, InBatch};
pub(crate) use r#enum::enum_name_value;
pub use r#enum::{EnumType, enum_value, parse_enum};
pub(crate) use fields::{Root, resolve_object};
pub(crate) use input_guards::{KnownInputs, guard_subscription};
#[cfg(feature = "incremental-delivery")]
pub(crate) use later::{InitialCount, count_of, initial_count};
pub(crate) use layout::{HeldObject, Shown};
#[cfg(feature = "resolvers")]
pub(crate) use list::Told;
pub(crate) use macros::*;
pub(crate) use object::find_entity_params;
pub(crate) use output::Leaf;
pub(crate) use output::Viewed;
#[cfg(feature = "dynamic-schema")]
pub(crate) use output::{Fallible, Outcome, ToKeep, Wait};
pub use output::{Output, View};
#[cfg(any(feature = "resolvers", feature = "dynamic-schema"))]
pub(crate) use pinned::pin;
#[cfg(feature = "dynamic-schema")]
pub(crate) use pinned::pin_waiter;
pub(crate) use plan::WriteScope;
pub use scalar::ScalarType;
pub(crate) use scalar::not_finite;
pub(crate) use sent::{Assured, AssuredThen};
pub(crate) use supplied::Source;
#[cfg(feature = "dynamic-schema")]
pub(crate) use value::INT_TOO_WIDE;
#[cfg(feature = "resolvers")]
pub(crate) use value::resolve_returned;

/// What the macros name of this module, for [`__private`](crate::__private).
pub(crate) mod macros {
    pub use futures_util::stream::Stream;

    pub use super::{
        container::{ContainerType, ObjectName, ObjectRef, ObjectTable},
        entities::EntityBatch,
        r#enum::{EnumTable, EnumType, enum_name, enum_ref, enum_value},
        field_return::returns,
        input::{InputFieldValue, input_field, input_object, input_object_value},
        layout::{
            Dropped, Fields, Given, HeldColumns, HeldFields, HeldMore, HeldTable, NotDropped,
            Options, ReadColumns, ReadFields, ReadTable, Reads, Refusal, Shows, args, begin_args,
            from_read, held, held_fields, held_table, plain, plain_coded, read_fields, read_object,
            read_table, readable, refusal, rejected, some_args, write_object,
        },
        method::{
            later_0, later_1, later_2, later_3, later_4, now_0, now_1, now_2, now_3, now_4,
            try_later_0, try_later_1, try_later_2, try_later_3, try_later_4, try_now_0, try_now_1,
            try_now_2, try_now_3, try_now_4,
        },
        object::{batch_objects, entity_param, has_keys},
        output::{Call, List, Output, Returned, View, arg_or, flat_arg, now, object, try_now},
        pinned::{later, try_later},
        scalar::{ScalarType, no_json},
        sent::{
            Sent, sent, sent_1, sent_2, sent_3, sent_4, sent_5, sent_6, sent_7, sent_8, sent_9,
            sent_10, sent_11, sent_12, sent_13, sent_14, sent_15, sent_16,
        },
        supplied::{Supplied, read_scalar},
        text::{
            BorrowedText, first_text, first_text_opt, first_text_opt_or, first_text_or, text,
            text_opt, text_opt_or, text_or,
        },
    };
    pub use crate::{
        error::InputErrorParts,
        parser::__private::plan::Asked,
        schema_only::{pending, schema_only, schema_only_error, schema_only_input},
        subscription::{
            NotStarted, Subscribed, SubscriptionTable, subscribe, subscribe_guarded, try_subscribe,
        },
    };

    #[cfg(feature = "shared-subscriptions")]
    pub use crate::subscription::{
        subscribe_guarded_shared, subscribe_shared, try_subscribe_shared,
    };

    /// These alone, for the macros to import, with names that a type of the user has not.
    /// Nothing that is `unsafe` may be in here.
    pub mod places {
        pub use crate::resolver_utils::layout::{
            Places0 as __Places0, Places1 as __Places1, Places2 as __Places2, Places3 as __Places3,
            Places4 as __Places4, Places5 as __Places5, Places6 as __Places6, Places7 as __Places7,
            Places8 as __Places8, Places9 as __Places9, Places10 as __Places10,
            Places11 as __Places11, Places12 as __Places12, Places13 as __Places13,
            Places14 as __Places14, Places15 as __Places15, Places16 as __Places16,
            PlacesThen as __PlacesThen,
        };
    }

    /// What the macros need of `std`, whose name may be that of another crate where they
    /// are used.
    pub mod mem {
        pub use std::{
            concat,
            mem::{MaybeUninit, align_of},
            module_path,
            option::Option,
            stringify,
        };
    }
}
