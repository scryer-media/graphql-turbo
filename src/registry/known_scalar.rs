// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The scalars of the library whose values are told by what they are in JSON.

use std::sync::{Arc, LazyLock};

use graphql_turbo_value::{Kind, Node, Seen};

use super::ScalarCheckFn;
use crate::{ID, InputValueError, ScalarType};

/// A scalar whose check says yes to what [`has`](Self::has) does. So there need not be a
/// [`Value`](crate::Value) for it to look at.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KnownScalar {
    /// An `f64`.
    Float,
    /// An `f32`.
    Single,
    Boolean,
    String,
    Id,
}

/// The checks of them, in the order of [`KnownScalar::ALL`]. There is one of each, so a
/// check is known by where it is: the name of a scalar would not do, as any type can have it.
static CHECKS: LazyLock<[ScalarCheckFn; KnownScalar::ALL.len()]> =
    LazyLock::new(|| KnownScalar::ALL.map(KnownScalar::make_check));

/// The check that `T` has.
pub(super) fn check_of<T: ScalarType>() -> ScalarCheckFn {
    Arc::new(|value| T::check(value).map_err(InputValueError::retyped))
}

impl KnownScalar {
    const ALL: [Self; 5] = [
        Self::Float,
        Self::String,
        Self::Id,
        Self::Boolean,
        Self::Single,
    ];

    fn make_check(self) -> ScalarCheckFn {
        match self {
            Self::Float => check_of::<f64>(),
            Self::Single => check_of::<f32>(),
            Self::Boolean => check_of::<bool>(),
            Self::String => check_of::<String>(),
            Self::Id => check_of::<ID>(),
        }
    }

    /// The check of it, which [`of`](Self::of) knows.
    pub(super) fn check(self) -> ScalarCheckFn {
        let mut known = Self::ALL.into_iter().zip(CHECKS.iter());
        match known.find(|(scalar, _)| *scalar == self) {
            Some((_, check)) => Arc::clone(check),
            None => self.make_check(),
        }
    }

    /// The scalar that this is the check of, if it is a known one.
    pub(crate) fn of(check: &ScalarCheckFn) -> Option<Self> {
        let mut known = Self::ALL.into_iter().zip(CHECKS.iter());
        let (scalar, _) = known.find(|(_, known)| Arc::ptr_eq(known, check))?;
        Some(scalar)
    }

    /// Whether the value is surely one of the scalar. For any other one the check says what
    /// is wrong.
    #[inline]
    pub(crate) fn has(self, value: Node<'_>) -> bool {
        match self {
            Self::Float => value.kind() == Kind::Number,
            Self::Single => value
                .float()
                .is_some_and(|number| (number as f32).is_finite()),
            Self::Boolean => value.kind() == Kind::Boolean,
            Self::String => value.kind() == Kind::String,
            Self::Id => match value.seen() {
                Seen::String(_) => true,
                Seen::Number(number) => number.is_i64(),
                Seen::Null
                | Seen::Boolean(_)
                | Seen::Enum(_)
                | Seen::List
                | Seen::Object
                | Seen::Opaque => false,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Number, Value, registry::scalar_check};

    /// Each value with the scalars that it is one of.
    #[test]
    fn a_known_scalar_has_what_its_check_accepts() {
        use KnownScalar::{Boolean, Float, Id, Single, String as Text};

        let float = |value| Value::Number(Number::from_f64(value).unwrap());
        let values: [(Value, &[KnownScalar]); 12] = [
            (Value::Null, &[]),
            (Value::from(true), &[Boolean]),
            (Value::from(1), &[Float, Single, Id]),
            (Value::from(-1), &[Float, Single, Id]),
            (Value::from(u64::MAX), &[Float, Single]),
            (float(1.5), &[Float, Single]),
            (float(1e300), &[Float]),
            (float(0.0), &[Float, Single]),
            (Value::from("a"), &[Text, Id]),
            (Value::Enum(crate::Name::new("A")), &[]),
            (Value::List(vec![Value::from(1)]), &[]),
            (Value::Object(Default::default()), &[]),
        ];
        for (value, expected) in &values {
            for scalar in KnownScalar::ALL {
                let is_one = expected.contains(&scalar);
                assert_eq!(scalar.has(Node::from(value)), is_one, "{scalar:?} {value}");
                assert_eq!(scalar.check()(value).is_ok(), is_one, "{scalar:?} {value}");
            }
        }
    }

    #[test]
    fn a_scalar_is_known_by_its_check_alone() {
        let known = |check: Option<ScalarCheckFn>| KnownScalar::of(&check.unwrap());
        assert_eq!(known(scalar_check::<f64>()), Some(KnownScalar::Float));
        assert_eq!(known(scalar_check::<f32>()), Some(KnownScalar::Single));
        assert_eq!(known(scalar_check::<bool>()), Some(KnownScalar::Boolean));
        assert_eq!(known(scalar_check::<String>()), Some(KnownScalar::String));
        assert_eq!(known(scalar_check::<ID>()), Some(KnownScalar::Id));
        assert_eq!(known(scalar_check::<char>()), None);
        assert_eq!(known(Some(check_of::<f64>())), None);
    }
}
