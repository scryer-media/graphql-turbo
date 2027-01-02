// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the reader of JSON does with many bytes at once: strings, spaces and digits.
//!
//! Each of them does the same as one that looks at a byte at a time, which is used where there
//! are fewer bytes than a vector has, and on a processor without a kernel.

use super::skip;

/// Ten to the power of the place.
const TENS: [u64; 20] = {
    let mut tens = [1; 20];
    let mut at = 1;
    while at < tens.len() {
        tens[at] = tens[at - 1] * 10;
        at += 1;
    }
    tens
};

/// How many spaces are looked at one after the other before there is a kernel for the rest.
const FEW_SPACES: usize = 16;

/// How many bytes of a string are copied before it is known where it ends.
#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
const START: usize = 32;

/// How many digits are read at once.
#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
const MANY: usize = 16;

/// Ten to the power of `places`, if that fits.
#[inline(always)]
pub(crate) fn ten_to(places: usize) -> Option<u64> {
    TENS.get(places).copied()
}

/// Appends what is in a string of JSON, from `at` on, up to the first quote, backslash or
/// control character. Gives the place of that one, or the end of the text.
#[inline(always)]
pub(crate) fn copy_string(text: &str, at: usize, out: &mut String) -> usize {
    #[cfg(any(
        all(
            target_arch = "aarch64",
            target_feature = "neon",
            target_endian = "little"
        ),
        all(target_arch = "x86_64", target_feature = "sse2"),
    ))]
    if let Some(start) = text.as_bytes().get(at..).and_then(<[u8]>::first_chunk)
        && text.is_char_boundary(at)
    {
        out.reserve(START);
        // SAFETY: there is room for `START` bytes after those of `out`. Only the ones up to a
        // byte of ASCII are made part of it: they start and end at a boundary of a character
        // of `text`, so they are UTF-8 as it is.
        unsafe {
            let out = out.as_mut_vec();
            let len = baseline::copy_start(start, out.as_mut_ptr().add(out.len()));
            if len < START {
                out.set_len(out.len() + len);
                return at + len;
            }
        }
    }
    copy_long(text, at, out)
}

/// [`copy_string`] for one that is longer, or near the end of the text.
#[inline(never)]
fn copy_long(text: &str, at: usize, out: &mut String) -> usize {
    let rest = text.get(at..).unwrap_or_default();
    let len = skip(rest.as_bytes()).len;
    // What stops it is ASCII.
    out.push_str(rest.get(..len).unwrap_or_default());
    at + len
}

/// How many bytes of a string of JSON there are up to the first quote, backslash or control
/// character.
#[inline]
pub(crate) fn string_len(bytes: &[u8]) -> usize {
    skip(bytes).len
}

/// How many spaces the bytes start with, of the four that JSON has.
///
/// They are mostly a line and its indent, which is like the one before. A processor guesses
/// how many bytes of that are looked at one after the other, and goes on. What a vector says
/// it has to wait for, and that takes longer.
#[inline]
pub(crate) fn spaces(bytes: &[u8]) -> usize {
    match bytes.split_at_checked(FEW_SPACES) {
        Some((few, more)) => match spaces_each(few) {
            FEW_SPACES => FEW_SPACES + spaces_long(more),
            len => len,
        },
        None => spaces_each(bytes),
    }
}

/// [`spaces`] of more of them.
#[inline(never)]
fn spaces_long(bytes: &[u8]) -> usize {
    #[cfg(any(
        all(
            target_arch = "aarch64",
            target_feature = "neon",
            target_endian = "little"
        ),
        all(target_arch = "x86_64", target_feature = "sse2"),
    ))]
    {
        #[cfg(target_arch = "x86_64")]
        if bytes.len() >= 32 && std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: the processor has AVX2, which is all that the function asks.
            return unsafe { avx2::spaces(bytes) };
        }
        baseline::spaces(bytes)
    }
    #[cfg(not(any(
        all(
            target_arch = "aarch64",
            target_feature = "neon",
            target_endian = "little"
        ),
        all(target_arch = "x86_64", target_feature = "sse2"),
    )))]
    spaces_each(bytes)
}

/// [`spaces`] one byte at a time.
#[inline]
fn spaces_each(bytes: &[u8]) -> usize {
    let is_space = |byte: &u8| matches!(byte, b' ' | b'\n' | b'\r' | b'\t');
    bytes.iter().take_while(|byte| is_space(byte)).count()
}

/// The digits that some bytes start with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Digits {
    /// The number they are, if it fits, which that of 19 digits does. Otherwise it is what is
    /// left of it in 64 bits.
    pub(crate) value: u64,
    pub(crate) len: usize,
}

/// Reads the digits that the bytes start with.
#[inline(always)]
pub(crate) fn digits(bytes: &[u8]) -> Digits {
    // Most numbers have few digits, and then one after the other is less work.
    if bytes.first_chunk().is_some_and(|eight| are_digits(*eight)) {
        return digits_long(bytes);
    }
    digits_each(bytes)
}

/// Whether all eight are digits.
#[inline(always)]
fn are_digits(eight: [u8; 8]) -> bool {
    const ONES: u64 = u64::from_ne_bytes([1; 8]);
    let eight = u64::from_ne_bytes(eight);
    // The upper half of a digit is 3, and it still is if 6 is added. What one byte carries
    // over to another is no matter: that one was no digit.
    let after = eight.wrapping_add(ONES * 6);
    (eight & (ONES * 0xf0)) | ((after & (ONES * 0xf0)) >> 4) == ONES * 0x33
}

/// [`digits`] of more of them.
#[inline(never)]
fn digits_long(bytes: &[u8]) -> Digits {
    #[cfg(any(
        all(
            target_arch = "aarch64",
            target_feature = "neon",
            target_endian = "little"
        ),
        all(target_arch = "x86_64", target_feature = "sse2"),
    ))]
    {
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: the processor has AVX2, which is all that the function asks.
            return unsafe { avx2::digits(bytes) };
        }
        baseline::digits(bytes)
    }
    #[cfg(not(any(
        all(
            target_arch = "aarch64",
            target_feature = "neon",
            target_endian = "little"
        ),
        all(target_arch = "x86_64", target_feature = "sse2"),
    )))]
    digits_each(bytes)
}

/// Reads digits with what reads those that [`MANY`] bytes start with.
#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
macro_rules! digits_by {
    ($bytes:ident, $read:expr) => {{
        let mut all = Digits { value: 0, len: 0 };
        while let Some(many) = $bytes.get(all.len..).and_then(<[u8]>::first_chunk) {
            let more = $read(many);
            all = all.with(more);
            if more.len < MANY {
                return all;
            }
        }
        all.with(digits_each($bytes.get(all.len..).unwrap_or_default()))
    }};
}

#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
impl Digits {
    /// The number with these digits after it.
    #[inline(always)]
    fn with(self, more: Self) -> Self {
        let tens = match ten_to(more.len) {
            Some(tens) => tens,
            None => (0..more.len).fold(1_u64, |tens, _| tens.wrapping_mul(10)),
        };
        Self {
            value: self.value.wrapping_mul(tens).wrapping_add(more.value),
            len: self.len + more.len,
        }
    }
}

/// [`digits`] one byte at a time.
#[inline(always)]
fn digits_each(bytes: &[u8]) -> Digits {
    let (mut value, mut len) = (0_u64, 0);
    for byte in bytes {
        let digit = byte.wrapping_sub(b'0');
        if digit > 9 {
            break;
        }
        value = value.wrapping_mul(10).wrapping_add(u64::from(digit));
        len += 1;
    }
    Digits { value, len }
}

#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    target_endian = "little"
))]
use neon as baseline;
#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
use sse2 as baseline;

/// Where the bytes of a vector come from that has the first ones of another at its end, and
/// zeros before them. It starts at how many those are.
#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
static TO_THE_END: [u8; 2 * MANY] = {
    let mut from = [0xff; 2 * MANY];
    let mut at = 0;
    while at < MANY {
        from[MANY + at] = at as u8;
        at += 1;
    }
    from
};

#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    target_endian = "little"
))]
mod neon {
    use core::arch::aarch64::{
        uint8x16_t, vandq_u16, vandq_u32, vceqq_u8, vcltq_u8, vdupq_n_u8, vdupq_n_u16, vdupq_n_u32,
        vgetq_lane_u64, vld1q_u8, vmlal_n_u32, vmlaq_n_u16, vmlaq_n_u32, vmovn_u64, vmvnq_u8,
        vorrq_u8, vreinterpretq_u16_u8, vreinterpretq_u32_u16, vreinterpretq_u64_u32, vshrq_n_u16,
        vshrq_n_u32, vshrq_n_u64, vst1q_u8, vsubq_u8,
    };

    use super::{
        super::neon::{found, mask, vqtbl1q_u8},
        Digits, MANY, START, TO_THE_END, digits_each, spaces_each,
    };

    const WIDTH: usize = 16;

    /// Copies the bytes, and gives the place of the first quote, backslash or control
    /// character, or [`START`] if there is none.
    ///
    /// # Safety
    ///
    /// [`START`] bytes must be writable at `to`.
    #[inline(always)]
    pub(super) unsafe fn copy_start(from: &[u8; START], to: *mut u8) -> usize {
        const { assert!(START == 2 * WIDTH) }
        let from = from.as_ptr();
        // SAFETY: both vectors are in the `START` bytes of `from`, and in those at `to`, for
        // which the caller answers.
        unsafe {
            let first = vld1q_u8(from);
            vst1q_u8(to, first);
            let stops = mask(found(first));
            if stops != 0 {
                return stops.trailing_zeros() as usize / 4;
            }
            let second = vld1q_u8(from.add(WIDTH));
            vst1q_u8(to.add(WIDTH), second);
            match mask(found(second)) {
                0 => START,
                stops => WIDTH + stops.trailing_zeros() as usize / 4,
            }
        }
    }

    pub(super) fn spaces(bytes: &[u8]) -> usize {
        let mut at = 0;
        while let Some(vector) = bytes.get(at..).and_then(<[u8]>::first_chunk::<WIDTH>) {
            // SAFETY: a vector is read from that many bytes. This module is only built where
            // NEON is always there.
            let others = unsafe { mask(vmvnq_u8(is_space(vld1q_u8(vector.as_ptr())))) };
            if others != 0 {
                return at + others.trailing_zeros() as usize / 4;
            }
            at += WIDTH;
        }
        at + spaces_each(bytes.get(at..).unwrap_or_default())
    }

    #[inline(always)]
    fn is_space(bytes: uint8x16_t) -> uint8x16_t {
        // SAFETY: as for `spaces`.
        unsafe {
            vorrq_u8(
                vorrq_u8(
                    vceqq_u8(bytes, vdupq_n_u8(b' ')),
                    vceqq_u8(bytes, vdupq_n_u8(b'\n')),
                ),
                vorrq_u8(
                    vceqq_u8(bytes, vdupq_n_u8(b'\r')),
                    vceqq_u8(bytes, vdupq_n_u8(b'\t')),
                ),
            )
        }
    }

    pub(super) fn digits(bytes: &[u8]) -> Digits {
        digits_by!(bytes, digits_of)
    }

    /// The digits that these bytes start with.
    #[inline(always)]
    fn digits_of(bytes: &[u8; MANY]) -> Digits {
        // SAFETY: as for `spaces`. Of `TO_THE_END` a vector is read from at most `MANY` on,
        // and it has two.
        unsafe {
            let digits = vsubq_u8(vld1q_u8(bytes.as_ptr()), vdupq_n_u8(b'0'));
            let others = mask(vmvnq_u8(vcltq_u8(digits, vdupq_n_u8(10))));
            let len = match others {
                0 => MANY,
                others => others.trailing_zeros() as usize / 4,
            };
            let digits = vqtbl1q_u8(digits, vld1q_u8(TO_THE_END.as_ptr().add(len)));
            // The first of two next to each other is the lower half of what they are in.
            let ones = vreinterpretq_u16_u8(digits);
            let pairs = vmlaq_n_u16(
                vshrq_n_u16::<8>(ones),
                vandq_u16(ones, vdupq_n_u16(0xff)),
                10,
            );
            let pairs = vreinterpretq_u32_u16(pairs);
            let fours = vmlaq_n_u32(
                vshrq_n_u32::<16>(pairs),
                vandq_u32(pairs, vdupq_n_u32(0xffff)),
                100,
            );
            let fours = vreinterpretq_u64_u32(fours);
            let eights = vmlal_n_u32(vshrq_n_u64::<32>(fours), vmovn_u64(fours), 10_000);
            let value = vgetq_lane_u64::<0>(eights) * 100_000_000 + vgetq_lane_u64::<1>(eights);
            Digits { value, len }
        }
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
mod sse2 {
    use core::arch::x86_64::{
        __m128i, _mm_add_epi16, _mm_add_epi64, _mm_and_si128, _mm_cmpeq_epi8, _mm_cvtsi128_si64,
        _mm_loadu_si128, _mm_madd_epi16, _mm_min_epu8, _mm_mul_epu32, _mm_mullo_epi16,
        _mm_or_si128, _mm_set_epi64x, _mm_set1_epi8, _mm_set1_epi16, _mm_set1_epi32,
        _mm_set1_epi64x, _mm_srli_epi16, _mm_srli_epi64, _mm_storeu_si128, _mm_sub_epi8,
        _mm_unpackhi_epi64,
    };

    use super::{
        super::sse2::{found, mask},
        Digits, MANY, START, digits_each, spaces_each,
    };

    const WIDTH: usize = 16;

    /// Copies the bytes, and gives the place of the first quote, backslash or control
    /// character, or [`START`] if there is none.
    ///
    /// # Safety
    ///
    /// [`START`] bytes must be writable at `to`.
    #[inline(always)]
    pub(super) unsafe fn copy_start(from: &[u8; START], to: *mut u8) -> usize {
        const { assert!(START == 2 * WIDTH) }
        let from = from.as_ptr();
        // SAFETY: both vectors are in the `START` bytes of `from`, and in those at `to`, for
        // which the caller answers. This module is only built where SSE2 is always there.
        unsafe {
            let first = _mm_loadu_si128(from.cast());
            _mm_storeu_si128(to.cast(), first);
            let stops = mask(found(first));
            if stops != 0 {
                return stops.trailing_zeros() as usize;
            }
            let second = _mm_loadu_si128(from.add(WIDTH).cast());
            _mm_storeu_si128(to.add(WIDTH).cast(), second);
            match mask(found(second)) {
                0 => START,
                stops => WIDTH + stops.trailing_zeros() as usize,
            }
        }
    }

    pub(super) fn spaces(bytes: &[u8]) -> usize {
        let mut at = 0;
        while let Some(vector) = bytes.get(at..).and_then(<[u8]>::first_chunk::<WIDTH>) {
            // SAFETY: a vector is read from that many bytes. As for `copy_start`, SSE2 is
            // there.
            let others = unsafe { mask(is_space(_mm_loadu_si128(vector.as_ptr().cast()))) };
            if others != 0xffff {
                return at + others.trailing_ones() as usize;
            }
            at += WIDTH;
        }
        at + spaces_each(bytes.get(at..).unwrap_or_default())
    }

    #[inline(always)]
    fn is_space(bytes: __m128i) -> __m128i {
        // SAFETY: as for `spaces`.
        unsafe {
            _mm_or_si128(
                _mm_or_si128(
                    _mm_cmpeq_epi8(bytes, _mm_set1_epi8(b' ' as i8)),
                    _mm_cmpeq_epi8(bytes, _mm_set1_epi8(b'\n' as i8)),
                ),
                _mm_or_si128(
                    _mm_cmpeq_epi8(bytes, _mm_set1_epi8(b'\r' as i8)),
                    _mm_cmpeq_epi8(bytes, _mm_set1_epi8(b'\t' as i8)),
                ),
            )
        }
    }

    pub(super) fn digits(bytes: &[u8]) -> Digits {
        digits_by!(bytes, digits_of)
    }

    /// The digits that these bytes start with.
    #[inline(always)]
    fn digits_of(bytes: &[u8; MANY]) -> Digits {
        // SAFETY: a vector is read from that many bytes. As for `copy_start`, SSE2 is there.
        unsafe {
            let digits = _mm_sub_epi8(
                _mm_loadu_si128(bytes.as_ptr().cast()),
                _mm_set1_epi8(b'0' as i8),
            );
            let are_digits = _mm_cmpeq_epi8(_mm_min_epu8(digits, _mm_set1_epi8(9)), digits);
            let len = mask(are_digits).trailing_ones() as usize;
            // SSE2 has nothing that moves bytes by a number that is not in the code.
            let first = _mm_cvtsi128_si64(digits).cast_unsigned();
            let last = _mm_cvtsi128_si64(_mm_unpackhi_epi64(digits, digits)).cast_unsigned();
            let all = u128::from(last) << 64 | u128::from(first);
            let all = all.checked_shl(128 - 8 * len as u32).unwrap_or_default();
            let digits = _mm_set_epi64x(
                ((all >> 64) as u64).cast_signed(),
                (all as u64).cast_signed(),
            );
            // The first of two next to each other is the lower half of what they are in.
            let pairs = _mm_add_epi16(
                _mm_mullo_epi16(
                    _mm_and_si128(digits, _mm_set1_epi16(0xff)),
                    _mm_set1_epi16(10),
                ),
                _mm_srli_epi16::<8>(digits),
            );
            let fours = _mm_madd_epi16(pairs, _mm_set1_epi32(1 << 16 | 100));
            let eights = _mm_add_epi64(
                _mm_mul_epu32(fours, _mm_set1_epi64x(10_000)),
                _mm_srli_epi64::<32>(fours),
            );
            let first = _mm_cvtsi128_si64(eights).cast_unsigned();
            let last = _mm_cvtsi128_si64(_mm_unpackhi_epi64(eights, eights)).cast_unsigned();
            let value = first * 100_000_000 + last;
            Digits { value, len }
        }
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
mod avx2 {
    use core::arch::x86_64::{
        __m256i, _mm_cmpeq_epi8, _mm_cvtsi128_si64, _mm_loadu_si128, _mm_madd_epi16,
        _mm_maddubs_epi16, _mm_min_epu8, _mm_movemask_epi8, _mm_packus_epi32, _mm_set1_epi8,
        _mm_set1_epi16, _mm_set1_epi32, _mm_shuffle_epi8, _mm_sub_epi8, _mm256_cmpeq_epi8,
        _mm256_loadu_si256, _mm256_movemask_epi8, _mm256_or_si256, _mm256_set1_epi8,
    };

    use super::{Digits, MANY, TO_THE_END, digits_each, spaces_each};

    const WIDTH: usize = 32;

    #[target_feature(enable = "avx2")]
    pub(super) fn spaces(bytes: &[u8]) -> usize {
        let mut at = 0;
        while let Some(vector) = bytes.get(at..).and_then(<[u8]>::first_chunk::<WIDTH>) {
            // SAFETY: a vector is read from that many bytes.
            let vector = unsafe { _mm256_loadu_si256(vector.as_ptr().cast()) };
            let spaces = _mm256_movemask_epi8(is_space(vector));
            if spaces != -1 {
                return at + spaces.trailing_ones() as usize;
            }
            at += WIDTH;
        }
        at + spaces_each(bytes.get(at..).unwrap_or_default())
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    fn is_space(bytes: __m256i) -> __m256i {
        _mm256_or_si256(
            _mm256_or_si256(
                _mm256_cmpeq_epi8(bytes, _mm256_set1_epi8(b' ' as i8)),
                _mm256_cmpeq_epi8(bytes, _mm256_set1_epi8(b'\n' as i8)),
            ),
            _mm256_or_si256(
                _mm256_cmpeq_epi8(bytes, _mm256_set1_epi8(b'\r' as i8)),
                _mm256_cmpeq_epi8(bytes, _mm256_set1_epi8(b'\t' as i8)),
            ),
        )
    }

    #[target_feature(enable = "avx2")]
    pub(super) fn digits(bytes: &[u8]) -> Digits {
        digits_by!(bytes, digits_of)
    }

    /// As that of `sse2`, with what moves and adds bytes that came after it.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn digits_of(bytes: &[u8; MANY]) -> Digits {
        // SAFETY: a vector is read from that many bytes.
        let bytes = unsafe { _mm_loadu_si128(bytes.as_ptr().cast()) };
        let digits = _mm_sub_epi8(bytes, _mm_set1_epi8(b'0' as i8));
        let are_digits = _mm_cmpeq_epi8(_mm_min_epu8(digits, _mm_set1_epi8(9)), digits);
        let len = _mm_movemask_epi8(are_digits).trailing_ones() as usize;
        // SAFETY: a vector is read from at most `MANY` on, and there are two.
        let from = unsafe { _mm_loadu_si128(TO_THE_END.as_ptr().add(len).cast()) };
        let digits = _mm_shuffle_epi8(digits, from);
        let pairs = _mm_maddubs_epi16(digits, _mm_set1_epi16(1 << 8 | 10));
        let fours = _mm_madd_epi16(pairs, _mm_set1_epi32(1 << 16 | 100));
        let fours = _mm_packus_epi32(fours, fours);
        let eights = _mm_madd_epi16(fours, _mm_set1_epi32(1 << 16 | 10_000));
        let eights = _mm_cvtsi128_si64(eights).cast_unsigned();
        let value = (eights & 0xffff_ffff) * 100_000_000 + (eights >> 32);
        Digits { value, len }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Copy = (&'static str, fn(&str, usize, &mut String) -> usize);
    type Spaces = (&'static str, fn(&[u8]) -> usize);
    type Read = (&'static str, fn(&[u8]) -> Digits);

    /// One of so many lengths is tested: Miri takes minutes for all of them.
    const EACH: usize = if cfg!(miri) { 23 } else { 1 };

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    fn has_avx2() -> bool {
        let has = std::arch::is_x86_feature_detected!("avx2");
        if !has {
            assert!(
                !cfg!(miri),
                "Miri has AVX2 only with RUSTFLAGS=-Ctarget-feature=+avx2"
            );
            eprintln!("no AVX2 here, so its kernels are not tested");
        }
        has
    }

    fn copy_each(text: &str, at: usize, out: &mut String) -> usize {
        for (len, character) in text[at..].char_indices() {
            if matches!(character, '"' | '\\' | ..'\u{20}') {
                return at + len;
            }
            out.push(character);
        }
        text.len()
    }

    /// Those that this processor can run, the reference first.
    fn copies() -> Vec<Copy> {
        vec![
            ("each", copy_each),
            ("long", copy_long),
            ("chosen", |text, at, out| copy_string(text, at, out)),
        ]
    }

    fn all_spaces() -> Vec<Spaces> {
        #[allow(unused_mut)]
        let mut all: Vec<Spaces> = vec![
            ("each", spaces_each),
            ("long", spaces_long),
            ("chosen", spaces),
        ];
        #[cfg(any(
            all(
                target_arch = "aarch64",
                target_feature = "neon",
                target_endian = "little"
            ),
            all(target_arch = "x86_64", target_feature = "sse2"),
        ))]
        all.push(("baseline", baseline::spaces));
        // SAFETY: the processor has AVX2.
        #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
        if has_avx2() {
            all.push(("avx2", |bytes| unsafe { avx2::spaces(bytes) }));
        }
        // The tests are for these more than for the others, so not without them.
        #[cfg(any(
            all(target_arch = "aarch64", target_endian = "little"),
            target_arch = "x86_64",
        ))]
        assert!(all.len() > 3, "built without the code for vectors");
        all
    }

    fn all_digits() -> Vec<Read> {
        #[allow(unused_mut)]
        let mut all: Vec<Read> = vec![
            ("each", |bytes| digits_each(bytes)),
            ("long", digits_long),
            ("chosen", |bytes| digits(bytes)),
        ];
        #[cfg(any(
            all(
                target_arch = "aarch64",
                target_feature = "neon",
                target_endian = "little"
            ),
            all(target_arch = "x86_64", target_feature = "sse2"),
        ))]
        all.push(("baseline", baseline::digits));
        // SAFETY: the processor has AVX2.
        #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
        if has_avx2() {
            all.push(("avx2", |bytes| unsafe { avx2::digits(bytes) }));
        }
        all
    }

    /// From `at` on, with something in `out` already and no room for more.
    #[track_caller]
    fn check_copy(copies: &[Copy], text: &str, at: usize, stop: usize) {
        for (name, copy) in copies {
            let mut out = String::from("é");
            out.shrink_to_fit();
            assert_eq!(copy(text, at, &mut out), stop, "{name}: {text:?}");
            assert_eq!(out, format!("é{}", &text[at..stop]), "{name}: {text:?}");
        }
    }

    #[test]
    fn a_string_is_copied_at_every_length() {
        let copies = copies();
        for len in (0..=200).step_by(EACH) {
            for byte in ['a', ' ', '!', '#', '[', ']', '\u{7f}'] {
                check_copy(&copies, &String::from(byte).repeat(len), 0, len);
            }
            // Characters of two, three and four bytes go over each edge.
            for (character, size) in [("é", 2), ("€", 3), ("😀", 4)] {
                for before in 0..size {
                    let text = "a".repeat(before) + &character.repeat(len);
                    check_copy(&copies, &text, 0, before + size * len);
                    check_copy(&copies, &text, before, before + size * len);
                    let ended = text.clone() + "\"" + character;
                    check_copy(&copies, &ended, 0, text.len());
                }
            }
            // Each byte stops it.
            for byte in ('\0'..' ').chain(['"', '\\']) {
                check_copy(&copies, &String::from(byte).repeat(len), 0, 0);
            }
        }
    }

    #[test]
    fn a_string_is_copied_up_to_every_byte_at_every_place() {
        let copies = copies();
        for len in [1, 15, 16, 17, 31, 32, 33, 48, 64, 65, 200]
            .into_iter()
            .step_by(EACH.min(5))
        {
            for at in 0..len {
                if cfg!(miri) && !matches!(at % 16, 0 | 15) {
                    continue;
                }
                for byte in 0..0x80_u8 {
                    if cfg!(miri) && ![0, 0x1f, 0x20, b'"', b'\\', 0x7f].contains(&byte) {
                        continue;
                    }
                    let mut text = vec![b'a'; len];
                    text[at] = byte;
                    let text = String::from_utf8(text).unwrap();
                    let stops = byte < 0x20 || byte == b'"' || byte == b'\\';
                    check_copy(&copies, &text, 0, if stops { at } else { len });
                    check_copy(&copies, &text, at, if stops { at } else { len });
                }
            }
        }
    }

    /// The place is that of another character, which is then not cut.
    #[test]
    fn nothing_is_copied_from_within_a_character() {
        let text = format!("€{}", "a".repeat(40));
        for at in [1, 2, text.len() + 1, usize::MAX] {
            let mut out = String::new();
            assert_eq!(copy_string(&text, at, &mut out), at);
            assert_eq!(out, "");
        }
    }

    #[test]
    fn spaces_are_counted_at_every_length() {
        let all = all_spaces();
        for len in (0..=200).step_by(EACH) {
            for space in *b" \n\r\t" {
                // Up to the end, and up to every byte that is none.
                let mut bytes = vec![space; len];
                for (name, spaces) in &all {
                    assert_eq!(spaces(&bytes), len, "{name}: {len} of {space}");
                }
                bytes.push(0);
                bytes.extend([b' '; 40]);
                for byte in (0..=u8::MAX).step_by(if cfg!(miri) { 51 } else { 1 }) {
                    if b" \n\r\t".contains(&byte) {
                        continue;
                    }
                    bytes[len] = byte;
                    for (name, spaces) in &all {
                        assert_eq!(spaces(&bytes), len, "{name}: {len} of {space}, {byte}");
                    }
                }
            }
        }
        // None at all.
        for (name, spaces) in &all {
            assert_eq!(spaces(&[b'a'; 99]), 0, "{name}");
        }
    }

    #[test]
    fn digits_are_read_at_every_length() {
        let all = all_digits();
        // The interpreter has time for two of the digits to begin with.
        let firsts = if cfg!(miri) { 7 } else { 1 };
        for len in (0..=200).step_by(EACH) {
            for first in (0..10).step_by(firsts) {
                let text: Vec<u8> = (0..len)
                    .map(|at| b'0' + ((first + 7 * at) % 10) as u8)
                    .collect();
                let value = text.iter().fold(0_u64, |value, digit| {
                    value.wrapping_mul(10).wrapping_add(u64::from(digit - b'0'))
                });
                let expected = Digits { value, len };
                // The end, and the bytes next to a digit and with its lower half.
                for end in [
                    &b""[..],
                    b"/",
                    b":",
                    b",1",
                    b".5",
                    b"\x01",
                    b"p",
                    b"\xb0",
                    b"\xff",
                ] {
                    for after in ["", "0123456789012345678901234567890123456789"] {
                        let text = [&text, end, after.as_bytes()].concat();
                        if end.is_empty() && !after.is_empty() {
                            continue;
                        }
                        for (name, read) in &all {
                            assert_eq!(read(&text), expected, "{name}: {}", text.escape_ascii());
                        }
                    }
                }
            }
        }
        for (text, value) in [
            ("0", 0),
            ("12345678", 12_345_678),
            ("1234567890123456", 1_234_567_890_123_456),
            ("9999999999999999", 9_999_999_999_999_999),
            ("9999999999999999999", 9_999_999_999_999_999_999),
            ("00000000000000000000000001", 1),
        ] {
            for (name, read) in &all {
                let len = text.len();
                assert_eq!(
                    read(text.as_bytes()),
                    Digits { value, len },
                    "{name}: {text}"
                );
            }
        }
    }

    #[test]
    fn eight_digits_are_known_by_each_of_them() {
        for at in 0..8 {
            for byte in 0..=u8::MAX {
                for other in [b'0', b'9'] {
                    let mut eight = [other; 8];
                    eight[at] = byte;
                    assert_eq!(
                        are_digits(eight),
                        byte.is_ascii_digit(),
                        "{byte:#x} at {at}"
                    );
                }
            }
        }
        assert!(!are_digits([0xff; 8]) && !are_digits([0xfa; 8]));
    }

    /// Prints nanoseconds for each, the best of several runs, for one after the other.
    #[test]
    #[ignore = "measures time, which only means something in a release build"]
    fn speed_of_reading() {
        use std::{
            hint::black_box,
            time::{Duration, Instant},
        };

        fn time(mut run: impl FnMut()) -> Duration {
            (0..40)
                .map(|_| {
                    let start = Instant::now();
                    run();
                    start.elapsed()
                })
                .min()
                .unwrap()
        }

        fn lengths(of: std::ops::RangeInclusive<usize>, byte: u8, end: &[u8]) -> (Vec<u8>, u32) {
            let (mut bytes, mut count, mut state) = (Vec::new(), 0, 1_u32);
            while bytes.len() < 1 << 18 {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let len = of.start() + (state >> 16) as usize % of.clone().count();
                bytes.resize(bytes.len() + len, byte);
                bytes.extend_from_slice(end);
                count += 1;
            }
            (bytes, count)
        }

        macro_rules! speed {
            ($what:literal, $name:expr, $lens:expr, $count:expr, $text:ident, $at:ident, $next:expr) => {{
                let time = time(|| {
                    let $text = black_box(&$text[..]);
                    let mut $at = 0;
                    while $at < $text.len() {
                        $at = $next;
                    }
                });
                let each = time.as_nanos() as f64 / f64::from($count);
                println!("{} | {:?} | {:>8} | {each:7.2} ns", $what, $lens, $name);
            }};
        }

        for lens in [1..=7, 2..=12, 8..=30, 20..=60, 200..=200] {
            let (text, count) = lengths(lens.clone(), b'a', b"\"");
            let text = String::from_utf8(text).unwrap();
            for (name, copy) in copies() {
                let mut out = String::with_capacity(1 << 20);
                speed!("string", name, lens, count, text, at, {
                    out.clear();
                    copy(text, at, &mut out) + 1
                });
            }
        }
        for lens in [1..=1, 3..=13, 16..=40, 200..=200] {
            let (text, count) = lengths(lens.clone(), b' ', b"a");
            for (name, spaces) in all_spaces() {
                speed!(
                    "spaces",
                    name,
                    lens,
                    count,
                    text,
                    at,
                    at + spaces(&text[at..]) + 1
                );
            }
        }
        for lens in [1..=3, 3..=3, 1..=8, 8..=12, 13..=13, 16..=19] {
            let (text, count) = lengths(lens.clone(), b'7', b",");
            for (name, digits) in all_digits() {
                speed!(
                    "digits",
                    name,
                    lens,
                    count,
                    text,
                    at,
                    at + digits(&text[at..]).len + 1
                );
            }
        }
    }
}
