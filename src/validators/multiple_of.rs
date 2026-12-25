use super::{Limit, Number};
use crate::{InputType, InputValueError};

pub fn multiple_of<T: Number + InputType>(
    value: &T,
    step: impl Into<Limit>,
) -> Result<(), InputValueError<T>> {
    let step = step.into();
    if value.multiple_of(step) {
        Ok(())
    } else {
        Err(format!("the value must be a multiple of {step}.").into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_multiple_of() {
        assert!(multiple_of(&5, 3).is_err());
        assert!(multiple_of(&6, 3).is_ok());
        assert!(multiple_of(&0, 3).is_err());
    }
}
