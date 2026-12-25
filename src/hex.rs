// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Hexadecimal digits of either case.

/// Stands for what is no digit. No value of a digit has a bit of it.
const NONE: u8 = 0xf0;

static VALUES: [u8; 256] = {
    let mut values = [NONE; 256];
    let mut value = 0;
    while value < 16 {
        let digit = b"0123456789abcdef"[value as usize];
        values[digit as usize] = value;
        values[digit.to_ascii_uppercase() as usize] = value;
        value += 1;
    }
    values
};

fn value(digit: u8) -> u8 {
    VALUES[usize::from(digit)]
}

/// What two digits stand for.
pub(crate) fn byte([high, low]: [u8; 2]) -> Option<u8> {
    let (high, low) = (value(high), value(low));
    ((high | low) & NONE == 0).then_some(high << 4 | low)
}

/// What twice as many digits as there are bytes stand for.
#[cfg(feature = "persisted-queries")]
pub(crate) fn bytes<const N: usize>(digits: &[u8]) -> Option<[u8; N]> {
    let (pairs, []) = digits.as_chunks::<2>() else {
        return None;
    };
    let pairs: &[[u8; 2]; N] = pairs.try_into().ok()?;
    let mut all = 0;
    let bytes = pairs.map(|pair| {
        let [high, low] = pair.map(value);
        all |= high | low;
        high << 4 | low
    });
    (all & NONE == 0).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digits_have_the_value_that_rust_gives_them() {
        for high in 0..=u8::MAX {
            for low in 0..=u8::MAX {
                let of = |digit: u8| char::from(digit).to_digit(16);
                let expected = of(high).zip(of(low)).map(|(high, low)| high * 16 + low);
                assert_eq!(byte([high, low]).map(u32::from), expected);
                #[cfg(feature = "persisted-queries")]
                assert_eq!(bytes::<1>(&[high, low]).map(|it| it[0]), byte([high, low]));
            }
        }
    }

    #[cfg(feature = "persisted-queries")]
    #[test]
    fn there_are_as_many_digits_as_asked_for() {
        assert_eq!(bytes(b"00fF7a"), Some([0, 0xff, 0x7a]));
        assert_eq!(bytes(b""), Some([]));
        for text in ["00fF7", "00fF7a0", "00fF7a00", "00 F7a", "00fF7g", ""] {
            assert_eq!(bytes::<3>(text.as_bytes()), None, "{text}");
        }
    }
}
