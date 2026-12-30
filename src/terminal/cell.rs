//! Compact 4-byte terminal cell with interned styles.
//!
//! ```text
//! bit 31..11  character (21 bits, any Unicode scalar)
//! bit 10      wide        (first half of a double-width glyph)
//! bit 9       wide_spacer (right-hand filler of a double-width glyph)
//! bit 8..0    style id    (index into the grid's StyleTable, 512 entries)
//! ```
//!
//! A `Style` (colours, attributes, hyperlink) is stored once in the table and shared by every cell
//! that uses it, so a cell costs 4 bytes instead of 16.

use super::fasthash::FxHashMap as HashMap;

use super::color::Color;

pub const STYLE_BITS: u32 = 9;
pub const MAX_STYLES: usize = 1 << STYLE_BITS; // 512
const STYLE_MASK: u32 = (MAX_STYLES as u32) - 1;
const WIDE_BIT: u32 = 1 << 10;
const SPACER_BIT: u32 = 1 << 9;
const CHAR_SHIFT: u32 = 11;

/// Text attributes that do not change cell geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Attrs(u8);

macro_rules! attr {
    ($get:ident, $set:ident, $bit:expr) => {
        #[inline]
        pub fn $get(self) -> bool {
            self.0 & $bit != 0
        }
        #[inline]
        pub fn $set(&mut self, on: bool) {
            if on {
                self.0 |= $bit;
            } else {
                self.0 &= !$bit;
            }
        }
    };
}

impl Attrs {
    attr!(bold, set_bold, 1 << 0);
    attr!(dim, set_dim, 1 << 1);
    attr!(italic, set_italic, 1 << 2);
    attr!(underline, set_underline, 1 << 3);
    attr!(inverse, set_inverse, 1 << 4);
    attr!(hidden, set_hidden, 1 << 5);
    attr!(strikethrough, set_strikethrough, 1 << 6);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
    pub attrs: Attrs,
    /// OSC 8 hyperlink id (0 = none).
    pub link: u16,
}

impl Default for Style {
    fn default() -> Self {
        Self { fg: Color::DefaultFg, bg: Color::DefaultBg, attrs: Attrs::default(), link: 0 }
    }
}

/// Style id 0 is always the default style.
pub const DEFAULT_STYLE_ID: u16 = 0;

#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cell(u32);

impl std::fmt::Debug for Cell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cell({:?}, style={}, wide={}, spacer={})", self.ch(), self.style_id(), self.wide(), self.wide_spacer())
    }
}

impl Default for Cell {
    #[inline]
    fn default() -> Self {
        Cell::new(' ', DEFAULT_STYLE_ID)
    }
}

impl Cell {
    #[inline]
    pub const fn new(ch: char, style_id: u16) -> Self {
        Cell(((ch as u32) << CHAR_SHIFT) | (style_id as u32 & STYLE_MASK))
    }

    #[inline]
    pub fn ch(self) -> char {
        // SAFETY-free: the 21 bits were produced from a valid `char`, but stay defensive.
        char::from_u32(self.0 >> CHAR_SHIFT).unwrap_or('\u{FFFD}')
    }

    #[inline]
    pub fn set_ch(&mut self, ch: char) {
        self.0 = (self.0 & ((1 << CHAR_SHIFT) - 1)) | ((ch as u32) << CHAR_SHIFT);
    }

    #[inline]
    pub fn style_id(self) -> u16 {
        (self.0 & STYLE_MASK) as u16
    }

    #[inline]
    pub fn set_style_id(&mut self, id: u16) {
        self.0 = (self.0 & !STYLE_MASK) | (id as u32 & STYLE_MASK);
    }

    #[inline]
    pub fn wide(self) -> bool {
        self.0 & WIDE_BIT != 0
    }

    #[inline]
    pub fn wide_spacer(self) -> bool {
        self.0 & SPACER_BIT != 0
    }

    /// Marks geometry. A cell cannot be both.
    #[inline]
    pub fn set_geometry(&mut self, wide: bool, spacer: bool) {
        debug_assert!(!(wide && spacer));
        self.0 &= !(WIDE_BIT | SPACER_BIT);
        if wide {
            self.0 |= WIDE_BIT;
        }
        if spacer {
            self.0 |= SPACER_BIT;
        }
    }

    #[inline]
    pub fn with_geometry(mut self, wide: bool, spacer: bool) -> Self {
        self.set_geometry(wide, spacer);
        self
    }

    #[inline]
    pub fn is_blank_default(self) -> bool {
        self.0 == Cell::default().0
    }

    #[allow(dead_code)]
    #[inline]
    pub fn raw(self) -> u32 {
        self.0
    }

    /// Views the cells as their raw 32-bit words. Sound because `Cell` is `repr(transparent)`.
    #[inline]
    pub fn as_words(cells: &[Cell]) -> &[u32] {
        // SAFETY: repr(transparent) over u32: same size, alignment and address.
        unsafe { std::slice::from_raw_parts(cells.as_ptr() as *const u32, cells.len()) }
    }

    /// Mutable variant of `as_words`.
    #[inline]
    pub fn as_words_mut(cells: &mut [Cell]) -> &mut [u32] {
        // SAFETY: repr(transparent) over u32: same size, alignment and address.
        unsafe { std::slice::from_raw_parts_mut(cells.as_mut_ptr() as *mut u32, cells.len()) }
    }
}

/// Shared table of styles. Id 0 is the default style and is never evicted.
#[derive(Debug, Clone)]
pub struct StyleTable {
    styles: Vec<Style>,
    index: HashMap<Style, u16>,
}

impl Default for StyleTable {
    fn default() -> Self {
        let mut t = Self { styles: Vec::with_capacity(32), index: HashMap::with_capacity_and_hasher(32, Default::default()) };
        t.styles.push(Style::default());
        t.index.insert(Style::default(), 0);
        t
    }
}

pub enum Interned {
    Id(u16),
    /// All 512 ids are taken: the caller must compact or fall back.
    Full,
}

impl Interned {
    pub fn id_or_else(self, f: impl FnOnce() -> u16) -> u16 {
        match self {
            Interned::Id(id) => id,
            Interned::Full => f(),
        }
    }

    pub fn id_or(self, fallback: u16) -> u16 {
        match self {
            Interned::Id(id) => id,
            Interned::Full => fallback,
        }
    }
}

impl StyleTable {
    #[inline]
    pub fn get(&self, id: u16) -> Style {
        // Out-of-range ids cannot be produced by `Cell`, but never panic on a bad one.
        self.styles.get(id as usize).copied().unwrap_or_default()
    }

    pub fn len(&self) -> usize {
        self.styles.len()
    }

    pub fn intern(&mut self, style: Style) -> Interned {
        if let Some(&id) = self.index.get(&style) {
            return Interned::Id(id);
        }
        if self.styles.len() >= MAX_STYLES {
            return Interned::Full;
        }
        let id = self.styles.len() as u16;
        self.styles.push(style);
        self.index.insert(style, id);
        Interned::Id(id)
    }

    /// Closest existing style to `want`, used only when the table is full of live styles.
    /// Attributes, link and background must match exactly (they change meaning, not just shade);
    /// among those, the foreground with the smallest colour distance wins. Falls back to the best
    /// match on attributes alone, then to the default style.
    pub fn nearest(&self, want: Style) -> u16 {
        fn rgb(c: Color) -> (i32, i32, i32) {
            let v = super::color::resolve_rgba(c, 0xCCCC_CCFF, 0x0000_00FF);
            (((v >> 24) & 0xFF) as i32, ((v >> 16) & 0xFF) as i32, ((v >> 8) & 0xFF) as i32)
        }
        fn dist(a: Color, b: Color) -> i32 {
            let (ar, ag, ab) = rgb(a);
            let (br, bg, bb) = rgb(b);
            (ar - br).pow(2) + (ag - bg).pow(2) + (ab - bb).pow(2)
        }
        let mut best: Option<(i32, u16)> = None;
        for (id, st) in self.styles.iter().enumerate() {
            if st.attrs != want.attrs || st.bg != want.bg || st.link != want.link {
                continue;
            }
            let d = dist(st.fg, want.fg);
            if best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, id as u16));
            }
        }
        if let Some((_, id)) = best {
            return id;
        }
        // No style shares the attributes/background: drop the link first, then fall back to default.
        let mut best: Option<(i32, u16)> = None;
        for (id, st) in self.styles.iter().enumerate() {
            if st.attrs != want.attrs || st.bg != want.bg {
                continue;
            }
            let d = dist(st.fg, want.fg);
            if best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, id as u16));
            }
        }
        best.map_or(DEFAULT_STYLE_ID, |(_, id)| id)
    }

    /// Resets the table to just the default style.
    #[allow(dead_code)]
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Keeps only the styles in `keep` (plus the default), returning old-id -> new-id for every
    /// kept style. Used to garbage-collect when the table is full.
    pub fn retain(&mut self, keep: &[bool]) -> Vec<u16> {
        let mut map = vec![0u16; self.styles.len()];
        let mut new_styles = Vec::with_capacity(self.styles.len());
        for (old, style) in self.styles.iter().enumerate() {
            if old == 0 || keep.get(old).copied().unwrap_or(false) {
                map[old] = new_styles.len() as u16;
                new_styles.push(*style);
            }
        }
        self.index.clear();
        for (i, s) in new_styles.iter().enumerate() {
            self.index.insert(*s, i as u16);
        }
        self.styles = new_styles;
        map
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_is_four_bytes_and_default_is_blank() {
        assert_eq!(std::mem::size_of::<Cell>(), 4);
        assert_eq!(Cell::default().ch(), ' ');
        assert!(Cell::default().is_blank_default());
        assert_eq!(Cell::default().style_id(), 0);
    }

    #[test]
    fn every_unicode_scalar_round_trips() {
        for ch in ['a', ' ', '~', 'é', '日', '😀', '\u{10FFFF}', '\u{0}', '\u{D7FF}', '\u{E000}', '\u{FFFD}'] {
            for id in [0u16, 1, 255, 511] {
                let c = Cell::new(ch, id);
                assert_eq!(c.ch(), ch);
                assert_eq!(c.style_id(), id);
                assert!(!c.wide() && !c.wide_spacer());
            }
        }
    }

    #[test]
    fn geometry_bits_do_not_disturb_char_or_style() {
        let mut c = Cell::new('日', 300);
        c.set_geometry(true, false);
        assert!(c.wide() && !c.wide_spacer());
        assert_eq!((c.ch(), c.style_id()), ('日', 300));
        c.set_geometry(false, true);
        assert!(!c.wide() && c.wide_spacer());
        assert_eq!((c.ch(), c.style_id()), ('日', 300));
        c.set_geometry(false, false);
        assert!(!c.wide() && !c.wide_spacer());
        c.set_ch('x');
        c.set_style_id(7);
        assert_eq!((c.ch(), c.style_id()), ('x', 7));
        c.set_geometry(true, false);
        c.set_ch('y');
        assert!(c.wide(), "set_ch must keep geometry");
        c.set_style_id(9);
        assert!(c.wide() && c.ch() == 'y');
    }

    #[test]
    fn oversized_style_id_is_masked_not_corrupting_char() {
        let c = Cell::new('a', 0xFFFF);
        assert_eq!(c.ch(), 'a');
        assert!(c.style_id() < MAX_STYLES as u16);
        assert!(!c.wide() && !c.wide_spacer() || c.style_id() == 511);
    }

    #[test]
    fn table_dedups_and_default_is_zero() {
        let mut t = StyleTable::default();
        assert!(matches!(t.intern(Style::default()), Interned::Id(0)));
        let red = Style { fg: Color::Indexed(1), ..Style::default() };
        let Interned::Id(a) = t.intern(red) else { panic!() };
        let Interned::Id(b) = t.intern(red) else { panic!() };
        assert_eq!((a, b), (1, 1));
        assert_eq!(t.get(1), red);
        assert_eq!(t.get(400), Style::default(), "unknown id resolves to default, no panic");
    }

    #[test]
    fn table_fills_and_reports_full() {
        let mut t = StyleTable::default();
        for i in 1..MAX_STYLES {
            let s = Style { fg: Color::Rgb((i % 256) as u8, (i / 256) as u8, 0), ..Style::default() };
            assert!(matches!(t.intern(s), Interned::Id(_)), "{i}");
        }
        assert_eq!(t.len(), MAX_STYLES);
        let extra = Style { fg: Color::Rgb(1, 2, 3), ..Style::default() };
        assert!(matches!(t.intern(extra), Interned::Full));
        // existing styles still resolve when full
        assert!(matches!(t.intern(Style::default()), Interned::Id(0)));
    }

    #[test]
    fn retain_compacts_and_remaps() {
        let mut t = StyleTable::default();
        let mk = |n: u8| Style { fg: Color::Indexed(n), ..Style::default() };
        for n in 1..=5 {
            t.intern(mk(n));
        }
        let mut keep = vec![false; 6];
        keep[2] = true;
        keep[5] = true;
        let map = t.retain(&keep);
        assert_eq!(t.len(), 3);
        assert_eq!(map[0], 0);
        assert_eq!(t.get(map[2]), mk(2));
        assert_eq!(t.get(map[5]), mk(5));
        // dropped styles can be interned again and get a fresh id
        assert!(matches!(t.intern(mk(1)), Interned::Id(3)));
    }

    #[test]
    fn attrs_set_and_clear_independently() {
        let mut a = Attrs::default();
        a.set_bold(true);
        a.set_underline(true);
        assert!(a.bold() && a.underline() && !a.italic());
        a.set_bold(false);
        assert!(!a.bold() && a.underline());
    }
}
