pub mod color;
pub mod cell;
mod compose;
pub mod scrollback;
pub mod fasthash;
pub mod links;
pub mod grid;
pub mod search;
mod parser;
pub mod simd;

use std::time::{Duration, Instant};

use vte::Parser;

use self::cell::{Cell, Style};
use self::search::SearchState;
use self::grid::{CursorStyle, Grid, SavedCursor, Selection, SelectionMode, SelectionPoint};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseMode {
    Off,
    Normal,
    ButtonEvent,
    AnyEvent,
}

/// Length of the run of printable ASCII bytes (0x20..=0x7E) at the start of `bytes`.
///
/// Scans 8 bytes at a time: a byte is printable iff it has no high bit, does not borrow when
/// 0x20 is subtracted (b < 0x20), and does not overflow when 1 is added (b = 0x7F). Over-detecting
/// a bad byte is harmless (the block just falls back to a byte scan); missing one is not, so all
/// three tests err on the side of reporting a byte bad.
#[inline]
pub fn printable_ascii_run(bytes: &[u8]) -> usize {
    let n = bytes.len();
    let mut i = 0;
    while i + 8 <= n {
        let x = u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
        let hi = x & 0x8080_8080_8080_8080;
        let sub = x.wrapping_sub(0x2020_2020_2020_2020);
        let lo = sub & 0x8080_8080_8080_8080;
        let over = x.wrapping_add(0x0101_0101_0101_0101) & 0x8080_8080_8080_8080;
        if (hi | lo | over) != 0 {
            while i < n && (0x20..=0x7E).contains(&bytes[i]) {
                i += 1;
            }
            return i;
        }
        i += 8;
    }
    while i < n && (0x20..=0x7E).contains(&bytes[i]) {
        i += 1;
    }
    i
}

pub struct Terminal {
    primary: Grid,
    alternate: Grid,
    using_alt_screen: bool,
    pub application_cursor_keys: bool,
    pub bracketed_paste: bool,
    pub mouse_mode: MouseMode,
    pub sgr_mouse: bool,
    pub focus_reporting: bool,
    pub cursor_visible: bool,
    pub search: SearchState,
    pub links: links::LinkTable,
    pub features: crate::settings::CoreFeatures,
    /// True only when the escape parser is certainly in its ground state (see `feed_bytes`).
    pub parser_ground: bool,
    /// Theme colors (RGBA8), reported to programs that query them with OSC 10/11/12.
    pub theme_fg: u32,
    pub theme_bg: u32,
    pub theme_cursor: u32,
    pub sync_update: bool,
    pub sync_started_at: Option<Instant>,
    pub pending_title: Option<String>,
    pub pending_clipboard: Option<String>,
    pub pty_replies: Vec<u8>,
    pub dirty: bool,
    pub last_printed_char: Option<char>,
    pub pixel_width: u16,
    pub pixel_height: u16,
    pub default_cursor_style: CursorStyle,
    max_scrollback: usize,
    last_click_at: Option<Instant>,
    last_click_pos: Option<SelectionPoint>,
    click_streak: u8,
}

/// OSC payload buffer. vte's default (1 KiB) silently truncates OSC 52 clipboard writes from
/// vim/tmux/neovim above ~750 bytes; 64 KiB (about 48 KB of text) covers real yanks while
/// staying small enough to build safely on any stack.
pub const OSC_BUF: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkSpan {
    pub row: usize,
    pub start_col: usize,
    pub end_col: usize,
}

pub struct TerminalState {
    parser: Box<Parser<OSC_BUF>>,
    pub term: Terminal,
}

impl TerminalState {
    pub fn new(
        cols: usize,
        rows: usize,
        max_scrollback: usize,
        default_cursor_style: CursorStyle,
    ) -> Self {
        Self {
            parser: Box::new(Parser::<OSC_BUF>::new_with_size()),
            term: Terminal::new(cols, rows, max_scrollback, default_cursor_style),
        }
    }

    /// Length of the longest prefix of `bytes` that is complete valid UTF-8 consisting only of
    /// printable characters (no C0/C1 controls, no DEL), and that contains at least one non-ASCII
    /// character. A partial character at the end is left for the parser (it may continue in the
    /// next call). Returns 0 when there is nothing to take.
    fn printable_utf8_prefix(bytes: &[u8]) -> usize {
        // One pass: decode each scalar in place, stop at the first byte that is not part of a
        // complete, valid, printable character. No separate validation or control-char scan.
        // Runs of pure printable ASCII are skipped 8 bytes at a time first.
        let mut i = 0;
        let mut end = 0;
        let mut saw_non_ascii = false;
        let n = bytes.len();
        let mut ascii = 0;
        while ascii + 8 <= n {
            let x = u64::from_le_bytes(bytes[ascii..ascii + 8].try_into().unwrap());
            let hi = x & 0x8080_8080_8080_8080;
            let sub = x.wrapping_sub(0x2020_2020_2020_2020);
            let lo = sub & 0x8080_8080_8080_8080;
            let over = x.wrapping_add(0x0101_0101_0101_0101) & 0x8080_8080_8080_8080;
            if (hi | lo | over) != 0 {
                break;
            }
            ascii += 8;
        }
        while ascii < n && (0x20..=0x7E).contains(&bytes[ascii]) {
            ascii += 1;
        }
        if ascii >= 8 {
            // A whole printable-ASCII prefix: it is all safe and complete.
            i = ascii;
            end = ascii;
        }
        while i < n {
            let b0 = bytes[i];
            let (len, cp) = match b0 {
                0x20..=0x7E => {
                    i += 1;
                    end = i;
                    continue;
                }
                0xC2..=0xDF if i + 1 < n && bytes[i + 1] & 0xC0 == 0x80 => {
                    (2, ((b0 as u32 & 0x1F) << 6) | (bytes[i + 1] as u32 & 0x3F))
                }
                0xE0..=0xEF if i + 2 < n && bytes[i + 1] & 0xC0 == 0x80 && bytes[i + 2] & 0xC0 == 0x80 => {
                    let cp = ((b0 as u32 & 0x0F) << 12) | ((bytes[i + 1] as u32 & 0x3F) << 6) | (bytes[i + 2] as u32 & 0x3F);
                    // Overlong forms and UTF-16 surrogates are invalid UTF-8.
                    if cp < 0x800 || (0xD800..=0xDFFF).contains(&cp) {
                        break;
                    }
                    (3, cp)
                }
                0xF0..=0xF4
                    if i + 3 < n
                        && bytes[i + 1] & 0xC0 == 0x80
                        && bytes[i + 2] & 0xC0 == 0x80
                        && bytes[i + 3] & 0xC0 == 0x80 =>
                {
                    let cp = ((b0 as u32 & 0x07) << 18)
                        | ((bytes[i + 1] as u32 & 0x3F) << 12)
                        | ((bytes[i + 2] as u32 & 0x3F) << 6)
                        | (bytes[i + 3] as u32 & 0x3F);
                    if !(0x1_0000..=0x10_FFFF).contains(&cp) {
                        break;
                    }
                    (4, cp)
                }
                // C0 controls, DEL, ESC, stray continuation bytes, invalid leads, truncated tails.
                _ => break,
            };
            // Encoded C1 controls (U+0080..U+009F) must reach the parser.
            if (0x80..=0x9F).contains(&cp) {
                break;
            }
            saw_non_ascii = true;
            i += len;
            end = i;
        }
        if saw_non_ascii { end } else { 0 }
    }

    /// Length of a complete `ESC [ params final` (CSI) sequence at the start of `bytes`, or 1 when
    /// the sequence is anything else or incomplete (then the parser is fed byte by byte).
    fn escape_sequence_len(bytes: &[u8]) -> usize {
        if bytes.len() >= 3 && bytes[1] == b']' {
            return Self::osc_sequence_len(bytes);
        }
        if bytes.len() < 3 || bytes[1] != b'[' {
            return 1;
        }
        // CSI: parameter/intermediate bytes 0x20..=0x3F, then one final byte 0x40..=0x7E.
        for (i, &b) in bytes.iter().enumerate().skip(2) {
            match b {
                0x20..=0x3F => continue,
                0x40..=0x7E => return i + 1,
                _ => return 1,
            }
        }
        1
    }

    /// Length of a complete `ESC ] text BEL` or `ESC ] text ESC \\` (OSC) string, or 1 when it is
    /// incomplete or contains anything unusual. Only plain printable bytes (and UTF-8 text) are
    /// allowed inside, so no byte can end or restart the sequence early except the terminator.
    fn osc_sequence_len(bytes: &[u8]) -> usize {
        for (i, &b) in bytes.iter().enumerate().skip(2) {
            match b {
                0x07 => return i + 1,
                0x1b => {
                    return if bytes.get(i + 1) == Some(&b'\\') { i + 2 } else { 1 };
                }
                0x20..=0x7E | 0xC2..=0xF4 | 0x80..=0xBF => continue,
                _ => return 1,
            }
        }
        1
    }

    /// Feeds bytes to the terminal.
    ///
    /// Runs of plain printable ASCII are written to the grid directly, which skips the escape
    /// parser. That is only correct while the parser is in its ground state, so `parser_ground` is
    /// tracked conservatively:
    ///
    /// * it becomes true only when a sequence is *finished* (the CSI/ESC/OSC dispatch callbacks),
    ///   or when a plain byte is handled while already in ground;
    /// * `print`/`execute` callbacks never set it, because they can fire as a side effect of a byte
    ///   that also changes state (ESC after a broken UTF-8 prefix prints U+FFFD and then opens an
    ///   escape sequence).
    ///
    /// On top of that, the escape sequences that dominate real program output — plain-parameter
    /// CSI (SGR, CUP, EL/ED, ECH, cursor moves, ICH/DCH, IL/DL) and OSC 8 hyperlinks — are
    /// recognised and executed directly from the raw bytes, without running the vte state
    /// machine. Anything unusual still goes through the slow path, which is always correct.
    pub fn feed_bytes(&mut self, bytes: &[u8]) {
        let mut rest = bytes;
        while !rest.is_empty() {
            if self.term.parser_ground {
                let run = printable_ascii_run(rest);
                if run > 0 {
                    self.term.print_ascii_run(&rest[..run]);
                    rest = &rest[run..];
                    continue;
                }
                // CR LF is the most common control pair in program output: handle it directly
                // instead of two round trips through the vte state machine.
                if rest[0] == 0x0D
                    && let [_, b'\n', ..] = rest
                {
                    let grid = self.term.active_grid_mut();
                    grid.cursor.wrap_pending = false;
                    grid.cursor.col = 0;
                    grid.linefeed();
                    self.term.dirty = true;
                    rest = &rest[2..];
                    continue;
                }
                if rest[0] == 0x1b
                    && let Some(consumed) = self.try_fast_escape(rest)
                {
                    rest = &rest[consumed..];
                    continue;
                }
                // Complete, valid UTF-8 text made only of printable characters can also bypass the
                // parser: it would call `print` for each char and nothing else.
                let n = Self::printable_utf8_prefix(rest);
                if n > 0 {
                    // SAFETY-free: `printable_utf8_prefix` only returns lengths of valid UTF-8.
                    if let Ok(text) = std::str::from_utf8(&rest[..n]) {
                        self.term.print_text_run(text);
                        rest = &rest[n..];
                        continue;
                    }
                }
            }
            // The parser is not known to be in ground. A sequence started by ESC cannot be proven
            // finished until its final byte, so feed it through the next printable byte after the
            // introducer instead of one byte per call: correct either way, just cheaper.
            let b = rest[0];
            let was_ground = self.term.parser_ground;
            self.term.parser_ground = false;
            let take = if b == 0x1b && rest.len() > 1 { Self::escape_sequence_len(rest) } else { 1 };
            self.parser.advance(&mut self.term, &rest[..take]);
            let last = rest[take - 1];
            rest = &rest[take..];
            if matches!(last, 0x1b | 0x18 | 0x1a | 0x80..=0xFF) {
                self.term.parser_ground = false;
            }
            let plain = matches!(b, 0x20..=0x7E | 0x08..=0x0D | 0x07 | 0x7F) && take == 1;
            if was_ground && plain {
                self.term.parser_ground = true;
            }
        }
    }

    /// Fast handling of a complete plain escape sequence at the start of `rest`.
    /// Returns the number of bytes consumed, or None when vte must handle it.
    fn try_fast_escape(&mut self, rest: &[u8]) -> Option<usize> {
        if rest.len() < 3 {
            return None;
        }
        match rest[1] {
            b'[' => self.try_fast_csi(rest),
            b']' if rest.len() >= 5 && rest[2] == b'8' && rest[3] == b';' => self.try_fast_osc8(rest),
            _ => None,
        }
    }

    /// `ESC [ <digits and ';'> <final>`: parses up to 8 parameter values and executes the
    /// sequence directly. Missing parameters are 0, exactly like a vte subparameter with no value.
    fn try_fast_csi(&mut self, rest: &[u8]) -> Option<usize> {
        let mut vals = [0u16; 8];
        let mut nvals = 0usize;
        let mut cur: u32 = 0;
        let mut has_cur = false;
        let n = rest.len();
        let mut i = 2;
        while i < n {
            match rest[i] {
                b'0'..=b'9' => {
                    cur = cur * 10 + (rest[i] - b'0') as u32;
                    if cur > 0xFFFF {
                        return None; // vte saturates differently: let it handle it
                    }
                    has_cur = true;
                }
                b';' => {
                    if nvals == 8 {
                        return None;
                    }
                    vals[nvals] = if has_cur { cur as u16 } else { 0 };
                    nvals += 1;
                    cur = 0;
                    has_cur = false;
                }
                0x40..=0x7E => {
                    if has_cur {
                        if nvals == 8 {
                            return None;
                        }
                        vals[nvals] = cur as u16;
                        nvals += 1;
                    }
                    let params = &vals[..nvals];
                    self.term.fast_csi(rest[i], params)?;
                    return Some(i + 1);
                }
                _ => return None, // colon subparams, private markers, intermediates: vte path
            }
            i += 1;
        }
        None // incomplete sequence
    }

    /// `ESC ] 8 ; <id params> ; <URI> BEL` (or `ESC \`): executes the OSC 8 hyperlink directly
    /// when the payload is restricted to printable ASCII without spaces. The semantics are
    /// exactly those of `Terminal::osc8`.
    fn try_fast_osc8(&mut self, rest: &[u8]) -> Option<usize> {
        let n = rest.len();
        let mut i = 4;
        while i < n && (0x21..=0x7E).contains(&rest[i]) {
            i += 1;
        }
        let (end, consumed) = match rest.get(i) {
            Some(&0x07) => (i, i + 1),
            Some(&0x1b) if rest.get(i + 1) == Some(&b'\\') => (i, i + 2),
            _ => return None,
        };
        // Match vte's OSC buffer: sequences at/over the buffer size must behave like vte's
        // (truncating) path, so hand those over.
        if end - 4 >= OSC_BUF - 16 {
            return None;
        }
        let payload = &rest[4..end];
        let (id_bytes, uri_bytes) = match payload.iter().position(|&b| b == b';') {
            Some(p) => (&payload[..p], &payload[p + 1..]),
            None => (payload, &[][..]),
        };
        if !self.term.features.hyperlinks {
            return Some(consumed); // consumed and ignored, like the vte path
        }
        if uri_bytes.is_empty() {
            self.term.set_active_link(0);
            return Some(consumed);
        }
        let uri = std::str::from_utf8(uri_bytes).ok()?;
        let id_params = std::str::from_utf8(id_bytes).ok()?;
        if uri.len() > links::MAX_URI_LEN || !links::is_safe_uri(uri) {
            // Unsafe or oversized targets are not made clickable; the text still prints.
            self.term.set_active_link(0);
            return Some(consumed);
        }
        let id_param = links::parse_id_param(id_params);
        let id = match self.term.links.intern(id_param, uri) {
            links::Interned::Id(id) => id,
            links::Interned::Full => {
                // Out of ids: drop every existing link from the screen and start over.
                self.term.wipe_all_links();
                match self.term.links.intern(id_param, uri) {
                    links::Interned::Id(id) => id,
                    links::Interned::Full => 0,
                }
            }
        };
        self.term.set_active_link(id);
        Some(consumed)
    }
}

impl Terminal {
    pub fn new(
        cols: usize,
        rows: usize,
        max_scrollback: usize,
        default_cursor_style: CursorStyle,
    ) -> Self {
        let mut primary = Grid::new(cols, rows, max_scrollback);
        primary.cursor.style = default_cursor_style;
        let mut alternate = Grid::new(cols, rows, 0);
        alternate.cursor.style = default_cursor_style;
        Self {
            primary,
            alternate,
            using_alt_screen: false,
            application_cursor_keys: false,
            bracketed_paste: false,
            mouse_mode: MouseMode::Off,
            sgr_mouse: false,
            focus_reporting: false,
            cursor_visible: true,
            search: SearchState::default(),
            links: links::LinkTable::default(),
            features: crate::settings::CoreFeatures::default(),
            parser_ground: true,
            theme_fg: 0xFCFC_FCFF,
            theme_bg: 0x2326_29FF,
            theme_cursor: 0xEFF0_F1FF,
            sync_update: false,
            sync_started_at: None,
            pending_title: None,
            pending_clipboard: None,
            pty_replies: Vec::new(),
            dirty: true,
            last_printed_char: None,
            pixel_width: 0,
            pixel_height: 0,
            default_cursor_style,
            max_scrollback,
            last_click_at: None,
            last_click_pos: None,
            click_streak: 0,
        }
    }

    pub fn cols(&self) -> usize {
        self.active_grid().cols
    }

    pub fn rows(&self) -> usize {
        self.active_grid().rows
    }

    pub fn is_alt_screen(&self) -> bool {
        self.using_alt_screen
    }

    pub fn mouse_reporting_active(&self) -> bool {
        self.mouse_mode != MouseMode::Off
    }

    pub fn active_grid(&self) -> &Grid {
        if self.using_alt_screen {
            &self.alternate
        } else {
            &self.primary
        }
    }

    pub fn active_grid_mut(&mut self) -> &mut Grid {
        if self.using_alt_screen {
            &mut self.alternate
        } else {
            &mut self.primary
        }
    }

    pub fn set_pixel_size(&mut self, width: u16, height: u16) {
        self.pixel_width = width;
        self.pixel_height = height;
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        self.primary.resize_reflow(cols, rows);
        self.alternate.resize(cols, rows);
        self.primary.selection = None;
        self.alternate.selection = None;
        if self.search.active {
            self.search_refresh();
        }
        self.dirty = true;
    }

    pub fn reset(&mut self) {
        let cols = self.cols();
        let rows = self.rows();
        self.primary = Grid::new(cols, rows, self.max_scrollback);
        self.primary.cursor.style = self.default_cursor_style;
        self.alternate = Grid::new(cols, rows, 0);
        self.alternate.cursor.style = self.default_cursor_style;
        self.primary.wide_chars = self.features.wide_chars;
        self.alternate.wide_chars = self.features.wide_chars;
        self.links.clear();
        self.using_alt_screen = false;
        self.application_cursor_keys = false;
        self.bracketed_paste = false;
        self.mouse_mode = MouseMode::Off;
        self.sgr_mouse = false;
        self.focus_reporting = false;
        self.cursor_visible = true;
        self.sync_update = false;
        self.sync_started_at = None;
        self.last_printed_char = None;
        self.pending_title = None;
        self.pending_clipboard = None;
        self.pty_replies.clear();
        self.clear_selection_state();
        if self.search.active {
            self.search_refresh();
        }
        self.dirty = true;
    }

    fn clear_selection_state(&mut self) {
        self.last_click_at = None;
        self.last_click_pos = None;
        self.click_streak = 0;
    }

    pub fn save_cursor(&mut self) {
        let grid = self.active_grid_mut();
        grid.saved_cursor = Some(SavedCursor {
            col: grid.cursor.col,
            row: grid.cursor.row,
            wrap_pending: grid.cursor.wrap_pending,
            // The hyperlink is not part of the saved rendition.
            style: Style { link: 0, ..grid.pen() },
        });
    }

    pub fn restore_cursor(&mut self) {
        let grid = self.active_grid_mut();
        if let Some(saved) = grid.saved_cursor {
            grid.cursor.col = saved.col.min(grid.cols.saturating_sub(1));
            grid.cursor.row = saved.row.min(grid.rows.saturating_sub(1));
            grid.cursor.wrap_pending = saved.wrap_pending && grid.cursor.col + 1 >= grid.cols;
            let link = grid.pen().link;
            grid.set_pen(Style { link, ..saved.style });
            self.dirty = true;
        }
    }

    pub fn set_alt_screen(&mut self, enable: bool, clear_and_save_cursor: bool) {
        if enable == self.using_alt_screen {
            return;
        }
        if enable {
            if clear_and_save_cursor {
                self.primary.saved_cursor = Some(SavedCursor {
                    col: self.primary.cursor.col,
                    row: self.primary.cursor.row,
                    wrap_pending: self.primary.cursor.wrap_pending,
                    style: Style { link: 0, ..self.primary.pen() },
                });
            }
            // The OSC 8 link is part of the global pen state: carry it onto the screen being
            // entered. A full 1049 switch starts from a fresh alternate screen instead.
            let incoming_link = self.primary.pen().link;
            self.using_alt_screen = true;
            if clear_and_save_cursor {
                let cols = self.alternate.cols;
                let rows = self.alternate.rows;
                self.alternate = Grid::new(cols, rows, 0);
                self.alternate.wide_chars = self.features.wide_chars;
                self.alternate.cursor.style = self.default_cursor_style;
            } else {
                self.alternate.edit_pen(|p| p.link = incoming_link);
            }
        } else {
            self.alternate.selection = None;
            let incoming_link = self.alternate.pen().link;
            self.using_alt_screen = false;
            if !clear_and_save_cursor {
                self.primary.edit_pen(|p| p.link = incoming_link);
            }
            if clear_and_save_cursor && let Some(saved) = self.primary.saved_cursor {
                self.primary.cursor.col = saved.col.min(self.primary.cols.saturating_sub(1));
                self.primary.cursor.row = saved.row.min(self.primary.rows.saturating_sub(1));
                self.primary.cursor.wrap_pending = false;
                let link = self.primary.pen().link;
                self.primary.set_pen(Style { link, ..saved.style });
            }
        }
        if self.search.active {
            self.search_refresh();
        }
        self.dirty = true;
    }

    /// Writes printable text exactly as repeated `print` calls would. Contiguous printable-ASCII
    /// stretches go through the bulk row writer; only non-ASCII characters take `put_char`.
    pub fn print_text_run(&mut self, text: &str) {
        let grid = if self.using_alt_screen { &mut self.alternate } else { &mut self.primary };
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if (0x20..=0x7E).contains(&bytes[i]) {
                let start = i;
                i += 1;
                while i < bytes.len() && (0x20..=0x7E).contains(&bytes[i]) {
                    i += 1;
                }
                grid.put_ascii_run(&bytes[start..i]);
            } else {
                let ch = text[i..].chars().next().expect("char boundary");
                grid.put_char(ch);
                i += ch.len_utf8();
            }
        }
        if let Some(ch) = text.chars().next_back() {
            self.last_printed_char = Some(ch);
        }
        self.dirty = true;
    }

    /// Writes a run of printable ASCII (0x20..=0x7E) exactly as repeated `print` calls would.
    pub fn print_ascii_run(&mut self, run: &[u8]) {
        if let Some(&last) = run.last() {
            self.last_printed_char = Some(last as char);
        }
        self.active_grid_mut().put_ascii_run(run);
        self.dirty = true;
    }

    /// OSC 8 ; params ; URI. An empty URI ends the current link.
    pub fn osc8(&mut self, params: &[&[u8]]) {
        use links::{Interned, MAX_URI_LEN, is_safe_uri, parse_id_param};
        // The URI may itself contain ';' which vte splits on: rejoin everything after params. The
        // common case (no ';' in the URI) is a single segment and needs no allocation.
        let joined: Vec<u8>;
        let uri_bytes: &[u8] = match params.get(2..) {
            None | Some([]) => &[],
            Some([one]) => one,
            Some(rest) => {
                joined = rest.join(&b';');
                &joined
            }
        };
        if uri_bytes.is_empty() {
            self.set_active_link(0);
            return;
        }
        let (Ok(uri), Ok(id_params)) = (
            std::str::from_utf8(uri_bytes),
            std::str::from_utf8(params.get(1).copied().unwrap_or(b"")),
        ) else {
            self.set_active_link(0);
            return;
        };
        if uri.len() > MAX_URI_LEN || !is_safe_uri(uri) {
            // Unsafe or oversized targets are not made clickable; the text still prints.
            self.set_active_link(0);
            return;
        }
        let id_param = parse_id_param(id_params);
        let id = match self.links.intern(id_param, uri) {
            Interned::Id(id) => id,
            Interned::Full => {
                // Out of ids: drop every existing link from the screen and start over.
                self.wipe_all_links();
                match self.links.intern(id_param, uri) {
                    Interned::Id(id) => id,
                    Interned::Full => 0,
                }
            }
        };
        self.set_active_link(id);
    }

    fn set_active_link(&mut self, id: u16) {
        // Only the active grid's pen is edited: OSC 8 sequences arrive dozens of times per
        // screen in program output, while screen switches are rare. `set_alt_screen` carries
        // the link across the switch so the observable behaviour is identical.
        // `edit_pen` returns early when nothing changes, so a repeated link costs two compares.
        self.active_grid_mut().edit_pen(|p| p.link = id);
    }

    fn wipe_all_links(&mut self) {
        for grid in [&mut self.primary, &mut self.alternate] {
            grid.strip_links();
        }
        self.links.clear();
    }

    /// The URI under a visible cell: an OSC 8 link, or (if enabled) a plain http(s) URL in the text.
    pub fn link_at(&self, col: usize, row: usize, detect_plain: bool) -> Option<(String, LinkSpan)> {
        let grid = self.active_grid();
        let line = self.visible_row(row)?;
        if !self.features.hyperlinks || col >= line.cells.len() {
            return None;
        }
        let cell = *line.cells.get(col)?;
        let link_of = |c: Cell| grid.style_of(c).link;
        let link = link_of(cell);
        if link != 0 {
            let uri = self.links.get(link)?.to_string();
            let mut start = col;
            while start > 0 && link_of(line.cells[start - 1]) == link {
                start -= 1;
            }
            let mut end = col;
            while end + 1 < line.cells.len() && link_of(line.cells[end + 1]) == link {
                end += 1;
            }
            return Some((uri, LinkSpan { row, start_col: start, end_col: end }));
        }
        if !detect_plain || grid.cols == 0 {
            return None;
        }
        // Plain URL: work on chars with wide spacers removed, keeping a char -> column map.
        let mut chars = Vec::with_capacity(line.cells.len());
        let mut cols = Vec::with_capacity(line.cells.len());
        for (i, c) in line.cells.iter().enumerate() {
            if !c.wide_spacer() {
                chars.push(c.ch());
                cols.push(i);
            }
        }
        let at = cols.iter().position(|&c| c == col).or_else(|| cols.iter().rposition(|&c| c < col))?;
        let (s, e) = links::url_at(&chars, at)?;
        let uri: String = chars[s..e].iter().collect();
        if !links::is_safe_uri(&uri) {
            return None;
        }
        let last = cols[e - 1];
        let end_col = if line.cells[last].wide() { last + 1 } else { last };
        Some((uri, LinkSpan { row, start_col: cols[s], end_col }))
    }

    /// Applies runtime feature toggles to the terminal core.
    pub fn apply_features(&mut self, f: crate::settings::CoreFeatures) {
        self.features = f;
        if !f.hyperlinks {
            self.set_active_link(0);
        }
        self.primary.wide_chars = f.wide_chars;
        self.alternate.wide_chars = f.wide_chars;
    }

    /// OSC 4/10/11/12 reply: `rgb:RRRR/GGGG/BBBB` (16 bits per channel, as xterm does).
    pub fn reply_osc_color(&mut self, code: u8, index: Option<u8>, rgba: u32, bell: bool) {
        let ch = |shift: u32| {
            let v = (rgba >> shift) & 0xFF;
            format!("{:04x}", v * 257)
        };
        let body = format!("rgb:{}/{}/{}", ch(24), ch(16), ch(8));
        let head = match index {
            Some(i) => format!("{code};{i}"),
            None => code.to_string(),
        };
        let term = if bell { "\x07" } else { "\x1b\\" };
        let reply = format!("\x1b]{head};{body}{term}");
        self.pty_replies.extend_from_slice(reply.as_bytes());
    }

    /// DECSTR: reset modes and attributes without clearing the screen.
    pub fn soft_reset(&mut self) {
        self.cursor_visible = true;
        self.application_cursor_keys = false;
        let style = self.default_cursor_style;
        let grid = self.active_grid_mut();
        let link = grid.pen().link;
        grid.set_pen(Style { link, ..Style::default() });
        grid.autowrap = true;
        grid.origin_mode = false;
        grid.insert_mode = false;
        grid.scroll_top = 0;
        grid.scroll_bottom = grid.rows - 1;
        grid.cursor.wrap_pending = false;
        grid.cursor.style = style;
        grid.saved_cursor = None;
        self.dirty = true;
    }

    pub fn search_refresh(&mut self) {
        let grid = if self.using_alt_screen { &self.alternate } else { &self.primary };
        self.search.refresh(grid);
        self.reveal_current_match();
        self.dirty = true;
    }

    pub fn search_step(&mut self, forward: bool) {
        let m = if forward { self.search.next() } else { self.search.prev() };
        if m.is_some() {
            self.reveal_current_match();
        }
        self.dirty = true;
    }

    /// Scroll the view so the current match is visible, roughly centered.
    fn reveal_current_match(&mut self) {
        let Some(m) = self.search.current_match() else {
            return;
        };
        if self.using_alt_screen {
            return;
        }
        let grid = &mut self.primary;
        let sb_len = grid.scrollback.len();
        if m.start_row >= sb_len {
            grid.scroll_offset = 0;
        } else {
            let from_bottom = sb_len - m.start_row;
            grid.scroll_offset = (from_bottom + grid.rows / 2).min(sb_len);
        }
    }

    pub fn visible_row(&self, row: usize) -> Option<grid::RowRef<'_>> {
        self.active_grid().visible_row(row)
    }

    pub fn scroll_view(&mut self, delta_lines: isize) {
        if !self.using_alt_screen {
            self.primary.scroll_view(delta_lines);
            self.dirty = true;
        }
    }

    pub fn start_selection(&mut self, col: usize, row: usize) {
        let now = Instant::now();
        let (abs_row, col, pt) = {
            let grid = self.active_grid();
            let abs_row = grid.abs_row_for_visible(row.min(grid.rows.saturating_sub(1)));
            let col = col.min(grid.cols.saturating_sub(1));
            (abs_row, col, SelectionPoint { abs_row, col })
        };

        let multi_click = self
            .last_click_at
            .is_some_and(|t| now.duration_since(t) <= Duration::from_millis(400))
            && self.last_click_pos == Some(pt);

        if multi_click {
            self.click_streak = (self.click_streak % 3) + 1;
        } else {
            self.click_streak = 1;
        }
        self.last_click_at = Some(now);
        self.last_click_pos = Some(pt);

        let mode = match self.click_streak {
            2 => SelectionMode::Word,
            3 => SelectionMode::Line,
            _ => SelectionMode::Char,
        };

        let grid = self.active_grid_mut();
        let sel = match mode {
            SelectionMode::Char => Selection {
                anchor: pt,
                focus: pt,
                mode,
                active: false,
            },
            SelectionMode::Word => {
                let (s, e) = grid.word_bounds_at(abs_row, col);
                Selection {
                    anchor: SelectionPoint { abs_row, col: s },
                    focus: SelectionPoint { abs_row, col: e },
                    mode,
                    active: true,
                }
            }
            SelectionMode::Line => {
                let (r0, r1) = grid.logical_line_bounds(abs_row);
                Selection {
                    anchor: SelectionPoint { abs_row: r0, col: 0 },
                    focus: SelectionPoint {
                        abs_row: r1,
                        col: grid.cols.saturating_sub(1),
                    },
                    mode,
                    active: true,
                }
            }
        };

        grid.selection = Some(sel);
        self.dirty = true;
    }

    pub fn update_selection(&mut self, col: usize, row: usize) {
        let grid = self.active_grid_mut();
        let Some(mut sel) = grid.selection else {
            return;
        };
        let abs_row = grid.abs_row_for_visible(row.min(grid.rows.saturating_sub(1)));
        let col = col.min(grid.cols.saturating_sub(1));
        let pt = SelectionPoint { abs_row, col };

        match sel.mode {
            SelectionMode::Char => {
                if pt != sel.anchor {
                    sel.active = true;
                }
                sel.focus = pt;
            }
            SelectionMode::Word => {
                let (orig_s, orig_e) = grid.word_bounds_at(sel.anchor.abs_row, sel.anchor.col);
                let (s, e) = grid.word_bounds_at(abs_row, col);
                if abs_row < sel.anchor.abs_row
                    || (abs_row == sel.anchor.abs_row && e < orig_s)
                {
                    sel.anchor = SelectionPoint {
                        abs_row: sel.anchor.abs_row,
                        col: orig_e,
                    };
                    sel.focus = SelectionPoint { abs_row, col: s };
                } else if abs_row > sel.anchor.abs_row
                    || (abs_row == sel.anchor.abs_row && s > orig_e)
                {
                    sel.anchor = SelectionPoint {
                        abs_row: sel.anchor.abs_row,
                        col: orig_s,
                    };
                    sel.focus = SelectionPoint { abs_row, col: e };
                } else {
                    sel.anchor = SelectionPoint {
                        abs_row: sel.anchor.abs_row,
                        col: orig_s,
                    };
                    sel.focus = SelectionPoint {
                        abs_row: sel.anchor.abs_row,
                        col: orig_e,
                    };
                }
                sel.active = true;
            }
            SelectionMode::Line => {
                let (orig_r0, orig_r1) = grid.logical_line_bounds(sel.anchor.abs_row);
                let (r0, r1) = grid.logical_line_bounds(abs_row);
                let max_col = grid.cols.saturating_sub(1);
                if r1 < orig_r0 {
                    sel.anchor = SelectionPoint {
                        abs_row: orig_r1,
                        col: max_col,
                    };
                    sel.focus = SelectionPoint {
                        abs_row: r0,
                        col: 0,
                    };
                } else if r0 > orig_r1 {
                    sel.anchor = SelectionPoint {
                        abs_row: orig_r0,
                        col: 0,
                    };
                    sel.focus = SelectionPoint {
                        abs_row: r1,
                        col: max_col,
                    };
                } else {
                    sel.anchor = SelectionPoint {
                        abs_row: orig_r0,
                        col: 0,
                    };
                    sel.focus = SelectionPoint {
                        abs_row: orig_r1,
                        col: max_col,
                    };
                }
                sel.active = true;
            }
        }

        grid.selection = Some(sel);
        self.dirty = true;
    }

    pub fn finish_selection(&mut self) {
        let grid = self.active_grid_mut();
        if let Some(sel) = grid.selection
            && !sel.active
        {
            grid.selection = None;
            self.dirty = true;
        }
    }

    pub fn clear_selection(&mut self) {
        let grid = self.active_grid_mut();
        if grid.selection.take().is_some() {
            self.dirty = true;
        }
    }

    pub fn is_cell_selected(&self, abs_row: usize, col: usize) -> bool {
        self.active_grid()
            .selection
            .is_some_and(|sel| sel.contains(abs_row, col))
    }

    pub fn selected_text(&self, strip_trailing_spaces: bool) -> Option<String> {
        self.active_grid().extract_selection_text(strip_trailing_spaces)
    }

    pub fn sync_timed_out(&mut self) -> bool {
        if !self.sync_update {
            return false;
        }
        if let Some(started) = self.sync_started_at
            && started.elapsed() >= Duration::from_millis(50)
        {
            self.sync_update = false;
            self.sync_started_at = None;
            return true;
        }
        false
    }

    /// Computes Left/Right arrow sequences to move the shell cursor to `(col, row)` when
    /// Alt+clicking on the primary screen's active wrapped logical line.
    pub fn alt_click_move_bytes(&self, col: usize, row: usize) -> Option<Vec<u8>> {
        if self.using_alt_screen {
            return None;
        }
        let grid = &self.primary;
        if grid.scroll_offset != 0 || grid.rows == 0 || grid.cols == 0 {
            return None;
        }

        let click_row = row.min(grid.rows - 1);
        let click_col = col.min(grid.cols - 1);
        let sb_len = grid.scrollback.len();
        let cur_abs_row = sb_len + grid.cursor.row.min(grid.rows - 1);
        let click_abs_row = sb_len + click_row;

        let (r0, r1) = grid.logical_line_bounds(cur_abs_row);
        if click_abs_row < r0 || click_abs_row > r1 {
            return None;
        }

        let cur_limit = if grid.cursor.wrap_pending {
            grid.cols
        } else {
            grid.cursor.col.min(grid.cols)
        };

        let click_line = grid.row_by_abs(click_abs_row)?;
        let line_limit = if click_line.wrapped {
            click_line.cells.len()
        } else {
            let used = Grid::used_len(&click_line.cells);
            if click_abs_row == cur_abs_row {
                used.max(cur_limit)
            } else {
                used
            }
        };
        let target_limit = click_col.min(line_limit);

        let char_offset = |target_abs_row: usize, limit: usize| -> Option<usize> {
            let mut off = 0usize;
            for r in r0..=target_abs_row {
                let line = grid.row_by_abs(r)?;
                let upto = if r == target_abs_row {
                    limit.min(line.cells.len())
                } else {
                    line.cells.len()
                };
                off += line.cells[..upto].iter().filter(|c| !c.wide_spacer()).count();
            }
            Some(off)
        };

        let cur_off = char_offset(cur_abs_row, cur_limit)?;
        let click_off = char_offset(click_abs_row, target_limit)?;
        let delta = click_off as isize - cur_off as isize;
        if delta == 0 {
            return None;
        }

        let arrow: &[u8] = if delta > 0 {
            if self.application_cursor_keys { b"\x1bOC" } else { b"\x1b[C" }
        } else if self.application_cursor_keys {
            b"\x1bOD"
        } else {
            b"\x1b[D"
        };

        let steps = delta.unsigned_abs().min(4096);
        let mut out = Vec::with_capacity(steps * arrow.len());
        for _ in 0..steps {
            out.extend_from_slice(arrow);
        }
        Some(out)
    }
}


#[cfg(test)]
#[path = "test_audit.rs"]
mod tests_audit;

#[cfg(test)]
impl TerminalState {
    pub fn printable_utf8_prefix_for_test(bytes: &[u8]) -> usize {
        Self::printable_utf8_prefix(bytes)
    }
}

#[cfg(test)]
mod alt_click_tests {
    use super::*;

    #[test]
    fn alt_click_moves_on_same_line_and_clamps_trailing_blank() {
        let mut ts = TerminalState::new(40, 4, 100, CursorStyle::Block);
        ts.feed_bytes(b"$ cargo build");
        // Cursor at col 13; clicking col 8 ('b' of build) moves left 5 chars.
        assert_eq!(ts.term.alt_click_move_bytes(8, 0), Some(b"\x1b[D".repeat(5)));
        // Clicking far past the end of text stays at col 13 (no-op).
        assert_eq!(ts.term.alt_click_move_bytes(35, 0), None);
        // Move cursor left manually, then Alt+click right of it to jump forward.
        ts.feed_bytes(b"\x1b[5D");
        assert_eq!(ts.term.alt_click_move_bytes(11, 0), Some(b"\x1b[C".repeat(3)));
    }

    #[test]
    fn alt_click_handles_wrapped_lines_and_wide_chars() {
        let mut ts = TerminalState::new(10, 4, 100, CursorStyle::Block);
        ts.feed_bytes("0123456789abc".as_bytes());
        // Cursor is on row 1 col 3; Alt+clicking row 0 col 2 moves left 11 chars.
        assert_eq!(ts.term.alt_click_move_bytes(2, 0), Some(b"\x1b[D".repeat(11)));

        let mut wide = TerminalState::new(20, 3, 100, CursorStyle::Block);
        wide.feed_bytes("a日b".as_bytes()); // a(0), 日(1,2), b(3), cursor at 4
        // Clicking 'a' (col 0) skips wide_spacer so only 3 Left steps (b, 日, a).
        assert_eq!(wide.term.alt_click_move_bytes(0, 0), Some(b"\x1b[D".repeat(3)));
    }

    #[test]
    fn alt_click_ignores_other_lines_alt_screen_and_scrollback() {
        let mut ts = TerminalState::new(20, 4, 100, CursorStyle::Block);
        ts.feed_bytes(b"old\r\nprompt");
        assert_eq!(ts.term.alt_click_move_bytes(1, 0), None);

        ts.feed_bytes(b"\x1b[?1049h");
        assert_eq!(ts.term.alt_click_move_bytes(0, 0), None);
        ts.feed_bytes(b"\x1b[?1049l");

        for i in 0..10 {
            ts.feed_bytes(format!("line {i}\r\n").as_bytes());
        }
        ts.term.scroll_view(2);
        assert_eq!(ts.term.alt_click_move_bytes(0, 0), None);
    }
}
