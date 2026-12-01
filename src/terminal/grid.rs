#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorStyle {
    Block,
    Beam,
    Underline,
}

pub use super::cell::{Cell, Style};
pub use super::scrollback::{RowRef, Scrollback};
use super::cell::{DEFAULT_STYLE_ID, Interned, StyleTable};

#[derive(Debug, Clone)]
pub struct Row {
    pub cells: Vec<Cell>,
    pub wrapped: bool,
}

impl Row {
    #[inline]
    pub fn as_ref(&self) -> RowRef<'_> {
        RowRef { cells: &self.cells, wrapped: self.wrapped }
    }

    pub fn new(cols: usize) -> Self {
        Self {
            cells: vec![Cell::default(); cols],
            wrapped: false,
        }
    }

    pub fn clear(&mut self, template: Cell) {
        self.cells.fill(template);
        self.wrapped = false;
    }

    pub fn resize(&mut self, cols: usize) {
        self.cells.resize(cols, Cell::default());
        if let Some(last) = self.cells.last_mut()
            && last.wide()
        {
            *last = Cell::default();
        }
        self.wrapped = false;
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Cursor {
    pub col: usize,
    pub row: usize,
    pub style: CursorStyle,
    pub wrap_pending: bool,
}

impl Default for Cursor {
    fn default() -> Self {
        Self {
            col: 0,
            row: 0,
            style: CursorStyle::Block,
            wrap_pending: false,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SavedCursor {
    pub col: usize,
    pub row: usize,
    pub wrap_pending: bool,
    pub style: Style,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SelectionPoint {
    pub abs_row: usize,
    pub col: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionMode {
    Char,
    Word,
    Line,
}

#[derive(Debug, Clone, Copy)]
pub struct Selection {
    pub anchor: SelectionPoint,
    pub focus: SelectionPoint,
    pub mode: SelectionMode,
    pub active: bool,
}

impl Selection {
    pub fn ordered(&self) -> (SelectionPoint, SelectionPoint) {
        if self.anchor <= self.focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }

    pub fn contains(&self, abs_row: usize, col: usize) -> bool {
        if !self.active {
            return false;
        }
        let (start, end) = self.ordered();
        let pt = SelectionPoint { abs_row, col };
        pt >= start && pt <= end
    }
}

pub struct Grid {
    pub cols: usize,
    pub rows: usize,
    pub lines: Vec<Row>,
    pub scrollback: Scrollback,
    pub max_scrollback: usize,
    pub scroll_offset: usize,
    pub scroll_top: usize,
    pub scroll_bottom: usize,
    pub cursor: Cursor,
    pub styles: StyleTable,
    /// The pen: style applied to newly printed text. Change it only through `set_pen`.
    pen: Style,
    /// Cached id of `pen` in `styles`, so printing never hashes.
    pen_id: u16,
    /// Cached id for erased cells (pen background only).
    blank_id: u16,
    /// Link id applied to newly printed cells (set by OSC 8).
    pub saved_cursor: Option<SavedCursor>,
    pub selection: Option<Selection>,
    pub tab_stops: Vec<bool>,
    /// DECAWM (mode 7): wrap at the right margin.
    pub autowrap: bool,
    /// DECOM (mode 6): cursor addressing is relative to the scroll region.
    pub origin_mode: bool,
    /// IRM (CSI 4 h): printing inserts instead of overwriting.
    pub insert_mode: bool,
    /// When false every printable character takes one cell (no CJK/emoji double width).
    pub wide_chars: bool,
}

fn default_tab_stops(cols: usize) -> Vec<bool> {
    (0..cols).map(|c| c > 0 && c % 8 == 0).collect()
}

/// Display width (0, 1 or 2) of every code point below U+0800, computed once from `unicode_width`
/// so it is exact by construction. One array load replaces a table search for the common scripts.
fn narrow_width_table() -> &'static [u8; 0x800] {
    use std::sync::OnceLock;
    use unicode_width::UnicodeWidthChar;
    static TABLE: OnceLock<[u8; 0x800]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = [1u8; 0x800];
        for (cp, slot) in t.iter_mut().enumerate() {
            *slot = char::from_u32(cp as u32).and_then(|c| c.width()).unwrap_or(0) as u8;
        }
        t
    })
}

#[inline]
fn char_width(ch: char) -> usize {
    use unicode_width::UnicodeWidthChar;
    let cp = ch as u32;
    if cp < 0x800 {
        narrow_width_table()[cp as usize] as usize
    } else {
        ch.width().unwrap_or(0)
    }
}

impl Grid {
    pub fn new(cols: usize, rows: usize, max_scrollback: usize) -> Self {
        let cols = cols.max(1);
        let rows = rows.max(1);
        let lines = (0..rows).map(|_| Row::new(cols)).collect();
        Self {
            cols,
            rows,
            lines,
            scrollback: Scrollback::new(),
            max_scrollback,
            scroll_offset: 0,
            scroll_top: 0,
            scroll_bottom: rows - 1,
            cursor: Cursor::default(),
            styles: StyleTable::default(),
            pen: Style::default(),
            pen_id: DEFAULT_STYLE_ID,
            blank_id: DEFAULT_STYLE_ID,
            saved_cursor: None,
            selection: None,
            tab_stops: default_tab_stops(cols),
            autowrap: true,
            origin_mode: false,
            insert_mode: false,
            wide_chars: true,
        }
    }

    pub fn next_tab_stop(&self, col: usize) -> usize {
        ((col + 1)..self.cols)
            .find(|&c| self.tab_stops.get(c).copied().unwrap_or(false))
            .unwrap_or(self.cols - 1)
    }

    pub fn prev_tab_stop(&self, col: usize) -> usize {
        (0..col)
            .rev()
            .find(|&c| self.tab_stops.get(c).copied().unwrap_or(false))
            .unwrap_or(0)
    }

    pub fn pen(&self) -> Style {
        self.pen
    }

    /// Sets the pen and refreshes its cached id. Call after any change to colours/attributes/link.
    pub fn set_pen(&mut self, pen: Style) {
        if pen == self.pen {
            return;
        }
        self.pen = pen;
        self.pen_id = self.intern_style(pen);
        self.refresh_blank_id();
    }

    fn refresh_blank_id(&mut self) {
        self.blank_id = if self.pen.bg == super::color::Color::DefaultBg {
            DEFAULT_STYLE_ID
        } else {
            let st = Style { bg: self.pen.bg, ..Style::default() };
            self.intern_style(st)
        };
    }

    /// Edits the pen in place.
    pub fn edit_pen(&mut self, f: impl FnOnce(&mut Style)) {
        let mut p = self.pen;
        f(&mut p);
        if p != self.pen {
            self.set_pen(p);
        }
    }

    /// Returns the table id for `style`, garbage-collecting unused styles if the table is full.
    pub fn intern_style(&mut self, style: Style) -> u16 {
        if let Interned::Id(id) = self.styles.intern(style) {
            return id;
        }
        self.compact_styles();
        match self.styles.intern(style) {
            Interned::Id(id) => id,
            // All 512 styles are live on screen: reuse the closest one rather than losing colour.
            Interned::Full => self.styles.nearest(style),
        }
    }

    /// Drops styles no cell uses any more and renumbers the rest.
    fn compact_styles(&mut self) {
        let mut used = vec![false; self.styles.len()];
        for row in &self.lines {
            for c in &row.cells {
                if let Some(u) = used.get_mut(c.style_id() as usize) {
                    *u = true;
                }
            }
        }
        for row in self.scrollback.iter() {
            for c in row.cells {
                if let Some(u) = used.get_mut(c.style_id() as usize) {
                    *u = true;
                }
            }
        }
        if let Some(u) = used.get_mut(self.pen_id as usize) {
            *u = true;
        }
        let map = self.styles.retain(&used);
        for row in &mut self.lines {
            for c in &mut row.cells {
                let old = c.style_id() as usize;
                c.set_style_id(map.get(old).copied().unwrap_or(0));
            }
        }
        self.scrollback.for_each_cell_mut(|c| {
            let old = c.style_id() as usize;
            c.set_style_id(map.get(old).copied().unwrap_or(0));
        });
        // Re-register the pen and blank styles after renumbering. If the table is still full of live
        // styles, use the closest one: never silently fall back to the default style.
        let pen = self.pen;
        self.pen_id = self.styles.intern(pen).id_or_else(|| self.styles.nearest(pen));
        let blank_style = if self.pen.bg == super::color::Color::DefaultBg {
            Style::default()
        } else {
            Style { bg: self.pen.bg, ..Style::default() }
        };
        self.blank_id = self.styles.intern(blank_style).id_or_else(|| self.styles.nearest(blank_style));
    }

    /// Removes hyperlinks from every cell (screen and scrollback) and from the pen.
    pub fn strip_links(&mut self) {
        let old = std::mem::take(&mut self.styles);
        let mut remap = vec![0u16; old.len()];
        for (id, slot) in remap.iter_mut().enumerate() {
            let mut st = old.get(id as u16);
            st.link = 0;
            *slot = self.styles.intern(st).id_or(DEFAULT_STYLE_ID);
        }
        for row in &mut self.lines {
            for c in &mut row.cells {
                let id = remap.get(c.style_id() as usize).copied().unwrap_or(0);
                c.set_style_id(id);
            }
        }
        self.scrollback.for_each_cell_mut(|c| {
            let id = remap.get(c.style_id() as usize).copied().unwrap_or(0);
            c.set_style_id(id);
        });
        self.pen.link = 0;
        self.pen_id = self.styles.intern(self.pen).id_or(DEFAULT_STYLE_ID);
        self.refresh_blank_id();
    }

    pub fn style_of(&self, cell: Cell) -> Style {
        self.styles.get(cell.style_id())
    }

    /// A blank cell as produced by erase operations: keeps the pen's background colour only.
    #[inline]
    pub fn blank_cell(&self) -> Cell {
        Cell::new(' ', self.blank_id)
    }

    pub fn resize(&mut self, new_cols: usize, new_rows: usize) {
        let new_cols = new_cols.max(1);
        let new_rows = new_rows.max(1);

        if new_cols != self.cols {
            for row in &mut self.lines {
                row.resize(new_cols);
            }
            self.cols = new_cols;
            self.resize_tab_stops();
        }

        if new_rows < self.rows {
            let excess = self.rows - new_rows;
            for _ in 0..excess {
                if self.cursor.row >= new_rows {
                    let evicted = self.lines.remove(0);
                    self.push_scrollback_row(&evicted);
                    self.cursor.row = self.cursor.row.saturating_sub(1);
                } else {
                    self.lines.pop();
                }
            }
        } else if new_rows > self.rows {
            let extra = new_rows - self.rows;
            for _ in 0..extra {
                self.lines.push(Row::new(self.cols));
            }
        }

        self.rows = new_rows;
        self.scroll_top = 0;
        self.scroll_bottom = new_rows - 1;
        self.cursor.col = self.cursor.col.min(self.cols - 1);
        self.cursor.row = self.cursor.row.min(self.rows - 1);
        self.cursor.wrap_pending = false;
        self.scroll_offset = self.scroll_offset.min(self.scrollback.len());
    }

    /// Resize primary grid while reflowing soft-wrapped lines across scrollback and viewport.
    pub fn resize_reflow(&mut self, new_cols: usize, new_rows: usize) {
        let new_cols = new_cols.max(1);
        let new_rows = new_rows.max(1);

        if new_cols == self.cols && new_rows == self.rows {
            return;
        }

        let default_cell = Cell::default();
        let last_non_empty = self
            .lines
            .iter()
            .rposition(|r| r.wrapped || r.cells.iter().any(|&c| c != default_cell))
            .unwrap_or(0);
        let used_rows = (last_non_empty + 1)
            .max(self.cursor.row + 1)
            .min(self.lines.len());

        let sb_len = self.scrollback.len();
        let cursor_global_row = sb_len + self.cursor.row.min(used_rows.saturating_sub(1));
        let old_cursor_col = self.cursor.col.min(self.cols.saturating_sub(1));

        let mut all_rows: Vec<Row> = Vec::with_capacity(sb_len + used_rows);
        for r in self.scrollback.iter() {
            all_rows.push(Row { cells: r.cells.to_vec(), wrapped: r.wrapped });
        }
        self.scrollback.clear();
        all_rows.extend(self.lines.drain(..used_rows));
        self.lines.clear();

        let mut reflowed: Vec<Row> = Vec::with_capacity(all_rows.len());
        let mut current_line: Vec<Cell> = Vec::new();
        let mut current_cursor_offset: Option<usize> = None;
        let mut new_cursor: Option<(usize, usize)> = None;

        let flush_logical_line = |line: &mut Vec<Cell>,
                                  cursor_off: &mut Option<usize>,
                                  out: &mut Vec<Row>,
                                  out_cursor: &mut Option<(usize, usize)>| {
            let start_row = out.len();
            if line.is_empty() {
                out.push(Row::new(new_cols));
                if let Some(off) = cursor_off.take() {
                    *out_cursor = Some((start_row, off.min(new_cols - 1)));
                }
            } else {
                let total_chunks = line.len().div_ceil(new_cols);
                for (chunk_idx, chunk) in line.chunks(new_cols).enumerate() {
                    let mut row = Row::new(new_cols);
                    row.cells[..chunk.len()].copy_from_slice(chunk);
                    row.wrapped = chunk_idx + 1 < total_chunks;
                    out.push(row);
                }
                if let Some(off) = cursor_off.take() {
                    let chunk_idx = off / new_cols;
                    if chunk_idx >= total_chunks {
                        *out_cursor = Some((start_row + total_chunks - 1, new_cols - 1));
                    } else {
                        *out_cursor = Some((start_row + chunk_idx, off % new_cols));
                    }
                }
                line.clear();
            }
        };

        let total_rows = all_rows.len();
        for (row_idx, row) in all_rows.into_iter().enumerate() {
            if row_idx == cursor_global_row {
                current_cursor_offset = Some(current_line.len() + old_cursor_col);
            }

            if row.wrapped && row_idx + 1 < total_rows {
                current_line.extend_from_slice(&row.cells);
            } else {
                let mut trim_len = row
                    .cells
                    .iter()
                    .rposition(|&c| c != default_cell)
                    .map(|i| i + 1)
                    .unwrap_or(0);
                if row_idx == cursor_global_row {
                    trim_len = trim_len.max((old_cursor_col + 1).min(row.cells.len()));
                }
                current_line.extend_from_slice(&row.cells[..trim_len]);
                flush_logical_line(
                    &mut current_line,
                    &mut current_cursor_offset,
                    &mut reflowed,
                    &mut new_cursor,
                );
            }
        }

        if !current_line.is_empty() || current_cursor_offset.is_some() {
            flush_logical_line(
                &mut current_line,
                &mut current_cursor_offset,
                &mut reflowed,
                &mut new_cursor,
            );
        }

        if reflowed.len() <= new_rows {
            self.lines = reflowed;
            while self.lines.len() < new_rows {
                self.lines.push(Row::new(new_cols));
            }
            if let Some((cr, cc)) = new_cursor {
                self.cursor.row = cr.min(new_rows - 1);
                self.cursor.col = cc.min(new_cols - 1);
            } else {
                self.cursor.row = 0;
                self.cursor.col = 0;
            }
        } else {
            let mut screen_start = reflowed.len() - new_rows;
            if let Some((cr, _)) = new_cursor
                && cr < screen_start
            {
                screen_start = cr;
            }
            let mut screen_rows = reflowed.split_off(screen_start);
            if screen_rows.len() > new_rows {
                screen_rows.truncate(new_rows);
            }
            while screen_rows.len() < new_rows {
                screen_rows.push(Row::new(new_cols));
            }
            self.lines = screen_rows;

            if self.max_scrollback > 0 {
                let sb_keep_start = reflowed.len().saturating_sub(self.max_scrollback);
                for row in reflowed.drain(sb_keep_start..) {
                    // Archive trimmed: reflow pads rows to the new width, which would undo the
                    // memory savings of compact scrollback after every resize.
                    let used = Self::used_len(&row.cells);
                    self.scrollback.push_back(&row.cells[..used], row.wrapped);
                }
            }

            if let Some((cr, cc)) = new_cursor {
                self.cursor.row = cr.saturating_sub(screen_start).min(new_rows - 1);
                self.cursor.col = cc.min(new_cols - 1);
            } else {
                self.cursor.row = new_rows - 1;
                self.cursor.col = 0;
            }
        }

        self.cols = new_cols;
        self.resize_tab_stops();
        self.rows = new_rows;
        self.scroll_top = 0;
        self.scroll_bottom = new_rows - 1;
        self.cursor.wrap_pending = false;
        self.scroll_offset = self.scroll_offset.min(self.scrollback.len());
    }

    fn resize_tab_stops(&mut self) {
        let old = self.tab_stops.len();
        self.tab_stops.resize(self.cols, false);
        for c in old..self.cols {
            self.tab_stops[c] = c > 0 && c % 8 == 0;
        }
    }

    /// Archives a screen row, trimming trailing default cells.
    pub fn push_scrollback_row(&mut self, row: &Row) {
        let used = Self::used_len(&row.cells);
        self.push_scrollback(&row.cells[..used], row.wrapped);
    }

    pub fn push_scrollback(&mut self, cells: &[Cell], wrapped: bool) {
        if self.max_scrollback == 0 {
            return;
        }
        if self.scrollback.len() >= self.max_scrollback {
            self.evict_oldest_scrollback_row();
        }
        self.scrollback.push_back(cells, wrapped);
    }

    fn evict_oldest_scrollback_row(&mut self) {
        self.scrollback.pop_front();
        if let Some(ref mut sel) = self.selection {
            if sel.anchor.abs_row == 0 && sel.focus.abs_row == 0 {
                self.selection = None;
            } else {
                sel.anchor.abs_row = sel.anchor.abs_row.saturating_sub(1);
                sel.focus.abs_row = sel.focus.abs_row.saturating_sub(1);
            }
        }
    }

    pub fn scroll_up_in_region(&mut self, count: usize, save_to_scrollback: bool) {
        let top = self.scroll_top.min(self.rows - 1);
        let bottom = self.scroll_bottom.min(self.rows - 1);
        if top > bottom {
            return;
        }
        let region_len = bottom - top + 1;
        let steps = count.min(region_len);
        let template = self.blank_cell();
        let full_screen = top == 0 && bottom == self.rows - 1;

        for _ in 0..steps {
            // Rotate the region by one: the top row ends up at `bottom`, nothing is shifted
            // element by element through Vec::remove/insert.
            self.lines[top..=bottom].rotate_left(1);
            if save_to_scrollback && full_screen && self.max_scrollback > 0 {
                // `lines[bottom]` currently holds the row that scrolled off the top. Archive it
                // trimmed of trailing blanks, then blank it in place for reuse on screen.
                let used = Self::used_len(&self.lines[bottom].cells);
                let wrapped = self.lines[bottom].wrapped;
                if self.scrollback.len() >= self.max_scrollback {
                    self.evict_oldest_scrollback_row();
                }
                self.scrollback.push_back(&self.lines[bottom].cells[..used], wrapped);
                self.clear_row_after_scroll(bottom, used, template);
            } else {
                self.lines[bottom].clear(template);
            }
        }
    }

    /// Length of a row up to and including its last non-default cell.
    ///
    /// Scans backwards in blocks of 8 cells so the common case (a short line in a wide row) skips
    /// the blank tail with a handful of vector compares instead of one compare per cell.
    #[inline]
    pub(crate) fn used_len(cells: &[Cell]) -> usize {
        const BLOCK: usize = 8;
        let blank = Cell::default();
        let mut end = cells.len();
        while end >= BLOCK {
            let block = &cells[end - BLOCK..end];
            // `Cell` equality is a single u32 compare; `all` over a fixed block unrolls and vectorizes.
            if block.iter().all(|&c| c == blank) {
                end -= BLOCK;
            } else {
                break;
            }
        }
        while end > 0 && cells[end - 1] == blank {
            end -= 1;
        }
        end
    }

    /// Blanks a row that just scrolled off. When the blank cell is the default cell, only the
    /// part that was written needs touching: the tail is already default.
    #[inline]
    fn clear_row_after_scroll(&mut self, row: usize, used: usize, template: Cell) {
        let r = &mut self.lines[row];
        if template.is_blank_default() {
            r.cells[..used].fill(template);
            r.wrapped = false;
        } else {
            r.clear(template);
        }
    }

    pub fn scroll_down_in_region(&mut self, count: usize) {
        let top = self.scroll_top.min(self.rows - 1);
        let bottom = self.scroll_bottom.min(self.rows - 1);
        if top > bottom {
            return;
        }
        let region_len = bottom - top + 1;
        let steps = count.min(region_len);
        let template = self.blank_cell();

        for _ in 0..steps {
            self.lines[top..=bottom].rotate_right(1);
            self.lines[top].clear(template);
        }
    }

    pub fn put_char(&mut self, ch: char) {
        self.scroll_offset = 0;

        // Fast path: any single-column character (ASCII, accented Latin, Cyrillic, Greek...) when
        // nothing special is pending. Zero-width marks and wide glyphs take the general path below.
        let w1 = if (ch as u32) < 0x800 {
            // `wide_chars` only matters for width 2, so a width-1 answer is unaffected by it.
            narrow_width_table()[ch as usize] == 1
        } else {
            false
        };
        if w1 && !self.cursor.wrap_pending && !self.insert_mode {
            let row = self.cursor.row.min(self.rows - 1);
            let col = self.cursor.col.min(self.cols - 1);
            let old = self.lines[row].cells[col];
            if old.wide() || old.wide_spacer() {
                self.clear_wide_overlap(row, col);
            }
            self.lines[row].cells[col] = Cell::new(ch, self.pen_id);
            if col + 1 >= self.cols {
                self.cursor.col = self.cols - 1;
                self.cursor.wrap_pending = true;
            } else {
                self.cursor.col = col + 1;
            }
            return;
        }

        let mut width = char_width(ch);
        if !self.wide_chars && width == 2 {
            width = 1;
        }

        if width == 0 {
            // Combining mark / zero-width joiner: attach to the previous cell, never consume a column.
            self.attach_combining(ch);
            return;
        }
        let width = width.min(2);

        // A wide glyph that cannot fit on the last column wraps first.
        if width == 2 && self.cols < 2 {
            return;
        }
        if !self.autowrap {
            // DECAWM off: never wrap, the last column is overwritten repeatedly.
            self.cursor.wrap_pending = false;
            if width == 2 && self.cursor.col + 1 >= self.cols {
                self.cursor.col = self.cols - 2;
            }
        } else if self.cursor.wrap_pending
            || (width == 2 && self.cursor.col + 1 >= self.cols)
        {
            let prev_row = self.cursor.row.min(self.rows - 1);
            if self.cursor.col + 1 >= self.cols && width == 2 && !self.cursor.wrap_pending {
                // blank the orphaned last cell
                let blank = self.blank_cell();
                let c = self.cursor.col.min(self.cols - 1);
                self.lines[prev_row].cells[c] = blank;
            }
            self.lines[prev_row].wrapped = true;
            self.cursor.wrap_pending = false;
            self.cursor.col = 0;
            self.linefeed();
        }

        if self.insert_mode {
            let row = self.cursor.row.min(self.rows - 1);
            let col = self.cursor.col.min(self.cols - 1);
            self.insert_blank_cells(row, col, width);
        }

        let row = self.cursor.row.min(self.rows - 1);
        let col = self.cursor.col.min(self.cols - 1);
        self.clear_wide_overlap(row, col);
        if width == 2 {
            self.clear_wide_overlap(row, col + 1);
        }

        self.lines[row].cells[col] = Cell::new(ch, self.pen_id).with_geometry(width == 2, false);
        if width == 2 {
            self.lines[row].cells[col + 1] = Cell::new(' ', self.pen_id).with_geometry(false, true);
        }

        if self.cursor.col + width >= self.cols {
            self.cursor.col = self.cols - 1;
            self.cursor.wrap_pending = true;
        } else {
            self.cursor.col += width;
        }
    }

    /// If overwriting `col` would split a wide glyph, blank the other half.
    fn clear_wide_overlap(&mut self, row: usize, col: usize) {
        if col >= self.cols {
            return;
        }
        let blank = self.blank_cell();
        let cells = &mut self.lines[row].cells;
        if cells[col].wide_spacer() && col > 0 {
            cells[col - 1] = blank;
        }
        if cells[col].wide() && col + 1 < cells.len() {
            cells[col + 1] = blank;
        }
    }

    /// Fold a zero-width mark into the previously written cell (precomposed form when known).
    fn attach_combining(&mut self, mark: char) {
        let row = self.cursor.row.min(self.rows - 1);
        let mut col = if self.cursor.wrap_pending {
            self.cursor.col
        } else {
            match self.cursor.col.checked_sub(1) {
                Some(c) => c,
                None => return,
            }
        };
        col = col.min(self.cols - 1);
        if self.lines[row].cells[col].wide_spacer() && col > 0 {
            col -= 1;
        }
        let cell = &mut self.lines[row].cells[col];
        if let Some(composed) = super::compose::compose(cell.ch(), mark) {
            cell.set_ch(composed);
        }
    }

    /// Writes printable ASCII exactly as repeated `put_char` calls would, but copies whole stretches
    /// of the current row at once. Anything unusual (insert mode, autowrap off, wide glyphs near the
    /// write) goes through `put_char` so behaviour stays identical.
    pub fn put_ascii_run(&mut self, run: &[u8]) {
        self.scroll_offset = 0;
        let mut i = 0;
        while i < run.len() {
            if self.insert_mode || !self.autowrap || self.cursor.wrap_pending {
                self.put_char(run[i] as char);
                i += 1;
                continue;
            }
            let row = self.cursor.row.min(self.rows - 1);
            let col = self.cursor.col.min(self.cols - 1);
            let room = self.cols - col;
            let n = room.min(run.len() - i);
            let cells = &mut self.lines[row].cells;
            // An existing wide glyph under the write needs the careful path.
            if cells[col..col + n].iter().any(|c| c.wide() || c.wide_spacer())
                || (col + n < cells.len() && cells[col + n].wide_spacer())
            {
                self.put_char(run[i] as char);
                i += 1;
                continue;
            }
            let id = self.pen_id;
            for (cell, &b) in cells[col..col + n].iter_mut().zip(&run[i..i + n]) {
                *cell = Cell::new(b as char, id);
            }
            i += n;
            if col + n >= self.cols {
                self.cursor.col = self.cols - 1;
                self.cursor.wrap_pending = true;
            } else {
                self.cursor.col = col + n;
            }
        }
    }

    /// Repairs double-width glyphs cut by an edit of columns `[start, end)` on `row`:
    /// a spacer whose head is outside the range, or a head whose spacer is outside it,
    /// is turned into a blank so no half glyph survives.
    /// Maps a 0-based row from CUP/VPA to a screen row, honouring DECOM.
    pub fn addressed_row(&self, row: usize) -> usize {
        if self.origin_mode {
            (self.scroll_top + row).min(self.scroll_bottom)
        } else {
            row.min(self.rows - 1)
        }
    }

    pub fn fix_wide_edges(&mut self, row: usize, start: usize, end: usize) {
        let blank = self.blank_cell();
        let cells = &mut self.lines[row].cells;
        let end = end.min(cells.len());
        if start >= end {
            return;
        }
        if start > 0 && cells[start].wide_spacer() && cells[start - 1].wide() {
            cells[start - 1] = blank;
        }
        if end < cells.len() && cells[end].wide_spacer() && cells[end - 1].wide() {
            cells[end] = blank;
        }
    }

    /// ICH / IRM: shift cells right from `col`, inserting `n` blanks. Cells pushed off the edge are lost.
    pub fn insert_blank_cells(&mut self, row: usize, col: usize, n: usize) {
        let cols = self.cols;
        if col >= cols {
            return;
        }
        let n = n.min(cols - col);
        self.fix_wide_edges(row, col, cols);
        let blank = self.blank_cell();
        let cells = &mut self.lines[row].cells;
        cells.copy_within(col..cols - n, col + n);
        for cell in &mut cells[col..col + n] {
            *cell = blank;
        }
        // A wide head pushed to the last column has lost its spacer.
        if cells[cols - 1].wide() {
            cells[cols - 1] = blank;
        }
    }

    /// DCH: remove `n` cells at `col`, pulling the rest of the line left.
    pub fn delete_cells(&mut self, row: usize, col: usize, n: usize) {
        let cols = self.cols;
        if col >= cols {
            return;
        }
        let n = n.min(cols - col);
        self.fix_wide_edges(row, col, col + n);
        let blank = self.blank_cell();
        let cells = &mut self.lines[row].cells;
        cells.copy_within(col + n..cols, col);
        for cell in &mut cells[cols - n..] {
            *cell = blank;
        }
        // A spacer that now sits at `col` lost its head.
        if cells[col].wide_spacer() {
            cells[col] = blank;
        }
    }

    pub fn erase_cells(&mut self, row: usize, start: usize, end: usize) {
        self.fix_wide_edges(row, start, end);
        let blank = self.blank_cell();
        let end = end.min(self.cols);
        for cell in &mut self.lines[row].cells[start.min(end)..end] {
            *cell = blank;
        }
    }

    pub fn linefeed(&mut self) {
        self.cursor.wrap_pending = false;
        if self.cursor.row == self.scroll_bottom {
            self.scroll_up_in_region(1, true);
        } else if self.cursor.row + 1 < self.rows {
            self.cursor.row += 1;
        }
    }

    pub fn reverse_index(&mut self) {
        self.cursor.wrap_pending = false;
        if self.cursor.row == self.scroll_top {
            self.scroll_down_in_region(1);
        } else if self.cursor.row > 0 {
            self.cursor.row -= 1;
        }
    }

    pub fn visible_row(&self, screen_row: usize) -> Option<RowRef<'_>> {
        if self.scroll_offset == 0 {
            return self.lines.get(screen_row).map(Row::as_ref);
        }
        let sb_len = self.scrollback.len();
        let total_index = sb_len + screen_row;
        let shifted = total_index.checked_sub(self.scroll_offset)?;
        if shifted < sb_len {
            self.scrollback.get(shifted)
        } else {
            self.lines.get(shifted - sb_len).map(Row::as_ref)
        }
    }

    pub fn scroll_view(&mut self, delta_lines: isize) {
        let max_offset = self.scrollback.len();
        if delta_lines > 0 {
            self.scroll_offset = (self.scroll_offset + delta_lines as usize).min(max_offset);
        } else {
            self.scroll_offset = self.scroll_offset.saturating_sub((-delta_lines) as usize);
        }
    }

    pub fn abs_row_for_visible(&self, screen_row: usize) -> usize {
        let sb_len = self.scrollback.len();
        sb_len + screen_row - self.scroll_offset.min(sb_len)
    }

    pub fn total_rows(&self) -> usize {
        self.scrollback.len() + self.lines.len()
    }

    pub fn row_by_abs(&self, abs_row: usize) -> Option<RowRef<'_>> {
        let sb_len = self.scrollback.len();
        if abs_row < sb_len {
            self.scrollback.get(abs_row)
        } else {
            self.lines.get(abs_row - sb_len).map(Row::as_ref)
        }
    }

    pub fn word_bounds_at(&self, abs_row: usize, col: usize) -> (usize, usize) {
        let Some(row) = self.row_by_abs(abs_row) else {
            return (col, col);
        };
        if row.cells.is_empty() || col >= row.cells.len() {
            return (col, col);
        }
        let is_word = |ch: char| {
            ch.is_alphanumeric()
                || matches!(ch, '_' | '-' | '.' | '/' | '~' | ':' | '@' | '+' | '=')
        };
        let target_is_word = is_word(row.cells[col].ch());
        if !target_is_word && row.cells[col].ch() != ' ' {
            return (col, col);
        }

        let matches_class = |ch: char| {
            if target_is_word {
                is_word(ch)
            } else {
                ch == ' '
            }
        };

        let mut start = col;
        while start > 0 && matches_class(row.cells[start - 1].ch()) {
            start -= 1;
        }
        let mut end = col;
        while end + 1 < row.cells.len() && matches_class(row.cells[end + 1].ch()) {
            end += 1;
        }
        (start, end)
    }

    pub fn logical_line_bounds(&self, abs_row: usize) -> (usize, usize) {
        let total = self.total_rows();
        if total == 0 {
            return (0, 0);
        }
        let mut start = abs_row.min(total - 1);
        while start > 0 {
            if self.row_by_abs(start - 1).is_some_and(|r| r.wrapped) {
                start -= 1;
            } else {
                break;
            }
        }
        let mut end = abs_row.min(total - 1);
        while end + 1 < total && self.row_by_abs(end).is_some_and(|r| r.wrapped) {
            end += 1;
        }
        (start, end)
    }

    pub fn extract_selection_text(&self, strip_trailing_spaces: bool) -> Option<String> {
        let sel = self.selection.filter(|s| s.active)?;
        let (start, end) = sel.ordered();
        let mut out = String::new();

        for r in start.abs_row..=end.abs_row {
            let Some(row) = self.row_by_abs(r) else {
                continue;
            };
            if row.cells.is_empty() {
                if r < end.abs_row && !row.wrapped {
                    out.push('\n');
                }
                continue;
            }

            let max_col = row.cells.len() - 1;
            if r == start.abs_row && start.col > max_col {
                if r < end.abs_row && !row.wrapped {
                    out.push('\n');
                }
                continue;
            }
            let c_start = if r == start.abs_row { start.col } else { 0 };
            let mut c_end = if r == end.abs_row {
                end.col.min(max_col)
            } else {
                max_col
            };

            if strip_trailing_spaces && (!row.wrapped || r == end.abs_row) {
                while c_end >= c_start && row.cells[c_end].ch() == ' ' {
                    if c_end == 0 {
                        break;
                    }
                    c_end -= 1;
                }
                if c_end == c_start && row.cells[c_start].ch() == ' ' {
                    if r < end.abs_row && !row.wrapped {
                        out.push('\n');
                    }
                    continue;
                }
            }

            for cell in &row.cells[c_start..=c_end] {
                if !cell.wide_spacer() {
                    out.push(cell.ch());
                }
            }
            if r < end.abs_row && !row.wrapped {
                out.push('\n');
            }
        }

        if out.is_empty() { None } else { Some(out) }
    }
}

#[cfg(test)]
pub fn char_width_for_test(ch: char) -> usize {
    char_width(ch)
}

#[cfg(test)]
pub fn used_len_for_test(cells: &[Cell]) -> usize {
    Grid::used_len(cells)
}
