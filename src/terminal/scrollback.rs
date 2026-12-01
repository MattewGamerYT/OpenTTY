//! Compact scrollback: rows live back to back in large chunks instead of one heap allocation per
//! row. Per row this costs 8 bytes of index instead of a 24-byte `Vec` header plus allocator
//! overhead, and eviction frees whole chunks.
//!
//! Rows are append-only at the back and removed from the front, which is exactly how scrollback
//! is used. A row never straddles two chunks, so `get` can hand out a plain `&[Cell]`.

use std::collections::VecDeque;

use super::cell::Cell;

/// Cells per chunk (256 KiB with 4-byte cells).
const CHUNK_CELLS: usize = 64 * 1024;

/// Row index entry packed into 8 bytes:
/// chunk number (absolute, 24 bits) | start in chunk (17 bits) | len (22 bits, minus nothing) | wrapped (1 bit).
/// Widths: a chunk holds 65,536 cells so `start` needs 17 bits; a row is at most one chunk for normal
/// rows, and oversized rows live alone in their own chunk (start 0), so `len` needs up to 22 bits
/// (4M cells) which is far beyond the 1024-column terminal limit.
#[derive(Debug, Clone, Copy)]
struct Meta(u64);

const CHUNK_BITS: u32 = 24;
const START_BITS: u32 = 17;
const LEN_BITS: u32 = 22;
const WRAP_SHIFT: u32 = CHUNK_BITS + START_BITS + LEN_BITS; // 63
const CHUNK_MASK: u32 = (1 << CHUNK_BITS) - 1;

impl Meta {
    #[inline]
    fn new(chunk: u32, start: u32, len: u32, wrapped: bool) -> Self {
        debug_assert!(chunk < (1 << CHUNK_BITS) && start < (1 << START_BITS) && len < (1 << LEN_BITS));
        Meta(
            (chunk as u64 & ((1 << CHUNK_BITS) - 1))
                | ((start as u64 & ((1 << START_BITS) - 1)) << CHUNK_BITS)
                | ((len as u64 & ((1 << LEN_BITS) - 1)) << (CHUNK_BITS + START_BITS))
                | ((wrapped as u64) << WRAP_SHIFT),
        )
    }
    #[inline]
    fn chunk(self) -> u32 {
        (self.0 & ((1 << CHUNK_BITS) - 1)) as u32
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
    fn wrapped(self) -> bool {
        (self.0 >> WRAP_SHIFT) & 1 != 0
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RowRef<'a> {
    pub cells: &'a [Cell],
    pub wrapped: bool,
}

#[derive(Debug, Default)]
pub struct Scrollback {
    chunks: VecDeque<Vec<Cell>>,
    /// Number of rows still alive in each chunk (parallel to `chunks`).
    live: VecDeque<u32>,
    /// Absolute chunk number of `chunks[0]`; `Meta.chunk` is absolute so it survives pop_front.
    first_chunk: u32,
    rows: VecDeque<Meta>,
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

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Appends a row (copying `cells`).
    pub fn push_back(&mut self, cells: &[Cell], wrapped: bool) {
        // Rows longer than a chunk get a dedicated, exactly-sized chunk.
        let need = cells.len();
        let fits = self
            .chunks
            .back()
            .is_some_and(|c| c.len() + need <= c.capacity().max(CHUNK_CELLS) && need <= CHUNK_CELLS);
        if !fits {
            let cap = need.max(CHUNK_CELLS);
            self.chunks.push_back(Vec::with_capacity(cap));
            self.live.push_back(0);
        }
        let abs = (self.first_chunk + (self.chunks.len() as u32 - 1)) & CHUNK_MASK;
        let chunk = self.chunks.back_mut().expect("chunk exists");
        let start = chunk.len() as u32;
        chunk.extend_from_slice(cells);
        *self.live.back_mut().expect("live exists") += 1;
        self.rows.push_back(Meta::new(abs, start, need as u32, wrapped));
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
    pub fn get(&self, i: usize) -> Option<RowRef<'_>> {
        let m = self.rows.get(i)?;
        let chunk = &self.chunks[(m.chunk().wrapping_sub(self.first_chunk) & CHUNK_MASK) as usize];
        let (start, len) = (m.start() as usize, m.len() as usize);
        Some(RowRef { cells: &chunk[start..start + len], wrapped: m.wrapped() })
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = RowRef<'_>> + ExactSizeIterator {
        (0..self.len()).map(move |i| self.get(i).expect("index in range"))
    }

    /// Mutable access to every cell (for style renumbering / link stripping).
    pub fn for_each_cell_mut(&mut self, mut f: impl FnMut(&mut Cell)) {
        for chunk in &mut self.chunks {
            for c in chunk.iter_mut() {
                f(c);
            }
        }
    }

    /// Approximate heap bytes held (cells by capacity, plus index and chunk tables).
    #[allow(dead_code)]
    pub fn heap_bytes(&self) -> usize {
        self.chunks.iter().map(|c| c.capacity() * std::mem::size_of::<Cell>()).sum::<usize>()
            + self.rows.capacity() * std::mem::size_of::<Meta>()
            + self.chunks.capacity() * std::mem::size_of::<Vec<Cell>>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(n: usize, seed: u32) -> Vec<Cell> {
        (0..n).map(|i| Cell::new(char::from_u32(0x41 + (seed + i as u32) % 26).unwrap(), (i % 7) as u16)).collect()
    }

    #[test]
    fn push_get_pop_basic() {
        let mut s = Scrollback::new();
        assert!(s.is_empty() && s.get(0).is_none() && !s.pop_front());
        s.push_back(&row(5, 0), false);
        s.push_back(&row(0, 1), true);
        s.push_back(&row(3, 2), false);
        assert_eq!(s.len(), 3);
        assert_eq!(s.get(0).unwrap().cells, &row(5, 0)[..]);
        assert!(s.get(1).unwrap().cells.is_empty() && s.get(1).unwrap().wrapped);
        assert_eq!(s.get(2).unwrap().cells, &row(3, 2)[..]);
        assert!(s.get(3).is_none());
        assert!(s.pop_front());
        assert_eq!(s.len(), 2);
        assert_eq!(s.get(0).unwrap().cells.len(), 0);
        assert_eq!(s.get(1).unwrap().cells, &row(3, 2)[..]);
    }

    #[test]
    fn crossing_chunk_boundaries_and_freeing() {
        let mut s = Scrollback::new();
        let n = CHUNK_CELLS / 100 * 5; // ~5 chunks of 100-cell rows
        for i in 0..n {
            s.push_back(&row(100, i as u32), i % 3 == 0);
        }
        assert!(s.chunks.len() >= 5, "chunks: {}", s.chunks.len());
        for i in 0..n {
            let r = s.get(i).unwrap();
            assert_eq!(r.cells, &row(100, i as u32)[..], "row {i}");
            assert_eq!(r.wrapped, i % 3 == 0);
        }
        let before = s.heap_bytes();
        for _ in 0..n / 2 {
            s.pop_front();
        }
        assert!(s.heap_bytes() < before, "popping must free chunks");
        for i in 0..s.len() {
            assert_eq!(s.get(i).unwrap().cells, &row(100, (n / 2 + i) as u32)[..], "after pop row {i}");
        }
    }

    #[test]
    fn oversized_row_gets_its_own_chunk() {
        let mut s = Scrollback::new();
        s.push_back(&row(10, 0), false);
        s.push_back(&row(CHUNK_CELLS + 500, 1), false);
        s.push_back(&row(10, 2), false);
        assert_eq!(s.get(1).unwrap().cells.len(), CHUNK_CELLS + 500);
        assert_eq!(s.get(1).unwrap().cells, &row(CHUNK_CELLS + 500, 1)[..]);
        assert_eq!(s.get(2).unwrap().cells, &row(10, 2)[..]);
        s.pop_front();
        s.pop_front();
        assert_eq!(s.get(0).unwrap().cells, &row(10, 2)[..]);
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
        assert_eq!(s.get(0).unwrap().cells, &row(7, 9)[..]);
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
    fn for_each_cell_mut_touches_every_cell_once() {
        let mut s = Scrollback::new();
        for i in 0..300 {
            s.push_back(&row(40, i), false);
        }
        for _ in 0..100 {
            s.pop_front();
        }
        let mut n = 0usize;
        s.for_each_cell_mut(|c| {
            c.set_style_id(5);
            n += 1;
        });
        // dead rows inside a live chunk are still visited: only a lower bound is guaranteed
        assert!(n >= 200 * 40);
        assert!(s.iter().all(|r| r.cells.iter().all(|c| c.style_id() == 5)));
    }

    /// Randomised equivalence against the obvious `VecDeque<Vec<Cell>>`.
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
        for step in 0..60_000u32 {
            match rnd(10) {
                0..=6 => {
                    let len = match rnd(20) {
                        0 => 0,
                        1 => (CHUNK_CELLS as u64 / 3 + rnd(500)) as usize,
                        _ => rnd(300) as usize,
                    };
                    let r = row(len, step);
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
                        assert_eq!(got.cells, &model[i].0[..], "step {step} row {i}");
                        assert_eq!(got.wrapped, model[i].1);
                    }
                }
            }
            assert_eq!(s.len(), model.len(), "step {step}");
        }
        for (i, (cells, w)) in model.iter().enumerate() {
            let got = s.get(i).unwrap();
            assert_eq!(got.cells, &cells[..], "final row {i}");
            assert_eq!(got.wrapped, *w);
        }
    }

    #[test]
    fn memory_per_row_is_small() {
        let mut s = Scrollback::new();
        for i in 0..100_000u32 {
            s.push_back(&row(10 + (i * 37 % 60) as usize, i), false);
        }
        let cells: usize = s.iter().map(|r| r.cells.len()).sum();
        let overhead = s.heap_bytes() as f64 - (cells * 4) as f64;
        let per_row = overhead / 100_000.0;
        eprintln!("SCROLLBACK 100k rows: {:.1} MB heap, overhead {per_row:.1} bytes/row", s.heap_bytes() as f64 / 1e6);
        assert!(per_row < 16.0, "{per_row}");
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
                    for &w in &[false, true] {
                        let m = Meta::new(chunk, start, len, w);
                        assert_eq!((m.chunk(), m.start(), m.len(), m.wrapped()), (chunk, start, len, w));
                    }
                }
            }
        }
    }

    #[test]
    fn chunk_numbers_wrap_without_corrupting_lookups() {
        let mut s = Scrollback::new();
        s.first_chunk = CHUNK_MASK - 2; // next chunks wrap past 2^24
        let big = vec![Cell::new('x', 0); CHUNK_CELLS / 2 + 1]; // two rows never share a chunk
        for i in 0..8 {
            let mut r = big.clone();
            r[0] = Cell::new(char::from_u32(0x41 + i).unwrap(), 0);
            s.push_back(&r, i % 2 == 0);
        }
        for i in 0..8 {
            let r = s.get(i as usize).unwrap();
            assert_eq!(r.cells[0].ch(), char::from_u32(0x41 + i).unwrap(), "row {i}");
            assert_eq!(r.cells.len(), big.len());
        }
        for i in 0..8usize {
            assert_eq!(s.get(0).unwrap().cells[0].ch(), char::from_u32(0x41 + i as u32).unwrap());
            assert!(s.pop_front());
        }
    }
}
