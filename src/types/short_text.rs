// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#[cfg(feature = "chrono")]
use chrono::{Datelike, FixedOffset, NaiveDate, NaiveTime, Timelike};

/// The longest text there is, with its quotes: that of the longest `Duration`,
/// `"P213503982334600DT23H59M59.999999999S"`.
const MAX: usize = 39;

/// Writes dates and other short scalars as a JSON string. Responses have many of
/// them, and `chrono` takes several times as long, since it can write them in any
/// format.
pub(crate) struct ShortText {
    text: [u8; MAX],
    len: usize,
    /// Whether all of it could be written.
    ok: bool,
}

impl ShortText {
    pub(crate) fn new() -> Self {
        let mut text = Self {
            text: [0; MAX],
            len: 0,
            ok: true,
        };
        text.push(b'"');
        text
    }

    /// The text, unless it has a year of more than four digits or a leap
    /// second.
    pub(crate) fn as_str(&mut self) -> Option<&str> {
        self.push(b'"');
        let text = self.text.get(..self.len).filter(|_| self.ok)?;
        std::str::from_utf8(text).ok()
    }

    pub(crate) fn push(&mut self, byte: u8) {
        self.put([byte]);
    }

    /// The same without its quotes.
    pub(crate) fn bare(&mut self) -> Option<&str> {
        self.as_str()?.strip_prefix('"')?.strip_suffix('"')
    }

    #[cfg(feature = "chrono")]
    pub(crate) fn date(&mut self, date: NaiveDate) {
        match u32::try_from(date.year()) {
            Ok(year) => self.year_month_day(year, date.month(), date.day()),
            Err(_) => self.ok = false,
        }
    }

    pub(crate) fn year_month_day(&mut self, year: u32, month: u32, day: u32) {
        if year >= 10_000 {
            self.ok = false;
            return;
        }
        let ([a, b], [c, d]) = (digits(year / 100), digits(year % 100));
        let ([e, f], [g, h]) = (digits(month), digits(day));
        self.put([a, b, c, d, b'-', e, f, b'-', g, h]);
    }

    #[cfg(feature = "chrono")]
    pub(crate) fn time(&mut self, time: NaiveTime) {
        self.hour_minute_second(time.hour(), time.minute(), time.second(), time.nanosecond());
    }

    pub(crate) fn hour_minute_second(&mut self, hour: u32, minute: u32, second: u32, nanos: u32) {
        if nanos >= 1_000_000_000 {
            self.ok = false;
            return;
        }
        let ([a, b], [c, d]) = (digits(hour), digits(minute));
        let [e, f] = digits(second);
        self.put([a, b, b':', c, d, b':', e, f]);
        self.fraction(nanos);
    }

    /// A point and three, six or nine digits, unless there is no fraction.
    pub(crate) fn fraction(&mut self, nanos: u32) {
        if nanos == 0 {
            return;
        }
        let (millis, micros, nanos) = (nanos / 1_000_000, nanos / 1000 % 1000, nanos % 1000);
        self.push(b'.');
        self.thousands(millis);
        if micros > 0 || nanos > 0 {
            self.thousands(micros);
        }
        if nanos > 0 {
            self.thousands(nanos);
        }
    }

    #[cfg(feature = "chrono")]
    pub(crate) fn offset(&mut self, offset: FixedOffset) {
        self.offset_seconds(offset.local_minus_utc());
    }

    /// The offset from UTC, of whole minutes.
    pub(crate) fn offset_seconds(&mut self, seconds: i32) {
        let minutes = seconds.unsigned_abs() / 60;
        let sign = if seconds < 0 { b'-' } else { b'+' };
        let ([a, b], [c, d]) = (digits(minutes / 60), digits(minutes % 60));
        self.put([sign, a, b, b':', c, d]);
    }

    pub(crate) fn number(&mut self, value: u64) {
        if value >= 10 {
            self.number(value / 10);
        }
        self.push(b'0' + (value % 10) as u8);
    }

    /// A point and the digits up to the last that is not zero, one at least.
    #[cfg(feature = "time")]
    pub(crate) fn shortest_fraction(&mut self, nanos: u32) {
        self.push(b'.');
        let (mut rest, mut unit) = (nanos, 100_000_000);
        loop {
            self.push(b'0' + (rest / unit % 10) as u8);
            rest %= unit;
            if rest == 0 {
                break;
            }
            unit /= 10;
        }
    }

    fn thousands(&mut self, value: u32) {
        let [a, b] = digits(value / 10);
        let [_, c] = digits(value % 10);
        self.put([a, b, c]);
    }

    pub(crate) fn put<const N: usize>(&mut self, bytes: [u8; N]) {
        let to = self
            .text
            .get_mut(self.len..)
            .and_then(<[u8]>::first_chunk_mut);
        match to {
            Some(to) => {
                *to = bytes;
                self.len += N;
            }
            None => self.ok = false,
        }
    }
}

/// The two digits of a number below 100.
fn digits(value: u32) -> [u8; 2] {
    [b'0' + (value / 10 % 10) as u8, b'0' + (value % 10) as u8]
}
