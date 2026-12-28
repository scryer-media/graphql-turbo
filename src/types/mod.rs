// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Useful GraphQL types.

pub mod connection;

mod any;
#[cfg(feature = "big-numbers")]
mod big_numbers;
mod bytes;
mod date;
mod date_time;
mod duration;
mod empty_mutation;
mod empty_subscription;
mod id;
pub(crate) mod json;
mod local_time;
mod long;
mod made_late;
mod maybe_undefined;
pub(crate) mod native;
#[cfg(feature = "resolvers")]
mod query_root;
mod short_text;
#[cfg(feature = "string_number")]
mod string_number;
mod upload;
#[cfg(all(feature = "resolvers", feature = "tempfile"))]
mod upload_io;
mod uuid;

mod external;

#[cfg(feature = "dynamic-schema")]
pub(crate) use external::not_within;

pub use any::Any;
#[cfg(feature = "big-numbers")]
pub(crate) use big_numbers::BIG_NUMBER_DIGITS;
#[cfg(feature = "big-numbers")]
pub use big_numbers::{BigDecimal, BigDecimalError, BigInt, BigIntError};
pub(crate) use bytes::BYTES_LIMIT;
pub use bytes::{Bytes, BytesError};
pub use date::{Date, DateError};
pub use date_time::{DateTime, DateTimeError};
pub use duration::{Duration, DurationError};
pub use empty_mutation::EmptyMutation;
pub use empty_subscription::EmptySubscription;
pub use id::ID;
pub use json::Json;
pub use local_time::{LocalTime, LocalTimeError};
pub use long::Long;
pub use made_late::{MadeLate, MakeOutput};
pub use maybe_undefined::MaybeUndefined;
pub(crate) use native::{NativeScalar, ShortScalar};
#[cfg(feature = "dynamic-schema")]
pub(crate) use query_root::{check_introspection, resolve_schema, resolve_service, resolve_type};
#[cfg(feature = "resolvers")]
pub(crate) use query_root::{introspection_only, resolve_query_field};
#[cfg(any(feature = "chrono", feature = "time"))]
pub(crate) use short_text::ShortText;
#[cfg(feature = "string_number")]
pub use string_number::StringNumber;
#[cfg(all(feature = "resolvers", feature = "tempfile"))]
pub use upload::UploadFile;
#[cfg(feature = "resolvers")]
pub use upload::UploadValue;
pub use upload::{Upload, UploadError};
#[cfg(all(test, feature = "resolvers", feature = "tempfile"))]
pub(crate) use upload_io::FILE_BUFFER;
#[cfg(all(feature = "resolvers", feature = "tempfile"))]
pub(crate) use upload_io::FileWriter;
pub use uuid::{Uuid, UuidError};
