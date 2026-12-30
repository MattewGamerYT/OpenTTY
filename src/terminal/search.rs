//! In-terminal search over scrollback + visible screen.
//!
//! Literal, case-insensitive and accent-insensitive. Soft-wrapped rows are searched as one logical
//! line, so a word broken by the right margin is still found (the match can span rows).

use super::grid::Grid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Match {
    pub start_row: usize,
    pub start_col: usize,
    pub end_row: usize,
    /// Inclusive end column on `end_row`.
    pub end_col: usize,
}

impl Match {
    #[inline]
    pub fn contains(&self, abs_row: usize, col: usize) -> bool {
        if abs_row < self.start_row || abs_row > self.end_row {
            return false;
        }
        if abs_row == self.start_row && col < self.start_col {
            return false;
        }
        if abs_row == self.end_row && col > self.end_col {
            return false;
        }
        true
    }
}

#[derive(Debug, Default)]
pub struct SearchState {
    pub active: bool,
    pub query: String,
    /// Sorted by (start_row, start_col).
    pub matches: Vec<Match>,
    pub current: Option<usize>,
}

/// Combining marks are ignored on both sides so `cafe` finds `café` in either spelling.
#[inline]
fn is_combining(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

/// Precomposed Latin letters (U+00C0..U+024F) and the ASCII letter they are built on, generated from
/// the Unicode decomposition data, sorted by code point.
const BASE_LETTERS: &[(u32, char)] = &[
    (0x00C0,'a'),(0x00C1,'a'),(0x00C2,'a'),(0x00C3,'a'),(0x00C4,'a'),(0x00C5,'a'),(0x00C7,'c'),(0x00C8,'e'),(0x00C9,'e'),(0x00CA,'e'),(0x00CB,'e'),(0x00CC,'i'),(0x00CD,'i'),(0x00CE,'i'),(0x00CF,'i'),(0x00D1,'n'),(0x00D2,'o'),(0x00D3,'o'),(0x00D4,'o'),(0x00D5,'o'),(0x00D6,'o'),(0x00D9,'u'),(0x00DA,'u'),(0x00DB,'u'),(0x00DC,'u'),(0x00DD,'y'),(0x00E0,'a'),(0x00E1,'a'),(0x00E2,'a'),(0x00E3,'a'),(0x00E4,'a'),(0x00E5,'a'),(0x00E7,'c'),(0x00E8,'e'),(0x00E9,'e'),(0x00EA,'e'),(0x00EB,'e'),(0x00EC,'i'),(0x00ED,'i'),(0x00EE,'i'),(0x00EF,'i'),(0x00F1,'n'),(0x00F2,'o'),(0x00F3,'o'),(0x00F4,'o'),(0x00F5,'o'),(0x00F6,'o'),(0x00F9,'u'),(0x00FA,'u'),(0x00FB,'u'),(0x00FC,'u'),(0x00FD,'y'),(0x00FF,'y'),(0x0100,'a'),(0x0101,'a'),(0x0102,'a'),(0x0103,'a'),(0x0104,'a'),(0x0105,'a'),(0x0106,'c'),(0x0107,'c'),(0x0108,'c'),(0x0109,'c'),(0x010A,'c'),(0x010B,'c'),(0x010C,'c'),(0x010D,'c'),(0x010E,'d'),(0x010F,'d'),(0x0112,'e'),(0x0113,'e'),(0x0114,'e'),(0x0115,'e'),(0x0116,'e'),(0x0117,'e'),(0x0118,'e'),(0x0119,'e'),(0x011A,'e'),(0x011B,'e'),(0x011C,'g'),(0x011D,'g'),(0x011E,'g'),(0x011F,'g'),(0x0120,'g'),(0x0121,'g'),(0x0122,'g'),(0x0123,'g'),(0x0124,'h'),(0x0125,'h'),(0x0128,'i'),(0x0129,'i'),(0x012A,'i'),(0x012B,'i'),(0x012C,'i'),(0x012D,'i'),(0x012E,'i'),(0x012F,'i'),(0x0130,'i'),(0x0134,'j'),(0x0135,'j'),(0x0136,'k'),(0x0137,'k'),(0x0139,'l'),(0x013A,'l'),(0x013B,'l'),(0x013C,'l'),(0x013D,'l'),(0x013E,'l'),(0x0143,'n'),(0x0144,'n'),(0x0145,'n'),(0x0146,'n'),(0x0147,'n'),(0x0148,'n'),(0x014C,'o'),(0x014D,'o'),(0x014E,'o'),(0x014F,'o'),(0x0150,'o'),(0x0151,'o'),(0x0154,'r'),(0x0155,'r'),(0x0156,'r'),(0x0157,'r'),(0x0158,'r'),(0x0159,'r'),(0x015A,'s'),(0x015B,'s'),(0x015C,'s'),(0x015D,'s'),(0x015E,'s'),(0x015F,'s'),(0x0160,'s'),(0x0161,'s'),(0x0162,'t'),(0x0163,'t'),(0x0164,'t'),(0x0165,'t'),(0x0168,'u'),(0x0169,'u'),(0x016A,'u'),(0x016B,'u'),(0x016C,'u'),(0x016D,'u'),(0x016E,'u'),(0x016F,'u'),(0x0170,'u'),(0x0171,'u'),(0x0172,'u'),(0x0173,'u'),(0x0174,'w'),(0x0175,'w'),(0x0176,'y'),(0x0177,'y'),(0x0178,'y'),(0x0179,'z'),(0x017A,'z'),(0x017B,'z'),(0x017C,'z'),(0x017D,'z'),(0x017E,'z'),(0x01A0,'o'),(0x01A1,'o'),(0x01AF,'u'),(0x01B0,'u'),(0x01CD,'a'),(0x01CE,'a'),(0x01CF,'i'),(0x01D0,'i'),(0x01D1,'o'),(0x01D2,'o'),(0x01D3,'u'),(0x01D4,'u'),(0x01D5,'u'),(0x01D6,'u'),(0x01D7,'u'),(0x01D8,'u'),(0x01D9,'u'),(0x01DA,'u'),(0x01DB,'u'),(0x01DC,'u'),(0x01DE,'a'),(0x01DF,'a'),(0x01E0,'a'),(0x01E1,'a'),(0x01E6,'g'),(0x01E7,'g'),(0x01E8,'k'),(0x01E9,'k'),(0x01EA,'o'),(0x01EB,'o'),(0x01EC,'o'),(0x01ED,'o'),(0x01F0,'j'),(0x01F4,'g'),(0x01F5,'g'),(0x01F8,'n'),(0x01F9,'n'),(0x01FA,'a'),(0x01FB,'a'),(0x0200,'a'),(0x0201,'a'),(0x0202,'a'),(0x0203,'a'),(0x0204,'e'),(0x0205,'e'),(0x0206,'e'),(0x0207,'e'),(0x0208,'i'),(0x0209,'i'),(0x020A,'i'),(0x020B,'i'),(0x020C,'o'),(0x020D,'o'),(0x020E,'o'),(0x020F,'o'),(0x0210,'r'),(0x0211,'r'),(0x0212,'r'),(0x0213,'r'),(0x0214,'u'),(0x0215,'u'),(0x0216,'u'),(0x0217,'u'),(0x0218,'s'),(0x0219,'s'),(0x021A,'t'),(0x021B,'t'),(0x021E,'h'),(0x021F,'h'),(0x0226,'a'),(0x0227,'a'),(0x0228,'e'),(0x0229,'e'),(0x022A,'o'),(0x022B,'o'),(0x022C,'o'),(0x022D,'o'),(0x022E,'o'),(0x022F,'o'),(0x0230,'o'),(0x0231,'o'),(0x0232,'y'),(0x0233,'y'),
];

/// Strips the accent from a precomposed Latin letter (`é` becomes `e`); other characters pass through.
#[inline]
fn strip_accent(c: char) -> char {
    let cp = c as u32;
    if !(0xC0..0x250).contains(&cp) {
        return c;
    }
    match BASE_LETTERS.binary_search_by_key(&cp, |&(k, _)| k) {
        Ok(i) => BASE_LETTERS[i].1,
        Err(_) => c,
    }
}

/// Appends the case-folded form of `c` to `out`. Full lowercase (`İ` becomes `i` + dot, `ß` stays),
/// with the Greek final sigma treated as the ordinary sigma.
#[inline]
fn fold_into(c: char, out: &mut Vec<char>) {
    if c.is_ascii() {
        out.push(c.to_ascii_lowercase());
        return;
    }
    for l in c.to_lowercase() {
        // `İ` lowercases to `i` + U+0307: the combining dot must not become a character to match
        if is_combining(l) {
            continue;
        }
        out.push(if l == 'ς' { 'σ' } else { strip_accent(l) });
    }
}

fn fold_str(s: &str) -> Vec<char> {
    let mut v = Vec::with_capacity(s.len());
    for c in s.chars().filter(|&c| !is_combining(c)) {
        fold_into(c, &mut v);
    }
    // a decomposed `İ` is `i` followed by a combining dot, which we dropped above: nothing to do
    v
}

/// One searchable character and where it sits on screen.
#[derive(Clone, Copy)]
struct Slot {
    row: u32,
    col: u32,
    /// Last column this character covers on its row (wide glyphs cover two).
    end_col: u32,
}

impl SearchState {
    pub fn open(&mut self) {
        self.active = true;
    }

    pub fn close(&mut self) {
        self.active = false;
        self.query.clear();
        self.matches.clear();
        self.current = None;
    }

    pub fn push_char(&mut self, c: char) {
        if !c.is_control() && self.query.chars().count() < 256 {
            self.query.push(c);
        }
    }

    pub fn backspace(&mut self) {
        self.query.pop();
    }

    pub fn backspace_word(&mut self) {
        while self.query.chars().next_back().is_some_and(|c| c.is_whitespace()) {
            self.query.pop();
        }
        while self.query.chars().next_back().is_some_and(|c| !c.is_whitespace()) {
            self.query.pop();
        }
    }

    pub fn is_match_cell(&self, abs_row: usize, col: usize) -> bool {
        if !self.active || self.matches.is_empty() {
            return false;
        }
        // Matches are sorted by start row. A match can begin on an earlier row (wrapped), so look
        // back a bounded number of rows: a match spans at most `query length` rows.
        let first = self.matches.partition_point(|m| m.end_row < abs_row);
        self.matches[first..]
            .iter()
            .take_while(|m| m.start_row <= abs_row)
            .any(|m| m.contains(abs_row, col))
    }

    pub fn is_current_cell(&self, abs_row: usize, col: usize) -> bool {
        self.current.and_then(|i| self.matches.get(i)).is_some_and(|m| m.contains(abs_row, col))
    }

    /// Recomputes matches for the current query and selects the newest one.
    pub fn refresh(&mut self, grid: &Grid) {
        self.matches.clear();
        self.current = None;
        if self.query.is_empty() {
            return;
        }
        let needle = fold_str(&self.query);
        if needle.is_empty() {
            return;
        }
        let first = needle[0];
        let total = grid.total_rows();
        let mut folded: Vec<char> = Vec::with_capacity(512); // folded text of one logical line
        let mut slots: Vec<Slot> = Vec::with_capacity(512); // positions, built only for lines that match
        let mut buf: Vec<char> = Vec::with_capacity(4);
        let mut row_starts: Vec<usize> = Vec::with_capacity(8);
        let mut abs_row = 0;
        while abs_row < total {
            let line_start = abs_row;
            // Pass 1: fold one logical line (rows joined while soft-wrapped). Only characters are
            // collected here, which is all that is needed to rule out almost every line.
            folded.clear();
            row_starts.clear();
            let mut plain = true; // every cell folded to exactly one char: index == column offset
            loop {
                let Some(row) = grid.row_by_abs(abs_row) else {
                    abs_row += 1;
                    break;
                };
                row_starts.push(folded.len());
                for &c in row.cells.iter() {
                    let ch = c.ch();
                    if ch.is_ascii() && !c.wide_spacer() {
                        folded.push(ch.to_ascii_lowercase());
                    } else {
                        plain = false;
                        if !c.wide_spacer() && !is_combining(ch) {
                            fold_into(ch, &mut folded);
                        }
                    }
                }
                let wrapped = row.wrapped;
                abs_row += 1;
                if !wrapped || abs_row >= total {
                    break;
                }
            }
            if folded.len() < needle.len() || !folded.contains(&first) {
                continue;
            }
            // Cheap reject first: look for any candidate start before paying for positions.
            let last_start = folded.len() - needle.len();
            let mut found = false;
            let mut i = 0;
            while i <= last_start {
                match folded[i..=last_start].iter().position(|&c| c == first) {
                    Some(off) => i += off,
                    None => break,
                }
                if folded[i..i + needle.len()] == needle[..] {
                    found = true;
                    break;
                }
                i += 1;
            }
            if !found {
                continue;
            }
            if plain {
                // One char per cell: a folded index maps to (row, col) by row start offsets.
                let locate = |idx: usize| -> (usize, usize) {
                    let r = row_starts.partition_point(|&st| st <= idx) - 1;
                    (line_start + r, idx - row_starts[r])
                };
                let mut i = 0;
                while i <= last_start {
                    match folded[i..=last_start].iter().position(|&c| c == first) {
                        Some(off) => i += off,
                        None => break,
                    }
                    if folded[i..i + needle.len()] == needle[..] {
                        let (sr, sc) = locate(i);
                        let (er, ec) = locate(i + needle.len() - 1);
                        self.matches.push(Match { start_row: sr, start_col: sc, end_row: er, end_col: ec });
                        i += needle.len();
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
            // Pass 2 (lines with non-ASCII text only): rebuild with positions and collect every hit.
            slots.clear();
            for r in line_start..abs_row {
                let Some(row) = grid.row_by_abs(r) else { continue };
                let cells = row.cells;
                let mut col = 0;
                while col < cells.len() {
                    let c = cells[col];
                    col += 1;
                    if c.wide_spacer() || is_combining(c.ch()) {
                        continue;
                    }
                    let end_col = if c.wide() { col } else { col - 1 };
                    // a cell can fold to several characters (or none): one slot per folded char
                    buf.clear();
                    fold_into(c.ch(), &mut buf);
                    for _ in 0..buf.len() {
                        slots.push(Slot { row: r as u32, col: (col - 1) as u32, end_col: end_col as u32 });
                    }
                }
            }
            debug_assert_eq!(slots.len(), folded.len());
            let mut i = 0;
            while i <= last_start {
                match folded[i..=last_start].iter().position(|&c| c == first) {
                    Some(off) => i += off,
                    None => break,
                }
                if folded[i..i + needle.len()] == needle[..] {
                    let (st, en) = (slots[i], slots[i + needle.len() - 1]);
                    self.matches.push(Match {
                        start_row: st.row as usize,
                        start_col: st.col as usize,
                        end_row: en.row as usize,
                        end_col: en.end_col as usize,
                    });
                    i += needle.len();
                } else {
                    i += 1;
                }
            }
        }
        if !self.matches.is_empty() {
            self.current = Some(self.matches.len() - 1);
        }
    }

    pub fn next(&mut self) -> Option<Match> {
        let n = self.matches.len();
        if n == 0 {
            return None;
        }
        let i = self.current.map_or(0, |c| (c + 1) % n);
        self.current = Some(i);
        self.matches.get(i).copied()
    }

    pub fn prev(&mut self) -> Option<Match> {
        let n = self.matches.len();
        if n == 0 {
            return None;
        }
        let i = self.current.map_or(n - 1, |c| (c + n - 1) % n);
        self.current = Some(i);
        self.matches.get(i).copied()
    }

    pub fn current_match(&self) -> Option<Match> {
        self.current.and_then(|i| self.matches.get(i).copied())
    }
}
