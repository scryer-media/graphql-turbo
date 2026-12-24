//! Validator newtypes for `graphql-turbo`

#[cfg(feature = "email-address")]
mod email_address;

#[cfg(feature = "email-address")]
pub use self::email_address::EmailAddress;
