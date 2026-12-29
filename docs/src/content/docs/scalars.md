---
title: Scalars
---

Use the tables below to check the JSON representation and accepted input format of each scalar. A scalar appears in your schema only when a field or argument uses it. See [custom scalars](custom_scalars.md) to define another format.

`Int`, `Float`, `String`, `Boolean` and `ID` are those of the [GraphQL specification](https://spec.graphql.org/September2025/#sec-Scalars). An `Int` has 32 bits, unless the server sets [`int_width`](define_schema.md#integers).

## In every build

"Specified by" is the `@specifiedBy` in the schema.

| Scalar | Example | Format | Specified by |
| --- | --- | --- | --- |
| `DateTime` | `"2024-02-29T12:30:00Z"` | RFC 3339 with an offset. An argument has at most nine digits after the point, a year of four digits, and no leap second. | [scalars.graphql.org](https://scalars.graphql.org/chillicream/date-time.html) |
| `Date` | `"2024-02-29"` | RFC 3339, a year of four digits. | [scalars.graphql.org](https://scalars.graphql.org/chillicream/date.html) |
| `LocalTime` | `"12:30:00.500"` | RFC 3339 without an offset. At most nine digits after the point, and no leap second. | [scalars.graphql.org](https://scalars.graphql.org/chillicream/local-time.html) |
| `Duration` | `"P1DT2H30M"` | ISO 8601 in days of 24 hours, hours, minutes and seconds. An argument may be in weeks alone. No years, no months, not negative. | — |
| `UUID` | `"f81d4fae-7dec-11d0-a765-00a0c91e6bf6"` | 36 characters with hyphens, in lower case. An argument may be in upper case. | [scalars.graphql.org](https://scalars.graphql.org/chillicream/uuid.html) |
| `Long` | `3000000000` | A JSON number from -9223372036854775808 to 9223372036854775807. JavaScript is exact up to 9007199254740991. | [scalars.graphql.org](https://scalars.graphql.org/chillicream/long.html) |
| `Bytes` | `"//s="` | Base64 of RFC 4648 with padding. An argument may be URL-safe or without padding, and stands for at most 16 MiB: `limit_decoded_bytes`. | — |
| `JSON` | `{ "theme": "dark" }` | Any JSON. | — |
| `JSONObject` | `{ "a": 1 }` | A JSON object with any keys. | — |
| `Char` | `"ä"` | Text of one Unicode character. | — |
| `IpAddr` | `"127.0.0.1"`, `"::1"` | An address of IPv4 or IPv6. | [en.wikipedia.org](https://en.wikipedia.org/wiki/IP_address) |

A response has one text for a `DateTime`, a `LocalTime` and a `LocalDateTime`, whatever the type in Rust. Within what their pages allow, the library always writes the digits after the point in groups of three, none, three, six or nine, and an offset of zero as `Z`. An argument may have any number of digits up to nine, and `+00:00`.

## With a feature of the crate

| Scalar | Example | Format | Specified by | Feature |
| --- | --- | --- | --- | --- |
| `BigInt` | `"12345678901234567890"` | Text of an integer. An argument may be a number if it fits in 64 bits. At most 4,096 digits: `limit_big_number_digits`. | — | `big-numbers` |
| `BigDecimal` | `"19.90"` | Text of a decimal number, with the zeros at its end. An argument may have an exponent, or be an integer that fits in 64 bits. The same limit. | — | `big-numbers` |
| `Decimal` | `"19.90"` | Text of a decimal number of up to 28 digits. An argument may be a number. | — | `decimal` |
| `LocalDateTime` | `"2024-02-29T12:30:00.500"` | A `DateTime` without the offset, with the same limits. | [scalars.graphql.org](https://scalars.graphql.org/chillicream/local-date-time.html) | `time`, `jiff`, `chrono` |
| `ZonedDateTime` | `"2024-02-29T12:30:00+01:00[Europe/Vienna]"` | A date and a time with an offset and a time zone. The digits after the point end with the last that is not zero. | [datatracker.ietf.org](https://datatracker.ietf.org/doc/html/rfc8536) | `jiff` |
| `Span` | `"P1Y2M10DT2H30M"` | ISO 8601, with years and months, and `-` in front if it is negative. | [scalars.graphql.org](https://scalars.graphql.org/chillicream/duration.html) | `jiff` |
| `TimeZone` | `"Europe/Vienna"` | The name of a time zone of the IANA. | [iana.org](http://www.iana.org/time-zones) | `jiff`, `chrono-tz` |
| `Url` | `"https://example.com/"` | An absolute URL. The answer has the normal form of it. | [url.spec.whatwg.org](https://url.spec.whatwg.org/) | `url` |
| `StringNumber` | `"100"` | Text of a number of the Rust type in it. | — | `string_number` |
| `Upload` | `null` | A file of a multipart request, which has `null` in its place in the variables. Only for arguments. | [github.com](https://github.com/jaydenseric/graphql-multipart-request-spec) | `multipart` |

`EmailAddress`, an address as in [RFC 5322](https://datatracker.ietf.org/doc/html/rfc5322#section-3.4.1), is in the crate `graphql-turbo-extras`.

## In Rust

Several types are one scalar. Those of another crate need the feature with its name, except `bytes`:

| Scalar | Type of this crate or `std` | Types of other crates |
| --- | --- | --- |
| `DateTime` | `DateTime` | [Those of `time`, `jiff` and `chrono`](#dates-and-times-of-other-crates) |
| `Date` | `Date` | [Those of `time`, `jiff` and `chrono`](#dates-and-times-of-other-crates) |
| `LocalTime` | `LocalTime` | [Those of `time`, `jiff` and `chrono`](#dates-and-times-of-other-crates) |
| `Duration` | `Duration`, `std::time::Duration` | [Those of `time`, `jiff` and `chrono`](#dates-and-times-of-other-crates) |
| `UUID` | `Uuid` | `uuid::Uuid` |
| `Bytes` | `Bytes` | `bytes::Bytes` |
| `JSON` | `Json<T>` | `serde_json::Value` |
| `JSONObject` | `HashMap<K, V>`, `BTreeMap<K, V>` |  |

A `SecretString` or `SecretBox<T>` of `secrecy` is the scalar of what is in it. See [custom scalars](custom_scalars.md) for examples, and for scalars of your own.

## Dates and times of other crates

The features `time` and `jiff` are for these crates, of the versions 0.3 and 1. The types of a row are one scalar with one text, so a type can take the place of another without a change for clients, and a schema can have several:

| Value | `time` | `jiff` | `chrono` | Scalar | In a response |
| --- | --- | --- | --- | --- | --- |
| An instant | `UtcDateTime`, `Timestamp` | `Timestamp` | `DateTime<Utc>` | `DateTime` | `"2024-02-29T11:30:00Z"` |
| An instant with its offset | `OffsetDateTime` | — | `DateTime<FixedOffset>`, `DateTime<Local>` | `DateTime` | `"2024-02-29T12:30:00+01:00"` |
| A day | `Date` | `civil::Date` | `NaiveDate` | `Date` | `"2024-02-29"` |
| A time of day | `Time` | `civil::Time` | `NaiveTime` | `LocalTime` | `"12:30:00.500"` |
| Both, without an offset | `PrimitiveDateTime` | `civil::DateTime` | `NaiveDateTime` | `LocalDateTime` | `"2024-02-29T12:30:00"` |
| A length of time | `Duration` | `SignedDuration` | `Duration`, with `chrono-duration` | `Duration` | `"PT1H30M"` |
| One in years and months too | — | `Span` | — | `Span` | `"P1Y2M"` |
| A time zone | — | `tz::TimeZone` | `chrono_tz::Tz`, with `chrono-tz` | `TimeZone` | `"Europe/Vienna"` |
| An instant in a time zone | — | `ZonedDateTime` | — | `ZonedDateTime` | `"2024-02-29T12:30:00+01:00[Europe/Vienna]"` |

New types are added for `time` and `jiff` only. The features `chrono`, `chrono-duration`, `chrono-local` and `chrono-tz` stay and keep working, for crates that are no longer maintained.

The crates do not hold the same values:

- A value that the scalar has no text for is an error at its field: a year before 0 or after 9999, a negative `Duration`, a leap second of `chrono`, and a `TimeZone` of `jiff` that has no name.
- The scalar has offsets of whole minutes. The seconds of an offset are left out, and the instant stays the same.
- A `Timestamp` of `jiff` ends at `9999-12-30T22:00:00.999999999Z`. An argument after that is refused.
- `jiff` finds a time zone whatever the case of its name is, and `chrono-tz` only by its exact name. The names need a database of time zones, which the default features of `jiff` have and the feature of this crate does not turn on.

## A value that is refused

An error has a `code` in its extensions, which stays the same when the words of the `message` change. That of a value that is not one of its scalar is `BAD_USER_INPUT`, and those of the [validators](input_value_validators.md) are:

| Validator | `code` | Extensions |
| --- | --- | --- |
| `maximum` | `VALUE_TOO_LARGE` | `limit`, `actual` |
| `minimum` | `VALUE_TOO_SMALL` | `limit`, `actual` |
| `multiple_of` | `VALUE_NOT_MULTIPLE` | `limit`, `actual` |
| `max_length`, `chars_max_length` | `VALUE_TOO_LONG` | `limit`, `actual`, `unit` |
| `min_length`, `chars_min_length` | `VALUE_TOO_SHORT` | `limit`, `actual`, `unit` |
| `max_items` | `TOO_MANY_ITEMS` | `limit`, `actual` |
| `min_items` | `TOO_FEW_ITEMS` | `limit`, `actual` |
| `regex` | `VALUE_PATTERN_MISMATCH` | `pattern` |
| `custom` | `BAD_USER_INPUT` | those you set |

`limit` is what the validator allows, and `actual` what the value, the length or the number of items was. The `unit` is `BYTES` or `CHARACTERS`, and `pattern` the regular expression.

| Extension | When it is there |
| --- | --- |
| `path` | The value is inside of the argument: `["rows", 2, "name"]` |
| `index` | A `list` validator refused this item, and the type is not a set |
| `variable` | The value came in this variable, and is not one of its type |

A value that is secret is not in the error: the message has `<secret>` in its place, and there is no `actual`.
