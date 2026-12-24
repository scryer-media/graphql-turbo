use std::{
    collections::BTreeMap,
    sync::{PoisonError, RwLock},
};

use regex::Regex;

use crate::{InputType, InputValueError};

/// The patterns used so far, compiled: that takes far longer than a match. They
/// are written in the schema's code, so there are only so many. `None` is for one
/// that is not valid.
static KNOWN: RwLock<BTreeMap<&'static str, Option<Regex>>> = RwLock::new(BTreeMap::new());

fn is_match(pattern: &'static str, value: &str) -> bool {
    let known = KNOWN.read().unwrap_or_else(PoisonError::into_inner);
    if let Some(regex) = known.get(pattern) {
        return regex.as_ref().is_some_and(|regex| regex.is_match(value));
    }
    drop(known);
    let regex = Regex::new(pattern).ok();
    let is_match = regex.as_ref().is_some_and(|regex| regex.is_match(value));
    let mut known = KNOWN.write().unwrap_or_else(PoisonError::into_inner);
    known.insert(pattern, regex);
    is_match
}

pub fn regex<T: AsRef<str> + InputType>(
    value: &T,
    regex: &'static str,
) -> Result<(), InputValueError<T>> {
    if is_match(regex, value.as_ref()) {
        Ok(())
    } else {
        Err(format_args!("value doesn't match expected format '{}'", regex).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_regex() {
        // The second time each pattern is known.
        for _ in 0..2 {
            assert!(regex(&"123".to_string(), "^[0-9]+$").is_ok());
            assert!(regex(&"12a3".to_string(), "^[0-9]+$").is_err());
            assert!(regex(&"abc".to_string(), "^[a-z]+$").is_ok());
            assert!(regex(&"123".to_string(), "^[a-z]+$").is_err());
            assert!(regex(&"(".to_string(), "(").is_err());
        }
    }
}
