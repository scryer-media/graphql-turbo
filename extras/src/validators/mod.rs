// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Validator newtypes for `graphql-turbo`

#[cfg(feature = "email-address")]
mod email_address;

#[cfg(feature = "email-address")]
pub use self::email_address::EmailAddress;
