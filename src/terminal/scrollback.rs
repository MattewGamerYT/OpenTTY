//! Compressed scrollback.
//!
//! Archived rows are stored as a byte stream instead of 4-byte cells, which brings typical shell
//! output down to about one byte per cell while staying lossless for every possible `Cell`
//! (21-bit char, wide head/spacer, 9-bit style id).
//!
//! Stream grammar (the "current style" starts at 0 for every row):
//!
//! ```text
//! 0x20..=0x7E            one narrow ASCII cell in the current style
//! 0x01 lo hi             set the current style id (9 bits)
//! 0x02 b0 b1 b2          one narrow cell with an arbitrary code point (21 bits)
//! 0x03 b0 b1 b2          wide head cell
//! 0x04 b0 b1 b2          wide spacer cell (keeps its code point, normally ' ')
//! 0x05 n                 n (1..=255) copies of ' ' in the current style
//! ```
//!
//! Rows live back to back in 256 KiB chunks. A row never straddles two chunks, so eviction frees
//! whole chunks. Per row the index costs 8 bytes.
//!
//! A row is **pure** when its whole stream is plain printable bytes in style 0 (no op codes at
//! all, no space-run compression). For a pure row one byte is one cell, so reflow can resplit it
//! by slicing bytes instead of decoding cells. `Meta` also caches the cell count (10 bits,
//! sentinel 1023 = "rescan"), which makes resize decisions O(1).

use std::borrow::Cow;
use std::collections::VecDeque;

use super::cell::Cell;

/// Bytes per chunk.
const CHUNK_BYTES: usize = 256 * 1024;

const OP_STYLE: u8 = 0x01;
const OP_CHAR: u8 = 0x02;
const OP_WIDE: u8 = 0x03;
const OP_SPACER: u8 = 0x04;
const OP_RUN: u8 = 0x05;

/// Row index entry packed into 8 bytes:
/// chunk (14) | start in chunk (18) | byte length (20) | cells (10) | pure (1) | wrapped (1).
#[derive(Debug, Clone, Copy)]
struct Meta(u64);

const CHUNK_BITS: u32 = 14;
const START_BITS: u32 = 18;
const LEN_BITS: u32 = 20;
const CELLS_BITS: u32 = 10;
const PURE_SHIFT: u32 = 63 - 1;
const WRAP_SHIFT: u32 = 63;
const CHUNK_MASK: u32 = (1 << CHUNK_BITS) - 1;
const MAX_ROW_BYTES: usize = (1 << LEN_BITS) - 1;
/// Worst case is 4 bytes per cell plus a style op per cell (3 bytes): 7 bytes. Stay well inside the length field.
const MAX_ROW_CELLS: usize = MAX_ROW_BYTES / 7;
/// Cell counts at or above this are stored as the sentinel and recomputed by scanning.
const CELLS_SENTINEL: usize = (1 << CELLS_BITS) - 1;
/// Live chunks are capped so the 14-bit chunk number can never wrap while rows point at it
/// (16384 chunks of 256 KiB = 4 GiB of scrollback, far beyond any sane configuration).
pub const MAX_CHUNKS: usize = 1 << CHUNK_BITS;

impl Meta {
    #[inline]
    fn new(chunk: u32, start: u32, len: u32, cells: usize, pure: bool, wrapped: bool) -> Self {
        debug_assert!(start < (1 << START_BITS) && len < (1 << LEN_BITS));
        let cells = cells.min(CELLS_SENTINEL) as u64;
        Meta(
            (chunk as u64 & CHUNK_MASK as u64)
                | ((start as u64 & ((1 << START_BITS) - 1)) << CHUNK_BITS)
                | ((len as u64 & ((1 << LEN_BITS) - 1)) << (CHUNK_BITS + START_BITS))
                | (cells << (CHUNK_BITS + START_BITS + LEN_BITS))
                | ((pure as u64) << PURE_SHIFT)
                | ((wrapped as u64) << WRAP_SHIFT),
        )
    }
    #[inline]
    fn chunk(self) -> u32 {
        (self.0 & CHUNK_MASK as u64) as u32
    }
    #[inline]
    fn start(self) -> u32 {
        ((self.0 >> CHUNK_BITS) & ((1 << START_BITS) - 1)) as u32
    }
    #[inline]
    fn len(self) -> u32 {
        ((self.0 >> (CHUNK_BITS + START_BITS)) & ((1 << LEN_BITS) - 1)) as u32
    }
    #[inline]
    fn cells(self) -> usize {
        ((self.0 >> (CHUNK_BITS + START_BITS + LEN_BITS)) & ((1 << CELLS_BITS) - 1)) as usize
    }
    /// True when the whole stream is plain printable bytes in style 0 (one byte = one cell).
    #[inline]
    fn pure(self) -> bool {
        (self.0 >> PURE_SHIFT) & 1 != 0
    }
    #[inline]
    fn wrapped(self) -> bool {
        (self.0 >> WRAP_SHIFT) & 1 != 0
    }
}

/// A row handed out by the grid: live rows borrow their cells, archived rows own a decoded copy.
#[derive(Debug, Clone)]
pub struct RowRef<'a> {
    pub cells: Cow<'a, [Cell]>,
    pub wrapped: bool,
}

impl<'a> RowRef<'a> {
    #[inline]
    pub fn borrowed(cells: &'a [Cell], wrapped: bool) -> Self {
        Self { cells: Cow::Borrowed(cells), wrapped }
    }
}

#[derive(Debug, Default)]
pub struct Scrollback {
    chunks: VecDeque<Vec<u8>>,
    /// Number of rows still alive in each chunk (parallel to `chunks`).
    live: VecDeque<u32>,
    /// Absolute chunk number of `chunks[0]`; `Meta.chunk` is absolute so it survives pop_front.
    first_chunk: u32,
    rows: VecDeque<Meta>,
}

/// Length of the run of printable ASCII bytes starting at `bytes[i]`.
///
/// Scans 8 bytes at a time: a byte is printable iff it has no high bit and does not underflow
/// when 0x20 is subtracted, which turns into four ALU ops per block.
#[inline]
fn printable_run(bytes: &[u8], from: usize) -> usize {
    let n = bytes.len();
    let mut i = from;
    while i + 8 <= n {
        let x = u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
        let hi = x & 0x8080_8080_8080_8080;
        let sub = x.wrapping_sub(0x2020_2020_2020_2020);
        let lo = sub & 0x8080_8080_8080_8080;
        let over = x.wrapping_add(0x0101_0101_0101_0101) & 0x8080_8080_8080_8080;
        if (hi | lo | over) != 0 {
            let mut k = 0;
            while k < 8 {
                let b = bytes[i + k];
                if !(0x20..=0x7E).contains(&b) {
                    break;
                }
                k += 1;
            }
            return i - from + k;
        }
        i += 8;
    }
    while i < n && (0x20..=0x7E).contains(&bytes[i]) {
        i += 1;
    }
    i - from
}

/// Encodes `cells` onto the end of `out`. Returns whether the produced stream is "pure":
/// plain printable bytes only, all in style 0, no op codes and no space-run compression.
/// For a pure row one byte is exactly one cell and the row carries no trailing default cells.
///
/// The hot case is a row of plain ASCII in one style: it is detected with a branch-free scan
/// over raw cell words and emitted as a straight narrowing copy that the compiler vectorizes.
fn encode_row(cells: &[Cell], out: &mut Vec<u8>) -> bool {
    let mut pure = !cells.is_empty();
    let mut i = 0;
    let mut style = 0u16;
    let words = Cell::as_words(cells);
    while i < cells.len() {
        let c = cells[i];
        let sid = c.style_id();
        if sid != style {
            out.extend_from_slice(&[OP_STYLE, sid as u8, (sid >> 8) as u8]);
            style = sid;
            pure = false;
        }
        // Longest run of cells that are narrow printable ASCII (not space) in this style.
        // A cell word is `ch << 11 | geometry bits (10, 9) | style (8..0)`; for a plain narrow
        // cell the low 11 bits are exactly the style id. The scan and the narrowing are
        // vectorized (SSE4.1 when available).
        let tag = sid as u32;
        let run = super::simd::plain_prefix_len(&words[i..], tag);
        if run > 0 {
            let j = i + run;
            // Spaces inside a run are kept as raw 0x20 bytes unless a long blank stretch follows.
            let start = out.len();
            super::simd::narrow_words_to_buf(&words[i..j], out);
            pure &= !compress_space_runs(out, start);
            i = j;
            continue;
        }
        let ch = c.ch() as u32;
        let op = if c.wide() {
            OP_WIDE
        } else if c.wide_spacer() {
            OP_SPACER
        } else {
            OP_CHAR
        };
        out.extend_from_slice(&[op, ch as u8, (ch >> 8) as u8, (ch >> 16) as u8]);
        pure = false;
        i += 1;
    }
    pure
}

/// Replaces stretches of 4 or more spaces in `out[start..]` with `OP_RUN n`.
/// Returns true when any `OP_RUN` was emitted (the stream stops being pure).
#[inline]
fn compress_space_runs(out: &mut Vec<u8>, start: usize) -> bool {
    // Fast exit: most text rows have no long blank stretch. Scan 8 bytes at a time; a 4-space
    // run can straddle blocks, so blocks advance by 5 (5 + 3 overlap = full 8-byte window).
    if !has_four_consecutive_spaces(&out[start..]) {
        return false;
    }
    let src: Vec<u8> = out.drain(start..).collect();
    let mut compressed = false;
    let mut k = 0;
    while k < src.len() {
        if src[k] == 0x20 {
            let mut n = 1;
            while k + n < src.len() && src[k + n] == 0x20 && n < 255 {
                n += 1;
            }
            if n >= 4 {
                out.extend_from_slice(&[OP_RUN, n as u8]);
                compressed = true;
            } else {
                out.extend(std::iter::repeat_n(0x20u8, n));
            }
            k += n;
        } else {
            out.push(src[k]);
            k += 1;
        }
    }
    compressed
}

/// True when `bytes` contains 4 or more consecutive 0x20 bytes.
///
/// AVX2 scans 32 bytes per step (windows overlap by 3 so boundary runs are seen); the scalar
/// fallback scans 8-byte blocks the same way.
#[inline]
fn has_four_consecutive_spaces(bytes: &[u8]) -> bool {
    let n = bytes.len();
    if n < 4 {
        return false;
    }
    #[cfg(target_arch = "x86_64")]
    {
        if crate::terminal::simd::avx2() {
            // SAFETY: read-only scan of a valid slice.
            return unsafe { has_four_consecutive_spaces_avx2(bytes) };
        }
    }
    has_four_consecutive_spaces_scalar(bytes)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn has_four_consecutive_spaces_avx2(bytes: &[u8]) -> bool {
    // SAFETY: caller checked AVX2; read-only scan.
    unsafe {
        use core::arch::x86_64::*;
        let sp = _mm256_set1_epi8(0x20);
        let n = bytes.len();
        let p = bytes.as_ptr();
        let mut i = 0;
        // The byte shifts are per 128-bit lane, so one window detects starts in [i, i+12] and
        // [i+16, i+28]. Advancing by 13 keeps the low-lane ranges contiguous.
        while i + 32 <= n {
            let v = _mm256_loadu_si256(p.add(i) as *const __m256i);
            let m = _mm256_cmpeq_epi8(v, sp); // 0xFF per space byte
            // 4 consecutive spaces at j ⟺ m[j..j+4) all set
            let m1 = _mm256_and_si256(m, _mm256_srli_si256::<1>(m));
            let m2 = _mm256_and_si256(m1, _mm256_srli_si256::<2>(m1));
            if _mm256_testz_si256(m2, m2) == 0 {
                return true;
            }
            i += 13;
        }
        has_four_consecutive_spaces_scalar(&bytes[i.saturating_sub(3)..])
    }
}

#[inline]
fn has_four_consecutive_spaces_scalar(bytes: &[u8]) -> bool {
    const SPACES: u64 = 0x2020_2020_2020_2020;
    let n = bytes.len();
    let mut i = 0;
    while i + 8 <= n {
        let v = u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap()) ^ SPACES;
        // zero byte = space. m2[j] == 0 iff bytes[j..j+4) are all spaces: OR-ing shifted
        // copies marks every byte covered by a non-space as non-zero. Positions 5, 6, 7 would
        // need bytes beyond the block, so those bytes of m2 are forced non-zero.
        let m1 = v | (v >> 8);
        let m2 = (m1 | (m1 >> 8) | (m1 >> 16)) | 0xFFFF_FF00_0000_0000;
        // any zero byte in m2?
        if m2.wrapping_sub(0x0101_0101_0101_0101) & !m2 & 0x8080_8080_8080_8080 != 0 {
            return true;
        }
        i += 5;
    }
    // Tail: straight scan, starting 3 bytes before the last block so runs that straddle the
    // block/tail boundary are seen.
    let tail_start = i.saturating_sub(3);
    let mut run = 0;
    for k in tail_start..n {
        if bytes[k] == 0x20 {
            run += 1;
            if run >= 4 {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

/// Decodes a stream produced by `encode_row`. Malformed input never panics: it just stops.
fn decode_row(bytes: &[u8], out: &mut Vec<Cell>) {    let mut style = 0u16;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if (0x20..=0x7E).contains(&b) {
            // Batch the run of printable bytes: every one becomes a narrow cell in the current
            // style, written as a single vectorized widening loop.
            let run = printable_run(bytes, i);
            super::simd::push_plain_cells(out, &bytes[i..i + run], style);
            i += run;
            continue;
        }
        match b {
            OP_STYLE if i + 2 < bytes.len() => {
                style = bytes[i + 1] as u16 | ((bytes[i + 2] as u16) << 8);
                i += 3;
            }
            OP_CHAR | OP_WIDE | OP_SPACER if i + 3 < bytes.len() => {
                let cp = bytes[i + 1] as u32 | ((bytes[i + 2] as u32) << 8) | ((bytes[i + 3] as u32) << 16);
                let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
                let cell = Cell::new(ch, style).with_geometry(b == OP_WIDE, b == OP_SPACER);
                out.push(cell);
                i += 4;
            }
            OP_RUN if i + 1 < bytes.len() => {
                let n = bytes[i + 1] as usize;
                out.extend(std::iter::repeat_n(Cell::new(' ', style), n));
                i += 2;
            }
            _ => break,
        }
    }
}

impl Scrollback {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    #[allow(dead_code)]
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Number of live chunks (for the size guard in `Grid`).
    #[inline]
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Appends a row (encoding `cells`). A row can never be wider than `MAX_ROW_CELLS`
    /// (far above the terminal's own column limit); anything beyond is dropped whole-cell.
    pub fn push_back(&mut self, cells: &[Cell], wrapped: bool) {
        let ncells = cells.len().min(MAX_ROW_CELLS);
        let cells = &cells[..ncells];
        // Worst case is a style op plus a 4-byte op for every cell (7 bytes), plus slack.
        let worst = cells.len() * 7 + 8;
        // Hot path: the tail chunk has room, so encode straight into it. The room check and
        // the metadata math run on immutable borrows first; the only mutable borrow is the
        // chunk itself.
        if self
            .chunks
            .back()
            .is_some_and(|c| c.capacity() - c.len() >= worst)
        {
            let abs = (self.first_chunk + (self.chunks.len() as u32 - 1)) & CHUNK_MASK;
            let start = self.chunks.back().map(|c| c.len()).unwrap_or(0);
            let Scrollback { chunks, live, rows, .. } = self;
            if let Some(chunk) = chunks.back_mut() {
                let pure = encode_row(cells, chunk);
                let len = chunk.len() - start;
                *live.back_mut().expect("live exists") += 1;
                rows.push_back(Meta::new(abs, start as u32, len.min(MAX_ROW_BYTES) as u32, ncells, pure, wrapped));
                debug_assert!(len <= MAX_ROW_BYTES);
                return;
            }
        }
        // Encode first so oversized rows get an exactly-sized chunk of their own.
        let mut tmp = Vec::with_capacity(cells.len() + 16);
        let pure = encode_row(cells, &mut tmp);
        let fits = self
            .chunks
            .back()
            .is_some_and(|c| c.len() + tmp.len() <= c.capacity() && tmp.len() <= CHUNK_BYTES);
        if !fits {
            self.reserve_chunk(tmp.len().max(CHUNK_BYTES));
        }
        self.append(&tmp, ncells, pure, wrapped);
    }

    /// Makes room for one more chunk, evicting oldest chunks if the absolute cap is reached.
    fn reserve_chunk(&mut self, cap: usize) {
        while self.chunks.len() >= MAX_CHUNKS {
            // Degenerate configuration (>4 GiB of scrollback): drop the oldest chunk's rows.
            // The grid's own eviction normally prevents ever reaching this.
            let n = self.live.front().copied().unwrap_or(0) as usize;
            for _ in 0..n.max(1) {
                if !self.pop_front() {
                    break;
                }
            }
        }
        self.chunks.push_back(Vec::with_capacity(cap));
        self.live.push_back(0);
    }

    fn append(&mut self, enc: &[u8], ncells: usize, pure: bool, wrapped: bool) {
        debug_assert!(self.chunks.back().is_some_and(|c| enc.len() <= c.capacity() - c.len()));
        let abs = (self.first_chunk + (self.chunks.len() as u32 - 1)) & CHUNK_MASK;
        let chunk = self.chunks.back_mut().expect("chunk exists");
        let start = chunk.len();
        chunk.extend_from_slice(enc);
        *self.live.back_mut().expect("live exists") += 1;
        self.rows.push_back(Meta::new(abs, start as u32, enc.len().min(MAX_ROW_BYTES) as u32, ncells, pure, wrapped));
    }

    /// Removes the oldest row.
    pub fn pop_front(&mut self) -> bool {
        let Some(m) = self.rows.pop_front() else {
            return false;
        };
        let rel = (m.chunk().wrapping_sub(self.first_chunk) & CHUNK_MASK) as usize;
        self.live[rel] -= 1;
        // Free fully-dead chunks from the front (only the front can be dead: rows leave in order).
        while self.live.front() == Some(&0) && self.chunks.len() > 1 {
            self.chunks.pop_front();
            self.live.pop_front();
            self.first_chunk = (self.first_chunk + 1) & CHUNK_MASK;
        }
        if self.rows.is_empty() {
            self.clear();
        }
        true
    }

    #[inline]
    fn bytes_of(&self, m: Meta) -> &[u8] {
        let chunk = &self.chunks[(m.chunk().wrapping_sub(self.first_chunk) & CHUNK_MASK) as usize];
        let (start, len) = (m.start() as usize, m.len() as usize);
        &chunk[start..start + len]
    }

    #[inline]
    fn meta(&self, i: usize) -> Option<Meta> {
        self.rows.get(i).copied()
    }



    /// True when row `i` is pure: one byte = one cell, style 0, no trailing blanks.
    #[inline]
    pub fn is_pure(&self, i: usize) -> bool {
        self.meta(i).is_some_and(|m| m.pure())
    }







    /// Appends row `i` of `src` to `self` byte for byte, with no decode/encode round trip.
    /// `cells` must be the row's cell count (see `cell_count`).
    pub fn push_encoded_from(&mut self, src: &Scrollback, i: usize) {
        let m = src.rows[i];
        let bytes = src.bytes_of(m);
        let need = bytes.len();
        let fits = self
            .chunks
            .back()
            .is_some_and(|c| c.len() + need <= c.capacity() && need <= CHUNK_BYTES);
        if !fits {
            self.reserve_chunk(need.max(CHUNK_BYTES));
        }
        self.append(bytes, m.cells(), m.pure(), m.wrapped());
    }

    /// Appends several encoded rows at once: `bytes` is one concatenated stream and `pieces`
    /// are `(start, end, cells, wrapped)` byte ranges into it, in order. Pure pieces pass
    /// `cells == end - start`. One chunk write, one Meta per piece — the reflow fast path
    /// splits thousands of rows per resize.
    pub fn push_encoded_pieces(&mut self, bytes: &[u8], pieces: &[(u32, u32, bool)]) {
        let total: usize = pieces.iter().map(|p| (p.1 - p.0) as usize).sum();
        let fits = self
            .chunks
            .back()
            .is_some_and(|c| c.len() + total <= c.capacity() && total <= CHUNK_BYTES);
        if !fits {
            self.reserve_chunk(total.max(CHUNK_BYTES));
        }
        let Scrollback { chunks, live, rows, first_chunk, .. } = self;
        let abs = (*first_chunk + (chunks.len() as u32 - 1)) & CHUNK_MASK;
        let chunk = chunks.back_mut().expect("chunk exists");
        let start = chunk.len();
        chunk.extend_from_slice(bytes);
        *live.back_mut().expect("live exists") += pieces.len() as u32;
        let mut off = start as u32;
        for &(s, e, wrapped) in pieces {
            let len = e - s;
            rows.push_back(Meta::new(abs, off, len, len as usize, true, wrapped));
            off += len;
        }
    }

    /// Number of cells in row `i` without allocating.
    #[allow(dead_code)]
    pub fn cell_count(&self, i: usize) -> Option<usize> {
        let m = *self.rows.get(i)?;
        let bytes = self.bytes_of(m);
        let (mut n, mut k) = (0usize, 0usize);
        while k < bytes.len() {
            match bytes[k] {
                0x20..=0x7E => {
                    n += 1;
                    k += 1;
                }
                OP_STYLE => k += 3,
                OP_CHAR | OP_WIDE | OP_SPACER => {
                    n += 1;
                    k += 4;
                }
                OP_RUN => {
                    n += *bytes.get(k + 1)? as usize;
                    k += 2;
                }
                _ => break,
            }
        }
        Some(n)
    }

    // ------------------------------------------------------------------
    // Zero-copy reflow
    //
    // A resize has to rebuild every archived row, but most of them can be
    // re-emitted without touching their bytes:
    //
    //   * a *unit* is a standalone row, or a run of pure rows that is soft-wrapped
    //     (each row but the last has `wrapped` set) **and** stored back to back
    //     inside one chunk — rows are appended contiguously, so the unit is one
    //     flat byte stream and can be resplit at any column boundary by slicing;
    //   * chunks whose rows are all being re-emitted this way are **moved**
    //     into the new archive (`adopt_chunks`) instead of copied;
    //   * output rows then only cost one 8-byte `Meta` each that points into the
    //     moved bytes (`emit_reflow_unit`).
    //
    // Rows that fail the checks (styled content, non-contiguous chains, the
    // cursor's neighbourhood) still go through the decode path.
    // ------------------------------------------------------------------

    /// Walks the zero-copy unit starting at row `i`, considering rows `[i, bound)`.
    /// Returns `(end, eligible)`: `end` is one past the unit's last row; `eligible`
    /// means the unit is complete (its last row is not wrapped, all rows pure and
    /// contiguous) and short enough to re-emit as bytes. For a non-pure leading row
    /// the unit is just that row, eligible when it is standalone and fits `new_cols`.
    pub fn reflow_unit(&self, i: usize, bound: usize, new_cols: usize) -> (usize, bool) {
        let m0 = self.rows[i];
        if !m0.pure() {
            // Styled or exotic content: only re-emittable when it is one standalone
            // row that fits the new width unchanged.
            let eligible =
                !m0.wrapped() && m0.cells() != CELLS_SENTINEL && m0.cells() <= new_cols;
            return (i + 1, eligible);
        }
        let mut j = i;
        loop {
            let m = self.rows[j];
            if !m.pure() {
                // The chain mixes in styled content: it needs the decode path.
                return (j, false);
            }
            if j > i {
                let p = self.rows[j - 1];
                if m.chunk() != p.chunk() || m.start() != p.start() + p.len() {
                    // Chain straddles a chunk boundary: not a flat byte stream.
                    return (j, false);
                }
            }
            j += 1;
            if !m.wrapped() {
                return (j, true);
            }
            if j >= bound {
                // Chain runs to the bound (cursor area / screen join): decode it.
                return (j, false);
            }
        }
    }

    /// Number of leading rows (up to `limit`) that can be re-emitted as bytes:
    /// whole zero-copy units only. Stops at the first unit that needs decoding.
    pub fn reflow_adoptable_rows(&self, limit: usize, new_cols: usize) -> usize {
        let mut i = 0;
        while i < limit {
            let (end, eligible) = self.reflow_unit(i, limit, new_cols);
            if !eligible || end <= i {
                break;
            }
            i = end;
        }
        i
    }

    /// Given that rows `[0, rows)` are being re-emitted, how many leading chunks are
    /// entirely covered by them, and how many rows live in those chunks? Those chunks
    /// can be moved into the new archive instead of copied. The cut only lands after a
    /// row that ends a unit, so no unit is ever split between the moved and the copied
    /// ranges.
    pub fn chunk_prefix_covering(&self, rows: usize) -> (usize, usize) {
        let mut cum = 0;
        let mut best = (0, 0);
        for c in 0..self.chunks.len() {
            let live = self.live[c] as usize;
            if live == 0 {
                continue;
            }
            if cum + live > rows {
                break;
            }
            if !self.rows[cum + live - 1].wrapped() {
                best = (c + 1, cum + live);
            }
            cum += live;
        }
        best
    }

    /// Moves the first `chunk_count` chunks of `old` into `self`, which must be empty.
    /// Absolute chunk numbers are preserved, so `Meta`s that point into the moved
    /// bytes stay valid; row metadata is *not* moved — the caller re-emits it.
    pub fn adopt_chunks(&mut self, old: &mut Scrollback, chunk_count: usize) {
        debug_assert!(self.chunks.is_empty() && self.live.is_empty() && self.rows.is_empty());
        if chunk_count == 0 {
            return;
        }
        let first = old.first_chunk;
        self.chunks.extend(old.chunks.drain(..chunk_count));
        old.first_chunk = first.wrapping_add(chunk_count as u32) & CHUNK_MASK;
        // Live counters start at zero and grow as the caller emits rows.
        self.live.extend(std::iter::repeat_n(0u32, chunk_count));
        self.first_chunk = first;
    }

    /// The flat byte stream of the pure contiguous unit `rows[i..j]`
    /// (as validated by `reflow_unit`). Panics if the rows are not contiguous.
    pub fn unit_bytes(&self, i: usize, j: usize) -> &[u8] {
        let a = self.rows[i];
        let b = self.rows[j - 1];
        debug_assert_eq!(a.chunk(), b.chunk());
        let chunk = &self.chunks[(a.chunk().wrapping_sub(self.first_chunk) & CHUNK_MASK) as usize];
        &chunk[a.start() as usize..(b.start() + b.len()) as usize]
    }

    /// Absolute chunk number holding row `i` (metadata read only).
    #[inline]
    pub fn row_chunk(&self, i: usize) -> u32 {
        self.rows[i].chunk()
    }

    /// Emits the zero-copy unit `src.rows[i..j]` into `self` as output rows `new_cols`
    /// wide. The unit's bytes must already live in `self` (see `adopt_chunks`); only
    /// metadata is written. Returns the number of output rows.
    pub fn emit_reflow_unit(&mut self, src: &Scrollback, i: usize, j: usize, new_cols: usize) -> usize {
        let first = src.rows[i];
        if j == i + 1 && !first.pure() {
            // Standalone styled row that fits: keep it byte for byte.
            self.adopt_meta(first);
            return 1;
        }
        let last = src.rows[j - 1];
        debug_assert!(first.pure() && last.pure());
        let total = (last.start() + last.len() - first.start()) as usize;
        if total <= new_cols {
            self.adopt_meta(Meta::new(first.chunk(), first.start(), total as u32, total, true, false));
            return 1;
        }
        let chunk = first.chunk();
        let base = first.start();
        let mut off = 0usize;
        let mut count = 0;
        while off < total {
            let take = (total - off).min(new_cols);
            self.adopt_meta(Meta::new(
                chunk,
                base + off as u32,
                take as u32,
                take,
                true,
                off + take < total,
            ));
            off += take;
            count += 1;
        }
        count
    }

    /// Appends a `Meta` that points at bytes already stored in one of `self`'s chunks.
    fn adopt_meta(&mut self, m: Meta) {
        let rel = (m.chunk().wrapping_sub(self.first_chunk) & CHUNK_MASK) as usize;
        self.live[rel] += 1;
        self.rows.push_back(m);
    }

    /// Decodes row `i`.
    #[inline]
    pub fn get(&self, i: usize) -> Option<RowRef<'_>> {
        let m = *self.rows.get(i)?;
        let bytes = self.bytes_of(m);
        let mut cells = Vec::with_capacity(bytes.len() + 8);
        decode_row(bytes, &mut cells);
        Some(RowRef { cells: Cow::Owned(cells), wrapped: m.wrapped() })
    }

    /// Decodes row `i` into `out` (appending) and returns its wrapped flag. Panics if `i` is out of range.
    pub fn decode_into(&self, i: usize, out: &mut Vec<Cell>) -> bool {
        let m = self.rows[i];
        decode_row(self.bytes_of(m), out);
        m.wrapped()
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = RowRef<'_>> + ExactSizeIterator {
        (0..self.len()).map(move |i| self.get(i).expect("index in range"))
    }

    /// Rewrites every archived row after applying `f` to each of its cells (style renumbering,
    /// link stripping). Rows are decoded, mapped and re-encoded chunk by chunk.
    pub fn for_each_cell_mut(&mut self, mut f: impl FnMut(&mut Cell)) {
        if self.rows.is_empty() {
            return;
        }
        let metas: Vec<Meta> = self.rows.iter().copied().collect();
        let mut fresh = Scrollback::new();
        fresh.first_chunk = self.first_chunk;
        let mut cells = Vec::new();
        for m in metas {
            cells.clear();
            decode_row(self.bytes_of(m), &mut cells);
            cells.iter_mut().for_each(&mut f);
            fresh.push_back(&cells, m.wrapped());
        }
        *self = fresh;
    }

    /// Approximate heap bytes held (chunks by capacity, plus index and chunk tables).
    #[allow(dead_code)]
    pub fn heap_bytes(&self) -> usize {
        self.chunks.iter().map(|c| c.capacity()).sum::<usize>()
            + self.rows.capacity() * std::mem::size_of::<Meta>()
            + self.chunks.capacity() * std::mem::size_of::<Vec<u8>>()
    }

    /// Bytes actually used by encoded rows (no spare chunk capacity).
    #[allow(dead_code)]
    pub fn encoded_bytes(&self) -> usize {
        self.chunks.iter().map(|c| c.len()).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(n: usize, seed: u32) -> Vec<Cell> {
        (0..n).map(|i| Cell::new(char::from_u32(0x41 + (seed + i as u32) % 26).unwrap(), (i % 7) as u16)).collect()
    }

    fn cells(r: &RowRef) -> Vec<Cell> {
        r.cells.to_vec()
    }

    #[test]
    fn push_get_pop_basic() {
        let mut s = Scrollback::new();
        assert!(s.is_empty() && s.get(0).is_none() && !s.pop_front());
        s.push_back(&row(5, 0), false);
        s.push_back(&row(0, 1), true);
        s.push_back(&row(3, 2), false);
        assert_eq!(s.len(), 3);
        assert_eq!(cells(&s.get(0).unwrap()), row(5, 0));
        assert!(s.get(1).unwrap().cells.is_empty() && s.get(1).unwrap().wrapped);
        assert_eq!(cells(&s.get(2).unwrap()), row(3, 2));
        assert!(s.get(3).is_none());
        assert!(s.pop_front());
        assert_eq!(s.len(), 2);
        assert_eq!(s.get(0).unwrap().cells.len(), 0);
        assert_eq!(cells(&s.get(1).unwrap()), row(3, 2));
    }

    #[test]
    fn encoder_minimal_cases() {
        let cases: Vec<Vec<Cell>> = vec![
            vec![Cell::new('a', 0)],
            vec![Cell::new('a', 3), Cell::new('b', 3)],
            vec![Cell::new('a', 0), Cell::new('b', 3)],
            vec![Cell::new(' ', 0); 5],
            vec![Cell::new(' ', 7); 6],
            vec![Cell::new('a', 0), Cell::new(' ', 0), Cell::new(' ', 0), Cell::new(' ', 0), Cell::new(' ', 0), Cell::new('b', 0)],
            vec![Cell::new('a', 511)],
            vec![Cell::new('a', 256), Cell::new('b', 256)],
            vec![Cell::new('\u{7F}', 0)],
            vec![Cell::new('日', 2).with_geometry(true, false), Cell::new(' ', 2).with_geometry(false, true)],
        ];
        for (n, c) in cases.iter().enumerate() {
            let mut enc = Vec::new();
            let pure = encode_row(c, &mut enc);
            let mut dec = Vec::new();
            decode_row(&enc, &mut dec);
            assert_eq!(&dec, c, "case {n}: enc {enc:?}");
            // purity: plain printable style-0 single-byte rows only
            let expect_pure = !c.is_empty()
                && c.iter().all(|x| x.style_id() == 0 && !x.wide() && !x.wide_spacer())
                && c.iter().all(|x| (0x20..=0x7E).contains(&(x.ch() as u32)))
                && enc.iter().all(|&b| (0x20..=0x7E).contains(&b));
            assert_eq!(pure, expect_pure, "case {n}");
        }
    }

    #[test]
    fn pure_flag_matches_stream_shape() {
        let mut s = Scrollback::new();
        s.push_back(&row(10, 0), false); // styled letters: impure
        let plain: Vec<Cell> = "plain ascii text".chars().map(|c| Cell::new(c, 0)).collect();
        s.push_back(&plain, false);
        s.push_back(&plain, true);
        let spaces: Vec<Cell> = "a         b".chars().map(|c| Cell::new(c, 0)).collect();
        s.push_back(&spaces, false); // long space run -> OP_RUN -> impure
        assert!(!s.is_pure(0));
        assert!(s.is_pure(1) && s.is_pure(2));
        assert!(!s.is_pure(3));
        assert_eq!(s.cell_count(0), Some(10));
        assert_eq!(s.cell_count(1), Some(plain.len()));
        assert_eq!(s.cell_count(3), Some(spaces.len()));
    }

    #[test]
    fn every_cell_shape_round_trips() {
        let mut v = Vec::new();
        for sid in [0u16, 1, 255, 256, 511] {
            for ch in ['a', ' ', '~', '\u{7F}', '\0', '\n', 'é', '日', '\u{10FFFF}', '\u{FFFD}', '\u{1F600}'] {
                v.push(Cell::new(ch, sid));
            }
            v.push(Cell::new('日', sid).with_geometry(true, false));
            v.push(Cell::new(' ', sid).with_geometry(false, true));
            for _ in 0..300 {
                v.push(Cell::new(' ', sid)); // long runs, longer than one RLE op
            }
        }
        let mut s = Scrollback::new();
        s.push_back(&v, true);
        let got = s.get(0).unwrap();
        assert_eq!(cells(&got), v);
        assert!(got.wrapped);
        assert_eq!(s.cell_count(0), Some(v.len()));
    }

    #[test]
    fn crossing_chunk_boundaries_and_freeing() {
        let mut s = Scrollback::new();
        let n = CHUNK_BYTES / 100 * 5; // ~5 chunks of 100-cell rows
        for i in 0..n {
            s.push_back(&row(100, i as u32), i % 3 == 0);
        }
        assert!(s.chunks.len() >= 4, "chunks: {}", s.chunks.len());
        for i in 0..n {
            let r = s.get(i).unwrap();
            assert_eq!(cells(&r), row(100, i as u32), "row {i}");
            assert_eq!(r.wrapped, i % 3 == 0);
        }
        let before = s.heap_bytes();
        for _ in 0..n / 2 {
            s.pop_front();
        }
        assert!(s.heap_bytes() < before, "popping must free chunks");
        for i in 0..s.len() {
            assert_eq!(cells(&s.get(i).unwrap()), row(100, (n / 2 + i) as u32), "after pop row {i}");
        }
    }

    #[test]
    fn oversized_row_gets_its_own_chunk() {
        let mut s = Scrollback::new();
        s.push_back(&row(10, 0), false);
        let big = CHUNK_BYTES / 2 + 500; // worst case encoding is several bytes per cell
        s.push_back(&row(big, 1), false);
        s.push_back(&row(10, 2), false);
        assert!(big < MAX_ROW_CELLS);
        assert_eq!(s.get(1).unwrap().cells.len(), big);
        assert_eq!(cells(&s.get(1).unwrap()), row(big, 1));
        assert_eq!(cells(&s.get(2).unwrap()), row(10, 2));
        s.pop_front();
        s.pop_front();
        assert_eq!(cells(&s.get(0).unwrap()), row(10, 2));
    }

    #[test]
    fn emptying_resets_cleanly_and_reuse_works() {
        let mut s = Scrollback::new();
        for round in 0..3 {
            for i in 0..1000 {
                s.push_back(&row(50, i + round), false);
            }
            while s.pop_front() {}
            assert!(s.is_empty());
            assert!(s.chunks.len() <= 1);
        }
        s.push_back(&row(7, 9), true);
        assert_eq!(cells(&s.get(0).unwrap()), row(7, 9));
    }

    #[test]
    fn iter_is_double_ended_and_exact() {
        let mut s = Scrollback::new();
        for i in 0..10 {
            s.push_back(&row(i + 1, i as u32), false);
        }
        assert_eq!(s.iter().len(), 10);
        assert_eq!(s.iter().next_back().unwrap().cells.len(), 10);
        assert_eq!(s.iter().map(|r| r.cells.len()).sum::<usize>(), 55);
    }

    #[test]
    fn for_each_cell_mut_touches_every_live_cell_once() {
        let mut s = Scrollback::new();
        for i in 0..300 {
            s.push_back(&row(40, i), i % 2 == 0);
        }
        for _ in 0..100 {
            s.pop_front();
        }
        let mut n = 0usize;
        s.for_each_cell_mut(|c| {
            c.set_style_id(5);
            n += 1;
        });
        assert_eq!(n, 200 * 40);
        assert!(s.iter().all(|r| r.cells.iter().all(|c| c.style_id() == 5)));
        assert_eq!(s.len(), 200);
        // original index 100 (even) is the first survivor
        assert!(s.get(0).unwrap().wrapped);
        assert!(!s.get(1).unwrap().wrapped);
    }

    /// Randomised equivalence against the obvious `VecDeque<Vec<Cell>>`, with mixed cell shapes.
    #[test]
    fn behaves_like_vecdeque_of_vecs() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut rnd = move |m: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % m
        };
        let mut s = Scrollback::new();
        let mut model: VecDeque<(Vec<Cell>, bool)> = VecDeque::new();
        let mixed = |len: usize, rnd: &mut dyn FnMut(u64) -> u64| -> Vec<Cell> {
            (0..len)
                .map(|_| {
                    let sid = if rnd(4) == 0 { rnd(512) as u16 } else { 0 };
                    match rnd(12) {
                        0 => Cell::new(char::from_u32(0x4E00 + rnd(200) as u32).unwrap(), sid).with_geometry(true, false),
                        1 => Cell::new(' ', sid).with_geometry(false, true),
                        2 => Cell::new(char::from_u32(0xA0 + rnd(500) as u32).unwrap(), sid),
                        3..=5 => Cell::new(' ', sid),
                        _ => Cell::new(char::from_u32(0x21 + rnd(94) as u32).unwrap(), sid),
                    }
                })
                .collect()
        };
        for step in 0..30_000u32 {
            match rnd(10) {
                0..=6 => {
                    let len = match rnd(20) {
                        0 => 0,
                        1 => (CHUNK_BYTES as u64 / 3 + rnd(500)) as usize,
                        _ => rnd(300) as usize,
                    };
                    let r = mixed(len, &mut rnd);
                    let w = rnd(2) == 0;
                    s.push_back(&r, w);
                    model.push_back((r, w));
                }
                7..=8 => {
                    assert_eq!(s.pop_front(), model.pop_front().is_some());
                }
                _ => {
                    if !model.is_empty() {
                        let i = rnd(model.len() as u64) as usize;
                        let got = s.get(i).unwrap();
                        assert_eq!(cells(&got), model[i].0, "step {step} row {i}");
                        assert_eq!(got.wrapped, model[i].1);
                    }
                }
            }
            assert_eq!(s.len(), model.len(), "step {step}");
        }
        for (i, (c, w)) in model.iter().enumerate() {
            let got = s.get(i).unwrap();
            assert_eq!(cells(&got), *c, "final row {i}");
            assert_eq!(got.wrapped, *w);
        }
    }

    #[test]
    fn absurdly_wide_rows_are_clamped_not_corrupted() {
        let mut s = Scrollback::new();
        let huge = vec![Cell::new('x', 3); MAX_ROW_CELLS * 2];
        s.push_back(&huge, false);
        s.push_back(&row(5, 0), false);
        assert_eq!(s.get(0).unwrap().cells.len(), MAX_ROW_CELLS);
        assert_eq!(cells(&s.get(1).unwrap()), row(5, 0));
    }

    #[test]
    fn decoder_survives_garbage() {
        let mut seed = 12345u64;
        for _ in 0..2000 {
            let bytes: Vec<u8> = (0..64)
                .map(|_| {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    (seed >> 56) as u8
                })
                .collect();
            let mut out = Vec::new();
            decode_row(&bytes, &mut out);
        }
    }

    #[test]
    fn plain_text_costs_about_one_byte_per_cell() {
        let mut s = Scrollback::new();
        let mut total = 0usize;
        for i in 0..100_000u32 {
            let r: Vec<Cell> = (0..10 + (i * 37 % 60) as usize)
                .map(|j| Cell::new((b'a' + ((i as usize + j) % 26) as u8) as char, 0))
                .collect();
            total += r.len();
            s.push_back(&r, false);
        }
        let per_cell = s.encoded_bytes() as f64 / total as f64;
        eprintln!(
            "SCROLLBACK 100k rows: {:.2} MB heap, {:.2} MB encoded, {per_cell:.3} bytes/cell",
            s.heap_bytes() as f64 / 1e6,
            s.encoded_bytes() as f64 / 1e6
        );
        assert!(per_cell < 1.01, "{per_cell}");
    }

    #[test]
    fn space_run_scanner_matches_naive_scan() {
        let mut seed = 999u64;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..4000 {
            let len = (rnd() % 80) as usize;
            let bytes: Vec<u8> = (0..len).map(|_| if rnd() % 3 == 0 { b' ' } else { b'x' }).collect();
            let naive = bytes.windows(4).any(|w| w == b"    ");
            assert_eq!(has_four_consecutive_spaces(&bytes), naive, "{bytes:?}");
        }
        // boundary cases around the 8-byte block edges
        for len in 0..24usize {
            for pos in 0..len {
                let mut bytes = vec![b'x'; len];
                for k in 0..4.min(len - pos) {
                    bytes[pos + k] = b' ';
                }
                let naive = bytes.windows(4).any(|w| w == b"    ");
                assert_eq!(has_four_consecutive_spaces(&bytes), naive, "len {len} pos {pos}");
            }
        }
    }
}

#[cfg(test)]
mod meta_tests {
    use super::*;

    #[test]
    fn meta_is_eight_bytes() {
        assert_eq!(std::mem::size_of::<Meta>(), 8);
    }

    #[test]
    fn meta_round_trips_at_the_limits() {
        for &chunk in &[0u32, 1, 12345, CHUNK_MASK] {
            for &start in &[0u32, 1, (1 << START_BITS) - 1] {
                for &len in &[0u32, 1, 1024, (1 << LEN_BITS) - 1] {
                    for &cells in &[0usize, 1, 1022, CELLS_SENTINEL] {
                        for &p in &[false, true] {
                            for &w in &[false, true] {
                                let m = Meta::new(chunk, start, len, cells, p, w);
                                assert_eq!(
                                    (m.chunk(), m.start(), m.len(), m.cells(), m.pure(), m.wrapped()),
                                    (chunk, start, len, cells, p, w)
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn chunk_numbers_wrap_without_corrupting_lookups() {
        let mut s = Scrollback::new();
        s.first_chunk = CHUNK_MASK - 2; // next chunks wrap past 2^14
        let big_len = CHUNK_BYTES / 2 + 1; // two rows never share a chunk
        for i in 0..8u32 {
            let mut r = vec![Cell::new('x', 0); big_len];
            r[0] = Cell::new(char::from_u32(0x41 + i).unwrap(), 0);
            s.push_back(&r, i % 2 == 0);
        }
        for i in 0..8u32 {
            let r = s.get(i as usize).unwrap();
            assert_eq!(r.cells[0].ch(), char::from_u32(0x41 + i).unwrap(), "row {i}");
            assert_eq!(r.cells.len(), big_len);
        }
        for i in 0..8usize {
            assert_eq!(s.get(0).unwrap().cells[0].ch(), char::from_u32(0x41 + i as u32).unwrap());
            assert!(s.pop_front());
        }
    }
}