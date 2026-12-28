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

/// Goes through bytes once, and finds out on the way whether they are UTF-8: only those
/// that are not all ASCII are looked at again for that.
pub(crate) struct Utf8<'a> {
    bytes: &'a [u8],
    /// How many are done.
    at: usize,
    /// Where those start that still have to be checked, of the ones that are done. What is
    /// before them is UTF-8, unless `is_text` says that something was not.
    unchecked: Option<usize>,
    is_text: bool,
}

impl<'a> Utf8<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            at: 0,
            unchecked: None,
            is_text: true,
        }
    }

    /// For bytes that nobody asks this about, or that are known to be UTF-8. There is no
    /// text at the end.
    pub(crate) fn unasked(bytes: &'a [u8]) -> Self {
        Self {
            is_text: false,
            ..Self::new(bytes)
        }
    }

    pub(crate) fn rest(&self) -> &'a [u8] {
        self.bytes.get(self.at..).unwrap_or_default()
    }

    /// The next `N` bytes, the ones after each of them, and whether one of the `N` is a
    /// mark. `None` if there are not more than `N`.
    #[inline(always)]
    pub(crate) fn block<const N: usize>(
        &mut self,
        is_mark: impl Fn(u8) -> bool,
    ) -> Option<(&'a [u8; N], &'a [u8; N], bool)> {
        let rest = self.rest();
        let next = rest.get(1..)?.first_chunk()?;
        let block = rest.first_chunk()?;
        let (marks, all) = block.iter().fold((0, 0), |(marks, all), byte| {
            (marks | u8::from(is_mark(*byte)), all | *byte)
        });
        self.pass(N, all.is_ascii());
        Some((block, next, marks != 0))
    }

    /// Goes on to the first quote, backslash or control character, and says how many bytes
    /// that were.
    pub(crate) fn skip(&mut self) -> usize {
        let skipped = skip(self.rest());
        self.pass(skipped.len, skipped.is_ascii);
        skipped.len
    }

    /// `is_ascii` has to be true only if the next `len` bytes are.
    #[inline(always)]
    fn pass(&mut self, len: usize, is_ascii: bool) {
        if !is_ascii {
            self.unchecked.get_or_insert(self.at);
        } else if self.unchecked.is_some() {
            self.check();
        }
        self.at += len;
    }

    /// Checks those that have to be. ASCII comes after them, so no character goes on there.
    #[cold]
    #[inline(never)]
    fn check(&mut self) {
        if let Some(start) = self.unchecked.take() {
            let bytes = self.bytes.get(start..self.at).unwrap_or_default();
            self.is_text = self.is_text && std::str::from_utf8(bytes).is_ok();
        }
    }

    /// All of the bytes, if they are UTF-8.
    pub(crate) fn finish(self) -> Option<&'a str> {
        let start = self.unchecked.unwrap_or(self.at);
        let rest = self.bytes.get(start..).unwrap_or_default();
        if !self.is_text || std::str::from_utf8(rest).is_err() {
            return None;
        }
        // SAFETY: the bytes before `start` are pieces that are each UTF-8: `pass` was told
        // that they are ASCII, by the methods of this type, which looked at each byte, or
        // `check` found that they are. The rest was checked here. Such pieces one after
        // the other are UTF-8.
        Some(unsafe { std::str::from_utf8_unchecked(self.bytes) })
    }
}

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

/// The bytes before the first quote, backslash or control character: what is in a string
/// of JSON up to its end or to an escape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Skipped {
    pub(crate) len: usize,
    is_ascii: bool,
}

/// Skips what is in a string of JSON, see [`Skipped`].
#[inline]
pub(crate) fn skip(bytes: &[u8]) -> Skipped {
    #[cfg(any(
        all(
            target_arch = "aarch64",
            target_feature = "neon",
            target_endian = "little"
        ),
        all(target_arch = "x86_64", target_feature = "sse2"),
    ))]
    if bytes.len() >= baseline::WIDTH {
        #[cfg(target_arch = "x86_64")]
        if bytes.len() >= avx2::WIDTH && std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: the processor has AVX2, which is all that the function asks.
            return unsafe { avx2::skip(bytes) };
        }
        return baseline::skip(bytes);
    }
    skip_each(bytes)
}

/// [`skip`] one byte at a time: what the vectors are held against, and for what is shorter
/// than one.
#[inline]
fn skip_each(bytes: &[u8]) -> Skipped {
    let mut all = 0;
    let stop = bytes.iter().position(|byte| {
        let stops = matches!(byte, b'"' | b'\\' | ..0x20);
        if !stops {
            all |= *byte;
        }
        stops
    });
    Skipped {
        len: stop.unwrap_or(bytes.len()),
        is_ascii: all.is_ascii(),
    }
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
///
/// It is read as two numbers that may overlap, since a length that is not known
/// is what makes a short copy slow.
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
    assert!(len < 16);
    // With both quotes.
    out.reserve(len + 2);
    // SAFETY: the bytes written go up to `len` after the first quote, and there is
    // room for these and a quote on both sides. All of them are written, as the two
    // numbers cover `len` bytes, or three single ones do.
    unsafe {
        let start = out.as_mut_ptr().add(out.len());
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
                start.add(1).write(b'"');
                out.set_len(out.len() + 2);
                return;
            };
        if baseline::has_escape(first, last) {
            write_short_escaped(out, bytes);
            return;
        }
        to.add(len).write(b'"');
        out.set_len(out.len() + len + 2);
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
    // SAFETY: there is room for `len` bytes. Each block is from inside `bytes`
    // and goes to the same place after the end of `out`, and the first and the
    // last of them cover all of the bytes, as they are at least half as long, or
    // three single ones do.
    unsafe {
        let to = out.as_mut_ptr().add(out.len());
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
        out.set_len(out.len() + len);
    }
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

/// Defines `skip`, for at least one vector, from the same as `write_long`, and `$stops`,
/// which finds the same as `$found` and the bytes that are not ASCII.
///
/// Up to the first of those there is nothing to remember of the bytes, and from there on
/// nothing more to find out about them.
#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
macro_rules! skip_long {
    ({ $($attr:tt)* } $width:expr, $bits:expr, $load:path,
     $stops:path, $found:path, $or:path, $mask:path) => {
        $($attr)*
        pub(super) fn skip(bytes: &[u8]) -> super::Skipped {
            let len = first_stop(bytes);
            if bytes.get(len).is_none_or(u8::is_ascii) {
                return super::Skipped { len, is_ascii: true };
            }
            super::Skipped { len: first_found(bytes, len), is_ascii: false }
        }

        $($attr)*
        #[inline]
        fn first_stop(bytes: &[u8]) -> usize {
            first!(bytes, 0, $width, $bits, $load, $stops, $or, $mask)
        }

        $($attr)*
        #[inline(never)]
        fn first_found(bytes: &[u8], from: usize) -> usize {
            first!(bytes, from, $width, $bits, $load, $found, $or, $mask)
        }
    };
}

/// Where the first byte is from `$at` on that `$found` finds, or the end.
#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
macro_rules! first {
    ($bytes:ident, $at:expr, $width:expr, $bits:expr, $load:path, $found:path, $or:path,
     $mask:path) => {{
        let (len, mut at) = ($bytes.len(), $at);
        assert!(len >= $width && at <= len);
        let from = $bytes.as_ptr();
        // SAFETY: `at` is at most `len`. A vector is read from `at` on where that many
        // bytes are left, or four of them, and otherwise the last one of `$bytes`, which
        // has at least one.
        unsafe {
            // Most strings end in the first one.
            if len - at >= $width {
                let mask = $mask($found($load(from.add(at))));
                if mask != 0 {
                    return at + mask.trailing_zeros() as usize / $bits;
                }
                at += $width;
            }
            while len - at >= 4 * $width {
                let found = $or(
                    $or(
                        $found($load(from.add(at))),
                        $found($load(from.add(at + $width))),
                    ),
                    $or(
                        $found($load(from.add(at + 2 * $width))),
                        $found($load(from.add(at + 3 * $width))),
                    ),
                );
                if $mask(found) != 0 {
                    break;
                }
                at += 4 * $width;
            }
            while len - at >= $width {
                let mask = $mask($found($load(from.add(at))));
                if mask != 0 {
                    return at + mask.trailing_zeros() as usize / $bits;
                }
                at += $width;
            }
            if at < len {
                // The bytes before `at` are in it again, and do not count.
                let again = at - (len - $width);
                let mask = $mask($found($load(from.add(len - $width)))) >> (again * $bits);
                if mask != 0 {
                    return at + mask.trailing_zeros() as usize / $bits;
                }
            }
        }
        len
    }};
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
        uint8x16_t, vceqq_u8, vcleq_s8, vcltq_u8, vcombine_u8, vcreate_u8, vdupq_n_s8, vdupq_n_u8,
        veorq_u8, vget_lane_u64, vld1q_u8, vorrq_u8, vreinterpret_u64_u8, vreinterpretq_s8_u8,
        vreinterpretq_u16_u8, vshrn_n_u16, vst1q_u8,
    };

    pub(super) const WIDTH: usize = 16;

    write_long!({} WIDTH, 4, vld1q_u8, vst1q_u8, found, vorrq_u8, mask);

    write_two!(WIDTH, vld1q_u8, vst1q_u8, found, vorrq_u8, mask);

    skip_long!({} WIDTH, 4, vld1q_u8, stops, found, vorrq_u8, mask);

    /// What `found` finds, and the bytes that are not ASCII.
    #[inline(always)]
    fn stops(bytes: uint8x16_t) -> uint8x16_t {
        // SAFETY: as for `found`.
        unsafe {
            // Only the control characters and the quote are at most a space then, and
            // what is not ASCII is less than zero.
            let flipped = vreinterpretq_s8_u8(veorq_u8(bytes, vdupq_n_u8(2)));
            vorrq_u8(
                vcleq_s8(flipped, vdupq_n_s8(0x20)),
                vceqq_u8(bytes, vdupq_n_u8(b'\\')),
            )
        }
    }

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
        __m128i, _mm_cmpeq_epi8, _mm_cmplt_epi8, _mm_loadu_si128, _mm_min_epu8, _mm_movemask_epi8,
        _mm_or_si128, _mm_set_epi64x, _mm_set1_epi8, _mm_storeu_si128, _mm_xor_si128,
    };

    pub(super) const WIDTH: usize = 16;

    write_long!({} WIDTH, 1, load, store, found, _mm_or_si128, mask);

    write_two!(WIDTH, load, store, found, _mm_or_si128, mask);

    skip_long!({} WIDTH, 1, load, stops, found, _mm_or_si128, mask);

    /// What `found` finds, and the bytes that are not ASCII.
    #[inline(always)]
    fn stops(bytes: __m128i) -> __m128i {
        // SAFETY: as for `load`.
        unsafe {
            // Only the control characters and the quote are at most a space then, and
            // what is not ASCII is less than zero.
            _mm_or_si128(
                _mm_cmplt_epi8(_mm_xor_si128(bytes, _mm_set1_epi8(2)), _mm_set1_epi8(0x21)),
                _mm_cmpeq_epi8(bytes, _mm_set1_epi8(b'\\' as i8)),
            )
        }
    }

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
        __m256i, _mm256_cmpeq_epi8, _mm256_cmpgt_epi8, _mm256_loadu_si256, _mm256_min_epu8,
        _mm256_movemask_epi8, _mm256_or_si256, _mm256_set1_epi8, _mm256_storeu_si256,
        _mm256_xor_si256,
    };

    pub(super) const WIDTH: usize = 32;

    write_long!({ #[target_feature(enable = "avx2")] } WIDTH, 1, load, store, found, _mm256_or_si256, mask);

    skip_long!({ #[target_feature(enable = "avx2")] } WIDTH, 1, load, stops, found, _mm256_or_si256, mask);

    /// What `found` finds, and the bytes that are not ASCII.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn stops(bytes: __m256i) -> __m256i {
        // Only the control characters and the quote are at most a space then, and what is
        // not ASCII is less than zero.
        _mm256_or_si256(
            _mm256_cmpgt_epi8(
                _mm256_set1_epi8(0x21),
                _mm256_xor_si256(bytes, _mm256_set1_epi8(2)),
            ),
            _mm256_cmpeq_epi8(bytes, _mm256_set1_epi8(b'\\' as i8)),
        )
    }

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
        // The tests are for these more than for the others, so not without them.
        #[cfg(any(
            all(target_arch = "aarch64", target_endian = "little"),
            target_arch = "x86_64",
        ))]
        assert!(kernels.len() > 2, "built without the code for vectors");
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
                assert!(
                    !cfg!(miri),
                    "Miri has AVX2 only with RUSTFLAGS=-Ctarget-feature=+avx2"
                );
                eprintln!("no AVX2 here, so its kernel is not tested");
            }
        }
        kernels
    }

    #[test]
    fn text_is_what_is_utf_8() {
        const N: usize = 16;

        let of = |bytes: &[u8]| {
            let (mut utf8, mut blocks) = (Utf8::new(bytes), 0);
            while let Some((block, next, has_mark)) = utf8.block::<N>(|byte| byte == b'!') {
                let at = blocks * N;
                assert_eq!(block, &bytes[at..at + N]);
                assert_eq!(next, &bytes[at + 1..at + 1 + N]);
                assert_eq!(has_mark, block.contains(&b'!'));
                blocks += 1;
            }
            assert_eq!(utf8.rest(), &bytes[blocks * N..]);
            let text = utf8.finish();
            assert_eq!(text, std::str::from_utf8(bytes).ok(), "{bytes:?}");
        };
        for len in (0..=4 * N + 3).step_by(EACH.min(17)) {
            let clean = vec![b'a'; len];
            of(&clean);
            for at in (0..len).step_by(EACH.min(13)) {
                for char in ["!", "é", "€", "😀"] {
                    // All of it, and each part of it that is no character.
                    for from in 0..char.len() {
                        for to in from + 1..=char.len() {
                            let mut bytes = clean.clone();
                            let there = &char.as_bytes()[from..to];
                            let end = len.min(at + there.len());
                            bytes[at..end].copy_from_slice(&there[..end - at]);
                            of(&bytes);
                            // With others that are right in another block.
                            bytes.extend("aaaé".repeat(N).bytes());
                            of(&bytes);
                        }
                    }
                }
            }
        }
        // There is none for bytes that nobody asked it about.
        assert_eq!(Utf8::unasked(b"text").finish(), None);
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

    type Skip = (&'static str, fn(&[u8]) -> Skipped);

    /// Those that this processor can run, also in Miri, the reference first.
    fn skips() -> Vec<Skip> {
        #[allow(unused_mut)]
        let mut skips: Vec<Skip> = vec![("each", skip_each), ("chosen", skip)];
        #[cfg(any(
            all(
                target_arch = "aarch64",
                target_feature = "neon",
                target_endian = "little"
            ),
            all(target_arch = "x86_64", target_feature = "sse2"),
        ))]
        skips.push(("baseline", |bytes| match bytes.len() {
            0..baseline::WIDTH => skip_each(bytes),
            _ => baseline::skip(bytes),
        }));
        #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
        {
            if std::arch::is_x86_feature_detected!("avx2") {
                skips.push(("avx2", |bytes| match bytes.len() {
                    0..avx2::WIDTH => skip(bytes),
                    // SAFETY: the processor has AVX2.
                    _ => unsafe { avx2::skip(bytes) },
                }));
            } else {
                eprintln!("no AVX2 here, so its kernel is not tested");
            }
        }
        skips
    }

    #[track_caller]
    fn check_skip(skips: &[Skip], bytes: &[u8], len: usize, is_ascii: bool) {
        for (name, skip) in skips {
            let expected = Skipped { len, is_ascii };
            assert_eq!(skip(bytes), expected, "{name}: {}", bytes.escape_ascii());
        }
    }

    #[test]
    fn a_string_is_skipped_at_every_length() {
        let skips = skips();
        // Those that are next to one that stops, or are one but for the high bit.
        let clean = [b'a', b' ', b'!', b'#', b'[', b']', 0x7f, b'\'', b'|'];
        let high = [0x80, 0x82, 0x9f, 0xa0, 0xa2, 0xdc, 0xff];
        for len in (0..=200).step_by(EACH) {
            for byte in clean {
                check_skip(&skips, &vec![byte; len], len, true);
            }
            for byte in high {
                check_skip(&skips, &vec![byte; len], len, len == 0);
            }
            for byte in (0..0x20).chain([b'"', b'\\']) {
                check_skip(&skips, &vec![byte; len], 0, true);
            }
        }
    }

    #[test]
    fn a_string_is_skipped_up_to_every_byte_at_every_place() {
        let skips = skips();
        let lens = [1, 15, 16, 17, 31, 32, 33, 64, 80, 95, 129, 200];
        // Miri takes minutes for all of them: it has the bytes on each side of what stops, at
        // places on each side of the edges of a vector.
        let bytes_of_miri = [0, 0x1f, 0x20, b'"', b'\\', 0x7f, 0x80, 0xff];
        let each_byte = |byte: &u8| !cfg!(miri) || bytes_of_miri.contains(byte);
        let each_at = |at: &usize, len: usize| {
            !cfg!(miri) || matches!(at % 16, 0 | 1 | 15) && (*at < 34 || *at + 18 > len)
        };
        for len in lens.into_iter().step_by(EACH.min(5)) {
            for at in (0..len).filter(|at| each_at(at, len)) {
                for byte in (0..=u8::MAX).filter(each_byte) {
                    let mut bytes = vec![b'a'; len];
                    bytes[at] = byte;
                    let stops = byte < 0x20 || byte == b'"' || byte == b'\\';
                    let skipped = if stops { at } else { len };
                    check_skip(&skips, &bytes, skipped, byte < 0x80);
                    // One that is not ASCII before it, and one after it.
                    for other in [0, at.saturating_sub(17), at + 1, len - 1] {
                        if other == at || other >= len {
                            continue;
                        }
                        bytes[other] = 0xa2;
                        let is_ascii = byte < 0x80 && other >= skipped;
                        check_skip(&skips, &bytes, skipped, is_ascii);
                        bytes[other] = b'a';
                    }
                }
            }
        }
    }

    #[test]
    fn text_goes_on_after_what_is_skipped() {
        for pieces in [
            ["abc", "é", "\"", "€"],
            ["é", "\n", "abcdefghijklmnopqrstuvwxyz", "\\é"],
            ["", "", "", ""],
        ] {
            let bytes = pieces.concat().into_bytes();
            let mut utf8 = Utf8::new(&bytes);
            let len = utf8.skip();
            assert_eq!(len, skip_each(&bytes).len);
            assert_eq!(utf8.rest(), &bytes[len..]);
            assert!(utf8.finish().is_some());
        }
        for bytes in [&b"ab\xc3\"\xa9"[..], b"\xff\"", b"\"\xa9"] {
            let mut utf8 = Utf8::new(bytes);
            utf8.skip();
            assert_eq!(utf8.finish(), None);
        }
    }

    /// Miri takes long for each, so it is given one of so many.
    const EACH: usize = if cfg!(miri) { 23 } else { 1 };

    #[test]
    fn every_length() {
        // Where another way to write begins or ends: with one byte, with numbers of four and
        // of eight, with a vector of each width, with two, with three, and with four.
        const EDGES: &[usize] = &[
            0, 1, 3, 4, 7, 8, 15, 16, 17, 31, 32, 33, 47, 48, 49, 63, 64, 65, 80, 127, 128, 129,
        ];

        let kernels = kernels();
        for len in (0..=200).filter(|len| !cfg!(miri) || EDGES.contains(len)) {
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

        // Where it is read and written does not depend on the byte, but for whether it has an
        // escape. Miri has two that have one, and two that do not.
        for char in chars.into_iter().step_by(if cfg!(miri) { 92 } else { 1 }) {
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
        // Four vectors of AVX2 at a time, twice.
        const LEN: usize = if cfg!(miri) { 256 } else { 64 * 1024 };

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
        // Which bytes they are is nothing to Miri, so it has two of each.
        let (each_fill, each_escape) = if cfg!(miri) { (4, 2) } else { (1, 1) };
        let fills = ["a", " ", "!", "]", "\u{89}", "\u{a2}", "\u{dc}"];
        let escapes = ["\0", "\u{1f}", "\"", "\\"];
        let kernels = kernels();
        for len in (0..40).step_by(EACH.min(13)) {
            for first in (0..=len).step_by(EACH.min(13)) {
                for second in (first..=len).step_by(EACH.min(13)) {
                    // `!` is next to a quote, and the others have bytes that are
                    // an escape but for the high bit.
                    for fill in fills.into_iter().step_by(each_fill) {
                        for escaped in escapes.into_iter().step_by(each_escape) {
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
        for capacity in (0..=expected.len()).step_by(if cfg!(miri) { 61 } else { 1 }) {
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
        // On either side of where other blocks are written.
        const EDGES: &[usize] = &[0, 1, 2, 3, 4, 7, 8, 15, 16, 17, 31, 32, 33, 70];
        for len in (0..=bytes.len()).filter(|len| !cfg!(miri) || EDGES.contains(len)) {
            // One is taken already, so with `len` there has to be more room.
            for capacity in (0..=len + 2).filter(|room| !cfg!(miri) || *room >= len) {
                let mut out = Vec::with_capacity(capacity);
                out.push(0);
                append(&mut out, &bytes[..len]);
                let expected: Vec<u8> = (0..=u8::try_from(len).unwrap()).collect();
                assert_eq!(out, expected);
            }
        }
    }

    /// All of the bytes are written, whatever room there is, and as many as asked for stay.
    #[test]
    fn the_start_of_some_bytes_is_appended() {
        for capacity in 0..=6 {
            for len in 0..=5 {
                let mut out = Vec::with_capacity(capacity);
                out.push(b'-');
                append_start(&mut out, b"abcd", len);
                append(&mut out, b"e");
                assert_eq!(out, [b"-", &b"abcd"[..len.min(4)], b"e"].concat());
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

    /// Prints bytes per second, the best of several runs, for strings one after the other.
    #[test]
    #[ignore = "measures time, which only means something in a release build"]
    fn speed_of_skip() {
        use std::{
            hint::black_box,
            time::{Duration, Instant},
        };

        let skips = skips();
        for lens in [1..=7, 8..=32, 40..=100, 256..=256, 1 << 20..=1 << 20] {
            let mut bytes = Vec::new();
            let mut state = 1_u32;
            while bytes.len() < 1 << 20 {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let len = lens.start() + (state >> 16) as usize % lens.clone().count();
                bytes.resize(bytes.len() + len, b'a');
                bytes.push(b'"');
            }
            let mut best = vec![Duration::MAX; skips.len()];
            for _ in 0..40 {
                for ((_, skip), best) in skips.iter().zip(&mut best) {
                    let start = Instant::now();
                    let mut rest = black_box(&bytes[..]);
                    while !rest.is_empty() {
                        rest = &rest[skip(rest).len + 1..];
                    }
                    *best = start.elapsed().min(*best);
                }
            }
            for ((name, _), best) in skips.iter().zip(best) {
                let speed = bytes.len() as f64 / best.as_secs_f64() / 1e9;
                println!("{lens:?} | {name:>8} | {speed:7.2} GB/s");
            }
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
