//! Vectorized cell-word loops with runtime-detected tiers: AVX2, then SSE4.1, then scalar.
//!
//! Every helper has a plain-Rust fallback, so the binary still runs on any CPU and any
//! architecture; the vector paths just make the common cell-word work — writing plain text,
//! scanning for wide glyphs, narrowing cells to encoded bytes — several times faster.
//!
//! A cell word is `char << 11 | geometry bits (10, 9) | style id (8..0)` (see `cell.rs`).

#[cfg(target_arch = "x86_64")]
mod imp {
    use core::arch::x86_64::*;
    use std::sync::OnceLock;

    pub fn avx2() -> bool {
        static S: OnceLock<bool> = OnceLock::new();
        *S.get_or_init(|| std::arch::is_x86_feature_detected!("avx2"))
    }

    pub fn sse41() -> bool {
        static S: OnceLock<bool> = OnceLock::new();
        *S.get_or_init(|| std::arch::is_x86_feature_detected!("sse4.1"))
    }

    /// Writes `src` as plain cell words `dst[k] = (src[k] as u32) << 11 | style`, but only
    /// across stretches whose existing words have no geometry bits (10/9) set — overwriting
    /// half of a wide glyph would orphan the other half. Returns false as soon as a wide cell
    /// is found (words before it are already overwritten; the caller re-runs its careful
    /// per-cell path, which rewrites those words identically and fixes the wide cell).
    ///
    /// # Safety
    /// AVX2 must be available; `dst` must be valid for `src.len()` words.
    #[target_feature(enable = "avx2")]
    pub unsafe fn try_write_plain_words_avx2(dst: *mut u32, src: &[u8], style: u32) -> bool {
        // SAFETY: caller guaranteed the target feature and pointer validity.
        unsafe {

        let id = _mm256_set1_epi32(style as i32);
        let geom = _mm256_set1_epi32(0x600);
        let n = src.len();
        let p = src.as_ptr();
        let mut i = 0;
        // Branchless: write everything, OR the wide-glyph bits of the overwritten words into
        // `any`. If any appear, the caller re-runs its careful path, which rewrites the same
        // plain values and repairs the wide glyphs (the blind writes are idempotent).
        let mut any = _mm256_setzero_si256();
        while i + 8 <= n {
            let old = _mm256_loadu_si256(dst.add(i) as *const __m256i);
            any = _mm256_or_si256(any, _mm256_and_si256(old, geom));
            let bytes = (p.add(i) as *const u64).read_unaligned() as i64;
            let w = _mm256_cvtepu8_epi32(_mm_cvtsi64_si128(bytes));
            _mm256_storeu_si256(
                dst.add(i) as *mut __m256i,
                _mm256_or_si256(_mm256_slli_epi32(w, 11), id),
            );
            i += 8;
        }
        let mut any_scalar = _mm256_testz_si256(any, any) == 0;
        if i + 4 <= n {
            let old = _mm_loadu_si128(dst.add(i) as *const __m128i);
            let m = _mm_and_si128(old, _mm_set1_epi32(0x600));
            any_scalar |= _mm_testz_si128(m, m) == 0;
            let bytes = (p.add(i) as *const u32).read_unaligned() as i32;
            let w = _mm_cvtepu8_epi32(_mm_cvtsi32_si128(bytes));
            _mm_storeu_si128(
                dst.add(i) as *mut __m128i,
                _mm_or_si128(_mm_slli_epi32(w, 11), _mm_set1_epi32(style as i32)),
            );
            i += 4;
        }
        while i < n {
            any_scalar |= *dst.add(i) & 0x600 != 0;
            *dst.add(i) = ((src[i] as u32) << 11) | style;
            i += 1;
        }
        !any_scalar
    
        }
    }

    /// Writes `src` as plain cell words `dst[k] = (src[k] as u32) << 11 | style` with no check
    /// of the previous contents. Used for writes into freshly reserved memory.
    ///
    /// # Safety
    /// AVX2 must be available; `dst` must be valid for `src.len()` words.
    #[target_feature(enable = "avx2")]
    pub unsafe fn write_plain_words_avx2(dst: *mut u32, src: &[u8], style: u32) {
        // SAFETY: caller guaranteed the target feature and pointer validity.
        unsafe {

        let id = _mm256_set1_epi32(style as i32);
        let n = src.len();
        let p = src.as_ptr();
        let mut i = 0;
        while i + 8 <= n {
            let bytes = (p.add(i) as *const u64).read_unaligned() as i64;
            let w = _mm256_cvtepu8_epi32(_mm_cvtsi64_si128(bytes));
            _mm256_storeu_si256(
                dst.add(i) as *mut __m256i,
                _mm256_or_si256(_mm256_slli_epi32(w, 11), id),
            );
            i += 8;
        }
        if i + 4 <= n {
            let bytes = (p.add(i) as *const u32).read_unaligned() as i32;
            let w = _mm_cvtepu8_epi32(_mm_cvtsi32_si128(bytes));
            _mm_storeu_si128(
                dst.add(i) as *mut __m128i,
                _mm_or_si128(_mm_slli_epi32(w, 11), _mm_set1_epi32(style as i32)),
            );
            i += 4;
        }
        while i < n {
            *dst.add(i) = ((src[i] as u32) << 11) | style;
            i += 1;
        }
    
        }
    }

    /// Unchecked SSE4.1 write of the same shape (freshly reserved memory only).
    ///
    /// # Safety
    /// SSE4.1 must be available; `dst` must be valid for `src.len()` words.
    #[target_feature(enable = "sse4.1")]
    pub unsafe fn write_plain_words_sse41(dst: *mut u32, src: &[u8], style: u32) {
        // SAFETY: caller guaranteed the target feature and pointer validity.
        unsafe {

        let id = _mm_set1_epi32(style as i32);
        let n = src.len();
        let p = src.as_ptr();
        let mut i = 0;
        while i + 8 <= n {
            let a = (p.add(i) as *const u32).read_unaligned() as i32;
            let b = (p.add(i + 4) as *const u32).read_unaligned() as i32;
            let wa = _mm_cvtepu8_epi32(_mm_cvtsi32_si128(a));
            let wb = _mm_cvtepu8_epi32(_mm_cvtsi32_si128(b));
            _mm_storeu_si128(
                dst.add(i) as *mut __m128i,
                _mm_or_si128(_mm_slli_epi32(wa, 11), id),
            );
            _mm_storeu_si128(
                dst.add(i + 4) as *mut __m128i,
                _mm_or_si128(_mm_slli_epi32(wb, 11), id),
            );
            i += 8;
        }
        while i + 4 <= n {
            let a = (p.add(i) as *const u32).read_unaligned() as i32;
            let w = _mm_cvtepu8_epi32(_mm_cvtsi32_si128(a));
            _mm_storeu_si128(
                dst.add(i) as *mut __m128i,
                _mm_or_si128(_mm_slli_epi32(w, 11), id),
            );
            i += 4;
        }
        while i < n {
            *dst.add(i) = ((src[i] as u32) << 11) | style;
            i += 1;
        }
    
        }
    }

    /// SSE4.1 version of `try_write_plain_words_avx2` with the same semantics.
    ///
    /// # Safety
    /// SSE4.1 must be available; `dst` must be valid for `src.len()` words.
    #[target_feature(enable = "sse4.1")]
    pub unsafe fn try_write_plain_words_sse41(dst: *mut u32, src: &[u8], style: u32) -> bool {
        // SAFETY: caller guaranteed the target feature and pointer validity.
        unsafe {

        let id = _mm_set1_epi32(style as i32);
        let geom = _mm_set1_epi32(0x600);
        let n = src.len();
        let p = src.as_ptr();
        let mut i = 0;
        // two independent 4-cell streams
        while i + 8 <= n {
            let olda = _mm_loadu_si128(dst.add(i) as *const __m128i);
            let ma = _mm_and_si128(olda, geom);
            let oldb = _mm_loadu_si128(dst.add(i + 4) as *const __m128i);
            let mb = _mm_and_si128(oldb, geom);
            if _mm_testz_si128(ma, ma) == 0 || _mm_testz_si128(mb, mb) == 0 {
                return false;
            }
            let a = (p.add(i) as *const u32).read_unaligned() as i32;
            let b = (p.add(i + 4) as *const u32).read_unaligned() as i32;
            let wa = _mm_cvtepu8_epi32(_mm_cvtsi32_si128(a));
            let wb = _mm_cvtepu8_epi32(_mm_cvtsi32_si128(b));
            _mm_storeu_si128(
                dst.add(i) as *mut __m128i,
                _mm_or_si128(_mm_slli_epi32(wa, 11), id),
            );
            _mm_storeu_si128(
                dst.add(i + 4) as *mut __m128i,
                _mm_or_si128(_mm_slli_epi32(wb, 11), id),
            );
            i += 8;
        }
        while i + 4 <= n {
            let old = _mm_loadu_si128(dst.add(i) as *const __m128i);
            let m = _mm_and_si128(old, geom);
            if _mm_testz_si128(m, m) == 0 {
                return false;
            }
            let a = (p.add(i) as *const u32).read_unaligned() as i32;
            let w = _mm_cvtepu8_epi32(_mm_cvtsi32_si128(a));
            _mm_storeu_si128(
                dst.add(i) as *mut __m128i,
                _mm_or_si128(_mm_slli_epi32(w, 11), id),
            );
            i += 4;
        }
        while i < n {
            if *dst.add(i) & 0x600 != 0 {
                return false;
            }
            *dst.add(i) = ((src[i] as u32) << 11) | style;
            i += 1;
        }
        true
    
        }
    }

    /// Length of the prefix of `words` where every word is a plain narrow printable cell of
    /// style `tag`: `(w & 0x7FF) == tag` (geometry clear, style matches) and `(w >> 11)` in
    /// 0x20..=0x7E.
    ///
    /// # Safety
    /// AVX2 must be available.
    #[target_feature(enable = "avx2")]
    pub unsafe fn plain_prefix_len_avx2(words: &[u32], tag: u32) -> usize {
        // SAFETY: caller guaranteed the target feature and pointer validity.
        unsafe {

        let tagv = _mm256_set1_epi32(tag as i32);
        let low_mask = _mm256_set1_epi32(0x7FF);
        let base = _mm256_set1_epi32(0x20);
        let maxc = _mm256_set1_epi32(0x5E);
        let n = words.len();
        let mut i = 0;
        while i + 8 <= n {
            let v = _mm256_loadu_si256(words.as_ptr().add(i) as *const __m256i);
            let lo = _mm256_and_si256(v, low_mask);
            let ok_style = _mm256_cmpeq_epi32(lo, tagv);
            let s = _mm256_sub_epi32(_mm256_srli_epi32(v, 11), base);
            let too_big = _mm256_cmpgt_epi32(s, maxc);
            let ok = _mm256_andnot_si256(too_big, ok_style);
            if _mm256_movemask_epi8(ok) != -1 {
                break;
            }
            i += 8;
        }
        // tail: word by word
        while i < n {
            let w = words[i];
            if (w & 0x7FF) != tag || !((0x20..=0x7E).contains(&(w >> 11))) {
                break;
            }
            i += 1;
        }
        i
    
        }
    }

    /// SSE4.1 version of `plain_prefix_len_avx2`.
    ///
    /// # Safety
    /// SSE4.1 must be available.
    #[target_feature(enable = "sse4.1")]
    pub unsafe fn plain_prefix_len_sse41(words: &[u32], tag: u32) -> usize {
        // SAFETY: caller guaranteed the target feature and pointer validity.
        unsafe {

        let tagv = _mm_set1_epi32(tag as i32);
        let low_mask = _mm_set1_epi32(0x7FF);
        let base = _mm_set1_epi32(0x20);
        let maxc = _mm_set1_epi32(0x5E);
        let n = words.len();
        let mut i = 0;
        while i + 4 <= n {
            let v = _mm_loadu_si128(words.as_ptr().add(i) as *const __m128i);
            let lo = _mm_and_si128(v, low_mask);
            let ok_style = _mm_cmpeq_epi32(lo, tagv);
            let s = _mm_sub_epi32(_mm_srli_epi32(v, 11), base);
            let too_big = _mm_cmpgt_epi32(s, maxc);
            let ok = _mm_andnot_si128(too_big, ok_style);
            if _mm_movemask_ps(_mm_castsi128_ps(ok)) != 0xF {
                break;
            }
            i += 4;
        }
        while i < n {
            let w = words[i];
            if (w & 0x7FF) != tag || !((0x20..=0x7E).contains(&(w >> 11))) {
                break;
            }
            i += 1;
        }
        i
    
        }
    }

    /// Appends the low byte `(w >> 11)` of every plain-ASCII word to `dst` (which must have
    /// room for `words.len()` bytes). Only valid on words already known printable.
    ///
    /// # Safety
    /// SSE4.1 must be available; `dst` must be valid for `words.len()` writes.
    #[target_feature(enable = "sse4.1")]
    pub unsafe fn narrow_to_bytes(words: &[u32], dst: *mut u8) {
        // SAFETY: caller guaranteed the target feature and pointer validity.
        unsafe {

        let n = words.len();
        let mut i = 0;
        // 16 words at a time: pack four quads into one 16-byte store.
        while i + 16 <= n {
            let a = _mm_loadu_si128(words.as_ptr().add(i) as *const __m128i);
            let b = _mm_loadu_si128(words.as_ptr().add(i + 4) as *const __m128i);
            let c = _mm_loadu_si128(words.as_ptr().add(i + 8) as *const __m128i);
            let d = _mm_loadu_si128(words.as_ptr().add(i + 12) as *const __m128i);
            let ab = _mm_packus_epi32(_mm_srli_epi32(a, 11), _mm_srli_epi32(b, 11));
            let cd = _mm_packus_epi32(_mm_srli_epi32(c, 11), _mm_srli_epi32(d, 11));
            let bytes = _mm_packus_epi16(ab, cd); // a0..a3, b0..b3, c0..c3, d0..d3
            _mm_storeu_si128(dst.add(i) as *mut __m128i, bytes);
            i += 16;
        }
        while i + 4 <= n {
            let v = _mm_loadu_si128(words.as_ptr().add(i) as *const __m128i);
            let p16 = _mm_packus_epi32(_mm_srli_epi32(v, 11), _mm_srli_epi32(v, 11));
            let p8 = _mm_packus_epi16(p16, p16);
            // store exactly the 4 meaningful bytes
            let b = _mm_cvtsi128_si32(p8);
            (dst.add(i) as *mut u32).write_unaligned(b as u32);
            i += 4;
        }
        while i < n {
            *dst.add(i) = (words[i] >> 11) as u8;
            i += 1;
        }
    
        }
    }
}

#[cfg(target_arch = "x86_64")]
pub use imp::avx2;

/// Writes `src` (printable ASCII) into `dst` as plain cell words `(b << 11) | style`, unless a
/// word with geometry bits appears under the write — then returns false without finishing (the
/// words before that point are already written and are safe to rewrite identically).
/// `dst.len()` must be at least `src.len()`.
#[inline]
pub fn try_write_plain_words(dst: &mut [u32], src: &[u8], style: u32) -> bool {
    debug_assert!(dst.len() >= src.len());
    #[cfg(target_arch = "x86_64")]
    {
        if imp::avx2() {
            // SAFETY: dst is valid for src.len() writes (debug_assert documents the contract
            // every caller already guarantees by slicing to the write length).
            return unsafe { imp::try_write_plain_words_avx2(dst.as_mut_ptr(), src, style) };
        }
        if imp::sse41() {
            return unsafe { imp::try_write_plain_words_sse41(dst.as_mut_ptr(), src, style) };
        }
    }
    for (w, &b) in dst.iter_mut().zip(src.iter()) {
        if *w & 0x600 != 0 {
            return false;
        }
        *w = ((b as u32) << 11) | style;
    }
    true
}

/// Length of the prefix of `words` where every word is a plain narrow printable cell of `tag`.
#[inline]
pub fn plain_prefix_len(words: &[u32], tag: u32) -> usize {
    #[cfg(target_arch = "x86_64")]
    {
        if imp::avx2() {
            // SAFETY: read-only scan of a valid slice.
            return unsafe { imp::plain_prefix_len_avx2(words, tag) };
        }
        if imp::sse41() {
            return unsafe { imp::plain_prefix_len_sse41(words, tag) };
        }
    }
    let mut i = 0;
    while i < words.len() {
        let w = words[i];
        if (w & 0x7FF) != tag || !((0x20..=0x7E).contains(&(w >> 11))) {
            break;
        }
        i += 1;
    }
    i
}

/// Appends `(w >> 11) as u8` for every word to `out`. The words must be plain printable
/// cells (only their char byte survives, exactly like the scalar narrowing).
#[inline]
pub fn narrow_words_to_buf(words: &[u32], out: &mut Vec<u8>) {
    out.reserve(words.len());
    let written = out.len();
    #[cfg(target_arch = "x86_64")]
    {
        if imp::sse41() {
            // SAFETY: `reserve` above guarantees `words.len()` spare bytes; the SIMD writes
            // stay inside that region, and the length is fixed in one step afterwards.
            unsafe {
                imp::narrow_to_bytes(words, out.as_mut_ptr().add(written));
                out.set_len(written + words.len());
            }
            return;
        }
    }
    for &w in words {
        out.push((w >> 11) as u8);
    }
}

/// Appends `src` (printable ASCII) to `out` as plain narrow cells of `style`, writing
/// directly into the reserved spare capacity. Vectorized when AVX2/SSE4.1 is available.
#[inline]
pub fn push_plain_cells(out: &mut Vec<crate::terminal::cell::Cell>, src: &[u8], style: u16) {
    out.reserve(src.len());
    let start = out.len();
    // SAFETY: `reserve` guarantees `src.len()` spare cells; the word loop writes every one
    // of them before `set_len` publishes the region.
    unsafe {
        let dst = out.as_mut_ptr().add(start) as *mut u32;
        #[cfg(target_arch = "x86_64")]
        {
            if imp::avx2() {
                imp::write_plain_words_avx2(dst, src, style as u32);
                out.set_len(start + src.len());
                return;
            }
            if imp::sse41() {
                imp::write_plain_words_sse41(dst, src, style as u32);
                out.set_len(start + src.len());
                return;
            }
        }
        for k in 0..src.len() {
            *dst.add(k) = ((src[k] as u32) << 11) | style as u32;
        }
        out.set_len(start + src.len());
    }
}
