use chrono::{Datelike, FixedOffset, NaiveDate, NaiveTime, Timelike};

/// The longest text there is, with its quotes:
/// `"2024-01-01T00:00:00.000000000+00:00"`.
const MAX: usize = 37;

/// Writes dates as a JSON string. Responses have many, and `chrono` takes
/// several times as long, since it can write them in any format.
pub(super) struct DateText {
    text: [u8; MAX],
    len: usize,
    /// Whether all of it could be written.
    ok: bool,
}

impl DateText {
    pub(super) fn new() -> Self {
        let mut text = Self {
            text: [0; MAX],
            len: 0,
            ok: true,
        };
        text.separator(b'"');
        text
    }

    /// The text, unless it has a year of more than four digits or a leap
    /// second.
    pub(super) fn as_str(&mut self) -> Option<&str> {
        self.separator(b'"');
        let text = self.text.get(..self.len).filter(|_| self.ok)?;
        std::str::from_utf8(text).ok()
    }

    pub(super) fn separator(&mut self, separator: u8) {
        self.put([separator]);
    }

    pub(super) fn date(&mut self, date: NaiveDate) {
        match u32::try_from(date.year()) {
            Ok(year) if year < 10_000 => {
                let ([a, b], [c, d]) = (digits(year / 100), digits(year % 100));
                let ([e, f], [g, h]) = (digits(date.month()), digits(date.day()));
                self.put([a, b, c, d, b'-', e, f, b'-', g, h]);
            }
            _ => self.ok = false,
        }
    }

    pub(super) fn time(&mut self, time: NaiveTime) {
        let nanos = time.nanosecond();
        if nanos >= 1_000_000_000 {
            self.ok = false;
            return;
        }
        let ([a, b], [c, d]) = (digits(time.hour()), digits(time.minute()));
        let [e, f] = digits(time.second());
        self.put([a, b, b':', c, d, b':', e, f]);
        if nanos == 0 {
            return;
        }
        let (millis, micros, nanos) = (nanos / 1_000_000, nanos / 1000 % 1000, nanos % 1000);
        self.separator(b'.');
        self.thousands(millis);
        if micros > 0 || nanos > 0 {
            self.thousands(micros);
        }
        if nanos > 0 {
            self.thousands(nanos);
        }
    }

    /// The offset from UTC, to the nearest minute.
    pub(super) fn offset(&mut self, offset: FixedOffset) {
        let seconds = offset.local_minus_utc();
        let minutes = (seconds.unsigned_abs() + 30) / 60;
        let sign = if seconds < 0 { b'-' } else { b'+' };
        let ([a, b], [c, d]) = (digits(minutes / 60), digits(minutes % 60));
        self.put([sign, a, b, b':', c, d]);
    }

    fn thousands(&mut self, value: u32) {
        let [a, b] = digits(value / 10);
        let [_, c] = digits(value % 10);
        self.put([a, b, c]);
    }

    fn put<const N: usize>(&mut self, bytes: [u8; N]) {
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
