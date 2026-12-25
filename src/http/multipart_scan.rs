//! Finds the line that ends a part of a multipart body.
//!
//! Every byte of an upload is looked at here, so this is what an upload costs
//! besides copying it.
//!
//! A place can only be a match if the first and the last byte of the delimiter
//! stand where they should. The kernels ask that of 64 places at a time, and
//! compare the whole delimiter only where the answer is yes. The first byte is a
//! carriage return and the last one belongs to the boundary, so text full of
//! line ends or dashes does not slow them down.

/// How many places a kernel looks at in one step.
#[cfg(any(
    all(target_arch = "aarch64", target_feature = "neon"),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
const STEP: usize = 64;

/// The place of the first `needle` in `haystack`.
#[inline]
pub(super) fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    // The standard library keeps the answers of the detection.
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    {
        if avx512::is_available() {
            // SAFETY: the processor has both features that the function asks for.
            return unsafe { avx512::find(haystack, needle) };
        }
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: the processor has AVX2, which is all the function asks for.
            return unsafe { avx2::find(haystack, needle) };
        }
        sse2::find(haystack, needle)
    }
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    {
        neon::find(haystack, needle)
    }
    #[cfg(not(any(
        all(target_arch = "aarch64", target_feature = "neon"),
        all(target_arch = "x86_64", target_feature = "sse2"),
    )))]
    {
        scalar_find(haystack, needle)
    }
}

/// One place at a time. What the others are held against, what they use for a
/// haystack shorter than one step, and what targets without one of them use.
fn scalar_find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// The first place whose bit is set and where the whole needle stands. Bit `i`
/// is for the place `at + i`.
#[cfg(any(
    all(target_arch = "aarch64", target_feature = "neon"),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
#[inline(always)]
fn confirm(haystack: &[u8], needle: &[u8], at: usize, mut places: u64) -> Option<usize> {
    while places != 0 {
        let place = at + places.trailing_zeros() as usize;
        if haystack
            .get(place..)
            .is_some_and(|rest| rest.starts_with(needle))
        {
            return Some(place);
        }
        places &= places - 1;
    }
    None
}

/// Searches with a kernel for one step.
///
/// `places(first, last)` gets two pointers and returns which of the [`STEP`]
/// places have the first byte of the needle at `first` and its last byte at
/// `last`.
///
/// # Safety
///
/// `places` must read no more than [`STEP`] bytes from each pointer, and must
/// be sound to call on this processor.
#[cfg(any(
    all(target_arch = "aarch64", target_feature = "neon"),
    all(target_arch = "x86_64", target_feature = "sse2"),
))]
#[inline(always)]
unsafe fn find_with(
    haystack: &[u8],
    needle: &[u8],
    places: impl Fn(*const u8, *const u8) -> u64,
) -> Option<usize> {
    let span = needle.len().saturating_sub(1);
    // The last place from which a whole step can be read.
    let Some(stop) = haystack.len().checked_sub(span + STEP) else {
        return scalar_find(haystack, needle);
    };
    if needle.is_empty() {
        return Some(0);
    }
    let mut at = 0;
    loop {
        // SAFETY: `at <= stop`, so `at + span + STEP <= haystack.len()`, and both
        // pointers have `STEP` bytes of the haystack behind them.
        let found = unsafe {
            let first = haystack.as_ptr().add(at);
            places(first, first.add(span))
        };
        if found != 0
            && let Some(place) = confirm(haystack, needle, at, found)
        {
            return Some(place);
        }
        if at == stop {
            return None;
        }
        // The last step overlaps the one before it, which had no match.
        at = (at + STEP).min(stop);
    }
}

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
mod neon {
    use core::arch::aarch64::*;

    pub(super) fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        let (Some(&first), Some(&last)) = (needle.first(), needle.last()) else {
            return Some(0);
        };
        // SAFETY: `places` reads 64 bytes from each pointer, and the target has
        // NEON.
        unsafe { super::find_with(haystack, needle, |a, b| places(a, b, first, last)) }
    }

    /// # Safety
    ///
    /// Both pointers must have 64 bytes behind them.
    #[inline(always)]
    unsafe fn places(a: *const u8, b: *const u8, first: u8, last: u8) -> u64 {
        // SAFETY: the target has NEON, and the loads stay within the 64 bytes
        // that the caller vouches for.
        unsafe {
            let (first, last) = (vdupq_n_u8(first), vdupq_n_u8(last));
            let look = |at: usize| {
                vandq_u8(
                    vceqq_u8(vld1q_u8(a.add(at)), first),
                    vceqq_u8(vld1q_u8(b.add(at)), last),
                )
            };
            let found = [look(0), look(16), look(32), look(48)];
            let any = vorrq_u8(vorrq_u8(found[0], found[1]), vorrq_u8(found[2], found[3]));
            // Half a byte for each byte.
            let any = vshrn_n_u16::<4>(vreinterpretq_u16_u8(any));
            if vget_lane_u64::<0>(vreinterpret_u64_u8(any)) == 0 {
                return 0;
            }
            // Each byte keeps the bit of its place among eight, and adding
            // neighbours three times leaves one byte for each eight.
            const BITS: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];
            let bits = vld1q_u8(BITS.as_ptr());
            let low = vpaddq_u8(vandq_u8(found[0], bits), vandq_u8(found[1], bits));
            let high = vpaddq_u8(vandq_u8(found[2], bits), vandq_u8(found[3], bits));
            let all = vpaddq_u8(low, high);
            // The low byte comes first, whatever the byte order of the target.
            let mut bytes = [0; 16];
            vst1q_u8(bytes.as_mut_ptr(), vpaddq_u8(all, all));
            u64::from_le_bytes([
                bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
            ])
        }
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
mod sse2 {
    use core::arch::x86_64::*;

    pub(super) fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        let (Some(&first), Some(&last)) = (needle.first(), needle.last()) else {
            return Some(0);
        };
        // SAFETY: `places` reads 64 bytes from each pointer, and the target has
        // SSE2.
        unsafe { super::find_with(haystack, needle, |a, b| places(a, b, first, last)) }
    }

    /// # Safety
    ///
    /// Both pointers must have 64 bytes behind them.
    #[inline(always)]
    unsafe fn places(a: *const u8, b: *const u8, first: u8, last: u8) -> u64 {
        // SAFETY: the target has SSE2, and the loads, which need no alignment,
        // stay within the 64 bytes that the caller vouches for.
        unsafe {
            let (first, last) = (_mm_set1_epi8(first as i8), _mm_set1_epi8(last as i8));
            let look = |at: usize| {
                let a = _mm_loadu_si128(a.add(at).cast());
                let b = _mm_loadu_si128(b.add(at).cast());
                _mm_and_si128(_mm_cmpeq_epi8(a, first), _mm_cmpeq_epi8(b, last))
            };
            let found = [look(0), look(16), look(32), look(48)];
            let any = _mm_or_si128(
                _mm_or_si128(found[0], found[1]),
                _mm_or_si128(found[2], found[3]),
            );
            if _mm_movemask_epi8(any) == 0 {
                return 0;
            }
            let bits = |found| u64::from(_mm_movemask_epi8(found) as u32);
            bits(found[0]) | bits(found[1]) << 16 | bits(found[2]) << 32 | bits(found[3]) << 48
        }
    }
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
mod avx2 {
    use core::arch::x86_64::*;

    /// # Safety
    ///
    /// The processor must have AVX2.
    #[target_feature(enable = "avx2")]
    pub(super) unsafe fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        let (Some(&first), Some(&last)) = (needle.first(), needle.last()) else {
            return Some(0);
        };
        // SAFETY: `places` reads 64 bytes from each pointer, and the caller
        // vouches for AVX2.
        unsafe { super::find_with(haystack, needle, |a, b| places(a, b, first, last)) }
    }

    /// # Safety
    ///
    /// The processor must have AVX2, and both pointers must have 64 bytes behind
    /// them.
    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn places(a: *const u8, b: *const u8, first: u8, last: u8) -> u64 {
        // SAFETY: the loads need no alignment and stay within the 64 bytes that
        // the caller vouches for.
        let [a_low, a_high, b_low, b_high] = unsafe {
            [
                _mm256_loadu_si256(a.cast()),
                _mm256_loadu_si256(a.add(32).cast()),
                _mm256_loadu_si256(b.cast()),
                _mm256_loadu_si256(b.add(32).cast()),
            ]
        };
        let (first, last) = (_mm256_set1_epi8(first as i8), _mm256_set1_epi8(last as i8));
        let low = _mm256_and_si256(
            _mm256_cmpeq_epi8(a_low, first),
            _mm256_cmpeq_epi8(b_low, last),
        );
        let high = _mm256_and_si256(
            _mm256_cmpeq_epi8(a_high, first),
            _mm256_cmpeq_epi8(b_high, last),
        );
        if _mm256_movemask_epi8(_mm256_or_si256(low, high)) == 0 {
            return 0;
        }
        u64::from(_mm256_movemask_epi8(low) as u32)
            | u64::from(_mm256_movemask_epi8(high) as u32) << 32
    }
}

/// One comparison answers for 64 places, and a masked load reads what is left
/// at the end, so there is neither an overlapping step nor a scalar tail.
#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
mod avx512 {
    use core::arch::x86_64::*;

    use super::STEP;

    /// Whether to use this module.
    ///
    /// VBMI2 is not used. It leaves out the processors before Ice Lake, which
    /// lower their clock when they use vectors of this size, for everything else
    /// that they run as well.
    #[inline]
    pub(super) fn is_available() -> bool {
        std::arch::is_x86_feature_detected!("avx512f")
            && std::arch::is_x86_feature_detected!("avx512bw")
            && std::arch::is_x86_feature_detected!("avx512vbmi2")
    }

    /// # Safety
    ///
    /// The processor must have AVX-512F and AVX-512BW.
    #[target_feature(enable = "avx512f,avx512bw")]
    pub(super) unsafe fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        let (Some(&first), Some(&last)) = (needle.first(), needle.last()) else {
            return Some(0);
        };
        let span = needle.len() - 1;
        // How many places there are.
        let count = haystack.len().checked_sub(span)?;
        let (first, last) = (_mm512_set1_epi8(first as i8), _mm512_set1_epi8(last as i8));
        let mut at = 0;
        while at < count {
            let left = count - at;
            let read: __mmask64 = if left >= STEP {
                u64::MAX
            } else {
                (1 << left) - 1
            };
            // SAFETY: a masked load touches only the bytes whose bit is set, which
            // are the next `min(left, 64)` ones. `at + left + span` is the length
            // of the haystack, so they are within it for both loads.
            let (a, b) = unsafe {
                let a = haystack.as_ptr().add(at);
                (
                    _mm512_maskz_loadu_epi8(read, a.cast()),
                    _mm512_maskz_loadu_epi8(read, a.add(span).cast()),
                )
            };
            // A byte that was not read counts for nothing, whatever the needle.
            let found = _mm512_mask_cmpeq_epi8_mask(read, a, first);
            let found = _mm512_mask_cmpeq_epi8_mask(found, b, last);
            if found != 0
                && let Some(place) = super::confirm(haystack, needle, at, found)
            {
                return Some(place);
            }
            at += STEP;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Find = fn(&[u8], &[u8]) -> Option<usize>;

    const NEEDLE: &[u8] = b"\r\n------WebKitFormBoundary7MA4YWxkTrZu0gW";

    /// Every kernel that this processor can run.
    fn kernels() -> Vec<(&'static str, Find)> {
        let mut kernels: Vec<(&'static str, Find)> = vec![("chosen", find)];
        #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
        kernels.push(("neon", neon::find));
        #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
        {
            kernels.push(("sse2", sse2::find));
            if std::arch::is_x86_feature_detected!("avx2") {
                // SAFETY: the processor has AVX2.
                kernels.push(("avx2", |h, n| unsafe { avx2::find(h, n) }));
            }
            if std::arch::is_x86_feature_detected!("avx512f")
                && std::arch::is_x86_feature_detected!("avx512bw")
            {
                // SAFETY: the processor has AVX-512F and AVX-512BW.
                kernels.push(("avx512", |h, n| unsafe { avx512::find(h, n) }));
            }
        }
        kernels
    }

    /// Bodies that make as many places as possible look like a match.
    fn fillings() -> Vec<Vec<u8>> {
        let last = NEEDLE[NEEDLE.len() - 1];
        let mut near_miss = NEEDLE.to_vec();
        near_miss[20] ^= 1;
        let mut cut = NEEDLE[..NEEDLE.len() - 3].to_vec();
        cut.extend([b'x', b'y', last]);
        vec![
            b"a".to_vec(),
            b"\r".to_vec(),
            b"-".to_vec(),
            b"\0".to_vec(),
            b"\r\n--".to_vec(),
            vec![b'\r', last],
            near_miss,
            cut,
            NEEDLE[..NEEDLE.len() - 1].to_vec(),
        ]
    }

    #[test]
    fn test_scalar() {
        assert_eq!(scalar_find(b"", b"ab"), None);
        assert_eq!(scalar_find(b"a", b"ab"), None);
        assert_eq!(scalar_find(b"ab", b"ab"), Some(0));
        assert_eq!(scalar_find(b"aabab", b"ab"), Some(1));
        assert_eq!(scalar_find(b"aab", b""), Some(0));
    }

    /// The needle at every place of a body of every length around the edges of
    /// one and two steps, and none at all.
    #[test]
    fn test_kernels_agree() {
        // The slice starts at another alignment each time.
        let mut buffer = Vec::new();
        for filling in fillings() {
            for len in (0..=2 * 64 + NEEDLE.len() + 2).chain([300]) {
                let body: Vec<u8> = filling.iter().copied().cycle().take(len).collect();
                for at in (0..=len).map(Some).chain([None]) {
                    buffer.clear();
                    let shift = len % 7;
                    buffer.resize(shift, 0);
                    let at = at.unwrap_or(len);
                    buffer.extend_from_slice(&body[..at]);
                    if at < len {
                        buffer.extend_from_slice(NEEDLE);
                    }
                    buffer.extend_from_slice(&body[at..]);
                    let haystack = &buffer[shift..];
                    let expected = scalar_find(haystack, NEEDLE);
                    assert!(at == len || expected.is_some_and(|place| place <= at));
                    for (name, find) in kernels() {
                        assert_eq!(find(haystack, NEEDLE), expected, "{name} {len} {at}");
                    }
                }
            }
        }
    }

    #[test]
    fn test_needles_of_every_length() {
        for (name, find) in kernels() {
            for len in 0..=130 {
                let needle: Vec<u8> = (0..len).map(|at| b'a' + (at % 23) as u8).collect();
                assert_eq!(find(&needle, &needle), Some(0), "{name} {len}");
                for before in [0, 1, 15, 16, 63, 64, 65, 127, 128, 200] {
                    let mut haystack = vec![b'z'; before];
                    haystack.extend_from_slice(&needle);
                    haystack.extend_from_slice(b"zz");
                    let expected = scalar_find(&haystack, &needle);
                    assert_eq!(find(&haystack, &needle), expected, "{name} {len} {before}");
                    // All but the last byte.
                    if let Some(short) = needle.len().checked_sub(1) {
                        let haystack = &haystack[..before + short];
                        let expected = scalar_find(haystack, &needle);
                        assert_eq!(find(haystack, &needle), expected, "{name} {len} {before}");
                    }
                }
            }
        }
    }

    /// Prints bytes per second, the best of several runs.
    #[test]
    #[ignore = "measures time, which only means something in a release build"]
    fn speed() {
        use std::{hint::black_box, time::Instant};

        for (name, find) in kernels() {
            for len in [64 * 1024, 8 * 1024 * 1024] {
                for filling in fillings() {
                    let body: Vec<u8> = filling.iter().copied().cycle().take(len).collect();
                    let runs = 64 * 1024 * 1024 / len;
                    let best = (0..9)
                        .map(|_| {
                            let start = Instant::now();
                            for _ in 0..runs {
                                assert_eq!(find(black_box(&body), black_box(NEEDLE)), None);
                            }
                            start.elapsed()
                        })
                        .min()
                        .unwrap();
                    let speed = (runs * len) as f64 / best.as_secs_f64() / 1e9;
                    let filling = String::from_utf8_lossy(&filling);
                    println!("{name:<7} {len:>8} {speed:>6.1} GB/s {filling:?}");
                }
            }
        }
    }
}
