//! Implementations of `Type`, `ScalarType`, etc on external types.

mod bool;
mod bytes;
mod char;
mod cow;
mod floats;
mod integers;
mod ip;
mod json_object;
mod list;
mod non_zero_integers;
mod optional;
mod string;

#[cfg(feature = "chrono-tz")]
mod chrono_tz;
#[cfg(feature = "chrono")]
mod date_text;
#[cfg(feature = "chrono")]
mod datetime;
#[cfg(feature = "decimal")]
mod decimal;
#[cfg(feature = "chrono-duration")]
mod duration;
#[cfg(feature = "jiff")]
mod jiff;
#[cfg(feature = "chrono")]
mod naive_time;
#[cfg(feature = "secrecy")]
mod secrecy;
#[cfg(feature = "time")]
mod time_date;
#[cfg(feature = "time")]
mod time_offset_date_time;
#[cfg(feature = "time")]
mod time_primitive_date_time;
#[cfg(feature = "url")]
mod url;
#[cfg(feature = "uuid")]
mod uuid;

#[cfg(test)]
mod tests {
    use crate::{JsonWriter, ScalarType, Value};

    /// Both ways to write a scalar give the same.
    #[track_caller]
    fn check(value: &impl ScalarType, expected: impl Into<Value>) {
        let expected = expected.into();
        assert_eq!(value.to_value(), expected);
        let mut out = JsonWriter::default();
        value.write_json(&mut out);
        assert_eq!(out.finish(), expected);
    }

    #[test]
    fn scalars_are_written_as_their_value() {
        check(&i64::MIN, i64::MIN);
        check(&i64::MAX, i64::MAX);
        check(&0_i64, 0);
        check(&u64::MAX, u64::MAX);
        check(&'"', "\"");
        check(&'\u{1f600}', "\u{1f600}");
        check(&std::net::IpAddr::from([127, 0, 0, 1]), "127.0.0.1");
        check(&std::net::IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1]), "::1");
        #[cfg(feature = "decimal")]
        check(&rust_decimal::Decimal::new(-1050, 2), "-10.50");
        #[cfg(feature = "url")]
        check(
            &url::Url::parse("https://example.com/a?b=%22c%22#\u{e4}").unwrap(),
            "https://example.com/a?b=%22c%22#%C3%A4",
        );
        #[cfg(feature = "chrono-tz")]
        check(&chrono_tz::Europe::Vienna, "Europe/Vienna");
    }
}
