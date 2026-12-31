// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Support for dynamic schema
//!
//! # Create a simple GraphQL schema
//!
//! ```
//! use graphql_turbo::{dynamic::*, value, Value};
//!
//! let query = Object::new("Query").field(Field::new("value", TypeRef::named_nn(TypeRef::INT), |ctx| {
//!     FieldFuture::new(async move { Ok(Some(Value::from(100))) })
//! }));
//!
//! # tokio::runtime::Runtime::new().unwrap().block_on(async move {
//!
//! let schema = Schema::build(query.type_name(), None, None)
//!     .register(query)
//!     .finish()?;
//!
//! assert_eq!(
//!    schema
//!        .execute("{ value }")
//!        .await
//!        .into_result()
//!        .unwrap()
//!        .data,
//!    value!({ "value": 100 })
//! );
//!
//! # Ok::<_, SchemaError>(())
//! # }).unwrap();
//! ```

#[macro_use]
mod macros;

mod checks;
mod directive;
mod r#enum;
mod field;
mod field_parts;
mod input_object;
mod input_value;
mod interface;
mod object;
mod read;
mod request;
mod scalar;
mod schema;
mod seam;
mod subscription;
mod r#type;
mod type_ref;
mod union;
mod value_accessor;

pub(crate) use checks::Guards as InputGuards;
pub use directive::{Directive, DirectiveDefinition};
pub use r#enum::{Enum, EnumItem};
pub use field::{Field, FieldFuture, FieldValue, ListSize, ResolverContext};
pub use indexmap;
pub use input_object::InputObject;
pub use input_value::InputValue;
pub use interface::{Interface, InterfaceField};
pub use object::Object;
pub use request::{DynamicRequest, DynamicRequestExt};
pub(crate) use request::{KeptRoot, root_value};
pub use scalar::Scalar;
pub use schema::{Schema, SchemaBuilder};
pub(crate) use seam::{NamedObject, Types};
pub(crate) use subscription::Named;
#[cfg(feature = "shared-subscriptions")]
#[cfg_attr(docsrs, doc(cfg(feature = "shared-subscriptions")))]
pub use subscription::SharedFieldFuture;
pub use subscription::{Subscription, SubscriptionField, SubscriptionFieldFuture};
pub use r#type::Type;
pub use type_ref::TypeRef;
pub use union::Union;
pub use value_accessor::{ListAccessor, ObjectAccessor, ValueAccessor};

use crate::registry::Text;
pub use crate::registry::{__DirectiveLocation as DirectiveLocation, SchemaError};

/// Adds what a builder is given. Builders do not fail, so a name that is there
/// already is kept for [`SchemaBuilder::finish`] to report.
fn insert<T>(
    all: &mut crate::hash::IndexMap<Text, T>,
    duplicate: &mut Option<Text>,
    name: Text,
    value: T,
) {
    match all.entry(name) {
        indexmap::map::Entry::Vacant(entry) => {
            entry.insert(value);
        }
        indexmap::map::Entry::Occupied(entry) => {
            duplicate.get_or_insert_with(|| entry.key().clone());
        }
    }
}
