// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Writes strings as JSON.
//!
//! Every string of a response goes through here, and most have nothing to
//! escape. A string is copied a vector at a time while it is looked at, so the
//! common case costs little more than the copy. Where a vector has an escape, the
//! bytes from there on are written through a table, without a branch for each.
//!
//! The text is what `serde_json` writes.
//!
//! On x86-64, SSE2 is the baseline and AVX2 is used from 33 bytes on. Measured on
//! a Xeon Platinum 8488C, in GB/s:
//!
//! |            bytes | table | SSE2 | AVX2 |
//! |-----------------:|------:|-----:|-----:|
//! |               40 |   1.7 |  5.0 |  5.9 |
//! |              100 |   2.0 |  9.1 | 11.3 |
//! |              256 |   1.9 | 15.1 | 22.8 |
//! |           64 KiB |   2.1 | 20.6 | 34.4 |
//! | 256, 10% escaped |   0.9 |  3.1 |  4.2 |
//!
//! A kernel for AVX-512 was up to a quarter faster than the one for AVX2 between
//! 40 and 100 bytes, and slower from 256 bytes on, by 40% at 64 KiB. There is none
//! for this reason.

#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    target_endian = "little"
))]
use neon as baseline;
#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
use sse2 as baseline;

/// Writes a string, with quotes and escapes.
#[inline]
pub(crate) fn write_string(out: &mut Vec<u8>, value: &str) {
    #[cfg(any(
        all(
            target_arch = "aarch64",
            target_feature = "neon",
            target_endian = "little"
        ),
        all(target_arch = "x86_64", target_feature = "sse2"),
    ))]
    {
        if value.len() < baseline::WIDTH {
            write_short(out, value.as_bytes());
            return;
        }
        if value.len() <= 2 * baseline::WIDTH {
            baseline::write_two(out, value.as_bytes());
            return;
        }
        // The answers of the detection are kept by the standard library.
        #[cfg(target_arch = "x86_64")]
        {
            // A shorter string does not fill one vector.
            if value.len() >= avx2::WIDTH && std::arch::is_x86_feature_detected!("avx2") {
                // SAFETY: the processor has AVX2, which is all that the function
                // asks.
                unsafe { avx2::write(out, value.as_bytes()) };
                return;
            }
        }
        baseline::write(out, value.as_bytes());
    }
    #[cfg(not(any(
        all(
            target_arch = "aarch64",
            target_feature = "neon",
            target_endian = "little"
        ),
        all(target_arch = "x86_64", target_feature = "sse2"),
    )))]
    scalar::write(out, value);
}

/// What stands for each byte, up to six bytes from the lowest one of the number
/// on. The highest one is how many they are.
static WRITTEN: [u64; 256] = {
    const HEX: &[u8; 16] = b"0123456789abcdef";

    let mut written = [0; 256];
    let mut byte = 0;
    while byte < 256 {
        let short = match byte as u8 {
            0x08 => b'b',
            0x09 => b't',
            0x0a => b'n',
            0x0c => b'f',
            0x0d => b'r',
            b'"' => b'"',
            b'\\' => b'\\',
            _ => 0,
        };
        written[byte] = u64::from_le_bytes(if short != 0 {
            [b'\\', short, 0, 0, 0, 0, 0, 2]
        } else if byte < 0x20 {
            let (high, low) = (HEX[byte >> 4], HEX[byte & 0xf]);
            [b'\\', b'u', b'0', b'0', high, low, 0, 6]
        } else {
            [byte as u8, 0, 0, 0, 0, 0, 0, 1]
        });
        byte += 1;
    }
    written
};

/// One byte at a time. What the others are held against, and what targets
/// without one of them use.
#[cfg(any(
    test,
    not(any(
        all(
            target_arch = "aarch64",
            target_feature = "neon",
            target_endian = "little"
        ),
        all(target_arch = "x86_64", target_feature = "sse2"),
    ))
))]
mod scalar {
    pub(super) fn write(out: &mut Vec<u8>, value: &str) {
        out.reserve(value.len() + 2);
        out.push(b'"');
        let mut rest = value.as_bytes();
        while let Some(clean) = rest
            .iter()
            .position(|byte| super::WRITTEN[usize::from(*byte)] >> 56 != 1)
        {
            let (before, after) = rest.split_at(clean);
            out.extend_from_slice(before);
            let written = super::WRITTEN[usize::from(after[0])].to_le_bytes();
            out.extend_from_slice(&written[..usize::from(written[7])]);
            rest = &after[1..];
        }
        out.extend_from_slice(rest);
        out.push(b'"');
    }
}

/// How many bytes are written through the table at a time where vectors do not
/// pay: where many bytes need an escape, and near the end.
#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
const DENSE: usize = 16;

/// With how many escapes in a vector the bytes between them are still written as
/// vectors.
#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
const FEW: u32 = 7;

/// How much room there is beside that for the bytes left before an escape is
/// written: what `DENSE` of them can be longer by, the two bytes that are written
/// after the last one and do not count, and the quote.
#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
const SPARE: usize = 5 * DENSE + 3;

/// Writes bytes through the table, and returns where the next one goes.
///
/// # Safety
///
/// `len` bytes must be readable at `from`, and `6 * len + 2` writable at `to`.
#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
#[inline(always)]
unsafe fn write_each(from: *const u8, len: usize, mut to: *mut u8) -> *mut u8 {
    for at in 0..len {
        // SAFETY: `at` is less than `len`, and what came before took up to six
        // bytes each, which leaves eight.
        unsafe {
            let written = WRITTEN[usize::from(*from.add(at))];
            to.cast::<[u8; 8]>().write(written.to_le_bytes());
            to = to.add((written >> 56) as usize);
        }
    }
    to
}

/// Makes room for `more` bytes at `to`, and returns where that is then.
///
/// # Safety
///
/// `to` must be in the room of `out`, which must be written up to there.
#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
#[cold]
#[inline(never)]
unsafe fn grow(out: &mut Vec<u8>, to: *mut u8, more: usize) -> *mut u8 {
    // SAFETY: the caller answers for `to`.
    unsafe {
        out.set_len(to.offset_from_unsigned(out.as_ptr()));
        out.reserve(more);
        out.as_mut_ptr().add(out.len())
    }
}

/// Writes a string of less than sixteen bytes.
#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
#[inline]
fn write_short(out: &mut Vec<u8>, bytes: &[u8]) {
    let len = bytes.len();
    // With both quotes.
    out.reserve(len + 2);
    // SAFETY: there is room for the bytes and both quotes, and all of these are written if
    // it says so.
    unsafe {
        if put_short(bytes, out.as_mut_ptr().add(out.len())) {
            out.set_len(out.len() + len + 2);
            return;
        }
    }
    write_short_escaped(out, bytes);
}

/// Writes a string of less than sixteen bytes, with its quotes, and says whether that is
/// what it should be. It is not if there is something to escape.
///
/// It is read as two numbers that may overlap, since a length that is not known
/// is what makes a short copy slow.
///
/// # Safety
///
/// Two bytes more than there are in `bytes` must be writable at `start`.
#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
#[inline(always)]
unsafe fn put_short(bytes: &[u8], start: *mut u8) -> bool {
    let len = bytes.len();
    assert!(len < 16);
    // SAFETY: the bytes written go up to `len` after the first quote, and there is
    // room for these and a quote on both sides. All of them are written, as the two
    // numbers cover `len` bytes, or three single ones do.
    unsafe {
        start.write(b'"');
        let to = start.add(1);
        let (first, last) =
            if let (Some(first), Some(last)) = (bytes.first_chunk(), bytes.last_chunk()) {
                to.cast::<[u8; 8]>().write(*first);
                to.add(len - 8).cast::<[u8; 8]>().write(*last);
                (u64::from_le_bytes(*first), u64::from_le_bytes(*last))
            } else if let (Some(first), Some(last)) = (bytes.first_chunk(), bytes.last_chunk()) {
                to.cast::<[u8; 4]>().write(*first);
                to.add(len - 4).cast::<[u8; 4]>().write(*last);
                let (first, last) = (u32::from_le_bytes(*first), u32::from_le_bytes(*last));
                let both = u64::from(first) | u64::from(last) << 32;
                (both, both)
            } else if let (Some(&first), Some(&middle), Some(&last)) =
                (bytes.first(), bytes.get(len / 2), bytes.last())
            {
                to.write(first);
                to.add(len / 2).write(middle);
                to.add(len - 1).write(last);
                // The other bytes are clean ones.
                let all = u64::from_le_bytes([first, middle, last, b'a', b'a', b'a', b'a', b'a']);
                (all, all)
            } else {
                to.write(b'"');
                return true;
            };
        to.add(len).write(b'"');
        !baseline::has_escape(first, last)
    }
}

/// The same for one that has an escape in it. This one needs more room, which the
/// others do not ask for: text that has as much as it needs would move for that.
#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
#[inline(never)]
fn write_short_escaped(out: &mut Vec<u8>, bytes: &[u8]) {
    let len = bytes.len();
    // For all of them escaped. The quotes come to two, and two bytes are written
    // after the last one that do not count.
    out.reserve(6 * len + 4);
    // SAFETY: the bytes written go up to `6 * len + 2` after the first quote, and
    // there is room for these and the quote before them. The last one goes to where
    // one of those that do not count is.
    unsafe {
        let start = out.as_mut_ptr().add(out.len());
        start.write(b'"');
        let to = write_each(bytes.as_ptr(), len, start.add(1));
        to.write(b'"');
        out.set_len(to.add(1).offset_from_unsigned(out.as_ptr()));
    }
}

/// Appends bytes as they are. Most of what a response has between its strings is
/// a few bytes long, for which a call of `memcpy` takes longer than the copy.
#[inline(always)]
pub(crate) fn append(out: &mut Vec<u8>, bytes: &[u8]) {
    let len = bytes.len();
    if !(1..=32).contains(&len) {
        out.extend_from_slice(bytes);
        return;
    }
    out.reserve(len);
    // SAFETY: there is room for `len` bytes, which are no more than 32 and are all
    // written.
    unsafe {
        copy_few(bytes, out.as_mut_ptr().add(out.len()));
        out.set_len(out.len() + len);
    }
}

/// Copies up to 32 bytes.
///
/// # Safety
///
/// As many bytes as there are must be writable at `to`. There are no more than 32.
#[inline(always)]
unsafe fn copy_few(bytes: &[u8], to: *mut u8) {
    let len = bytes.len();
    // SAFETY: each block is from inside `bytes` and goes to the same place after
    // `to`, and the first and the last of them cover all of the bytes, as they are at
    // least half as long, or three single ones do.
    unsafe {
        if let (Some(first), Some(last)) = (bytes.first_chunk(), bytes.last_chunk()) {
            to.cast::<[u8; 16]>().write(*first);
            to.add(len - 16).cast::<[u8; 16]>().write(*last);
        } else if let (Some(first), Some(last)) = (bytes.first_chunk(), bytes.last_chunk()) {
            to.cast::<[u8; 8]>().write(*first);
            to.add(len - 8).cast::<[u8; 8]>().write(*last);
        } else if let (Some(first), Some(last)) = (bytes.first_chunk(), bytes.last_chunk()) {
            to.cast::<[u8; 4]>().write(*first);
            to.add(len - 4).cast::<[u8; 4]>().write(*last);
        } else if let (Some(first), Some(middle), Some(last)) =
            (bytes.first(), bytes.get(len / 2), bytes.last())
        {
            to.write(*first);
            to.add(len / 2).write(*middle);
            to.add(len - 1).write(*last);
        }
    }
}

/// Values to write with something before each, see [`JsonWriter::narrow`] and
/// [`JsonWriter::mixed`].
///
/// No closures, as it cannot be said of one that it is to be inlined.
///
/// [`JsonWriter::narrow`]: crate::JsonWriter::narrow
/// [`JsonWriter::mixed`]: crate::JsonWriter::mixed
#[doc(hidden)]
pub trait TextRow<'r, const N: usize> {
    /// What tells a value from the others.
    type Value;

    /// Goes to the next value. What comes before it is the first bytes of a block, and how
    /// many of these count.
    fn next(&mut self) -> Option<(&'r [u8; N], usize, Self::Value)>;

    /// Writes the `value` to the `spot`, or says there that it has none for it.
    ///
    /// The value is not returned, as it would have to be asked then of what kind it is, which
    /// is known where it is read.
    fn write<S: Spot>(&self, value: Self::Value, spot: S) -> S::Put;
}

/// Where one value goes. There is a [`Spot::Put`] for who has used it, and no other way to
/// one.
#[doc(hidden)]
pub trait Spot: Sized {
    type Put;

    /// There is no value that can be written here. The row ends before it.
    fn none(self) -> Self::Put;
    fn null(self) -> Self::Put;
    fn bool(self, value: bool) -> Self::Put;
    fn int(self, value: i64) -> Self::Put;
    fn uint(self, value: u64) -> Self::Put;
    /// The same as [`Spot::none`] for one that is not finite.
    fn float(self, value: f64) -> Self::Put;
    /// The same as [`Spot::none`] in a row of [`JsonWriter::narrow`].
    ///
    /// [`JsonWriter::narrow`]: crate::JsonWriter::narrow
    fn string(self, value: &str) -> Self::Put;
}

/// [`NARROW`] bytes can be written at `to`: whoever makes one is right about that. No one
/// outside of this module can.
struct NarrowSpot {
    to: *mut u8,
}

/// What became of a spot.
enum Put {
    None,
    /// The end of what was written there.
    Narrow(*mut u8),
    /// It is in the text, whose room may be elsewhere now.
    Text,
}

impl Spot for NarrowSpot {
    type Put = Put;

    #[inline(always)]
    fn none(self) -> Put {
        Put::None
    }

    #[inline(always)]
    fn null(self) -> Put {
        // SAFETY: four bytes are no more than `NARROW`, for which there is room.
        unsafe {
            self.to.cast::<[u8; 4]>().write(*b"null");
            Put::Narrow(self.to.add(4))
        }
    }

    #[inline(always)]
    fn bool(self, value: bool) -> Put {
        // SAFETY: as above, for eight bytes. All that count are written.
        unsafe {
            self.to
                .cast::<[u8; 8]>()
                .write(if value { *b"true    " } else { *b"false   " });
            Put::Narrow(self.to.add(5 - usize::from(value)))
        }
    }

    #[inline(always)]
    fn int(self, value: i64) -> Put {
        match u64::try_from(value) {
            Ok(value) => self.uint(value),
            // SAFETY: there is room for `NARROW` bytes, and `put_text` tells how many it
            // wrote.
            Err(_) => unsafe {
                let len = put_text(itoa::Buffer::new().format(value), self.to);
                Put::Narrow(self.to.add(len))
            },
        }
    }

    #[inline(always)]
    fn uint(self, value: u64) -> Put {
        // SAFETY: there is room for `NARROW` bytes, and neither one nor four are more. All
        // that count are written.
        unsafe {
            let len = if value < 10 {
                self.to.write(b'0' + value as u8);
                1
            } else if value < 10_000 {
                let (text, len) = crate::json::few_digits(value as u32);
                self.to.cast::<[u8; 4]>().write(text);
                len
            } else {
                put_text(itoa::Buffer::new().format(value), self.to)
            };
            Put::Narrow(self.to.add(len))
        }
    }

    #[inline(always)]
    fn float(self, value: f64) -> Put {
        if !value.is_finite() {
            return Put::None;
        }
        // SAFETY: as in `int`.
        unsafe { Put::Narrow(put_float(value, self.to)) }
    }

    #[inline(always)]
    fn string(self, _value: &str) -> Put {
        Put::None
    }
}

/// Writes a float that is finite, and returns where its text ends. On its own, so that
/// nothing that is known before it is asked again after it.
///
/// # Safety
///
/// [`NARROW`] bytes must be writable at `to`.
#[inline(never)]
unsafe fn put_float(value: f64, to: *mut u8) -> *mut u8 {
    // SAFETY: that of the caller, and `put_text` tells how many bytes it wrote.
    unsafe { to.add(put_text(zmij::Buffer::new().format_finite(value), to)) }
}

/// The same for a value that may be a string: what is before `to` in the room of `out` is
/// written, and is UTF-8.
struct MixedSpot<'o> {
    to: *mut u8,
    out: &'o mut Vec<u8>,
}

impl MixedSpot<'_> {
    #[inline(always)]
    fn narrow(&self) -> NarrowSpot {
        NarrowSpot { to: self.to }
    }
}

impl Spot for MixedSpot<'_> {
    type Put = Put;

    #[inline(always)]
    fn none(self) -> Put {
        Put::None
    }

    #[inline(always)]
    fn null(self) -> Put {
        self.narrow().null()
    }

    #[inline(always)]
    fn bool(self, value: bool) -> Put {
        self.narrow().bool(value)
    }

    #[inline(always)]
    fn int(self, value: i64) -> Put {
        self.narrow().int(value)
    }

    #[inline(always)]
    fn uint(self, value: u64) -> Put {
        self.narrow().uint(value)
    }

    #[inline(always)]
    fn float(self, value: f64) -> Put {
        self.narrow().float(value)
    }

    /// A short one is no longer than a number may be, so there is room for it. If there is
    /// something to escape in it, it is written again, as any other string is.
    #[inline(always)]
    fn string(self, value: &str) -> Put {
        #[cfg(any(
            all(
                target_arch = "aarch64",
                target_feature = "neon",
                target_endian = "little"
            ),
            all(target_arch = "x86_64", target_feature = "sse2"),
        ))]
        if value.len() < 16 {
            const { assert!(16 + 2 <= NARROW) };
            // SAFETY: there is room for `NARROW` bytes, and all that count are written.
            unsafe {
                if put_short(value.as_bytes(), self.to) {
                    return Put::Narrow(self.to.add(value.len() + 2));
                }
            }
        }
        // SAFETY: `to` is in the room of `out`, and all before it is written.
        unsafe { write_string_at(self.out, self.to, value) };
        Put::Text
    }
}

/// Writes a string at `to`, where the text ends then.
///
/// # Safety
///
/// `to` must be in the room of `out`, which must be written up to there.
#[inline(never)]
unsafe fn write_string_at(out: &mut Vec<u8>, to: *mut u8, value: &str) {
    // SAFETY: that of the caller.
    unsafe { out.set_len(to.offset_from_unsigned(out.as_ptr())) };
    write_string(out, value);
}

/// The longest text of a number: a float with a sign, 17 digits, a point and an
/// exponent of three digits with its sign.
const NARROW: usize = 24;

/// So many values are written with one look at how much room there is.
pub(crate) const NARROW_ROW: usize = 16;

/// Appends values with something before each, at most [`NARROW_ROW`] of the `count`
/// there are. It ends before the first one that `row` has none for, and says how many it
/// wrote.
///
/// It writes no more of them than there is room for if each had the longest text. It makes
/// none: they are mostly much shorter, and text that has as much as it needs would move
/// for that.
#[inline(always)]
pub(crate) fn append_narrow<'r, const N: usize>(
    out: &mut Vec<u8>,
    count: usize,
    row: &mut impl TextRow<'r, N>,
) -> usize {
    let count = fitting::<N>(out, count.min(NARROW_ROW));
    let mut done = 0;
    // SAFETY: there is room for `count` times `N + NARROW` bytes after the end of `out`,
    // which nothing else can change meanwhile. Each turn moves `to` by no more than
    // that, so there is as much at `to` in each of the `count` turns, and room for a value
    // after the block. All bytes before `to` are written: only the end of what is comes
    // back from a spot, and of a block only the bytes in it count. The `end` is that of this
    // spot, as a row knows nothing of what `S::Put` is. Were `row` to panic, `out` ends
    // where it did.
    unsafe {
        let mut to = out.as_mut_ptr().add(out.len());
        while done < count {
            let Some((before, len, value)) = row.next() else {
                break;
            };
            to.cast::<[u8; N]>().write(*before);
            let spot = NarrowSpot {
                to: to.add(len.min(N)),
            };
            match row.write(value, spot) {
                Put::Narrow(end) => to = end,
                Put::None | Put::Text => break,
            }
            done += 1;
        }
        out.set_len(to.offset_from_unsigned(out.as_ptr()));
    }
    done
}

/// How many of `count` values with a block of `N` bytes before each fit in the room there
/// is, whatever they are.
#[inline(always)]
fn fitting<const N: usize>(out: &Vec<u8>, count: usize) -> usize {
    let room = out.capacity() - out.len();
    if room >= count * (N + NARROW) {
        return count;
    }
    fewer(room, N + NARROW)
}

/// How many of this `size` fit in the `room`. On its own, as it is a division, which is not
/// to be done for each string.
#[cold]
#[inline(never)]
fn fewer(room: usize, size: usize) -> usize {
    room / size
}

/// The same as [`append_narrow`] for values that may be strings.
///
/// It is another function, as numbers alone take fewer steps without asking of each
/// whether it is one. A string that is not short goes the usual way, with room of its own,
/// and after it the row is no longer than what is left has room for.
#[inline(always)]
pub(crate) fn append_mixed<'r, const N: usize>(
    out: &mut Vec<u8>,
    count: usize,
    row: &mut impl TextRow<'r, N>,
) -> usize {
    // How many more there is room for.
    let mut left = fitting::<N>(out, count.min(NARROW_ROW));
    let mut done = 0;
    // SAFETY: at the start of each turn there is room at `to` for `left` times
    // `N + NARROW` bytes: at first, as it is no more than there is room for; after a short
    // value, as it moves `to` by no more than one of these; and after another string, as
    // `left` is made anew, and `to` is the new end of `out`. Only such a string changes `out`
    // meanwhile, and what comes back from its spot tells so. All bytes before `to` are
    // written, as in `append_narrow`, so `out` may end there. They are UTF-8 if the blocks
    // are, which is for the caller.
    unsafe {
        let mut to = out.as_mut_ptr().add(out.len());
        while left > 0 {
            let Some((before, len, value)) = row.next() else {
                break;
            };
            to.cast::<[u8; N]>().write(*before);
            let spot = MixedSpot {
                to: to.add(len.min(N)),
                out: &mut *out,
            };
            left -= 1;
            match row.write(value, spot) {
                Put::None => break,
                Put::Narrow(end) => to = end,
                Put::Text => {
                    left = fitting::<N>(out, left);
                    to = out.as_mut_ptr().add(out.len());
                }
            }
            done += 1;
        }
        out.set_len(to.offset_from_unsigned(out.as_ptr()));
    }
    done
}

/// Copies the text of a number, and says how long it is.
///
/// # Safety
///
/// [`NARROW`] bytes must be writable at `to`.
#[inline(never)]
unsafe fn put_text(text: &str, to: *mut u8) -> usize {
    // None is longer. What counts here is that no more than there is room for is
    // written if one were.
    let text = &text.as_bytes()[..text.len().min(NARROW)];
    // SAFETY: these are no more than `NARROW` bytes.
    unsafe { copy_few(text, to) };
    text.len()
}

/// Appends the first `len` of some bytes. All of them are copied, as the compiler
/// knows how many these are.
#[inline]
pub(crate) fn append_start<const N: usize>(out: &mut Vec<u8>, bytes: &[u8; N], len: usize) {
    out.reserve(N);
    // SAFETY: there is room for `N` bytes, and that many are written. No more
    // than these count as there.
    unsafe {
        let to = out.as_mut_ptr().add(out.len());
        to.cast::<[u8; N]>().write(*bytes);
        out.set_len(out.len() + len.min(N));
    }
}

/// Defines `write_two`, for a string of one or two vectors, from the same as
/// `write_long`, which it is used with.
#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
macro_rules! write_two {
    ($width:expr, $load:path, $store:path, $found:path, $or:path, $mask:path) => {
        /// The two may overlap. Which strings of this length have an escape is
        /// the only thing to foresee.
        #[inline]
        pub(super) fn write_two(out: &mut Vec<u8>, bytes: &[u8]) {
            let len = bytes.len();
            assert!(($width..=2 * $width).contains(&len));
            out.reserve(len + 2);
            // SAFETY: `len` is at least a vector, so both are read within
            // `bytes`, and written within the `len` bytes after the first quote,
            // all of which they cover. There is room for these and both quotes.
            let mask = unsafe {
                let from = bytes.as_ptr();
                let to = out.as_mut_ptr().add(out.len());
                let first = $load(from);
                let last = $load(from.add(len - $width));
                to.write(b'"');
                $store(to.add(1), first);
                $store(to.add(1 + len - $width), last);
                to.add(1 + len).write(b'"');
                $mask($or($found(first), $found(last)))
            };
            if mask == 0 {
                // SAFETY: this many bytes were just written.
                unsafe { out.set_len(out.len() + len + 2) };
            } else {
                write(out, bytes);
            }
        }
    };
}

/// Defines `write`, for a string of at least one vector, from:
///
/// - `$width`, the bytes in a vector,
/// - `$bits`, how many bits a mask has for each byte, of which only the lowest
///   is ever set,
/// - `$load` and `$store`, which read a vector and write one,
/// - `$found`, which gives a vector with all bits set in each byte that needs an
///   escape, `$or`, which joins two of these, and `$mask`, which makes a mask
///   of one.
#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
macro_rules! write_long {
    ({ $($attr:tt)* } $width:expr, $bits:expr, $load:path, $store:path,
     $found:path, $or:path, $mask:path) => {
        $($attr)*
        pub(super) fn write(out: &mut Vec<u8>, bytes: &[u8]) {
            use super::{DENSE, FEW, SPARE, WRITTEN, grow, write_each};

            let len = bytes.len();
            assert!(len >= $width);
            out.reserve(len + SPARE + 1);
            // SAFETY: `at` is at most `len`. Before each vector there is room at
            // `to` for the `len - at` bytes left and the quote, and before any
            // escape is written, for `SPARE` more than the bytes left, which
            // covers the up to `DENSE` or `FEW` escapes that follow. A whole
            // vector is read where `$width` bytes or more are left, or as the
            // last one of `bytes`.
            unsafe {
                let from = bytes.as_ptr();
                let mut end = out.as_mut_ptr().add(out.capacity());
                let mut to = out.as_mut_ptr().add(out.len());
                to.write(b'"');
                to = to.add(1);
                let mut at = 0;
                // Where to look at four vectors at a time again.
                let mut wide = 0;
                while at < len {
                    let left = len - at;
                    if at >= wide && left >= 4 * $width {
                        let first = $load(from.add(at));
                        let second = $load(from.add(at + $width));
                        let third = $load(from.add(at + 2 * $width));
                        let fourth = $load(from.add(at + 3 * $width));
                        $store(to, first);
                        $store(to.add($width), second);
                        $store(to.add(2 * $width), third);
                        $store(to.add(3 * $width), fourth);
                        let found = $or(
                            $or($found(first), $found(second)),
                            $or($found(third), $found(fourth)),
                        );
                        if $mask(found) == 0 {
                            at += 4 * $width;
                            to = to.add(4 * $width);
                            continue;
                        }
                        wide = at + 4 * $width;
                    }
                    let mut mask;
                    if left >= $width {
                        let vector = $load(from.add(at));
                        $store(to, vector);
                        mask = $mask($found(vector));
                        if mask == 0 {
                            at += $width;
                            to = to.add($width);
                            continue;
                        }
                    } else {
                        // The last vector begins before the bytes left. If it has
                        // no escape, then neither do the ones before them, which
                        // were written as they are.
                        let again = $width - left;
                        let vector = $load(from.add(at - again));
                        mask = $mask($found(vector));
                        if mask == 0 {
                            $store(to.sub(again), vector);
                            to = to.add(left);
                            break;
                        }
                    }
                    if end.offset_from_unsigned(to) < left + SPARE {
                        to = grow(out, to, left + SPARE);
                        end = out.as_mut_ptr().add(out.capacity());
                        if left >= $width {
                            $store(to, $load(from.add(at)));
                        }
                    }
                    if left < 2 * $width || mask.count_ones() > FEW {
                        let dense = DENSE.min(left);
                        to = write_each(from.add(at), dense, to);
                        at += dense;
                        continue;
                    }
                    // The bytes after each escape are written again, behind it.
                    let mut done = 0;
                    while mask != 0 {
                        let next = mask.trailing_zeros() as usize / $bits;
                        mask &= mask - 1;
                        to = to.add(next - done);
                        let written = WRITTEN[usize::from(*from.add(at + next))];
                        to.cast::<[u8; 8]>().write(written.to_le_bytes());
                        to = to.add((written >> 56) as usize);
                        done = next + 1;
                        $store(to, $load(from.add(at + done)));
                    }
                    at += $width;
                    to = to.add($width - done);
                }
                to.write(b'"');
                out.set_len(to.add(1).offset_from_unsigned(out.as_ptr()));
            }
        }
    };
}

#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    target_endian = "little"
))]
mod neon {
    use core::arch::aarch64::{
        uint8x16_t, vceqq_u8, vcltq_u8, vcombine_u8, vcreate_u8, vdupq_n_u8, vget_lane_u64,
        vld1q_u8, vorrq_u8, vreinterpret_u64_u8, vreinterpretq_u16_u8, vshrn_n_u16, vst1q_u8,
    };

    pub(super) const WIDTH: usize = 16;

    write_long!({} WIDTH, 4, vld1q_u8, vst1q_u8, found, vorrq_u8, mask);

    write_two!(WIDTH, vld1q_u8, vst1q_u8, found, vorrq_u8, mask);

    #[inline(always)]
    fn found(bytes: uint8x16_t) -> uint8x16_t {
        // SAFETY: this module is only built where NEON is always there.
        unsafe {
            vorrq_u8(
                vcltq_u8(bytes, vdupq_n_u8(0x20)),
                vorrq_u8(
                    vceqq_u8(bytes, vdupq_n_u8(b'"')),
                    vceqq_u8(bytes, vdupq_n_u8(b'\\')),
                ),
            )
        }
    }

    /// Whether one of the bytes in two numbers needs an escape.
    #[inline(always)]
    pub(super) fn has_escape(first: u64, last: u64) -> bool {
        // SAFETY: as for `found`.
        let bytes = unsafe { vcombine_u8(vcreate_u8(first), vcreate_u8(last)) };
        mask(found(bytes)) != 0
    }

    /// Four bits for each byte, in order.
    #[inline(always)]
    fn mask(found: uint8x16_t) -> u64 {
        // SAFETY: as for `found`.
        unsafe {
            let found = vshrn_n_u16::<4>(vreinterpretq_u16_u8(found));
            vget_lane_u64::<0>(vreinterpret_u64_u8(found)) & 0x1111_1111_1111_1111
        }
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
mod sse2 {
    use core::arch::x86_64::{
        __m128i, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_min_epu8, _mm_movemask_epi8, _mm_or_si128,
        _mm_set_epi64x, _mm_set1_epi8, _mm_storeu_si128,
    };

    pub(super) const WIDTH: usize = 16;

    write_long!({} WIDTH, 1, load, store, found, _mm_or_si128, mask);

    write_two!(WIDTH, load, store, found, _mm_or_si128, mask);

    /// # Safety
    ///
    /// Sixteen bytes must be readable at `from`.
    #[inline(always)]
    unsafe fn load(from: *const u8) -> __m128i {
        // SAFETY: the caller answers for the pointer, which does not have to be
        // aligned. This module is only built where SSE2 is always there.
        unsafe { _mm_loadu_si128(from.cast()) }
    }

    /// # Safety
    ///
    /// Sixteen bytes must be writable at `to`.
    #[inline(always)]
    unsafe fn store(to: *mut u8, bytes: __m128i) {
        // SAFETY: as for `load`.
        unsafe { _mm_storeu_si128(to.cast(), bytes) };
    }

    #[inline(always)]
    fn found(bytes: __m128i) -> __m128i {
        // SAFETY: as for `load`.
        unsafe {
            _mm_or_si128(
                _mm_cmpeq_epi8(_mm_min_epu8(bytes, _mm_set1_epi8(0x1f)), bytes),
                _mm_or_si128(
                    _mm_cmpeq_epi8(bytes, _mm_set1_epi8(b'"' as i8)),
                    _mm_cmpeq_epi8(bytes, _mm_set1_epi8(b'\\' as i8)),
                ),
            )
        }
    }

    /// Whether one of the bytes in two numbers needs an escape.
    #[inline(always)]
    pub(super) fn has_escape(first: u64, last: u64) -> bool {
        // SAFETY: as for `load`.
        let bytes = unsafe { _mm_set_epi64x(last.cast_signed(), first.cast_signed()) };
        mask(found(bytes)) != 0
    }

    /// One bit for each byte.
    #[inline(always)]
    fn mask(found: __m128i) -> u64 {
        // SAFETY: as for `load`.
        u64::from(unsafe { _mm_movemask_epi8(found) }.cast_unsigned())
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
mod avx2 {
    use core::arch::x86_64::{
        __m256i, _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_min_epu8, _mm256_movemask_epi8,
        _mm256_or_si256, _mm256_set1_epi8, _mm256_storeu_si256,
    };

    pub(super) const WIDTH: usize = 32;

    write_long!({ #[target_feature(enable = "avx2")] } WIDTH, 1, load, store, found, _mm256_or_si256, mask);

    /// # Safety
    ///
    /// Thirty-two bytes must be readable at `from`.
    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn load(from: *const u8) -> __m256i {
        // SAFETY: the caller answers for the pointer, which does not have to be
        // aligned.
        unsafe { _mm256_loadu_si256(from.cast()) }
    }

    /// # Safety
    ///
    /// Thirty-two bytes must be writable at `to`.
    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn store(to: *mut u8, bytes: __m256i) {
        // SAFETY: as for `load`.
        unsafe { _mm256_storeu_si256(to.cast(), bytes) };
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    fn found(bytes: __m256i) -> __m256i {
        _mm256_or_si256(
            _mm256_cmpeq_epi8(_mm256_min_epu8(bytes, _mm256_set1_epi8(0x1f)), bytes),
            _mm256_or_si256(
                _mm256_cmpeq_epi8(bytes, _mm256_set1_epi8(b'"' as i8)),
                _mm256_cmpeq_epi8(bytes, _mm256_set1_epi8(b'\\' as i8)),
            ),
        )
    }

    /// One bit for each byte.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn mask(found: __m256i) -> u64 {
        u64::from(_mm256_movemask_epi8(found).cast_unsigned())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[derive(Clone, Copy)]
    enum Value<'v> {
        Null,
        Bool(bool),
        Int(i64),
        UInt(u64),
        Float(f64),
        Str(&'v str),
    }

    struct Values<'v>(&'v [Value<'v>]);

    impl<'v> TextRow<'v, 8> for Values<'v> {
        type Value = Value<'v>;

        fn next(&mut self) -> Option<(&'v [u8; 8], usize, Value<'v>)> {
            let (first, rest) = self.0.split_first()?;
            self.0 = rest;
            // Only three of these count.
            Some((b",k:-----", 3, *first))
        }

        fn write<S: Spot>(&self, value: Value<'v>, spot: S) -> S::Put {
            match value {
                Value::Null => spot.null(),
                Value::Bool(value) => spot.bool(value),
                Value::Int(value) => spot.int(value),
                Value::UInt(value) => spot.uint(value),
                Value::Float(value) => spot.float(value),
                Value::Str(value) => spot.string(value),
            }
        }
    }

    /// Each with the longest text that its kind has, or where there is one digit more.
    const VALUES: [(Value<'static>, &str); NARROW_ROW + 1] = [
        (Value::Null, "null"),
        (Value::Bool(true), "true"),
        (Value::Bool(false), "false"),
        (Value::Int(0), "0"),
        (Value::Int(-7), "-7"),
        (Value::Int(9), "9"),
        (Value::UInt(10), "10"),
        (Value::UInt(999), "999"),
        (Value::Int(1000), "1000"),
        (Value::Int(9_999), "9999"),
        (Value::Int(10_000), "10000"),
        (Value::Int(i64::MIN), "-9223372036854775808"),
        (Value::UInt(u64::MAX), "18446744073709551615"),
        (Value::Float(1.5), "1.5"),
        (
            Value::Float(-2.225_073_858_507_201_4e-308),
            "-2.2250738585072014e-308",
        ),
        (Value::Float(-0.0), "-0.0"),
        (Value::Int(1), "1"),
    ];

    #[test]
    fn narrow_values() {
        let values = VALUES.map(|(value, _)| value);
        for count in 0..=values.len() {
            let mut out = Vec::with_capacity(4096);
            out.extend_from_slice(b"[");
            let done = append_narrow(&mut out, count, &mut Values(&values));
            assert_eq!(done, count.min(NARROW_ROW));
            let text = VALUES[..done].iter().map(|(_, text)| format!(",k:{text}"));
            assert_eq!(
                String::from_utf8(out).unwrap(),
                format!("[{}", text.collect::<String>())
            );
        }
        // It ends where there is no next one.
        let mut out = Vec::with_capacity(4096);
        assert_eq!(append_narrow(&mut out, 9, &mut Values(&values[..2])), 2);
        assert_eq!(out, b",k:null,k:true");
    }

    /// These end a row, whatever is after them, and leave nothing of what is before them.
    #[test]
    fn values_that_end_a_row() {
        let ends = [Value::Float(f64::NAN), Value::Float(f64::INFINITY)];
        for end in ends {
            let values = [Value::Int(1), end, Value::Int(2)];
            let mut out = Vec::with_capacity(4096);
            assert_eq!(append_narrow(&mut out, 3, &mut Values(&values)), 1);
            assert_eq!(out, b",k:1");
            assert_eq!(append_mixed(&mut out, 3, &mut Values(&values)), 1);
            assert_eq!(out, b",k:1,k:1");
        }
        let values = [Value::Int(1), Value::Str("text"), Value::Int(2)];
        let mut out = Vec::with_capacity(4096);
        assert_eq!(append_narrow(&mut out, 3, &mut Values(&values)), 1);
        assert_eq!(out, b",k:1");
    }

    #[test]
    fn narrow_values_ask_for_no_room() {
        let values = [Value::Float(-2.225_073_858_507_201_4e-308); 3];
        for room in 0..=3 * (8 + NARROW) {
            let mut out = Vec::with_capacity(room);
            let capacity = out.capacity();
            let done = append_narrow(&mut out, 3, &mut Values(&values));
            assert_eq!(done, (capacity / (8 + NARROW)).min(3));
            assert_eq!(out.capacity(), capacity);
            assert_eq!(out.len(), done * (3 + NARROW));
        }
    }

    /// Text around the widths that have ways of their own, and some to escape.
    fn texts() -> Vec<(String, String)> {
        let plain = |len: usize| {
            let text = "x".repeat(len);
            (text.clone(), format!("\"{text}\""))
        };
        let mut texts: Vec<_> = [0, 1, 3, 4, 7, 8, 15, 16, 17, 31, 32, 33, 200]
            .map(plain)
            .into();
        texts.push(("a\"b\\c\n".to_owned(), r#""a\"b\\c\n""#.to_owned()));
        texts.push((
            "\u{1}\u{e9}\u{1f600}".to_owned(),
            "\"\\u0001\u{e9}\u{1f600}\"".to_owned(),
        ));
        texts
    }

    /// A string at each place of a row of any length, among the longest numbers.
    #[test]
    fn strings_among_numbers() {
        let long = Value::Float(-2.225_073_858_507_201_4e-308);
        for (text, json) in &texts() {
            for count in 1..=NARROW_ROW + 1 {
                for place in 0..count {
                    let mut values = vec![long; count];
                    values[place] = Value::Str(text);
                    let mut out = Vec::with_capacity(4096);
                    let done = append_mixed(&mut out, count, &mut Values(&values));
                    assert_eq!(done, count.min(NARROW_ROW));
                    let expected = (0..done).map(|at| match at == place {
                        true => format!(",k:{json}"),
                        false => ",k:-2.2250738585072014e-308".to_owned(),
                    });
                    assert_eq!(
                        String::from_utf8(out).unwrap(),
                        expected.collect::<String>()
                    );
                }
            }
        }
    }

    #[test]
    fn mixed_values_of_each_kind() {
        let values = VALUES.map(|(value, _)| value);
        let mut out = Vec::with_capacity(4096);
        let done = append_mixed(&mut out, values.len(), &mut Values(&values));
        assert_eq!(done, NARROW_ROW);
        let text = VALUES[..done].iter().map(|(_, text)| format!(",k:{text}"));
        assert_eq!(String::from_utf8(out).unwrap(), text.collect::<String>());
        let mut out = Vec::with_capacity(4096);
        assert_eq!(append_mixed(&mut out, 9, &mut Values(&values[..2])), 2);
        assert_eq!(out, b",k:null,k:true");
    }

    /// Whatever room there is, what is written is right, and what is not is told.
    #[test]
    fn mixed_values_with_any_room() {
        let long = Value::Float(-2.225_073_858_507_201_4e-308);
        let texts = ["", "seventeen letters", &"y".repeat(200)];
        let json = [
            r#",k:"""#.to_owned(),
            r#",k:"seventeen letters""#.to_owned(),
            ",k:-2.2250738585072014e-308".to_owned(),
            format!(r#",k:"{}""#, "y".repeat(200)),
            ",k:-2.2250738585072014e-308".to_owned(),
        ];
        let values = [
            Value::Str(texts[0]),
            Value::Str(texts[1]),
            long,
            Value::Str(texts[2]),
            long,
        ];
        let step = if cfg!(miri) { 7 } else { 1 };
        for room in (0..600).step_by(step) {
            let mut out = Vec::with_capacity(room);
            let has_room = out.capacity() >= 8 + NARROW;
            let done = append_mixed(&mut out, values.len(), &mut Values(&values));
            assert_eq!(done > 0, has_room);
            assert_eq!(String::from_utf8(out).unwrap(), json[..done].concat());
        }
    }

    type Kernel = (&'static str, fn(&mut Vec<u8>, &str));

    /// Those that this processor can run, the reference first.
    fn kernels() -> Vec<Kernel> {
        #[allow(unused_mut)]
        let mut kernels: Vec<Kernel> = vec![("scalar", scalar::write), ("chosen", write_string)];
        #[cfg(any(
            all(
                target_arch = "aarch64",
                target_feature = "neon",
                target_endian = "little"
            ),
            all(target_arch = "x86_64", target_feature = "sse2"),
        ))]
        kernels.push(("baseline", |out, value| {
            if value.len() < baseline::WIDTH {
                write_short(out, value.as_bytes());
            } else if value.len() <= 2 * baseline::WIDTH {
                baseline::write_two(out, value.as_bytes());
            } else {
                baseline::write(out, value.as_bytes());
            }
        }));
        #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
        {
            if std::arch::is_x86_feature_detected!("avx2") {
                kernels.push(("avx2", |out, value| {
                    if value.len() < avx2::WIDTH {
                        write_string(out, value);
                    } else {
                        // SAFETY: the processor has AVX2.
                        unsafe { avx2::write(out, value.as_bytes()) };
                    }
                }));
            } else {
                eprintln!("no AVX2 here, so its kernel is not tested");
            }
        }
        kernels
    }

    #[test]
    fn a_short_string_asks_for_what_it_takes() {
        for len in 0..=32 {
            let value = "a".repeat(len);
            let mut out = Vec::with_capacity(len + 2);
            let (at, room) = (out.as_ptr(), out.capacity());
            write_string(&mut out, &value);
            assert_eq!(out, format!("\"{value}\"").as_bytes());
            assert_eq!((out.as_ptr(), out.capacity()), (at, room), "{len}");
        }
    }

    #[track_caller]
    fn check(kernels: &[Kernel], value: &str) {
        let mut expected = b"before".to_vec();
        serde_json::to_writer(&mut expected, value).unwrap();
        for (name, write) in kernels {
            // With no room, and with room that is not clean.
            for mut out in [Vec::new(), vec![b'"'; 200]] {
                out.clear();
                out.extend_from_slice(b"before");
                write(&mut out, value);
                assert!(
                    out == expected,
                    "{name} wrote {:?} for {value:?}",
                    String::from_utf8_lossy(&out)
                );
            }
        }
    }

    /// Characters that together have every byte that UTF-8 can have.
    fn characters() -> Vec<char> {
        let mut chars: Vec<char> = ('\0'..='\u{ff}').collect();
        chars.extend((0x02..0x20).filter_map(|lead| char::from_u32(lead << 6)));
        chars.push('\u{800}');
        chars.extend((0x1..0x10).filter_map(|lead| char::from_u32(lead << 12)));
        chars.push('\u{10000}');
        chars.extend((0x1..0x5).filter_map(|lead| char::from_u32(lead << 18)));
        chars
    }

    /// Miri takes long for each, so it is given one of so many.
    const EACH: usize = if cfg!(miri) { 23 } else { 1 };

    #[test]
    fn every_length() {
        let kernels = kernels();
        for len in (0..=200).step_by(EACH) {
            check(&kernels, &"a".repeat(len));
            check(&kernels, &"\"".repeat(len));
            check(&kernels, &"\u{1}".repeat(len));
            check(&kernels, &"é".repeat(len));
            check(&kernels, &"a\n".repeat(len));
        }
    }

    #[test]
    fn every_byte_at_every_place() {
        let kernels = kernels();
        let chars = characters();
        let bytes: BTreeSet<u8> = chars.iter().collect::<String>().bytes().collect();
        let valid: BTreeSet<u8> = (0..0xc0).chain(0xc2..0xf5).collect();
        assert_eq!(bytes, valid);

        for char in chars.into_iter().step_by(EACH) {
            for before in (0..=130).step_by(EACH) {
                for after in [0, 1, 5, 11, 40, 70] {
                    let (before, after) = ("a".repeat(before), "b".repeat(after));
                    check(&kernels, &format!("{before}{char}{after}"));
                }
            }
        }
    }

    #[test]
    fn escapes_together_and_apart() {
        let kernels = kernels();
        let controls: String = ('\0'..' ').collect();
        assert_eq!(controls.len(), 32);
        check(&kernels, &controls);
        check(&kernels, &format!("{controls}\"\\\u{7f}/").repeat(20));
        for first in (0..140).step_by(EACH) {
            for second in (first..140).step_by(EACH) {
                let mut value = "x".repeat(140);
                value.replace_range(first..=first, "\\");
                value.replace_range(second..=second, "\u{1f}");
                check(&kernels, &value);
            }
        }
    }

    #[test]
    fn long_strings() {
        const LEN: usize = if cfg!(miri) { 1024 } else { 64 * 1024 };

        let kernels = kernels();
        let clean = "a".repeat(LEN);
        check(&kernels, &clean);
        for at in [0, LEN / 2, LEN - 1] {
            let mut value = clean.clone();
            value.replace_range(at..=at, "\n");
            check(&kernels, &value);
        }
        check(&kernels, &"\u{2}".repeat(LEN));
    }

    #[test]
    fn short_strings() {
        let kernels = kernels();
        for len in (0..40).step_by(EACH.min(13)) {
            for first in (0..=len).step_by(EACH.min(13)) {
                for second in (first..=len).step_by(EACH.min(13)) {
                    // `!` is next to a quote, and the others have bytes that are
                    // an escape but for the high bit.
                    for fill in ["a", " ", "!", "]", "\u{89}", "\u{a2}", "\u{dc}"] {
                        for escaped in ["\0", "\u{1f}", "\"", "\\"] {
                            let value: String = (0..len)
                                .map(|at| {
                                    if at == first || at == second {
                                        escaped
                                    } else {
                                        fill
                                    }
                                })
                                .collect();
                            check(&kernels, &value);
                        }
                    }
                }
            }
        }
    }

    /// As many bytes as the escapes take fit in the room made before each of
    /// them, wherever the capacity ends.
    #[test]
    fn room_is_enough_at_every_capacity() {
        let kernels = kernels();
        let value = format!("{}\"{}", "\u{1}".repeat(70), "a\u{2}".repeat(70));
        let expected = serde_json::to_vec(&value).unwrap();
        for capacity in (0..=expected.len()).step_by(EACH) {
            for (name, write) in &kernels {
                let mut out = Vec::with_capacity(capacity);
                write(&mut out, &value);
                assert_eq!(out, expected, "{name}");
            }
        }
    }

    #[test]
    fn bytes_are_appended_as_they_are() {
        let bytes: Vec<u8> = (1..=70).collect();
        for len in (0..=bytes.len()).step_by(EACH) {
            for capacity in (0..=len + 2).step_by(EACH) {
                let mut out = Vec::with_capacity(capacity);
                out.push(0);
                append(&mut out, &bytes[..len]);
                let expected: Vec<u8> = (0..=u8::try_from(len).unwrap()).collect();
                assert_eq!(out, expected);
            }
        }
    }

    #[test]
    fn room_is_made_for_what_is_written() {
        let clean = "a".repeat(if cfg!(miri) { 4096 } else { 1024 * 1024 });
        let mut escaped = clean.clone();
        escaped.push('\n');
        for (name, write) in kernels() {
            let mut out = Vec::new();
            write(&mut out, &clean);
            assert!(out.capacity() < clean.len() + 128, "{name}");

            // An escape makes it grow, but not by a guess at the worst.
            let mut out = Vec::new();
            write(&mut out, &escaped);
            assert!(out.capacity() < 2 * escaped.len() + 128, "{name}");
        }
    }

    /// Prints bytes of the string per second, the best of several runs.
    #[test]
    #[ignore = "measures time, which only means something in a release build"]
    fn speed() {
        use std::{
            hint::black_box,
            time::{Duration, Instant},
        };

        let mut kernels = kernels();
        kernels.push(("serde_json", |out, value| {
            serde_json::to_writer(out, value).unwrap()
        }));
        #[cfg(feature = "sonic-rs")]
        kernels.push(("sonic-rs", |out, value| {
            sonic_rs::to_writer(out, value).unwrap()
        }));

        let every = |step: usize| -> String {
            (1..=256)
                .map(|at| match at % step {
                    0 if at / step % 2 == 0 => '"',
                    0 => '\n',
                    _ => 'a',
                })
                .collect()
        };
        // Lengths that cannot be foreseen, as in a response.
        let mut state = 1_u32;
        let mixed = (0..512)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                "a".repeat(1 + (state >> 16) as usize % 48)
            })
            .collect();
        let clean = |len: usize| vec!["a".repeat(len)];
        let cases = [
            ("3 clean", clean(3)),
            ("7 clean", clean(7)),
            ("12 clean", clean(12)),
            ("16 clean", clean(16)),
            ("24 clean", clean(24)),
            ("40 clean", clean(40)),
            ("64 clean", clean(64)),
            ("100 clean", clean(100)),
            ("256 clean", clean(256)),
            ("64 KiB clean", clean(64 * 1024)),
            ("1 to 48 clean", mixed),
            ("256, 1% escapes", vec![every(100)]),
            ("256, 10% escapes", vec![every(10)]),
            ("256, 33% escapes", vec![every(3)]),
            ("256, half escapes", vec![every(2)]),
            ("256, all escapes", vec![every(1)]),
        ];
        for (case, values) in &cases {
            let len: usize = values.iter().map(String::len).sum();
            let times = (4 * 1024 * 1024 / len).max(1);
            let mut best = vec![Duration::MAX; kernels.len()];
            let mut out = Vec::new();
            // By turns, so that a busy moment does not fall on one of them.
            for _ in 0..40 {
                for ((_, write), best) in kernels.iter().zip(&mut best) {
                    let start = Instant::now();
                    for _ in 0..times {
                        for value in values {
                            out.clear();
                            write(&mut out, black_box(value));
                            black_box(&out);
                        }
                    }
                    *best = start.elapsed().min(*best);
                }
            }
            for ((name, _), best) in kernels.iter().zip(best) {
                let speed = (times * len) as f64 / best.as_secs_f64() / 1e9;
                println!("{case:>17} | {name:>10} | {speed:7.2} GB/s");
            }
        }
    }
}
