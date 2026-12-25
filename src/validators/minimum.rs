use std::cmp::Ordering;

use super::{Limit, Number};
use crate::{InputType, InputValueError};

pub fn minimum<T: Number + InputType>(
    value: &T,
    limit: impl Into<Limit>,
) -> Result<(), InputValueError<T>> {
    let limit = limit.into();
    if value.compare(limit).is_some_and(Ordering::is_ge) {
        Ok(())
    } else {
        Err(format!("the value is {value}, must be greater than or equal to {limit}").into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_minimum() {
        assert!(minimum(&99, 100).is_err());
        assert!(minimum(&100, 100).is_ok());
        assert!(minimum(&101, 100).is_ok());
    }
}
