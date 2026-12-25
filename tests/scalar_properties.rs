// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]
//! What holds for every value of the library's scalars, over generated ones.

use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    time::{Duration as StdDuration, SystemTime, UNIX_EPOCH},
};

use graphql_turbo::*;

/// The same numbers in each run (`splitmix64`).
struct Numbers(u64);

impl Numbers {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, end: u64) -> u64 {
        self.next() % end
    }

    fn from(&mut self, first: i64, last: i64) -> i64 {
        first + self.below((last - first) as u64 + 1) as i64
    }

    #[cfg(feature = "big-numbers")]
    fn pick<'a, T: ?Sized>(&mut self, of: &[&'a T]) -> &'a T {
        of[self.below(of.len() as u64) as usize]
    }

    fn nanos(&mut self) -> u32 {
        let digits = self.below(10) as u32;
        let unit = 10_u32.pow(9 - digits);
        (self.below(1_000_000_000) as u32) / unit * unit
    }

    /// A text with a few characters changed, removed or added.
    fn damage(&mut self, text: &str) -> String {
        const CHARS: &[u8] = b"0123456789-+:.TtZzPWDHMSYeE= ,_/aAfF";
        let mut chars: Vec<char> = text.chars().collect();
        for _ in 0..=self.below(2) {
            let at = self.below(chars.len() as u64 + 1) as usize;
            let new = match self.below(20) {
                0 => '\u{e4}',
                1 => '\u{663}',
                _ => char::from(CHARS[self.below(CHARS.len() as u64) as usize]),
            };
            match self.below(3) {
                0 => chars.insert(at, new),
                1 if at < chars.len() => chars[at] = new,
                _ if at < chars.len() => drop(chars.remove(at)),
                _ => {}
            }
        }
        chars.into_iter().collect()
    }
}

fn hash(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// `0000-01-01T00:00:00Z` and `9999-12-31T23:59:59Z`.
const FIRST: i64 = -62_167_219_200;
const LAST: i64 = 253_402_300_799;

fn some_date_time(numbers: &mut Numbers) -> DateTime {
    let offset = match numbers.below(6) {
        0 => 0,
        1 => 86_340,
        2 => -86_340,
        _ => numbers.from(-1439, 1439) * 60,
    };
    let local = match numbers.below(8) {
        0 => FIRST + numbers.from(0, 100_000),
        1 => LAST - numbers.from(0, 100_000),
        // Around the start of a year.
        2 => numbers.from(-100_000, 100_000),
        _ => numbers.from(FIRST, LAST),
    };
    let text = |date: DateTime| {
        let text = date.to_string();
        text.strip_suffix('Z').unwrap().to_owned()
    };
    // The instant may be in a year that only the offset makes one of four digits.
    let nanos = numbers.nanos();
    let local = text(DateTime::from_unix(local, nanos).unwrap());
    let (sign, minutes) = (if offset < 0 { '-' } else { '+' }, offset.abs() / 60);
    let text = format!("{local}{sign}{:02}:{:02}", minutes / 60, minutes % 60);
    DateTime::parse(&text).unwrap_or_else(|err| panic!("{text}: {err}"))
}

#[test]
fn every_day_has_its_date() {
    let mut days = -719_528;
    for year in 0..=9999_u32 {
        let leap = year % 400 == 0 || year % 4 == 0 && year % 100 != 0;
        let all = year < 5 || year > 9995 || (1890..=2105).contains(&year);
        for (month, length) in [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
            .into_iter()
            .enumerate()
        {
            let month = month as u32 + 1;
            let length = length + u32::from(leap && month == 2);
            assert_eq!(Date::new(year, month, length + 1), Err(DateError::Day));
            for day in 1..=length {
                if all || day == 1 || day == length {
                    let text = format!("{year:04}-{month:02}-{day:02}");
                    let date = Date::new(year, month, day).unwrap();
                    assert_eq!(Date::parse(&text), Ok(date));
                    assert_eq!(date.to_string(), text);
                    let midnight = DateTime::from_unix(days * 86_400, 0).unwrap();
                    assert_eq!(midnight.to_string(), format!("{text}T00:00:00Z"));
                    assert_eq!(DateTime::parse(&midnight.to_string()), Ok(midnight));
                    assert_eq!(Date::try_from(midnight), Ok(date));
                    let last = DateTime::parse(&format!("{text}t23:59:59.999999999z")).unwrap();
                    assert_eq!(last.unix_seconds(), days * 86_400 + 86_399);
                    assert_eq!(Date::try_from(last), Ok(date));
                }
                days += 1;
            }
        }
    }
    assert_eq!(days, (LAST + 1) / 86_400);
}

#[test]
fn a_date_and_time_is_read_as_it_is_written() {
    let mut numbers = Numbers(1);
    for _ in 0..5000 {
        let value = some_date_time(&mut numbers);
        let again = DateTime::parse(&value.to_string()).unwrap();
        assert_eq!(again, value);
        assert_eq!(again.offset_seconds(), value.offset_seconds());
        assert_eq!(hash(&again), hash(&value));

        let other = some_date_time(&mut numbers);
        let key = |of: DateTime| (of.unix_seconds(), of.subsec_nanos());
        assert_eq!(value.cmp(&other), key(value).cmp(&key(other)));

        if let Ok(time) = SystemTime::try_from(value) {
            // Some systems do not count single nanoseconds.
            let back = DateTime::try_from(time).ok();
            if (FIRST..=LAST).contains(&value.unix_seconds()) {
                assert_eq!(back.unwrap().unix_seconds(), value.unix_seconds());
            }
        }
    }
}

#[test]
fn instants_out_of_range() {
    for seconds in [i64::MIN, i64::MIN + 1, FIRST - 1, LAST + 1, i64::MAX] {
        for nanos in [0, 1, 999_999_999] {
            assert_eq!(
                DateTime::from_unix(seconds, nanos),
                Err(DateTimeError::OutOfRange)
            );
        }
    }
    let epoch = DateTime::from_unix(0, 0).unwrap();
    for offset in [i32::MIN, -86_400, -59, 1, 86_399, 86_400, i32::MAX] {
        assert_eq!(epoch.with_offset(offset), Err(DateTimeError::Offset));
    }
    let first = DateTime::from_unix(FIRST, 0).unwrap();
    assert_eq!(first.with_offset(-60), Err(DateTimeError::OutOfRange));
    let last = DateTime::from_unix(LAST, 999_999_999).unwrap();
    assert_eq!(last.with_offset(60), Err(DateTimeError::OutOfRange));

    // Before 1970, with a fraction.
    let before = UNIX_EPOCH - StdDuration::from_micros(1_500_000);
    let before = DateTime::try_from(before).unwrap();
    assert_eq!(before.to_string(), "1969-12-31T23:59:58.500Z");
    let exact = UNIX_EPOCH - StdDuration::from_secs(1);
    assert_eq!(DateTime::try_from(exact).unwrap().unix_seconds(), -1);
    for seconds in [u64::MAX, i64::MAX as u64, LAST as u64 + 1] {
        let distance = StdDuration::new(seconds, 5_000);
        for time in [
            UNIX_EPOCH.checked_add(distance),
            UNIX_EPOCH.checked_sub(distance),
        ]
        .into_iter()
        .flatten()
        {
            assert_eq!(DateTime::try_from(time), Err(DateTimeError::OutOfRange));
        }
    }
}

#[test]
fn a_fraction_has_one_to_nine_digits() {
    for digits in 1..=10_usize {
        for digit in ['0', '1', '9'] {
            let fraction = digit.to_string().repeat(digits);
            let time = LocalTime::parse(&format!("23:59:59.{fraction}"));
            let date = DateTime::parse(&format!("1969-12-31T23:59:59.{fraction}Z"));
            let duration = Duration::parse(&format!("PT59.{fraction}S"));
            if digits == 10 {
                assert_eq!(time, Err(LocalTimeError::LongFraction));
                assert_eq!(date, Err(DateTimeError::LongFraction));
                assert_eq!(duration, Err(DurationError::LongFraction));
                continue;
            }
            let nanos: u32 = format!("{fraction:0<9}").parse().unwrap();
            assert_eq!(time.unwrap().subsec_nanos(), nanos);
            assert_eq!(date.unwrap().subsec_nanos(), nanos);
            assert_eq!(date.unwrap().unix_seconds(), -1);
            assert_eq!(duration.unwrap().0, StdDuration::new(59, nanos));
        }
    }
}

/// Nothing panics, and what is read is written as something that is the same.
#[test]
fn damaged_text() {
    fn check<T>(text: &str)
    where
        T: std::str::FromStr + ToString + PartialEq + std::fmt::Debug,
        T::Err: std::fmt::Debug,
    {
        if let Ok(value) = text.parse::<T>() {
            assert_eq!(value.to_string().parse::<T>().unwrap(), value, "{text}");
        }
    }

    let texts = [
        "2024-02-29T23:59:59.123456789+23:59",
        "0000-01-01T00:00:00Z",
        "9999-12-31T23:59:59-23:59",
        "2024-02-29",
        "23:59:59.5",
        "P213503982334601DT7H0M15.999999999S",
        "P30500568904943W",
        "PT18446744073709551615S",
        "f81d4fae-7dec-11d0-a765-00a0c91e6bf6",
        "+/8=",
        "-170141183460469231731687303715884105728",
        "-0.001200e-12",
    ];
    let mut numbers = Numbers(2);
    for _ in 0..3000 {
        for text in texts {
            let text = numbers.damage(text);
            check::<DateTime>(&text);
            check::<Date>(&text);
            check::<LocalTime>(&text);
            check::<Duration>(&text);
            check::<Uuid>(&text);
            check::<Bytes>(&text);
            #[cfg(feature = "big-numbers")]
            {
                check::<BigInt>(&text);
                check::<BigDecimal>(&text);
            }
        }
    }
}

#[test]
fn durations_are_read_as_they_are_written() {
    let mut numbers = Numbers(3);
    let check = |seconds, nanos| {
        let value = Duration(StdDuration::new(seconds, nanos));
        let text = value.to_string();
        assert_eq!(Duration::parse(&text), Ok(value), "{text}");
    };
    for seconds in [0, 1, 59, 60, 3599, 3600, 86_399, 86_400, u64::MAX] {
        for nanos in [0, 1, 1000, 999_999_999] {
            check(seconds, nanos);
        }
    }
    for _ in 0..5000 {
        let bits = numbers.below(64);
        let (seconds, nanos) = (numbers.next() >> bits, numbers.nanos());
        check(seconds, nanos);
    }
    for text in [
        "PT18446744073709551616S",
        "PT99999999999999999999999999999999S",
        "P30500568904944W",
        "P213503982334602D",
        "P213503982334601DT8H",
        "PT307445734561825861M",
        "PT307445734561825860M16S",
    ] {
        assert_eq!(
            Duration::parse(text),
            Err(DurationError::OutOfRange),
            "{text}"
        );
    }
    for text in ["P1W2D", "P2D1W", "P1WT1S", "P1W1W"] {
        assert_eq!(Duration::parse(text), Err(DurationError::Weeks), "{text}");
    }
}

/// What the text stands for, if it is base64 as this library reads it: one
/// alphabet, and either no padding or all of it.
fn slow_base64(text: &str) -> Option<Vec<u8>> {
    let digits = text.trim_end_matches('=');
    let padding = text.len() - digits.len();
    if padding > 0 && (padding > 2 || text.len() % 4 != 0) {
        return None;
    }
    if digits.contains(['-', '_']) && digits.contains(['+', '/']) {
        return None;
    }
    let (mut bits, mut count, mut bytes) = (0_u32, 0, Vec::new());
    for byte in digits.bytes() {
        let digit = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        (bits, count) = (bits << 6 | u32::from(digit), count + 6);
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    (count < 6 && bits == 0).then_some(bytes)
}

#[test]
fn bytes_are_those_of_the_text() {
    const CHARS: &[u8] = b"AQgwB9+/-_= \n";
    let check = |text: &str| {
        let expected = slow_base64(text);
        let bytes = Bytes::parse(text);
        assert_eq!(
            bytes.as_ref().ok().map(|it| &it.0),
            expected.as_ref(),
            "{text:?}"
        );
        // What a request is checked with says the same.
        let checked = <Bytes as ScalarType>::check(&Value::from(text));
        assert_eq!(checked.is_ok(), expected.is_some(), "{text:?}");
        if let Some(bytes) = expected {
            let size = bytes.len() as u32;
            assert!(Bytes::parse_with_limit(text, size).is_ok());
            if let Some(less) = size.checked_sub(1) {
                assert_eq!(
                    Bytes::parse_with_limit(text, less),
                    Err(BytesError::TooLong)
                );
            }
            assert_eq!(
                Bytes::parse(&Bytes(bytes.clone()).to_string()),
                Ok(Bytes(bytes))
            );
        }
    };
    check("");
    for len in 1..=4_u32 {
        for number in 0..CHARS.len().pow(len) {
            let mut rest = number;
            let text: String = (0..len)
                .map(|_| {
                    let at = rest % CHARS.len();
                    rest /= CHARS.len();
                    char::from(CHARS[at])
                })
                .collect();
            check(&text);
        }
    }
    // Long enough for the code that takes many at once, with one wrong character.
    let mut numbers = Numbers(4);
    for len in (0..200).chain([1000, 3071, 3072, 3073]) {
        let bytes: Vec<u8> = (0..len).map(|_| numbers.next() as u8).collect();
        let text = Bytes(bytes).to_string();
        check(&text);
        check(text.trim_end_matches('='));
        check(&text.replace('+', "-").replace('/', "_"));
        for _ in 0..4 {
            check(&numbers.damage(&text));
        }
    }
}

#[cfg(feature = "big-numbers")]
mod big {
    use super::*;

    /// A number below 10^14 with up to eight digits after the point, as text and
    /// as how many hundred-millionths it is.
    fn some_decimal(numbers: &mut Numbers) -> (String, i128) {
        let scale = numbers.below(9) as u32;
        let digits = numbers.below(14) as u32;
        let mut number = numbers.below(10_u64.pow(digits)) as i128;
        if numbers.below(3) == 0 {
            number = number / 100 * 100;
        }
        let exponent = numbers.from(-3, 3) as i32;
        // So that there are not more than eight in all.
        let scale = scale.min(5);
        let unit = 10_i128.pow(scale);
        let mut text = (number / unit).to_string();
        if scale > 0 {
            let width = scale as usize;
            text += &format!(".{:0width$}", number % unit);
        }
        if exponent != 0 || numbers.below(4) == 0 {
            text += numbers.pick(&["e", "E"]);
            text += if exponent < 0 {
                "-"
            } else {
                numbers.pick(&["", "+"])
            };
            text += numbers.pick(&["", "0", "000"]);
            text += &exponent.abs().to_string();
        }
        let mut size = number * 10_i128.pow((8 + exponent - scale as i32) as u32);
        if numbers.below(2) == 0 {
            text.insert(0, '-');
            size = -size;
        }
        (text, size)
    }

    #[test]
    fn decimals_are_ordered_by_their_value() {
        let mut numbers = Numbers(5);
        for _ in 0..20_000 {
            let (a_text, a_size) = some_decimal(&mut numbers);
            // Another text of the same number, or another number.
            let longer = a_text.contains('.') && !a_text.contains(['e', 'E']);
            let (b_text, b_size) = match numbers.below(4) {
                0 if longer => (format!("{a_text}0"), a_size),
                _ => some_decimal(&mut numbers),
            };
            let a = BigDecimal::parse(&a_text).unwrap();
            let b = BigDecimal::parse(&b_text).unwrap();
            assert_eq!(a.cmp(&b), a_size.cmp(&b_size), "{a_text} {b_text}");
            assert_eq!(a == b, a_size == b_size, "{a_text} {b_text}");
            if a == b {
                assert_eq!(hash(&a), hash(&b), "{a_text} {b_text}");
            }
            let again = BigDecimal::parse(a.as_str()).unwrap();
            assert_eq!(again.as_str(), a.as_str());
            assert_eq!(again, a);
            assert!(!a.as_str().contains(['e', 'E']));
            assert_eq!(a.as_str().starts_with('-'), a_size < 0, "{a_text}");

            // The integer that it is, if it is one.
            let unit = 100_000_000;
            let whole = (a_size % unit == 0).then(|| a_size / unit);
            assert_eq!(i128::try_from(&a).ok(), whole, "{a_text}");
            let big = BigInt::try_from(&a).ok();
            assert_eq!(big, whole.map(BigInt::from), "{a_text}");
        }
    }

    #[test]
    fn integers_at_the_ends_of_their_types() {
        let one_more = |text: String| {
            let mut digits: Vec<u8> = text.into_bytes();
            *digits.last_mut().unwrap() += 1;
            String::from_utf8(digits).unwrap()
        };
        for text in [i128::MIN.to_string(), i128::MAX.to_string()] {
            let value = BigInt::parse(&text).unwrap();
            assert_eq!(i128::try_from(&value).unwrap().to_string(), text);
            assert_eq!(BigInt::from(i128::try_from(&value).unwrap()), value);
            let more = BigInt::parse(&one_more(text)).unwrap();
            assert_eq!(i128::try_from(&more), Err(BigIntError::OutOfRange));
        }
        let most = BigInt::from(u128::MAX);
        assert_eq!(u128::try_from(&most), Ok(u128::MAX));
        let more = BigInt::parse(&one_more(u128::MAX.to_string())).unwrap();
        assert_eq!(u128::try_from(&more), Err(BigIntError::OutOfRange));
        assert!(more > most);
        for text in ["-1", "-0.0", "0e-3", "-1.0"] {
            let value = BigDecimal::parse(text).unwrap();
            assert_eq!(
                u128::try_from(&value).is_ok(),
                !text.contains('1'),
                "{text}"
            );
        }
    }

    #[test]
    fn integers_are_ordered_by_their_value() {
        let mut numbers = Numbers(6);
        let mut some = || {
            let bits = numbers.below(128) as u32;
            let number = (u128::from(numbers.next()) << 64 | u128::from(numbers.next())) >> bits;
            let number = number as i128;
            if numbers.below(4) == 0 {
                number % 10
            } else {
                number
            }
        };
        for _ in 0..10_000 {
            let (a, b) = (some(), some());
            let (x, y) = (BigInt::from(a), BigInt::from(b));
            assert_eq!(x.cmp(&y), a.cmp(&b));
            assert_eq!(BigDecimal::from(x.clone()).cmp(&y.into()), a.cmp(&b));
            assert_eq!(BigInt::parse(&a.to_string()), Ok(x));
        }
    }

    #[test]
    fn exponents_at_the_limit() {
        let digits = |text: &str, max| {
            BigDecimal::parse_with_limit(text, max)
                .map(|value| value.as_str().bytes().filter(u8::is_ascii_digit).count())
        };
        for (text, size) in [
            ("1e9", 10),
            ("1e-9", 10),
            ("12.5e8", 10),
            ("12.5e-7", 9),
            ("0e-9", 10),
            ("-0.000e-6", 10),
            ("0.001e12", 10),
        ] {
            assert_eq!(digits(text, size as u32), Ok(size), "{text}");
            assert_eq!(
                digits(text, size as u32 - 1),
                Err(BigDecimalError::TooManyDigits),
                "{text}"
            );
        }
        for exponent in [
            "9223372036854775807",
            "9223372036854775808",
            "99999999999999999999999999",
        ] {
            for sign in ["", "+", "-"] {
                for number in ["1", "0.1", "12.34", "0.0"] {
                    let text = format!("{number}e{sign}{exponent}");
                    let value = BigDecimal::parse(&text);
                    if number == "0.0" && sign != "-" {
                        assert_eq!(value.unwrap().as_str(), "0", "{text}");
                    } else {
                        assert_eq!(value, Err(BigDecimalError::TooManyDigits), "{text}");
                    }
                }
            }
        }
    }
}

#[cfg(feature = "chrono")]
#[test]
fn chrono_agrees() {
    use chrono::{FixedOffset, NaiveDate, NaiveTime, Utc};

    let mut numbers = Numbers(7);
    for _ in 0..4000 {
        let value = some_date_time(&mut numbers);
        let text = value.to_string();
        let theirs = chrono::DateTime::parse_from_rfc3339(&text).unwrap();
        assert_eq!(theirs.timestamp(), value.unix_seconds(), "{text}");
        assert_eq!(theirs.timestamp_subsec_nanos(), value.subsec_nanos());
        assert_eq!(theirs.offset().local_minus_utc(), value.offset_seconds());
        assert_eq!(chrono::DateTime::<FixedOffset>::try_from(value), Ok(theirs));
        if let Ok(back) = DateTime::try_from(theirs) {
            assert_eq!(back, value);
            assert_eq!(back.offset_seconds(), value.offset_seconds());
        } else {
            panic!("{text} does not come back");
        }
        if let Ok(date) = Date::try_from(value) {
            let theirs = theirs.with_timezone(&Utc).date_naive();
            assert_eq!(NaiveDate::try_from(date), Ok(theirs));
            assert_eq!(Date::try_from(theirs), Ok(date));
        }
        let time = LocalTime::parse(&text[11..text.len() - text[11..].len() + 8]).unwrap();
        let theirs = NaiveTime::try_from(time).unwrap();
        assert_eq!(theirs.to_string(), time.to_string());

        // What is read of damaged text is what `chrono` reads.
        let text = numbers.damage(&text);
        if let Ok(value) = DateTime::parse(&text) {
            let theirs = chrono::DateTime::parse_from_rfc3339(&text)
                .unwrap_or_else(|err| panic!("{text}: {err}"));
            assert_eq!(theirs.timestamp(), value.unix_seconds(), "{text}");
        }
    }
}

/// `chrono` has offsets with seconds, which the scalar has no text for. Those of
/// most places before they had a time zone are such.
#[cfg(feature = "chrono")]
#[test]
fn an_offset_with_seconds_does_not_change_the_instant() {
    use chrono::{DateTime as Chrono, FixedOffset, Utc};

    for offset in [1, 29, 30, 1172, 86_370, 86_399] {
        for offset in [offset, -offset] {
            let instant = Chrono::<Utc>::from_timestamp(-1_000_000_000, 5_000).unwrap();
            let value = instant.with_timezone(&FixedOffset::east_opt(offset).unwrap());
            let mut out = JsonWriter::default();
            ScalarType::write_json(&value, &mut out);
            let written = ScalarType::to_value(&value);
            assert_eq!(out.finish(), written);
            let read = <DateTime as ScalarType>::parse(written.clone()).ok();
            let expected = DateTime::try_from(instant).ok();
            assert_eq!(read, expected, "{written} for an offset of {offset} s");
        }
    }
}

#[cfg(feature = "time")]
#[test]
fn time_agrees() {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};

    let mut numbers = Numbers(8);
    for _ in 0..4000 {
        let value = some_date_time(&mut numbers);
        let text = value.to_string();
        let theirs = OffsetDateTime::parse(&text, &Rfc3339).unwrap();
        assert_eq!(theirs.unix_timestamp(), value.unix_seconds(), "{text}");
        assert_eq!(theirs.nanosecond(), value.subsec_nanos());
        assert_eq!(OffsetDateTime::try_from(value), Ok(theirs), "{text}");
        let back = DateTime::try_from(theirs).unwrap_or_else(|err| panic!("{text}: {err}"));
        assert_eq!(back, value);
        assert_eq!(back.offset_seconds(), value.offset_seconds());
        // The scalar is written in UTC, where the year may be another one.
        if (FIRST..=LAST).contains(&value.unix_seconds()) {
            let written = ScalarType::to_value(&theirs);
            assert_eq!(<DateTime as ScalarType>::parse(written).ok(), Some(value));
        } else {
            assert!(ScalarType::try_to_value(&theirs, None).is_err());
        }
    }
}

#[cfg(feature = "jiff")]
#[test]
fn jiff_agrees() {
    use jiff::{SignedDuration, Timestamp, Zoned};

    let mut numbers = Numbers(9);
    for _ in 0..4000 {
        let value = some_date_time(&mut numbers);
        let text = value.to_string();
        // It does not have the last two hours.
        let Ok(theirs) = text.parse::<Timestamp>() else {
            assert!(value.unix_seconds() > LAST - 200_000, "{text}");
            assert!(Timestamp::try_from(value).is_err());
            continue;
        };
        assert_eq!(Timestamp::try_from(value), Ok(theirs), "{text}");
        if (FIRST..=LAST).contains(&value.unix_seconds()) {
            assert_eq!(DateTime::try_from(theirs), Ok(value), "{text}");
            let written = ScalarType::to_value(&theirs);
            assert_eq!(<DateTime as ScalarType>::parse(written).ok(), Some(value));
        }
        let zoned = Zoned::try_from(value).unwrap();
        assert_eq!(zoned.offset().seconds(), value.offset_seconds());

        let (seconds, nanos) = (numbers.next() >> (1 + numbers.below(63)), numbers.nanos());
        let length = Duration(StdDuration::new(seconds, nanos));
        let theirs: SignedDuration = SignedDuration::new(seconds as i64, nanos as i32);
        assert_eq!(SignedDuration::try_from(length), Ok(theirs));
        assert_eq!(Duration::try_from(theirs), Ok(length));
        if let Ok(read) = length.to_string().replace('D', "d").parse::<jiff::Span>()
            && let Ok(read) = read.to_duration(jiff::SpanRelativeTo::days_are_24_hours())
        {
            assert_eq!(read, theirs, "{length}");
        }
    }
}

/// Each scalar as a literal and as a variable, in both kinds of schema.
mod requests {
    use super::*;

    macro_rules! same {
        ($($(#[$cfg:meta])* $name:ident: $ty:ty,)*) => {
            struct Query;

            #[Object]
            impl Query {
                $($(#[$cfg])* async fn $name(&self, value: $ty) -> $ty { value })*
            }
        };
    }

    same! {
        date_time: DateTime,
        date: Date,
        local_time: LocalTime,
        duration: Duration,
        uuid: Uuid,
        long: Long,
        id: graphql_turbo::ID,
        bytes: Bytes,
        int: i64,
        float: f64,
        #[cfg(feature = "big-numbers")]
        big_int: BigInt,
        #[cfg(feature = "big-numbers")]
        big_decimal: BigDecimal,
    }

    /// The field, the type, and arguments with what they are written as.
    fn cases() -> Vec<(
        &'static str,
        &'static str,
        Vec<(&'static str, Option<&'static str>)>,
    )> {
        let mut cases = vec![
            (
                "dateTime",
                "DateTime",
                vec![
                    (
                        r#""2024-02-29t12:00:00z""#,
                        Some(r#""2024-02-29T12:00:00Z""#),
                    ),
                    (
                        r#""2024-02-29T12:00:00-00:00""#,
                        Some(r#""2024-02-29T12:00:00Z""#),
                    ),
                    (r#""2024-02-29 12:00:00Z""#, None),
                    (r#""""#, None),
                    ("0", None),
                    ("null", None),
                ],
            ),
            (
                "date",
                "Date",
                vec![
                    (r#""2000-02-29""#, Some(r#""2000-02-29""#)),
                    (r#""2100-02-29""#, None),
                    ("20000229", None),
                ],
            ),
            (
                "localTime",
                "LocalTime",
                vec![
                    (r#""00:00:00.10""#, Some(r#""00:00:00.100""#)),
                    (r#""24:00:00""#, None),
                    ("0", None),
                ],
            ),
            (
                "duration",
                "Duration",
                vec![
                    (r#""P1D""#, Some(r#""P1D""#)),
                    (r#""PT0S""#, Some(r#""PT0S""#)),
                    (r#""-P1D""#, None),
                    (r#""P""#, None),
                    ("60", None),
                ],
            ),
            (
                "uuid",
                "UUID",
                vec![
                    (
                        r#""F81D4FAE-7DEC-11D0-A765-00A0C91E6BF6""#,
                        Some(r#""f81d4fae-7dec-11d0-a765-00a0c91e6bf6""#),
                    ),
                    (r#""f81d4fae7dec11d0a76500a0c91e6bf6""#, None),
                    ("123", None),
                ],
            ),
            (
                "bytes",
                "Bytes",
                vec![
                    (r#""""#, Some(r#""""#)),
                    (r#""-_8""#, Some(r#""+/8=""#)),
                    (r#""-_9""#, None),
                    ("[1]", None),
                ],
            ),
            (
                "long",
                "Long",
                vec![
                    ("-9223372036854775808", Some("-9223372036854775808")),
                    ("9223372036854775807", Some("9223372036854775807")),
                    ("-0", Some("0")),
                    ("9223372036854775808", None),
                    ("-9223372036854775809", None),
                    ("1.0", None),
                    ("1e2", None),
                    (r#""1""#, None),
                ],
            ),
            ("id", "ID", vec![("-0", Some(r#""0""#))]),
            (
                "int",
                "Int",
                vec![("-0", Some("0")), ("1.0", None), ("1e2", None)],
            ),
        ];
        if cfg!(feature = "big-numbers") {
            cases.push((
                "bigInt",
                "BigInt",
                vec![
                    (r#""-0""#, Some(r#""0""#)),
                    ("-0", Some(r#""0""#)),
                    ("18446744073709551615", Some(r#""18446744073709551615""#)),
                    ("18446744073709551616", None),
                    ("1.0", None),
                    ("1e2", None),
                ],
            ));
            cases.push((
                "bigDecimal",
                "BigDecimal",
                vec![
                    ("7", Some(r#""7""#)),
                    ("-0", Some(r#""0""#)),
                    (r#""-0.0""#, Some(r#""0.0""#)),
                    (r#""1.50e1""#, Some(r#""15.0""#)),
                    ("1.5", None),
                    ("1e2", None),
                ],
            ));
        }
        cases
    }

    /// What is written, or `None` for an error.
    fn answer(field: &str, response: &Response) -> Option<String> {
        let json = json::to_string(response).unwrap();
        let data = json.strip_prefix(&format!("{{\"data\":{{\"{field}\":"))?;
        data.strip_suffix("}}").map(str::to_owned)
    }

    fn requests(field: &str, ty: &str, value: &str) -> [Request; 2] {
        let body = format!(
            r#"{{"query":"query($value: {ty}!) {{ {field}(value: $value) }}","variables":{{"value":{value}}}}}"#
        );
        [
            Request::new(format!("{{ {field}(value: {value}) }}")),
            json::from_slice(body.as_bytes()).unwrap(),
        ]
    }

    #[tokio::test]
    async fn static_schema() {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        let mut wrong = Vec::new();
        for (field, ty, values) in cases() {
            for (value, expected) in values {
                for (request, kind) in requests(field, ty, value)
                    .into_iter()
                    .zip(["literal", "variable"])
                {
                    let response = schema.execute(request).await;
                    let answer = answer(field, &response);
                    if answer.as_deref() != expected {
                        wrong.push(format!("{ty} {value} as {kind}: {answer:?}"));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[cfg(feature = "dynamic-schema")]
    #[tokio::test]
    async fn dynamic_schema() {
        use graphql_turbo::dynamic::*;

        let mut query = Object::new("Query");
        for (field, ty, _) in cases() {
            let argument = InputValue::new("value", TypeRef::named_nn(ty));
            let field = Field::new(field, TypeRef::named_nn(ty), |ctx| {
                FieldFuture::new(
                    async move { Ok(Some(ctx.args.try_get("value")?.as_value().clone())) },
                )
            });
            query = query.field(field.argument(argument));
        }
        let schema = Schema::build("Query", None, None)
            .register(query)
            .finish()
            .unwrap();
        let mut wrong = Vec::new();
        for (field, ty, values) in cases() {
            for (value, expected) in values {
                for (request, kind) in requests(field, ty, value)
                    .into_iter()
                    .zip(["literal", "variable"])
                {
                    let response = schema.execute(request).await;
                    // The value is what was sent.
                    if answer(field, &response).is_some() != expected.is_some() {
                        wrong.push(format!("{ty} {value} as {kind}: {response:?}"));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// JSON libraries read an integer `-0` as a float, so `-0.0` and `0.0` are
    /// accepted in JSON like it. In a query they are no integers.
    #[tokio::test]
    async fn a_zero_with_a_point() {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        for value in ["-0.0", "0.0"] {
            for (field, ty) in [("int", "Int"), ("long", "Long")] {
                let [literal, variable] = requests(field, ty, value);
                let literal = schema.execute(literal).await;
                assert_eq!(answer(field, &literal), None, "{value}");
                let variable = schema.execute(variable).await;
                assert_eq!(answer(field, &variable).as_deref(), Some("0"), "{value}");
            }
        }
    }

    /// What a resolver of a dynamic schema hands on is written as its type has it.
    #[cfg(feature = "dynamic-schema")]
    #[tokio::test]
    async fn a_negative_zero_in_a_dynamic_schema() {
        use graphql_turbo::dynamic::*;

        let echo = |name: &str, ty: &str| {
            Field::new(name, TypeRef::named_nn(ty), |ctx| {
                FieldFuture::new(
                    async move { Ok(Some(ctx.args.try_get("value")?.as_value().clone())) },
                )
            })
            .argument(InputValue::new("value", TypeRef::named_nn(ty)))
        };
        let query = Object::new("Query")
            .field(echo("int", "Int"))
            .field(echo("long", "Long"))
            .field(echo("id", "ID"));
        let schema = Schema::build("Query", None, None)
            .register(query)
            .finish()
            .unwrap();
        for (field, ty, zero) in [
            ("int", "Int", "0"),
            ("long", "Long", "0"),
            ("id", "ID", r#""0""#),
        ] {
            for request in requests(field, ty, "-0") {
                let response = schema.execute(request).await;
                assert_eq!(answer(field, &response).as_deref(), Some(zero), "{field}");
            }
        }
    }
}
