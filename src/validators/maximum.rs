use std::cmp::Ordering;

use super::{Limit, Number};
use crate::{InputType, InputValueError};

pub fn maximum<T: Number + InputType>(
    value: &T,
    limit: impl Into<Limit>,
) -> Result<(), InputValueError<T>> {
    let limit = limit.into();
    if value.compare(limit).is_some_and(Ordering::is_le) {
        Ok(())
    } else {
        Err(format!("the value is {value}, must be less than or equal to {limit}").into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_maximum() {
        assert!(maximum(&99, 100).is_ok());
        assert!(maximum(&100, 100).is_ok());
        assert!(maximum(&101, 100).is_err());
    }
}
