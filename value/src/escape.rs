//! Writes strings as JSON.
//!
//! Every string of a response goes through here, and most have nothing to
//! escape. A string is copied a vector at a time while it is looked at, so the
//! common case costs little more than the copy, and an escape costs only its
//! own place.
//!
//! The text is what `serde_json` writes.

#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
use std::mem::MaybeUninit;

#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    target_endian = "little"
))]
use neon::write as write_baseline;
#[cfg(not(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
)))]
use scalar::write as write_baseline;
#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
use sse2::write as write_baseline;

/// Writes a string, with quotes and escapes.
#[inline]
pub(crate) fn write_string(out: &mut Vec<u8>, value: &str) {
    // The answers of the detection are kept by the standard library.
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    {
        if avx512::is_available() {
            // SAFETY: the processor has AVX-512BW, which is all that the
            // function asks.
            unsafe { avx512::write(out, value) };
            return;
        }
        // A shorter string does not fill one vector.
        if value.len() >= avx2::WIDTH && std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: the processor has AVX2, which is all that the function
            // asks.
            unsafe { avx2::write(out, value) };
            return;
        }
    }
    write_baseline(out, value);
}

/// What stands after the backslash for each byte: zero if the byte stands as it
/// is, and `u` if its number has to be written.
const ESCAPES: [u8; 256] = {
    let mut escapes = [0; 256];
    let mut byte = 0;
    while byte < 0x20 {
        escapes[byte] = b'u';
        byte += 1;
    }
    escapes[0x08] = b'b';
    escapes[0x09] = b't';
    escapes[0x0a] = b'n';
    escapes[0x0c] = b'f';
    escapes[0x0d] = b'r';
    escapes[b'"' as usize] = b'"';
    escapes[b'\\' as usize] = b'\\';
    escapes
};

/// Writes a string, given how to copy the start of one that needs no escape.
///
/// `copy_clean` appends the bytes before the first one that needs an escape, or
/// all of them, and returns how many those are.
///
/// Room is made for the string as it is. Only an escape can make the text
/// longer than that, and then it grows as any `Vec` does.
#[inline(always)]
fn write_with(out: &mut Vec<u8>, value: &str, copy_clean: impl Fn(&mut Vec<u8>, &[u8]) -> usize) {
    const HEX: &[u8; 16] = b"0123456789abcdef";

    let mut rest = value.as_bytes();
    out.reserve(rest.len() + 2);
    out.push(b'"');
    while !rest.is_empty() {
        let clean = copy_clean(out, rest);
        rest = rest.get(clean..).unwrap_or_default();
        // Bytes to escape often stand together.
        while let [byte, after @ ..] = rest {
            match ESCAPES[usize::from(*byte)] {
                0 => break,
                b'u' => out.extend_from_slice(&[
                    b'\\',
                    b'u',
                    b'0',
                    b'0',
                    HEX[usize::from(byte >> 4)],
                    HEX[usize::from(byte & 0xf)],
                ]),
                escape => out.extend_from_slice(&[b'\\', escape]),
            }
            rest = after;
        }
    }
    out.push(b'"');
}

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
        super::write_with(out, value, |out, bytes| {
            let clean = bytes
                .iter()
                .position(|byte| super::ESCAPES[usize::from(*byte)] != 0)
                .unwrap_or(bytes.len());
            out.extend_from_slice(&bytes[..clean]);
            clean
        });
    }
}

/// How many bytes come before the first one that needs an escape, among fewer
/// than sixteen.
#[cfg(any(
    test,
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
#[inline]
fn short_clean(bytes: &[u8]) -> usize {
    const ONES: u64 = 0x0101_0101_0101_0101;

    /// The place of the first of eight bytes that needs an escape, or eight.
    #[inline(always)]
    fn first(word: u64) -> usize {
        let quote = word ^ (ONES * b'"' as u64);
        let backslash = word ^ (ONES * b'\\' as u64);
        // Sets the high bit of each byte below 0x20, or equal to one of the
        // two. A borrow can set it wrongly too, but only after such a byte.
        let found = (word.wrapping_sub(ONES * 0x20) & !word)
            | (quote.wrapping_sub(ONES) & !quote)
            | (backslash.wrapping_sub(ONES) & !backslash);
        (found & (ONES * 0x80)).trailing_zeros() as usize / 8
    }

    let len = bytes.len();
    // The second part may overlap the first, which was clean by then.
    if let (Some(start), Some(end)) = (bytes.first_chunk::<8>(), bytes.last_chunk::<8>()) {
        match first(u64::from_le_bytes(*start)) {
            8 => len - 8 + first(u64::from_le_bytes(*end)),
            at => at,
        }
    } else if let (Some(start), Some(end)) = (bytes.first_chunk::<4>(), bytes.last_chunk::<4>()) {
        let start = u64::from(u32::from_le_bytes(*start));
        let end = u64::from(u32::from_le_bytes(*end));
        match first(start | (end << 32)) {
            at @ 0..4 => at,
            // In the second four, which end where the bytes do.
            at => len - 4 + (at - 4),
        }
    } else {
        bytes
            .iter()
            .position(|byte| ESCAPES[usize::from(*byte)] != 0)
            .unwrap_or(len)
    }
}

/// Defines `copy_clean` for a vector, from:
///
/// - `$width`, the bytes in a vector,
/// - `$copy`, which copies one from a pointer to another and returns the place
///   of its first byte that needs an escape, or `$width`,
/// - `$shorter`, which does the same as `copy_clean` for less than a vector.
#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
macro_rules! copy_clean {
    ($(#[$attr:meta])* $width:ident, $copy:path, $shorter:path) => {
        $(#[$attr])*
        #[inline]
        pub(super) fn copy_clean(out: &mut Vec<u8>, bytes: &[u8]) -> usize {
            let len = bytes.len();
            let Some(last) = len.checked_sub($width) else {
                return $shorter(out, bytes);
            };
            // One more for the quote that closes the string.
            out.reserve(len + 1);
            let written = out.len();
            let mut at = 0;
            // SAFETY: `at` is at most `last`, so the vector read at `at` ends
            // within `bytes`, and the one written there ends within the `len`
            // bytes of room that were just made after `written`. The two do not
            // overlap, as `out` is borrowed for writing. When the loop ends,
            // the first `clean` bytes of that room have been written.
            unsafe {
                let from = bytes.as_ptr();
                let to = out.as_mut_ptr().add(written);
                let clean = loop {
                    let clean = $copy(from.add(at), to.add(at));
                    if clean < $width {
                        break at + clean;
                    }
                    at += $width;
                    if at > last {
                        if at == len {
                            break len;
                        }
                        // The last vector may overlap the one before it, which
                        // was clean.
                        at = last;
                    }
                };
                out.set_len(written + clean);
                clean
            }
        }
    };
}

/// `copy_clean` for less than sixteen bytes.
#[cfg(any(
    all(
        target_arch = "aarch64",
        target_feature = "neon",
        target_endian = "little"
    ),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
#[inline]
fn copy_short(out: &mut Vec<u8>, bytes: &[u8]) -> usize {
    let clean = short_clean(bytes);
    let len = bytes.len();
    // One more for the quote that closes the string.
    out.reserve(len + 1);
    let Some(room) = out.spare_capacity_mut().get_mut(..len) else {
        return 0;
    };
    // All of it is copied, also what is not clean: a length that is not known is
    // what makes a short copy slow. The second part may overlap the first.
    if let (Some(start), Some(end)) = (bytes.first_chunk::<8>(), bytes.last_chunk::<8>()) {
        room[..8].copy_from_slice(&start.map(MaybeUninit::new));
        room[len - 8..].copy_from_slice(&end.map(MaybeUninit::new));
    } else if let (Some(start), Some(end)) = (bytes.first_chunk::<4>(), bytes.last_chunk::<4>()) {
        room[..4].copy_from_slice(&start.map(MaybeUninit::new));
        room[len - 4..].copy_from_slice(&end.map(MaybeUninit::new));
    } else {
        for (room, byte) in room.iter_mut().zip(bytes) {
            room.write(*byte);
        }
    }
    // SAFETY: the `len` bytes after the end of `out` have just been written, all
    // of them in each of the three cases as `len` is less than sixteen, and
    // `clean` is at most `len`.
    unsafe { out.set_len(out.len() + clean) };
    clean
}

#[cfg(all(
    target_arch = "aarch64",
    target_feature = "neon",
    target_endian = "little"
))]
mod neon {
    use core::arch::aarch64::{
        vceqq_u8, vcltq_u8, vdupq_n_u8, vget_lane_u64, vld1q_u8, vorrq_u8, vreinterpret_u64_u8,
        vreinterpretq_u16_u8, vshrn_n_u16, vst1q_u8,
    };

    const WIDTH: usize = 16;

    pub(super) fn write(out: &mut Vec<u8>, value: &str) {
        super::write_with(out, value, copy_clean);
    }

    copy_clean!(WIDTH, copy, super::copy_short);

    /// # Safety
    ///
    /// Sixteen bytes must be readable at `from` and writable at `to`.
    #[inline(always)]
    unsafe fn copy(from: *const u8, to: *mut u8) -> usize {
        // SAFETY: the caller answers for the pointers, neither of which has to
        // be aligned. This module is only built where NEON is always there.
        unsafe {
            let bytes = vld1q_u8(from);
            vst1q_u8(to, bytes);
            let found = vorrq_u8(
                vcltq_u8(bytes, vdupq_n_u8(0x20)),
                vorrq_u8(
                    vceqq_u8(bytes, vdupq_n_u8(b'"')),
                    vceqq_u8(bytes, vdupq_n_u8(b'\\')),
                ),
            );
            // Four bits for each byte, in order.
            let found = vshrn_n_u16::<4>(vreinterpretq_u16_u8(found));
            vget_lane_u64::<0>(vreinterpret_u64_u8(found)).trailing_zeros() as usize / 4
        }
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
mod sse2 {
    use core::arch::x86_64::{
        _mm_cmpeq_epi8, _mm_loadu_si128, _mm_min_epu8, _mm_movemask_epi8, _mm_or_si128,
        _mm_set1_epi8, _mm_storeu_si128,
    };

    const WIDTH: usize = 16;

    pub(super) fn write(out: &mut Vec<u8>, value: &str) {
        super::write_with(out, value, copy_clean);
    }

    copy_clean!(WIDTH, copy, super::copy_short);

    /// # Safety
    ///
    /// Sixteen bytes must be readable at `from` and writable at `to`.
    #[inline(always)]
    unsafe fn copy(from: *const u8, to: *mut u8) -> usize {
        // SAFETY: the caller answers for the pointers, neither of which has to
        // be aligned. This module is only built where SSE2 is always there.
        unsafe {
            let bytes = _mm_loadu_si128(from.cast());
            _mm_storeu_si128(to.cast(), bytes);
            let found = _mm_or_si128(
                _mm_cmpeq_epi8(_mm_min_epu8(bytes, _mm_set1_epi8(0x1f)), bytes),
                _mm_or_si128(
                    _mm_cmpeq_epi8(bytes, _mm_set1_epi8(b'"' as i8)),
                    _mm_cmpeq_epi8(bytes, _mm_set1_epi8(b'\\' as i8)),
                ),
            );
            // One bit for each byte, and one after them to stop at.
            (_mm_movemask_epi8(found) | 1 << WIDTH).trailing_zeros() as usize
        }
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
mod avx2 {
    use core::arch::x86_64::{
        _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_min_epu8, _mm256_movemask_epi8,
        _mm256_or_si256, _mm256_set1_epi8, _mm256_storeu_si256,
    };

    pub(super) const WIDTH: usize = 32;

    #[target_feature(enable = "avx2")]
    pub(super) fn write(out: &mut Vec<u8>, value: &str) {
        super::write_with(out, value, |out, bytes| copy_clean(out, bytes));
    }

    copy_clean!(
        #[target_feature(enable = "avx2")]
        WIDTH,
        copy,
        super::sse2::copy_clean
    );

    /// # Safety
    ///
    /// Thirty-two bytes must be readable at `from` and writable at `to`.
    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn copy(from: *const u8, to: *mut u8) -> usize {
        // SAFETY: the caller answers for the pointers, neither of which has to
        // be aligned.
        let bytes = unsafe {
            let bytes = _mm256_loadu_si256(from.cast());
            _mm256_storeu_si256(to.cast(), bytes);
            bytes
        };
        let found = _mm256_or_si256(
            _mm256_cmpeq_epi8(_mm256_min_epu8(bytes, _mm256_set1_epi8(0x1f)), bytes),
            _mm256_or_si256(
                _mm256_cmpeq_epi8(bytes, _mm256_set1_epi8(b'"' as i8)),
                _mm256_cmpeq_epi8(bytes, _mm256_set1_epi8(b'\\' as i8)),
            ),
        );
        // One bit for each byte. There are 32 zeros if none is set.
        _mm256_movemask_epi8(found).trailing_zeros() as usize
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
mod avx512 {
    use core::arch::x86_64::{
        __m512i, _mm512_cmpeq_epu8_mask, _mm512_cmplt_epu8_mask, _mm512_loadu_epi8,
        _mm512_mask_storeu_epi8, _mm512_maskz_loadu_epi8, _mm512_set1_epi8, _mm512_storeu_epi8,
    };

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

    #[target_feature(enable = "avx512bw")]
    pub(super) fn write(out: &mut Vec<u8>, value: &str) {
        super::write_with(out, value, |out, bytes| copy_clean(out, bytes));
    }

    /// The last bytes, of any number, are read and written with a mask, so there
    /// is no other way for what does not fill a vector.
    #[inline]
    #[target_feature(enable = "avx512bw")]
    fn copy_clean(out: &mut Vec<u8>, bytes: &[u8]) -> usize {
        let len = bytes.len();
        // One more for the quote that closes the string.
        out.reserve(len + 1);
        let written = out.len();
        let mut at = 0;
        // SAFETY: a whole vector is copied where `at` is 64 less than `len` or
        // more, and otherwise only the bytes with a bit in `wanted`, which has
        // one for each of the bytes from `at` to `len`. So the bytes read are in
        // `bytes`, and the ones written in the `len` bytes of room that were
        // just made after `written`. The two do not overlap, as `out` is
        // borrowed for writing. `at` only grows past bytes that were written,
        // so in the end the first `at` bytes of that room have been.
        unsafe {
            let from = bytes.as_ptr();
            let to = out.as_mut_ptr().add(written);
            loop {
                if len - at < WIDTH {
                    if at < len {
                        let wanted = u64::MAX >> (WIDTH - (len - at));
                        let vector = _mm512_maskz_loadu_epi8(wanted, from.add(at).cast());
                        _mm512_mask_storeu_epi8(to.add(at).cast(), wanted, vector);
                        at += clean(vector).min(len - at);
                    }
                    break;
                }
                let vector = _mm512_loadu_epi8(from.add(at).cast());
                _mm512_storeu_epi8(to.add(at).cast(), vector);
                let clean = clean(vector);
                if clean < WIDTH {
                    at += clean;
                    break;
                }
                // Some bytes are copied twice for the later writes to be to one
                // cache line each.
                at = match to.align_offset(WIDTH) {
                    first @ 1..WIDTH if at == 0 && len >= LONG => first,
                    _ => at + WIDTH,
                };
            }
            out.set_len(written + at);
        }
        at
    }

    /// The place of the first byte that needs an escape, or 64.
    #[inline]
    #[target_feature(enable = "avx512bw")]
    fn clean(bytes: __m512i) -> usize {
        let found = _mm512_cmplt_epu8_mask(bytes, _mm512_set1_epi8(0x20))
            | _mm512_cmpeq_epu8_mask(bytes, _mm512_set1_epi8(b'"' as i8))
            | _mm512_cmpeq_epu8_mask(bytes, _mm512_set1_epi8(b'\\' as i8));
        found.trailing_zeros() as usize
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
        #[cfg(all(
            target_arch = "aarch64",
            target_feature = "neon",
            target_endian = "little"
        ))]
        kernels.push(("neon", neon::write));
        #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
        {
            kernels.push(("sse2", sse2::write));
            if std::arch::is_x86_feature_detected!("avx2") {
                // SAFETY: the processor has AVX2.
                kernels.push(("avx2", |out, value| unsafe { avx2::write(out, value) }));
            } else {
                eprintln!("no AVX2 here, so its kernel is not tested");
            }
            // Also where it is not used because of the clock.
            if std::arch::is_x86_feature_detected!("avx512bw") {
                // SAFETY: the processor has AVX-512BW.
                kernels.push(("avx512", |out, value| unsafe { avx512::write(out, value) }));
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
    fn short_clean_finds_the_first() {
        for len in 0..16 {
            for first in 0..=len {
                for second in first..=len {
                    // 0x80 and 0xa2 are a space and a quote but for the high
                    // bit, and 0x21 is next to a quote.
                    for fill in [b'a', 0x80, 0xa2, 0xff, 0x20, 0x21, 0x5d] {
                        for escaped in [0, 0x1f, b'"', b'\\'] {
                            let mut bytes = vec![fill; len];
                            for at in [first, second] {
                                if let Some(byte) = bytes.get_mut(at) {
                                    *byte = escaped;
                                }
                            }
                            assert_eq!(short_clean(&bytes), first, "{bytes:?}");
                        }
                    }
                }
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
            assert!(out.capacity() < clean.len() + 64, "{name}");

            // An escape makes it grow, but not by a guess at the worst.
            let mut out = Vec::new();
            write(&mut out, &escaped);
            assert!(out.capacity() < 2 * escaped.len() + 64, "{name}");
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
