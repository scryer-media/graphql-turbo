//! Writes strings as JSON.
//!
//! Every string of a response goes through here, and most have nothing to
//! escape. A string is copied a vector at a time while it is looked at, so the
//! common case costs little more than the copy. Where a vector has an escape, the
//! bytes from there on are written through a table, without a branch for each.
//!
//! The text is what `serde_json` writes.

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
            if avx512::is_available() {
                // SAFETY: the processor has AVX-512BW, which is all that the
                // function asks.
                unsafe { avx512::write(out, value.as_bytes()) };
                return;
            }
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
    const ONES: u64 = 0x0101_0101_0101_0101;

    /// Whether one of eight bytes needs an escape.
    #[inline(always)]
    fn has_escape(word: u64) -> bool {
        let quote = word ^ (ONES * b'"' as u64);
        let backslash = word ^ (ONES * b'\\' as u64);
        // Sets the high bit of each byte below 0x20, or equal to one of the
        // two. A borrow can set it wrongly too, but only after such a byte.
        let found = (word.wrapping_sub(ONES * 0x20) & !word)
            | (quote.wrapping_sub(ONES) & !quote)
            | (backslash.wrapping_sub(ONES) & !backslash);
        found & (ONES * 0x80) != 0
    }

    let len = bytes.len();
    assert!(len < 16);
    // For all of them escaped. The quotes come to two, and two bytes are written
    // after the last one that do not count.
    out.reserve(6 * len + 4);
    // SAFETY: the bytes written go up to `len` after the first quote, or if they
    // are written each on its own up to `6 * len + 2`, and there is room for
    // these and a quote on both sides. All of them are written, as the two
    // numbers cover `len` bytes, or three single ones do.
    unsafe {
        let start = out.as_mut_ptr().add(out.len());
        start.write(b'"');
        let to = start.add(1);
        let has_escape =
            if let (Some(first), Some(last)) = (bytes.first_chunk(), bytes.last_chunk()) {
                to.cast::<[u8; 8]>().write(*first);
                to.add(len - 8).cast::<[u8; 8]>().write(*last);
                has_escape(u64::from_le_bytes(*first)) | has_escape(u64::from_le_bytes(*last))
            } else if let (Some(first), Some(last)) = (bytes.first_chunk(), bytes.last_chunk()) {
                to.cast::<[u8; 4]>().write(*first);
                to.add(len - 4).cast::<[u8; 4]>().write(*last);
                let (first, last) = (u32::from_le_bytes(*first), u32::from_le_bytes(*last));
                has_escape(u64::from(first) | u64::from(last) << 32)
            } else if let (Some(&first), Some(&middle), Some(&last)) =
                (bytes.first(), bytes.get(len / 2), bytes.last())
            {
                to.write(first);
                to.add(len / 2).write(middle);
                to.add(len - 1).write(last);
                // The other bytes are clean ones.
                has_escape(u64::from_le_bytes([
                    first, middle, last, b'a', b'a', b'a', b'a', b'a',
                ]))
            } else {
                false
            };
        let to = if has_escape {
            write_each(bytes.as_ptr(), len, to)
        } else {
            to.add(len)
        };
        to.write(b'"');
        out.set_len(to.add(1).offset_from_unsigned(out.as_ptr()));
    }
}

/// Appends bytes as they are. Most of what a response has between its strings is
/// a few bytes long, for which a call of `memcpy` takes longer than the copy.
#[inline]
pub(crate) fn append(out: &mut Vec<u8>, bytes: &[u8]) {
    let len = bytes.len();
    if len < 4 || len > 32 {
        out.extend_from_slice(bytes);
        return;
    }
    out.reserve(len);
    // SAFETY: there is room for `len` bytes. Each block is from inside `bytes`
    // and goes to the same place after the end of `out`, and the first and the
    // last of them cover all of the bytes, as they are at least half as long.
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
        }
        out.set_len(out.len() + len);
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
            assert!(len >= $width && len <= 2 * $width);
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
        uint8x16_t, vceqq_u8, vcltq_u8, vdupq_n_u8, vget_lane_u64, vld1q_u8, vorrq_u8,
        vreinterpret_u64_u8, vreinterpretq_u16_u8, vshrn_n_u16, vst1q_u8,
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
        _mm_set1_epi8, _mm_storeu_si128,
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

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
mod avx512 {
    use core::arch::x86_64::{
        __m512i, _mm512_cmpeq_epu8_mask, _mm512_cmplt_epu8_mask, _mm512_loadu_epi8,
        _mm512_mask_storeu_epi8, _mm512_maskz_loadu_epi8, _mm512_set1_epi8, _mm512_storeu_epi8,
    };

    use super::{DENSE, FEW, SPARE, WRITTEN, grow, write_each};

    const WIDTH: usize = 64;

    /// From how many bytes on it pays to write at addresses that are a multiple
    /// of the width. Every other write would be to two cache lines.
    const LONG: usize = 512;

    /// Whether to use this module.
    ///
    /// It needs only AVX-512BW. VBMI2 leaves out the processors before Ice Lake,
    /// which lower their clock when they use vectors of this size, so that a few
    /// short strings could slow down everything else.
    #[inline]
    pub(super) fn is_available() -> bool {
        std::arch::is_x86_feature_detected!("avx512bw")
            && std::arch::is_x86_feature_detected!("avx512vbmi2")
    }

    /// The last bytes, of any number, are read and written with a mask, so there
    /// is no other way for what does not fill a vector.
    #[target_feature(enable = "avx512bw")]
    pub(super) fn write(out: &mut Vec<u8>, bytes: &[u8]) {
        let len = bytes.len();
        out.reserve(len + SPARE + 1);
        // SAFETY: `at` is at most `len`. Before each vector there is room at `to`
        // for the `len - at` bytes left and the quote, and before any escape is
        // written, for `SPARE` more than the bytes left, which covers the up to
        // `DENSE` or `FEW` escapes that follow. `copy` is told how many bytes are
        // left where it reads.
        unsafe {
            let from = bytes.as_ptr();
            let mut end = out.as_mut_ptr().add(out.capacity());
            let mut to = out.as_mut_ptr().add(out.len());
            to.write(b'"');
            to = to.add(1);
            let mut at = 0;
            while at < len {
                let left = len - at;
                let mut mask = copy(from.add(at), to, left);
                if mask == 0 {
                    // Some bytes are copied twice for the later writes to be to
                    // one cache line each.
                    let clean = match to.align_offset(WIDTH) {
                        first @ 1..WIDTH if at == 0 && len >= LONG => first,
                        _ => WIDTH.min(left),
                    };
                    at += clean;
                    to = to.add(clean);
                    continue;
                }
                if end.offset_from_unsigned(to) < left + SPARE {
                    to = grow(out, to, left + SPARE);
                    end = out.as_mut_ptr().add(out.capacity());
                    copy(from.add(at), to, left);
                }
                if mask.count_ones() > FEW {
                    let dense = DENSE.min(left);
                    to = write_each(from.add(at), dense, to);
                    at += dense;
                    continue;
                }
                // The bytes after each escape are written again, behind it.
                let mut done = 0;
                while mask != 0 {
                    let next = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    to = to.add(next - done);
                    let written = WRITTEN[usize::from(*from.add(at + next))];
                    to.cast::<[u8; 8]>().write(written.to_le_bytes());
                    to = to.add((written >> 56) as usize);
                    done = next + 1;
                    copy(from.add(at + done), to, left - done);
                }
                let vector = WIDTH.min(left);
                at += vector;
                to = to.add(vector - done);
            }
            to.write(b'"');
            out.set_len(to.add(1).offset_from_unsigned(out.as_ptr()));
        }
    }

    /// Copies up to 64 of the `left` bytes, and returns which of them need an
    /// escape, one bit for each.
    ///
    /// # Safety
    ///
    /// The `left` bytes must be readable at `from` and writable at `to`.
    #[inline]
    #[target_feature(enable = "avx512bw")]
    unsafe fn copy(from: *const u8, to: *mut u8, left: usize) -> u64 {
        // SAFETY: a whole vector is copied where there are 64 bytes or more, and
        // otherwise only the bytes with a bit in `wanted`, which has one for
        // each of those left.
        unsafe {
            if left >= WIDTH {
                let vector = _mm512_loadu_epi8(from.cast());
                _mm512_storeu_epi8(to.cast(), vector);
                mask(vector)
            } else {
                let wanted = (1 << left) - 1;
                let vector = _mm512_maskz_loadu_epi8(wanted, from.cast());
                _mm512_mask_storeu_epi8(to.cast(), wanted, vector);
                mask(vector) & wanted
            }
        }
    }

    /// One bit for each byte that needs an escape.
    #[inline]
    #[target_feature(enable = "avx512bw")]
    fn mask(bytes: __m512i) -> u64 {
        _mm512_cmplt_epu8_mask(bytes, _mm512_set1_epi8(0x20))
            | _mm512_cmpeq_epu8_mask(bytes, _mm512_set1_epi8(b'"' as i8))
            | _mm512_cmpeq_epu8_mask(bytes, _mm512_set1_epi8(b'\\' as i8))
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
            // Also where it is not used because of the clock.
            if std::arch::is_x86_feature_detected!("avx512bw") {
                // SAFETY: the processor has AVX-512BW.
                kernels.push(("avx512", |out, value| unsafe {
                    avx512::write(out, value.as_bytes())
                }));
            } else {
                eprintln!("no AVX-512BW here, so its kernel is not tested");
            }
        }
        kernels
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

    #[test]
    fn every_length() {
        let kernels = kernels();
        for len in 0..=200 {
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

        for char in chars {
            for before in 0..=130 {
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
        for first in 0..140 {
            for second in first..140 {
                let mut value = "x".repeat(140);
                value.replace_range(first..=first, "\\");
                value.replace_range(second..=second, "\u{1f}");
                check(&kernels, &value);
            }
        }
    }

    #[test]
    fn long_strings() {
        const LEN: usize = 64 * 1024;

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
        for len in 0..40 {
            for first in 0..=len {
                for second in first..=len {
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
        for capacity in 0..=expected.len() {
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
        for len in 0..=bytes.len() {
            for capacity in 0..=len + 2 {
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
        let clean = "a".repeat(1024 * 1024);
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
