---
title: 标量
---

下表列出了各个标量的 JSON 表示和可接受的输入格式。只有字段或参数使用的标量才会出现在模式中。其他格式见[自定义标量](custom_scalars.md)。

`Int`、`Float`、`String`、`Boolean` 和 `ID` 是 [GraphQL 规范](https://spec.graphql.org/September2025/#sec-Scalars)中的标量。`Int` 是 32 位的，除非服务端设置了 [`int_width`](define_schema.md#整数)。

## 始终可用

“规范”一列是模式中的 `@specifiedBy`。

| 标量 | 示例 | 格式 | 规范 |
| --- | --- | --- | --- |
| `DateTime` | `"2024-02-29T12:30:00Z"` | 带偏移量的 RFC 3339。参数的小数点后最多九位，年份为四位，不接受闰秒。 | [scalars.graphql.org](https://scalars.graphql.org/chillicream/date-time.html) |
| `Date` | `"2024-02-29"` | RFC 3339，年份为四位。 | [scalars.graphql.org](https://scalars.graphql.org/chillicream/date.html) |
| `LocalTime` | `"12:30:00.500"` | 不带偏移量的 RFC 3339。小数点后最多九位，不接受闰秒。 | [scalars.graphql.org](https://scalars.graphql.org/chillicream/local-time.html) |
| `Duration` | `"P1DT2H30M"` | ISO 8601，单位是 24 小时的天、小时、分钟和秒。参数也可以只用周。没有年和月，不能为负。 | — |
| `UUID` | `"f81d4fae-7dec-11d0-a765-00a0c91e6bf6"` | 36 个字符，带连字符，小写。参数可以是大写。 | [scalars.graphql.org](https://scalars.graphql.org/chillicream/uuid.html) |
| `Long` | `3000000000` | JSON 数字，从 -9223372036854775808 到 9223372036854775807。JavaScript 只在 9007199254740991 以内是精确的。 | [scalars.graphql.org](https://scalars.graphql.org/chillicream/long.html) |
| `Bytes` | `"//s="` | RFC 4648 的 base64，带填充。参数可以是 URL 安全的，也可以没有填充，解码后最多 16 MiB：`limit_decoded_bytes`。 | — |
| `JSON` | `{ "theme": "dark" }` | 任意 JSON。 | — |
| `JSONObject` | `{ "a": 1 }` | 任意键的 JSON 对象。 | — |
| `Char` | `"ä"` | 一个 Unicode 字符的文本。 | — |
| `IpAddr` | `"127.0.0.1"`, `"::1"` | IPv4 或 IPv6 地址。 | [en.wikipedia.org](https://en.wikipedia.org/wiki/IP_address) |

响应中的时间在小数点后有零位、三位、六位或九位数字，偏移量为零时写作 `Z`。

## 需要启用特性

| 标量 | 示例 | 格式 | 规范 | 特性 |
| --- | --- | --- | --- | --- |
| `BigInt` | `"12345678901234567890"` | 整数的文本。能放进 64 位的参数也可以是数字。最多 4,096 位：`limit_big_number_digits`。 | — | `big-numbers` |
| `BigDecimal` | `"19.90"` | 十进制数的文本，保留末尾的零。参数可以带指数，也可以是能放进 64 位的整数。限制相同。 | — | `big-numbers` |
| `Decimal` | `"19.90"` | 最多 28 位的十进制数的文本。参数也可以是数字。 | — | `decimal` |
| `NaiveDateTime` | `"2024-02-29T12:30:00.500"` | 不带偏移量的日期和时间。 | — | `chrono` |
| `LocalDateTime` | `"2024-02-29T12:30:00.5"` | 不带偏移量的日期和时间。小数点和其后至少一位数字是必需的。 | — | `time` |
| `ZonedDateTime` | `"2024-02-29T12:30:00+01:00[Europe/Vienna]"` | 带偏移量和时区的日期和时间。 | [datatracker.ietf.org](https://datatracker.ietf.org/doc/html/rfc8536) | `jiff` |
| `Span` | `"P1Y2M10DT2H30M"` | ISO 8601，可以有年和月，负值以 `-` 开头。 | [scalars.graphql.org](https://scalars.graphql.org/chillicream/duration.html) | `jiff` |
| `TimeZone` | `"Europe/Vienna"` | IANA 时区的名称。 | [iana.org](http://www.iana.org/time-zones) | `chrono-tz` |
| `Url` | `"https://example.com/"` | 绝对 URL。响应中是其规范化的形式。 | [url.spec.whatwg.org](https://url.spec.whatwg.org/) | `url` |
| `StringNumber` | `"100"` | 其中的 Rust 类型的数字的文本。 | — | `string_number` |
| `Upload` | `null` | multipart 请求中的文件，变量中它的位置是 `null`。只能用作参数。 | [github.com](https://github.com/jaydenseric/graphql-multipart-request-spec) | `multipart` |

`EmailAddress` 是 [RFC 5322](https://datatracker.ietf.org/doc/html/rfc5322#section-3.4.1) 的邮箱地址，在 `graphql-turbo-extras` 中。

## 在 Rust 中

多个类型可以是同一个标量。其他 crate 的类型需要启用与其同名的特性，`bytes` 除外：

| 标量 | 本库或 `std` 的类型 | 其他 crate 的类型 |
| --- | --- | --- |
| `DateTime` | `DateTime` | `chrono::DateTime<Utc>`, `<Local>`, `<FixedOffset>`; `time::OffsetDateTime`; `jiff::Timestamp` |
| `Date` | `Date` | `chrono::NaiveDate`; `time::Date`; `jiff::civil::Date` |
| `LocalTime` | `LocalTime` | `chrono::NaiveTime`; `jiff::civil::Time` |
| `Duration` | `Duration`, `std::time::Duration` | `chrono::Duration` (`chrono-duration`); `jiff::SignedDuration` |
| `UUID` | `Uuid` | `uuid::Uuid` |
| `Bytes` | `Bytes` | `bytes::Bytes` |
| `JSON` | `Json<T>` | `serde_json::Value` |
| `JSONObject` | `HashMap<K, V>`, `BTreeMap<K, V>` |  |

`secrecy` 的 `SecretString` 和 `SecretBox<T>` 就是其中内容的标量。示例和如何定义自己的标量见[自定义标量](custom_scalars.md)。

## 被拒绝的值

错误的扩展中有 `code`，即使 `message` 的措辞改变，它也保持不变。值不属于其标量时是 `BAD_USER_INPUT`，[校验器](input_value_validators.md)的错误码如下：

| 校验器 | `code` | 扩展 |
| --- | --- | --- |
| `maximum` | `VALUE_TOO_LARGE` | `limit`、`actual` |
| `minimum` | `VALUE_TOO_SMALL` | `limit`、`actual` |
| `multiple_of` | `VALUE_NOT_MULTIPLE` | `limit`、`actual` |
| `max_length`、`chars_max_length` | `VALUE_TOO_LONG` | `limit`、`actual`、`unit` |
| `min_length`、`chars_min_length` | `VALUE_TOO_SHORT` | `limit`、`actual`、`unit` |
| `max_items` | `TOO_MANY_ITEMS` | `limit`、`actual` |
| `min_items` | `TOO_FEW_ITEMS` | `limit`、`actual` |
| `regex` | `VALUE_PATTERN_MISMATCH` | `pattern` |
| `custom` | `BAD_USER_INPUT` | 你设置的内容 |

`limit` 是校验器允许的界限，`actual` 是实际的值、长度或成员数量。`unit` 是 `BYTES` 或 `CHARACTERS`，`pattern` 是正则表达式。

| 扩展 | 何时出现 |
| --- | --- |
| `path` | 该值在参数的内部：`["rows", 2, "name"]` |
| `index` | `list` 校验器拒绝了这个成员，并且类型不是集合 |
| `variable` | 该值来自这个变量，并且不属于它的类型 |

保密的值不会出现在错误中：消息里以 `<secret>` 代替，并且没有 `actual`。
