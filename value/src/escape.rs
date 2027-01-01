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
//! Numbers are written here as well, straight to where they go.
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

/// How long a string is once it is written.
pub(crate) fn string_len(value: &str) -> usize {
    let bytes = value.as_bytes();
    let clean = skip(bytes).len;
    let rest = bytes.get(clean..).unwrap_or_default().iter();
    // The highest byte is how many there are for one.
    let rest = rest.map(|byte| (WRITTEN[usize::from(*byte)] >> 56) as usize);
    clean + rest.sum::<usize>() + 2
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
            // SAFETY: there is room for `NARROW` bytes, which are more than `INTEGER`.
            Err(_) => unsafe { Put::Narrow(put_negative(value, self.to)) },
        }
    }

    #[inline(always)]
    fn uint(self, value: u64) -> Put {
        const { assert!(INTEGER <= NARROW) };
        // SAFETY: there is room for `NARROW` bytes, which are more than any of these write.
        unsafe {
            Put::Narrow(if value < 10 {
                self.to.write(b'0' + value as u8);
                self.to.add(1)
            } else if value < EIGHT_DIGITS {
                put_first(value as u32, self.to)
            } else {
                put_long(value, self.to)
            })
        }
    }

    #[inline(always)]
    fn float(self, value: f64) -> Put {
        if !value.is_finite() {
            return Put::None;
        }
        // SAFETY: there is room for `NARROW` bytes.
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

/// No integer has a text longer than this: 20 digits, or 19 with a sign.
const INTEGER: usize = 20;

/// The least number that has more than eight digits.
const EIGHT_DIGITS: u64 = 100_000_000;

/// The eight digits of a number below [`EIGHT_DIGITS`], with the zeros before it. The first
/// one is in the lowest byte, and each is from 0 to 9.
///
/// The number is taken apart into two of four digits, these into four of two, and these
/// into eight. Each time the parts are next to each other in the 64 bits, and the first of
/// two is taken off the second one as often as that has it, all in one multiplication.
#[inline(always)]
const fn eight_digits(value: u32) -> u64 {
    let first = (value / 10_000) as u64;
    let fours = ((value as u64) << 32).wrapping_sub(first * ((10_000 << 32) - 1));
    // What is divided is below 10,000, and then below 100, for which these are exact.
    let first = ((fours * 10_486) >> 20) & 0x0000_007f_0000_007f;
    let twos = (fours << 16).wrapping_sub(first * ((100 << 16) - 1));
    let first = ((twos * 103) >> 10) & 0x000f_000f_000f_000f;
    (twos << 8).wrapping_sub(first * ((10 << 8) - 1))
}

/// For the place of the highest bit of a number, what is to be added to the number so that
/// the upper half of the sum is how many digits it has.
///
/// If a power of ten is among the numbers with that bit, the sum gets there from this one on.
static LENGTHS: [u64; 32] = {
    let mut lengths = [0; 32];
    let mut bit = 0;
    while bit < 32 {
        let (mut len, mut next) = (1, 10_u64);
        while next <= 1 << bit {
            len += 1;
            next *= 10;
        }
        lengths[bit] = if next < 2 << bit {
            ((len + 1) << 32) - next
        } else {
            len << 32
        };
        bit += 1;
    }
    lengths
};

/// How many digits a number has. Where the next text goes waits for this, so it does not
/// come from the digits, which take longer to make.
#[inline(always)]
fn length(value: u32) -> u32 {
    ((u64::from(value) + LENGTHS[(value | 1).ilog2() as usize]) >> 32) as u32
}

/// What makes the text of eight digits.
const ZEROS: u64 = u64::from_le_bytes([b'0'; 8]);

/// Writes a number below [`EIGHT_DIGITS`], and returns where its text ends.
///
/// # Safety
///
/// Eight bytes must be writable at `to`. Not all of them may count.
#[inline(always)]
unsafe fn put_first(value: u32, to: *mut u8) -> *mut u8 {
    let len = length(value);
    // The zeros before the first digit that counts are shifted out.
    let text = (eight_digits(value) | ZEROS).wrapping_shr(64 - 8 * len);
    // SAFETY: that of the caller. No more than eight bytes count.
    unsafe {
        to.cast::<[u8; 8]>().write(text.to_le_bytes());
        to.add(len as usize)
    }
}

/// Writes a number of [`EIGHT_DIGITS`] or more, and returns where its text ends.
///
/// # Safety
///
/// As many bytes as the number has digits, and at least 16, must be writable at `to`.
#[inline(never)]
unsafe fn put_long(value: u64, to: *mut u8) -> *mut u8 {
    #[cfg(all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ))]
    // SAFETY: that of the caller.
    unsafe {
        neon::put_long(value, to)
    }
    #[cfg(not(all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    )))]
    // SAFETY: that of the caller.
    unsafe {
        put_eights(value, to)
    }
}

/// The same, eight digits at a time.
///
/// # Safety
///
/// As above.
#[cfg(any(
    test,
    not(all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ))
))]
#[inline(always)]
unsafe fn put_eights(value: u64, to: *mut u8) -> *mut u8 {
    let (high, last) = (value / EIGHT_DIGITS, value % EIGHT_DIGITS);
    // SAFETY: that of the caller. `put_first` writes eight bytes, of which at least one
    // counts, and at least eight digits come after these. So nothing is written after the
    // last digit.
    unsafe {
        let mut to = to;
        if high < EIGHT_DIGITS {
            to = put_first(high as u32, to);
        } else {
            to = put_first((high / EIGHT_DIGITS) as u32, to);
            to = put_eight((high % EIGHT_DIGITS) as u32, to);
        }
        put_eight(last as u32, to)
    }
}

/// Writes all eight digits of a number below [`EIGHT_DIGITS`], and returns where they end.
///
/// # Safety
///
/// Eight bytes must be writable at `to`.
#[cfg(any(
    test,
    not(all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ))
))]
#[inline(always)]
unsafe fn put_eight(value: u32, to: *mut u8) -> *mut u8 {
    // SAFETY: that of the caller.
    unsafe {
        to.cast::<[u8; 8]>()
            .write((eight_digits(value) | ZEROS).to_le_bytes());
        to.add(8)
    }
}

/// Writes a number below zero, and returns where its text ends.
///
/// # Safety
///
/// [`INTEGER`] bytes must be writable at `to`.
#[inline(never)]
unsafe fn put_negative(value: i64, to: *mut u8) -> *mut u8 {
    // There is one for each number, also for the lowest one.
    let value = value.unsigned_abs();
    // SAFETY: that of the caller. After the sign there are 19 bytes, and the number has no
    // more digits than that.
    unsafe {
        to.write(b'-');
        let to = to.add(1);
        if value < EIGHT_DIGITS {
            put_first(value as u32, to)
        } else {
            put_long(value, to)
        }
    }
}

/// Appends an integer.
#[inline]
pub(crate) fn append_uint(out: &mut Vec<u8>, value: u64) {
    if value < 10 {
        out.push(b'0' + value as u8);
        return;
    }
    if value < 10_000 {
        let (text, len) = crate::json::few_digits(value as u32);
        append_start(out, &text, len);
        return;
    }
    let is_long = value >= EIGHT_DIGITS;
    out.reserve(if is_long { INTEGER } else { 8 });
    // SAFETY: there is room for what each of them writes, and what is before the end that
    // it returns is written.
    unsafe {
        let to = out.as_mut_ptr().add(out.len());
        let end = if is_long {
            put_long(value, to)
        } else {
            put_first(value as u32, to)
        };
        out.set_len(end.offset_from_unsigned(out.as_ptr()));
    }
}

/// Appends an integer below zero.
pub(crate) fn append_negative(out: &mut Vec<u8>, value: i64) {
    out.reserve(INTEGER);
    // SAFETY: there is room for it, and what is before the end is written.
    unsafe {
        let end = put_negative(value, out.as_mut_ptr().add(out.len()));
        out.set_len(end.offset_from_unsigned(out.as_ptr()));
    }
}

/// So many integers of a list are written at once.
pub(crate) const INTEGERS: usize = 8;

/// What they take at most, with a comma before each.
const INTEGERS_ROOM: usize = INTEGERS * (1 + INTEGER);

/// Appends integers with a comma before each, or nothing if there may not be the room for
/// them, and says which. As in [`append_narrow`], it makes none.
#[inline(never)]
pub(crate) fn append_integers(out: &mut Vec<u8>, values: &[i64; INTEGERS]) -> bool {
    if out.capacity() - out.len() < INTEGERS_ROOM {
        return false;
    }
    // SAFETY: there is room for `INTEGERS_ROOM` bytes, and all before the end that comes
    // back are written.
    unsafe {
        let to = out.as_mut_ptr().add(out.len());
        #[cfg(all(
            target_arch = "aarch64",
            target_feature = "neon",
            target_endian = "little"
        ))]
        let end = neon::put_integers(values, to);
        #[cfg(not(all(
            target_arch = "aarch64",
            target_feature = "neon",
            target_endian = "little"
        )))]
        let end = put_each(values, to);
        out.set_len(end.offset_from_unsigned(out.as_ptr()));
    }
    true
}

/// Writes integers with a comma before each, one after the other, and returns where the text
/// ends.
///
/// # Safety
///
/// [`INTEGERS_ROOM`] bytes must be writable at `to`.
#[cfg(any(
    test,
    not(all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ))
))]
unsafe fn put_each(values: &[i64; INTEGERS], mut to: *mut u8) -> *mut u8 {
    for value in values {
        let (is_negative, value) = (*value < 0, value.unsigned_abs());
        // SAFETY: that of the caller, as each takes no more than a comma and `INTEGER` bytes.
        unsafe {
            to.cast::<[u8; 2]>().write(*b",-");
            to = to.add(1 + usize::from(is_negative));
            to = if value < EIGHT_DIGITS {
                put_first(value as u32, to)
            } else {
                put_eights(value, to)
            };
        }
    }
    to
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
        uint8x16_t, uint32x2_t, uint32x4_t, vabsq_s64, vaddq_u32, vceqq_u8, vcgeq_u32, vcleq_s8,
        vcltq_u8, vcombine_u8, vcombine_u32, vcreate_u8, vcreate_u32, vdup_n_u8, vdupq_n_s8,
        vdupq_n_u8, vdupq_n_u16, vdupq_n_u32, veorq_u8, vget_high_u8, vget_high_u32, vget_lane_u64,
        vget_low_u8, vget_low_u32, vgetq_lane_u32, vld1q_s64, vld1q_u8, vmaxq_u32, vmaxvq_u32,
        vmls_n_u32, vmlsq_n_u32, vmlsq_u16, vmlsq_u32, vmull_high_n_u32, vmull_n_u32, vmulq_n_u16,
        vmulq_n_u32, vnegq_s32, vorrq_u8, vreinterpret_u64_u8, vreinterpretq_s8_u8,
        vreinterpretq_s16_u32, vreinterpretq_s32_u32, vreinterpretq_u8_u16, vreinterpretq_u8_u64,
        vreinterpretq_u16_u8, vreinterpretq_u16_u32, vreinterpretq_u32_s16, vreinterpretq_u32_u64,
        vreinterpretq_u64_s32, vreinterpretq_u64_s64, vreinterpretq_u64_u8, vreinterpretq_u64_u32,
        vshlq_n_u16, vshlq_n_u32, vshlq_n_u64, vshr_n_u32, vshrn_n_u16, vshrn_n_u64, vshrq_n_u16,
        vshrq_n_u32, vsraq_n_u64, vst1q_u8, vuzp2q_u32, vzip1_u32, vzip1q_u32, vzip1q_u64,
        vzip2_u32, vzip2q_u32, vzip2q_u64,
    };

    #[cfg(not(miri))]
    use core::arch::aarch64::{vqdmulhq_n_s16, vqmovn_u64, vqtbl1q_u8};
    #[cfg(miri)]
    use without_instructions::{vqdmulhq_n_s16, vqmovn_u64, vqtbl1q_u8};

    use super::{EIGHT_DIGITS, INTEGERS, length, put_first};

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

    /// From one of these on, 16 of them take the bytes from that one on to the start of a
    /// vector.
    static FROM: [u8; 32] = {
        let mut from = [0xff; 32];
        let mut at = 0;
        while at < 16 {
            from[at] = at as u8;
            at += 1;
        }
        from
    };

    /// The digits of numbers below 10,000, four of each, as `eight_digits` has them.
    #[inline(always)]
    fn digits_of_fours(fours: uint32x4_t) -> uint8x16_t {
        // SAFETY: as for `found`.
        unsafe {
            // Twice the product is what this has the upper half of, so it is a shift by 19.
            let first = vqdmulhq_n_s16(vreinterpretq_s16_u32(fours), 5_243);
            let first = vshrq_n_u32::<4>(vreinterpretq_u32_s16(first));
            let twos = vmlsq_u32(
                vshlq_n_u32::<16>(fours),
                first,
                vdupq_n_u32((100 << 16) - 1),
            );
            let twos = vreinterpretq_u16_u32(twos);
            let first = vshrq_n_u16::<10>(vmulq_n_u16(twos, 103));
            let digits = vmlsq_u16(vshlq_n_u16::<8>(twos), first, vdupq_n_u16((10 << 8) - 1));
            vreinterpretq_u8_u16(digits)
        }
    }

    /// Two numbers below [`EIGHT_DIGITS`], each as two below 10,000.
    #[inline(always)]
    fn fours_of(values: uint32x2_t) -> uint32x4_t {
        // SAFETY: as for `found`.
        unsafe {
            // The division by 10,000 that is exact for each of 32 bits.
            let first = vshrn_n_u64::<32>(vmull_n_u32(values, 0xd1b7_1759));
            let first = vshr_n_u32::<13>(first);
            let last = vmls_n_u32(values, first, 10_000);
            vcombine_u32(vzip1_u32(first, last), vzip2_u32(first, last))
        }
    }

    /// Writes a number, 16 digits at once, and returns where its text ends.
    ///
    /// # Safety
    ///
    /// As many bytes as the number has digits, and at least 16, must be writable at `to`.
    #[inline(always)]
    pub(super) unsafe fn put_long(value: u64, to: *mut u8) -> *mut u8 {
        const ALL: u64 = EIGHT_DIGITS * EIGHT_DIGITS;

        // SAFETY: that of the caller. If there are more than 16 digits, `put_first` writes
        // eight bytes, of which at least one counts, and 16 digits come after these.
        // Otherwise there are 16 bytes to write, and from 1 to 16 digits.
        unsafe {
            let (mut to, mut rest) = (to, value);
            let all = value >= ALL;
            if all {
                to = put_first((value / ALL) as u32, to);
                rest = value % ALL;
            }
            let (high, low) = (rest / EIGHT_DIGITS, rest % EIGHT_DIGITS);
            let digits = digits_of_fours(fours_of(vcreate_u32(high | low << 32)));
            if all {
                vst1q_u8(to, vorrq_u8(digits, vdupq_n_u8(b'0')));
                return to.add(16);
            }
            // There may be nothing in the first half for one of a list.
            let len = if high == 0 {
                length(low as u32)
            } else {
                8 + length(high as u32)
            };
            put_last(digits, len, to)
        }
    }

    /// Writes the last `len` of 16 digits, and returns where they end.
    ///
    /// # Safety
    ///
    /// `len` is from 1 to 16, and 16 bytes must be writable at `to`.
    #[inline(always)]
    unsafe fn put_last(digits: uint8x16_t, len: u32, to: *mut u8) -> *mut u8 {
        // SAFETY: that of the caller, so no more than 15 bytes of `FROM` are skipped, and 16
        // are after these.
        unsafe {
            let text = vorrq_u8(digits, vdupq_n_u8(b'0'));
            let from = vld1q_u8(FROM.as_ptr().add(16 - len as usize));
            vst1q_u8(to, vqtbl1q_u8(text, from));
            to.add(len as usize)
        }
    }

    /// Of the eight digits of two numbers and commas after them, those that count and a comma
    /// before each number. The place is four times how many digits the first one has, and how
    /// many the second one has, both without the last digit.
    static PAIRS: [[u8; 16]; 16] = {
        let mut pairs = [[0xff; 16]; 16];
        let mut pair = 0;
        while pair < 16 {
            let mut to = 0;
            let mut number = 0;
            while number < 2 {
                pairs[pair][to] = 8;
                to += 1;
                let more = if number == 0 { pair / 4 } else { pair % 4 };
                let mut digit = 3 - more;
                while digit < 4 {
                    pairs[pair][to] = (4 * number + digit) as u8;
                    to += 1;
                    digit += 1;
                }
                number += 1;
            }
            pair += 1;
        }
        pairs
    };

    /// See [`super::put_each`]. If all are below 10,000, two are written at once. Otherwise
    /// the digits of four are made at once if they have ten or fewer.
    ///
    /// # Safety
    ///
    /// [`INTEGERS_ROOM`](super::INTEGERS_ROOM) bytes must be writable at `to`.
    #[inline(always)]
    pub(super) unsafe fn put_integers(values: &[i64; INTEGERS], mut to: *mut u8) -> *mut u8 {
        // SAFETY: that of the caller. All eight values are read, two at a time. Whatever they
        // are, each moves `to` by no more than a comma and `INTEGER` bytes, so there is that
        // much for each of them. This is a comma, a sign and 19 bytes, which are enough for the
        // digits of one alone. Eight that are small take 40 bytes and those after the last one.
        unsafe {
            let load = |at: usize| vld1q_s64(values.as_ptr().add(2 * at));
            let signed = [load(0), load(1), load(2), load(3)];
            // What does not fit is the greatest number then, as one below zero is.
            let narrow = |low, high| vcombine_u32(vqmovn_u64(low), vqmovn_u64(high));
            let [a, b, c, d] = signed.map(|two| vreinterpretq_u64_s64(two));
            let halves = [narrow(a, b), narrow(c, d)];
            if vmaxvq_u32(vmaxq_u32(halves[0], halves[1])) < 10_000 {
                for half in halves {
                    to = put_small(half, to);
                }
                return to;
            }
            let [a, b, c, d] = signed.map(|two| vreinterpretq_u64_s64(vabsq_s64(two)));
            let halves = [narrow(a, b), narrow(c, d)];
            if vmaxvq_u32(vmaxq_u32(halves[0], halves[1])) < u32::MAX {
                let (first, last) = values.split_at(4);
                to = put_four(first, halves[0], to);
                return put_four(last, halves[1], to);
            }
            for value in values {
                to = put_long(value.unsigned_abs(), put_sign(*value, to));
            }
            to
        }
    }

    /// Writes a comma, and a sign if there is one, and returns where the digits go.
    ///
    /// # Safety
    ///
    /// Two bytes must be writable at `to`.
    #[inline(always)]
    unsafe fn put_sign(value: i64, to: *mut u8) -> *mut u8 {
        // SAFETY: that of the caller.
        unsafe {
            to.cast::<[u8; 2]>().write(*b",-");
            to.add(1 + usize::from(value < 0))
        }
    }

    /// Writes numbers below 10,000 with a comma before each.
    ///
    /// # Safety
    ///
    /// 26 bytes must be writable at `to`.
    #[inline(always)]
    unsafe fn put_small(values: uint32x4_t, to: *mut u8) -> *mut u8 {
        // SAFETY: that of the caller, as two take ten bytes at most, and 16 are written.
        unsafe {
            let text = vorrq_u8(digits_of_fours(values), vdupq_n_u8(b'0'));
            // Each of these is all bits, which is one less than zero.
            let from = |least| vcgeq_u32(values, vdupq_n_u32(least));
            let more = vaddq_u32(vaddq_u32(from(10), from(100)), from(1_000));
            let more = vreinterpretq_u64_s32(vnegq_s32(vreinterpretq_s32_u32(more)));
            let pairs = vreinterpretq_u32_u64(vsraq_n_u64::<32>(vshlq_n_u64::<2>(more), more));
            let commas = vdup_n_u8(b',');
            let put = |text, pair: u32, to: *mut u8| {
                let pair = pair as usize % PAIRS.len();
                let order = vld1q_u8(PAIRS[pair].as_ptr());
                vst1q_u8(to, vqtbl1q_u8(vcombine_u8(text, commas), order));
                to.add(4 + pair / 4 + pair % 4)
            };
            let to = put(vget_low_u8(text), vgetq_lane_u32::<0>(pairs), to);
            put(vget_high_u8(text), vgetq_lane_u32::<2>(pairs), to)
        }
    }

    /// What three instructions do, for Miri, which is not known to have them. What it checks
    /// is the memory that the kernels use, and that is the same.
    #[cfg(miri)]
    mod without_instructions {
        use core::{
            arch::aarch64::{int16x8_t, uint8x16_t, uint32x2_t, uint64x2_t},
            array::from_fn,
            mem::transmute,
        };

        pub(super) fn vqmovn_u64(values: uint64x2_t) -> uint32x2_t {
            // SAFETY: a vector is as many numbers of its size, and any bits are one of these.
            unsafe {
                let values: [u64; 2] = transmute(values);
                transmute(values.map(|value| u32::try_from(value).unwrap_or(u32::MAX)))
            }
        }

        pub(super) fn vqtbl1q_u8(table: uint8x16_t, places: uint8x16_t) -> uint8x16_t {
            // SAFETY: as above.
            unsafe {
                let (table, places): ([u8; 16], [u8; 16]) = (transmute(table), transmute(places));
                let at = |index: usize| table.get(usize::from(places[index])).copied();
                transmute(from_fn::<u8, 16, _>(|index| at(index).unwrap_or(0)))
            }
        }

        pub(super) fn vqdmulhq_n_s16(values: int16x8_t, by: i16) -> int16x8_t {
            // SAFETY: as above.
            unsafe {
                let values: [i16; 8] = transmute(values);
                let twice = |value: i16| (2 * i64::from(value) * i64::from(by)) >> 16;
                transmute(values.map(|value| i16::try_from(twice(value)).unwrap_or(i16::MAX)))
            }
        }
    }

    /// Writes four integers with a comma before each. The `sizes` are what they are without
    /// their signs.
    ///
    /// # Safety
    ///
    /// For each a comma and [`INTEGER`](super::INTEGER) bytes must be writable at `to`.
    #[inline(always)]
    unsafe fn put_four(values: &[i64], sizes: uint32x4_t, mut to: *mut u8) -> *mut u8 {
        // SAFETY: that of the caller, as there are no more than ten digits, and 16 bytes are
        // written for them.
        unsafe {
            // The division by 100,000,000 that is exact for each of 32 bits.
            const EIGHTH: u32 = 0x55e6_3b89;
            let first = vuzp2q_u32(
                vreinterpretq_u32_u64(vmull_n_u32(vget_low_u32(sizes), EIGHTH)),
                vreinterpretq_u32_u64(vmull_high_n_u32(sizes, EIGHTH)),
            );
            let first = vshrq_n_u32::<25>(first);
            let last = vmlsq_n_u32(sizes, first, EIGHT_DIGITS as u32);
            // The two digits before the last eight ones, in the upper two bytes.
            let tens = vshrq_n_u32::<10>(vmulq_n_u32(first, 103));
            let two = vmlsq_n_u32(vshlq_n_u32::<24>(first), tens, (10 << 24) - (1 << 16));
            let zero = vdupq_n_u32(0);
            let eight = |values| vreinterpretq_u64_u8(digits_of_fours(fours_of(values)));
            let pairs = [
                (vzip1q_u32(zero, two), eight(vget_low_u32(last))),
                (vzip2q_u32(zero, two), eight(vget_high_u32(last))),
            ];
            for (values, (two, eight)) in values.chunks_exact(2).zip(pairs) {
                let two = vreinterpretq_u64_u32(two);
                let digits = [vzip1q_u64(two, eight), vzip2q_u64(two, eight)];
                for (value, digits) in values.iter().zip(digits) {
                    let len = length(value.unsigned_abs() as u32);
                    let digits = vreinterpretq_u8_u64(digits);
                    to = put_last(digits, len, put_sign(*value, to));
                }
            }
            to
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
                // Miri takes long, so only the first and the last ones there.
                if cfg!(miri) && !matches!(count, 1 | 2 | 16 | 17) {
                    continue;
                }
                for place in 0..count {
                    if cfg!(miri) && place > 1 && place + 2 < count {
                        continue;
                    }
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

    /// The text of an integer, from what writes the long ones here, and from the one that they
    /// are held against. Both are given the room that they ask for, with something after it.
    fn long_texts(value: u64) -> [String; 2] {
        let write = |put: unsafe fn(u64, *mut u8) -> *mut u8| {
            let mut out = [b'-'; INTEGER + 8];
            // SAFETY: there is room for `INTEGER` bytes, and no number has more digits.
            let len = unsafe {
                let to = out.as_mut_ptr();
                put(value, to).offset_from_unsigned(to)
            };
            assert_eq!(out[INTEGER..], [b'-'; 8], "{value}");
            std::str::from_utf8(&out[..len]).unwrap().to_owned()
        };
        if value < EIGHT_DIGITS {
            let first = |value, to| {
                // SAFETY: there are more than eight bytes.
                unsafe { put_first(value as u32, to) }
            };
            return [write(first), write(first)];
        }
        [write(put_long), write(put_eights)]
    }

    #[track_caller]
    fn check_integer(value: u64, text: &str) {
        for written in long_texts(value) {
            assert_eq!(written, text);
        }
        let mut out = Vec::new();
        append_uint(&mut out, value);
        assert_eq!(out, text.as_bytes());

        let check = |value: Value<'_>, text: &str| {
            let mut out = Vec::with_capacity(8 + NARROW);
            assert_eq!(append_narrow(&mut out, 1, &mut Values(&[value])), 1);
            assert_eq!(out, format!(",k:{text}").as_bytes());
        };
        check(Value::UInt(value), text);
        if let Ok(value) = i64::try_from(value) {
            check(Value::Int(value), text);
        }
        if value > 0
            && let Some(value) = 0_i64.checked_sub_unsigned(value)
        {
            let text = format!("-{text}");
            check(Value::Int(value), &text);
            let mut out = Vec::new();
            append_negative(&mut out, value);
            assert_eq!(out, text.as_bytes());
        }
    }

    /// Eight of a list, from what writes them here and from the one that it is held against,
    /// into the least room that they ask for.
    #[track_caller]
    fn check_integers(values: [i64; INTEGERS]) {
        let text: String = values.iter().map(|value| format!(",{value}")).collect();
        let mut out = Vec::with_capacity(INTEGERS_ROOM);
        assert!(append_integers(&mut out, &values));
        assert_eq!(std::str::from_utf8(&out).unwrap(), text);

        let mut out = [b'x'; INTEGERS_ROOM];
        // SAFETY: there is the room.
        let len = unsafe {
            let to = out.as_mut_ptr();
            put_each(&values, to).offset_from_unsigned(to)
        };
        assert_eq!(std::str::from_utf8(&out[..len]).unwrap(), text);
    }

    #[test]
    fn lists_of_integers() {
        for (values, text) in [
            ([0; INTEGERS], ",0,0,0,0,0,0,0,0"),
            (
                [0, 9, 10, 99, 100, 999, 1_000, 9_999],
                ",0,9,10,99,100,999,1000,9999",
            ),
            (
                [
                    -1,
                    10_000,
                    99_999_999,
                    100_000_000,
                    4_294_967_294,
                    0,
                    -10,
                    -4_294_967_294,
                ],
                ",-1,10000,99999999,100000000,4294967294,0,-10,-4294967294",
            ),
            (
                [
                    i64::MIN,
                    i64::MAX,
                    0,
                    -1,
                    4_294_967_295,
                    4_294_967_296,
                    99_999_999,
                    7,
                ],
                ",-9223372036854775808,9223372036854775807,0,-1,4294967295,4294967296,99999999,7",
            ),
            (
                [i64::MIN; INTEGERS],
                &",-9223372036854775808".repeat(INTEGERS),
            ),
        ] {
            let mut out = b"[1".to_vec();
            out.reserve(INTEGERS_ROOM);
            assert!(append_integers(&mut out, &values));
            assert_eq!(String::from_utf8(out).unwrap(), format!("[1{text}"));
            check_integers(values);
        }
    }

    /// One of any length at each place, among others of any kind.
    #[test]
    fn lists_of_integers_with_one_of_each_length() {
        for power in (0..19).filter(|power| !cfg!(miri) || [1, 4, 8, 18].contains(power)) {
            let least = 10_i64.pow(power);
            for value in [least - 1, least, -least, 1 - least] {
                for others in [7, -3, 123_456_789, 0, 42, 9_999, 10_000, i64::MAX]
                    .into_iter()
                    .take(if cfg!(miri) { 3 } else { 8 })
                {
                    for place in (0..INTEGERS).step_by(if cfg!(miri) { 7 } else { 1 }) {
                        let mut values = [others; INTEGERS];
                        values[place] = value;
                        check_integers(values);
                    }
                }
            }
        }
    }

    /// Each two lengths next to each other, at both places of a vector.
    #[test]
    fn lists_of_small_integers() {
        let some = [0, 9, 10, 57, 99, 100, 808, 999, 1_000, 6_050, 9_999];
        for first in some {
            for second in some {
                check_integers([first, second, second, first, first, first, second, second]);
            }
        }
    }

    #[test]
    fn a_list_of_integers_asks_for_no_room() {
        for room in 0..INTEGERS_ROOM {
            let mut out = Vec::with_capacity(room);
            let capacity = out.capacity();
            let has_room = capacity >= INTEGERS_ROOM;
            assert_eq!(append_integers(&mut out, &[5; INTEGERS]), has_room);
            assert_eq!(out.len(), if has_room { 16 } else { 0 });
            assert_eq!(out.capacity(), capacity);
        }
    }

    #[test]
    fn integers_at_the_bounds() {
        for (value, text) in [
            (0, "0"),
            (1, "1"),
            (9, "9"),
            (10, "10"),
            (99, "99"),
            (100, "100"),
            (999, "999"),
            (1_000, "1000"),
            (9_999, "9999"),
            (10_000, "10000"),
            (99_999, "99999"),
            (100_000, "100000"),
            (99_999_999, "99999999"),
            (100_000_000, "100000000"),
            (4_294_967_295, "4294967295"),
            (4_294_967_296, "4294967296"),
            (9_999_999_999_999_999, "9999999999999999"),
            (10_000_000_000_000_000, "10000000000000000"),
            (i64::MAX as u64, "9223372036854775807"),
            // Below zero, that of the lowest one.
            (1 << 63, "9223372036854775808"),
            (10_000_000_000_000_000_000, "10000000000000000000"),
            (u64::MAX, "18446744073709551615"),
        ] {
            check_integer(value, text);
        }
    }

    /// The standard library says what the text is. Nothing here writes integers with it.
    #[test]
    fn integers_of_each_length() {
        for power in 0..20 {
            let least = 10_u64.pow(power);
            for value in [
                least - 1,
                least,
                least + 1,
                // Each digit is another one, and there are zeros after the first one.
                12_345_678_901_234_567_890 / 10_u64.pow(19 - power),
                least + least / 100,
            ] {
                check_integer(value, &value.to_string());
            }
        }
        for bit in 0..64 {
            for value in [(1 << bit) - 1, 1 << bit] {
                check_integer(value, &value.to_string());
            }
        }
    }

    /// All that four digits can be, in each four of the digits.
    #[test]
    fn integers_with_all_fours() {
        for four in (0..10_000).step_by(if cfg!(miri) { 997 } else { 1 }) {
            let other = 9_999 - four;
            for value in [
                four * 10_000 + other,
                (four * 10_000 + other) * EIGHT_DIGITS + other * 10_000 + four,
                (1_000 * EIGHT_DIGITS + four * 10_000 + other) * EIGHT_DIGITS + other,
            ] {
                let text = value.to_string();
                assert_eq!(long_texts(value), [text.clone(), text]);
            }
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
        #[cfg(all(feature = "sonic-rs", not(target_arch = "x86")))]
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
