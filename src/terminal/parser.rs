use vte::{Params, Perform};

use super::Terminal;
use super::color::Color;
use super::cell::Style;
use super::grid::{Cell, CursorStyle};

impl Perform for Terminal {
    fn print(&mut self, ch: char) {
        self.last_printed_char = Some(ch);
        self.active_grid_mut().put_char(ch);
        self.dirty = true;
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x07 => {
                // BEL: visual/silent bell
            }
            0x08 => {
                // BS
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.col = grid.cursor.col.saturating_sub(1);
                self.dirty = true;
            }
            0x09 => {
                // HT (8-column tab stops)
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.col = grid.next_tab_stop(grid.cursor.col);
                self.dirty = true;
            }
            0x0A..=0x0C => {
                // LF, VT, FF
                self.active_grid_mut().linefeed();
                self.dirty = true;
            }
            0x0D => {
                // CR
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.col = 0;
                self.dirty = true;
            }
            _ => {}
        }
    }

    fn hook(&mut self, _params: &Params, _intermediates: &[u8], _ignore: bool, _action: char) {}
    fn put(&mut self, _byte: u8) {}
    fn unhook(&mut self) {}

    fn osc_dispatch(&mut self, params: &[&[u8]], bell_terminated: bool) {
        self.parser_ground = true;
        if params.is_empty() {
            return;
        }
        match params[0] {
            b"0" | b"2" if params.len() >= 2 && self.features.title_changes => {
                if let Ok(title) = std::str::from_utf8(params[1]) {
                    let clean: String = title.chars().filter(|c| !c.is_control()).take(1024).collect();
                    self.pending_title = Some(clean);
                }
            }
            b"52" if params.len() >= 3 && self.features.clipboard_write => {
                // OSC 52 ; <selection> ; <base64> (ignore '?' queries for clipboard safety)
                let data = params[2];
                if data != b"?"
                    && let Some(decoded) = crate::wayland::clipboard::decode_base64(data)
                {
                    let text = String::from_utf8_lossy(&decoded).into_owned();
                    self.pending_clipboard = Some(text);
                }
            }
            b"8" if self.features.hyperlinks => self.osc8(params),
            b"10" | b"11" | b"12"
                if params.len() >= 2 && params[1] == b"?" && self.features.color_queries =>
            {
                let (code, rgba) = match params[0] {
                    b"10" => (10, self.theme_fg),
                    b"11" => (11, self.theme_bg),
                    _ => (12, self.theme_cursor),
                };
                self.reply_osc_color(code, None, rgba, bell_terminated);
            }
            b"4" if params.len() >= 3 && self.features.color_queries => {
                // OSC 4 ; <index> ; ? [; <index> ; ? ...]
                for pair in params[1..].chunks(2) {
                    if let [idx, query] = pair
                        && *query == b"?"
                        && let Some(i) = std::str::from_utf8(idx).ok().and_then(|t| t.parse::<u8>().ok())
                    {
                        let rgba = super::color::indexed_to_rgba(i);
                        self.reply_osc_color(4, Some(i), rgba, bell_terminated);
                    }
                }
            }
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        self.parser_ground = true;
        match (intermediates, byte) {
            ([], b'7') => self.save_cursor(),
            ([], b'8') => self.restore_cursor(),
            ([], b'D') => {
                self.active_grid_mut().linefeed();
                self.dirty = true;
            }
            ([], b'E') => {
                let grid = self.active_grid_mut();
                grid.cursor.col = 0;
                grid.linefeed();
                self.dirty = true;
            }
            ([], b'M') => {
                self.active_grid_mut().reverse_index();
                self.dirty = true;
            }
            ([], b'H') => {
                let grid = self.active_grid_mut();
                let c = grid.cursor.col;
                if c < grid.tab_stops.len() {
                    grid.tab_stops[c] = true;
                }
            }
            ([], b'c') => {
                self.reset();
            }
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], _ignore: bool, action: char) {
        self.parser_ground = true;
        let replies_before = self.pty_replies.len();
        self.csi_dispatch_inner(params, intermediates, action);
        if !self.features.device_reports {
            self.pty_replies.truncate(replies_before);
        }
    }
}

impl Terminal {
    fn csi_dispatch_inner(&mut self, params: &Params, intermediates: &[u8], action: char) {
        let private = intermediates.first().copied() == Some(b'?');
        let space = intermediates.first().copied() == Some(b' ');

        let p = |idx: usize, default: usize| -> usize {
            params
                .iter()
                .nth(idx)
                .and_then(|s| s.first().copied())
                .map(|v| if v == 0 { default } else { v as usize })
                .unwrap_or(default)
        };

        let p_raw = |idx: usize, default: u16| -> u16 {
            params
                .iter()
                .nth(idx)
                .and_then(|s| s.first().copied())
                .unwrap_or(default)
        };

        if private {
            match action {
                'h' | 'l' => {
                    let enable = action == 'h';
                    for item in params.iter() {
                        if let Some(&mode) = item.first() {
                            self.set_private_mode(mode, enable);
                        }
                    }
                    self.dirty = true;
                }
                'n' if p_raw(0, 0) == 6 => {
                    let grid = self.active_grid();
                    let reply = format!("\x1b[?{};{}R", grid.cursor.row + 1, grid.cursor.col + 1);
                    self.pty_replies.extend_from_slice(reply.as_bytes());
                }
                _ => {}
            }
            return;
        }

        if intermediates == *b">" {
            if action == 'c' && p_raw(0, 0) == 0 {
                // VT220 secondary device attributes
                self.pty_replies.extend_from_slice(b"\x1b[>0;10;1c");
            } else if action == 'q' && p_raw(0, 0) == 0 {
                // XTVERSION
                let reply = format!("\x1bP>|OpenTTY {}\x1b\\", env!("CARGO_PKG_VERSION"));
                self.pty_replies.extend_from_slice(reply.as_bytes());
            }
            return;
        }

        if intermediates == *b"!" && action == 'p' {
            // DECSTR soft terminal reset
            self.soft_reset();
            return;
        }

        if space && action == 'q' {
            let style = match p_raw(0, 0) {
                0 => self.default_cursor_style,
                1..=2 => CursorStyle::Block,
                3..=4 => CursorStyle::Underline,
                5..=6 => CursorStyle::Beam,
                _ => self.default_cursor_style,
            };
            self.active_grid_mut().cursor.style = style;
            self.dirty = true;
            return;
        }

        // Do not let prefixed CSI sequences (e.g. Fish's `CSI > 4;2 m` modifyOtherKeys
        // or Kitty keyboard `CSI = 5 u` / `CSI < u`) fall through into SGR or cursor restore.
        if !intermediates.is_empty() {
            return;
        }

        match action {
            'A' => {
                let n = p(0, 1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.row = grid.cursor.row.saturating_sub(n);
            }
            'B' | 'e' => {
                let n = p(0, 1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.row = (grid.cursor.row + n).min(grid.rows - 1);
            }
            'C' | 'a' => {
                let n = p(0, 1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.col = (grid.cursor.col + n).min(grid.cols - 1);
            }
            'D' => {
                let n = p(0, 1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.col = grid.cursor.col.saturating_sub(n);
            }
            'E' => {
                let n = p(0, 1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.row = (grid.cursor.row + n).min(grid.rows - 1);
                grid.cursor.col = 0;
            }
            'F' => {
                let n = p(0, 1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.row = grid.cursor.row.saturating_sub(n);
                grid.cursor.col = 0;
            }
            'G' | '`' => {
                let col = p(0, 1).saturating_sub(1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.col = col.min(grid.cols - 1);
            }
            'd' => {
                let row = p(0, 1).saturating_sub(1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.row = grid.addressed_row(row);
            }
            'H' | 'f' => {
                let row = p(0, 1).saturating_sub(1);
                let col = p(1, 1).saturating_sub(1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.row = grid.addressed_row(row);
                grid.cursor.col = col.min(grid.cols - 1);
            }
            'J' => {
                let mode = p_raw(0, 0);
                let grid = self.active_grid_mut();
                let blank = grid.blank_cell();
                let r = grid.cursor.row;
                let c = grid.cursor.col.min(grid.cols - 1);
                let cols = grid.cols;
                match mode {
                    0 => {
                        grid.lines[r].wrapped = false;
                        grid.erase_cells(r, c, cols);
                        for row in grid.lines.iter_mut().skip(r + 1) {
                            row.clear(blank);
                        }
                    }
                    1 => {
                        for row in grid.lines.iter_mut().take(r) {
                            row.clear(blank);
                        }
                        grid.erase_cells(r, 0, c + 1);
                    }
                    2 => {
                        for row in grid.lines.iter_mut() {
                            row.clear(blank);
                        }
                    }
                    3 => {
                        for row in grid.lines.iter_mut() {
                            row.clear(blank);
                        }
                        grid.scrollback.clear();
                        grid.scroll_offset = 0;
                        grid.selection = None;
                    }
                    _ => {}
                }
            }
            'K' => {
                let mode = p_raw(0, 0);
                let grid = self.active_grid_mut();
                let r = grid.cursor.row;
                let c = grid.cursor.col.min(grid.cols - 1);
                let cols = grid.cols;
                match mode {
                    0 => {
                        grid.lines[r].wrapped = false;
                        grid.erase_cells(r, c, cols);
                    }
                    1 => grid.erase_cells(r, 0, c + 1),
                    2 => grid.erase_cells(r, 0, cols),
                    _ => {}
                }
            }
            'L' => {
                let count = p(0, 1);
                let grid = self.active_grid_mut();
                let r = grid.cursor.row;
                if r >= grid.scroll_top && r <= grid.scroll_bottom {
                    let prev_top = grid.scroll_top;
                    grid.scroll_top = r;
                    grid.scroll_down_in_region(count);
                    grid.scroll_top = prev_top;
                    grid.cursor.col = 0;
                    grid.cursor.wrap_pending = false;
                }
            }
            'M' => {
                let count = p(0, 1);
                let grid = self.active_grid_mut();
                let r = grid.cursor.row;
                if r >= grid.scroll_top && r <= grid.scroll_bottom {
                    let prev_top = grid.scroll_top;
                    grid.scroll_top = r;
                    grid.scroll_up_in_region(count, false);
                    grid.scroll_top = prev_top;
                    grid.cursor.col = 0;
                    grid.cursor.wrap_pending = false;
                }
            }
            'P' => {
                let count = p(0, 1);
                let grid = self.active_grid_mut();
                let (r, c) = (grid.cursor.row, grid.cursor.col);
                grid.cursor.wrap_pending = false;
                grid.delete_cells(r, c, count);
            }
            '@' => {
                let count = p(0, 1);
                let grid = self.active_grid_mut();
                let (r, c) = (grid.cursor.row, grid.cursor.col);
                grid.cursor.wrap_pending = false;
                grid.insert_blank_cells(r, c, count);
            }
            'X' => {
                let count = p(0, 1);
                let grid = self.active_grid_mut();
                let (r, c) = (grid.cursor.row, grid.cursor.col);
                grid.cursor.wrap_pending = false;
                grid.erase_cells(r, c, c.saturating_add(count));
            }
            'S' => {
                let count = p(0, 1);
                self.active_grid_mut().scroll_up_in_region(count, true);
            }
            'T' => {
                let count = p(0, 1);
                self.active_grid_mut().scroll_down_in_region(count);
            }
            'b' => {
                if let Some(ch) = self.last_printed_char {
                    let grid = self.active_grid_mut();
                    let count = p(0, 1).min(grid.cols.saturating_mul(grid.rows));
                    for _ in 0..count {
                        grid.put_char(ch);
                    }
                }
            }
            't' => match p_raw(0, 0) {
                14 => {
                    let reply = format!("\x1b[4;{};{}t", self.pixel_height, self.pixel_width);
                    self.pty_replies.extend_from_slice(reply.as_bytes());
                }
                18 => {
                    let reply = format!("\x1b[8;{};{}t", self.rows(), self.cols());
                    self.pty_replies.extend_from_slice(reply.as_bytes());
                }
                _ => {}
            },
            'r' => {
                let top = p(0, 1).saturating_sub(1);
                let grid = self.active_grid_mut();
                let bottom = p(1, grid.rows).saturating_sub(1).min(grid.rows - 1);
                if top < bottom {
                    grid.scroll_top = top;
                    grid.scroll_bottom = bottom;
                } else {
                    grid.scroll_top = 0;
                    grid.scroll_bottom = grid.rows - 1;
                }
                grid.cursor.row = if grid.origin_mode { grid.scroll_top } else { 0 };
                grid.cursor.col = 0;
                grid.cursor.wrap_pending = false;
            }
            'I' => {
                let n = p(0, 1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                for _ in 0..n {
                    grid.cursor.col = grid.next_tab_stop(grid.cursor.col);
                }
            }
            'Z' => {
                let n = p(0, 1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                for _ in 0..n {
                    grid.cursor.col = grid.prev_tab_stop(grid.cursor.col);
                }
            }
            'g' => {
                let grid = self.active_grid_mut();
                match p_raw(0, 0) {
                    0 => {
                        let c = grid.cursor.col;
                        if c < grid.tab_stops.len() {
                            grid.tab_stops[c] = false;
                        }
                    }
                    3 => grid.tab_stops.iter_mut().for_each(|t| *t = false),
                    _ => {}
                }
            }
            'h' | 'l' => {
                let enable = action == 'h';
                for item in params.iter() {
                    if item.first().copied() == Some(4) {
                        self.active_grid_mut().insert_mode = enable;
                    }
                }
            }
            's' => {
                self.save_cursor();
            }
            'u' => {
                self.restore_cursor();
            }
            'c' => {
                if intermediates.is_empty() && p_raw(0, 0) == 0 {
                    // VT220 primary device attributes
                    self.pty_replies.extend_from_slice(b"\x1b[?62;22c");
                }
            }
            'n' => {
                match p_raw(0, 0) {
                    5 => self.pty_replies.extend_from_slice(b"\x1b[0n"),
                    6 => {
                        let grid = self.active_grid();
                        let reply = format!("\x1b[{};{}R", grid.cursor.row + 1, grid.cursor.col + 1);
                        self.pty_replies.extend_from_slice(reply.as_bytes());
                    }
                    _ => {}
                }
            }
            'm' => {
                self.apply_sgr(params);
            }
            _ => {}
        }

        self.dirty = true;
    }
}

impl Terminal {
    fn set_private_mode(&mut self, mode: u16, enable: bool) {
        match mode {
            1 => self.application_cursor_keys = enable,
            6 => {
                let grid = self.active_grid_mut();
                grid.origin_mode = enable;
                // Enabling or disabling DECOM homes the cursor.
                let row = if enable { grid.scroll_top } else { 0 };
                grid.cursor.row = row;
                grid.cursor.col = 0;
                grid.cursor.wrap_pending = false;
            }
            7 => self.active_grid_mut().autowrap = enable,
            25 => self.cursor_visible = enable,
            47 | 1047 => self.set_alt_screen(enable, false),
            1048 => {
                if enable {
                    self.save_cursor();
                } else {
                    self.restore_cursor();
                }
            }
            1049 => self.set_alt_screen(enable, true),
            1000 => {
                self.mouse_mode = if enable {
                    super::MouseMode::Normal
                } else {
                    super::MouseMode::Off
                };
            }
            1002 => {
                self.mouse_mode = if enable {
                    super::MouseMode::ButtonEvent
                } else {
                    super::MouseMode::Off
                };
            }
            1003 => {
                self.mouse_mode = if enable {
                    super::MouseMode::AnyEvent
                } else {
                    super::MouseMode::Off
                };
            }
            1004 => self.focus_reporting = enable,
            1006 => self.sgr_mouse = enable,
            2004 => self.bracketed_paste = enable,
            2026 => {
                self.sync_update = enable;
                self.sync_started_at = if enable {
                    Some(std::time::Instant::now())
                } else {
                    None
                };
            }
            _ => {}
        }
    }

    fn apply_sgr(&mut self, params: &Params) {
        let grid = self.active_grid_mut();
        // Work on a copy of the pen and commit once: one intern per sequence, not per parameter.
        let link = grid.pen().link;
        let mut pen = grid.pen();
        if params.is_empty() {
            pen = Style { link, ..Style::default() };
            grid.set_pen(pen);
            return;
        }

        let mut iter = params.iter();
        while let Some(sub) = iter.next() {
            let code = sub.first().copied().unwrap_or(0);
            match code {
                0 => pen = Style { link, ..Style::default() },
                1 => pen.attrs.set_bold(true),
                2 => pen.attrs.set_dim(true),
                3 => pen.attrs.set_italic(true),
                4 => {
                    let sub_kind = sub.get(1).copied().unwrap_or(1);
                    pen.attrs.set_underline(sub_kind != 0);
                }
                7 => pen.attrs.set_inverse(true),
                8 => pen.attrs.set_hidden(true),
                9 => pen.attrs.set_strikethrough(true),
                21 => pen.attrs.set_underline(true),
                22 => {
                    pen.attrs.set_bold(false);
                    pen.attrs.set_dim(false);
                }
                23 => pen.attrs.set_italic(false),
                24 => pen.attrs.set_underline(false),
                27 => pen.attrs.set_inverse(false),
                28 => pen.attrs.set_hidden(false),
                29 => pen.attrs.set_strikethrough(false),
                30..=37 => pen.fg = Color::Indexed((code - 30) as u8),
                39 => pen.fg = Color::DefaultFg,
                40..=47 => pen.bg = Color::Indexed((code - 40) as u8),
                49 => pen.bg = Color::DefaultBg,
                90..=97 => pen.fg = Color::Indexed((code - 90 + 8) as u8),
                100..=107 => pen.bg = Color::Indexed((code - 100 + 8) as u8),
                38 | 48 | 58 => {
                    let parsed = if sub.len() >= 2 {
                        // Colon-delimited form: 38:5:N or 38:2:CS:R:G:B or 38:2:R:G:B
                        match sub[1] {
                            5 if sub.len() >= 3 => u8::try_from(sub[2]).ok().map(Color::Indexed),
                            2 if sub.len() >= 6 => {
                                Some(Color::Rgb(sub[3].min(255) as u8, sub[4].min(255) as u8, sub[5].min(255) as u8))
                            }
                            2 if sub.len() >= 5 => {
                                Some(Color::Rgb(sub[2].min(255) as u8, sub[3].min(255) as u8, sub[4].min(255) as u8))
                            }
                            _ => None,
                        }
                    } else if let Some(kind_sub) = iter.next() {
                        // Semicolon-delimited form: 38;5;N or 38;2;R;G;B
                        match kind_sub.first().copied() {
                            Some(5) => iter
                                .next()
                                .and_then(|n| n.first().copied())
                                .and_then(|n| u8::try_from(n).ok())
                                .map(Color::Indexed),
                            Some(2) => {
                                let r = iter.next().and_then(|n| n.first().copied()).unwrap_or(0);
                                let g = iter.next().and_then(|n| n.first().copied()).unwrap_or(0);
                                let b = iter.next().and_then(|n| n.first().copied()).unwrap_or(0);
                                Some(Color::Rgb(r.min(255) as u8, g.min(255) as u8, b.min(255) as u8))
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };

                    if let Some(c) = parsed {
                        if code == 38 {
                            pen.fg = c;
                        } else if code == 48 {
                            pen.bg = c;
                        }
                        // code == 58 (underline color) is consumed cleanly without corrupting flags
                    }
                }
                59 => {}
                _ => {}
            }
        }
        grid.set_pen(pen);
    }
}

#[allow(dead_code)]
fn _assert_cell_size() {
    let _ = std::mem::size_of::<Cell>();
}

impl Terminal {
    /// Executes a plain-parameter CSI sequence directly from raw bytes (no vte state machine).
    /// `params` holds the first value of every parameter; a missing parameter is 0, exactly like
    /// an empty vte subparameter. Returns None for anything not handled here, so the caller falls
    /// back to the vte path. Behaviour is byte-for-byte identical to `csi_dispatch_inner` for the
    /// supported finals.
    pub fn fast_csi(&mut self, action: u8, params: &[u16]) -> Option<()> {
        let p = |idx: usize, default: usize| -> usize {
            match params.get(idx) {
                Some(&0) | None => default,
                Some(&v) => v as usize,
            }
        };
        let p_raw = |idx: usize, default: u16| -> u16 {
            params.get(idx).copied().unwrap_or(default)
        };
        match action {
            b'm' => {
                self.apply_sgr_flat(params);
                self.dirty = true;
                Some(())
            }
            b'H' | b'f' => {
                let row = p(0, 1).saturating_sub(1);
                let col = p(1, 1).saturating_sub(1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.row = grid.addressed_row(row);
                grid.cursor.col = col.min(grid.cols - 1);
                self.dirty = true;
                Some(())
            }
            b'K' => {
                let mode = p_raw(0, 0);
                let grid = self.active_grid_mut();
                let r = grid.cursor.row;
                let c = grid.cursor.col.min(grid.cols - 1);
                let cols = grid.cols;
                match mode {
                    0 => {
                        grid.lines[r].wrapped = false;
                        grid.erase_cells(r, c, cols);
                    }
                    1 => grid.erase_cells(r, 0, c + 1),
                    2 => grid.erase_cells(r, 0, cols),
                    _ => {}
                }
                self.dirty = true;
                Some(())
            }
            b'J' => {
                let mode = p_raw(0, 0);
                let grid = self.active_grid_mut();
                let blank = grid.blank_cell();
                let r = grid.cursor.row;
                let c = grid.cursor.col.min(grid.cols - 1);
                let cols = grid.cols;
                match mode {
                    0 => {
                        grid.lines[r].wrapped = false;
                        grid.erase_cells(r, c, cols);
                        for row in grid.lines.iter_mut().skip(r + 1) {
                            row.clear(blank);
                        }
                    }
                    1 => {
                        for row in grid.lines.iter_mut().take(r) {
                            row.clear(blank);
                        }
                        grid.erase_cells(r, 0, c + 1);
                    }
                    2 => {
                        for row in grid.lines.iter_mut() {
                            row.clear(blank);
                        }
                    }
                    3 => {
                        for row in grid.lines.iter_mut() {
                            row.clear(blank);
                        }
                        grid.scrollback.clear();
                        grid.scroll_offset = 0;
                        grid.selection = None;
                    }
                    _ => {}
                }
                self.dirty = true;
                Some(())
            }
            b'A' => {
                let n = p(0, 1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.row = grid.cursor.row.saturating_sub(n);
                self.dirty = true;
                Some(())
            }
            b'B' | b'e' => {
                let n = p(0, 1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.row = (grid.cursor.row + n).min(grid.rows - 1);
                self.dirty = true;
                Some(())
            }
            b'C' | b'a' => {
                let n = p(0, 1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.col = (grid.cursor.col + n).min(grid.cols - 1);
                self.dirty = true;
                Some(())
            }
            b'D' => {
                let n = p(0, 1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.col = grid.cursor.col.saturating_sub(n);
                self.dirty = true;
                Some(())
            }
            b'E' => {
                let n = p(0, 1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.row = (grid.cursor.row + n).min(grid.rows - 1);
                grid.cursor.col = 0;
                self.dirty = true;
                Some(())
            }
            b'F' => {
                let n = p(0, 1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.row = grid.cursor.row.saturating_sub(n);
                grid.cursor.col = 0;
                self.dirty = true;
                Some(())
            }
            b'G' | b'`' => {
                let col = p(0, 1).saturating_sub(1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.col = col.min(grid.cols - 1);
                self.dirty = true;
                Some(())
            }
            b'd' => {
                let row = p(0, 1).saturating_sub(1);
                let grid = self.active_grid_mut();
                grid.cursor.wrap_pending = false;
                grid.cursor.row = grid.addressed_row(row);
                self.dirty = true;
                Some(())
            }
            b'X' => {
                let count = p(0, 1);
                let grid = self.active_grid_mut();
                let (r, c) = (grid.cursor.row, grid.cursor.col);
                grid.cursor.wrap_pending = false;
                grid.erase_cells(r, c, c.saturating_add(count));
                self.dirty = true;
                Some(())
            }
            b'P' => {
                let count = p(0, 1);
                let grid = self.active_grid_mut();
                let (r, c) = (grid.cursor.row, grid.cursor.col);
                grid.cursor.wrap_pending = false;
                grid.delete_cells(r, c, count);
                self.dirty = true;
                Some(())
            }
            b'@' => {
                let count = p(0, 1);
                let grid = self.active_grid_mut();
                let (r, c) = (grid.cursor.row, grid.cursor.col);
                grid.cursor.wrap_pending = false;
                grid.insert_blank_cells(r, c, count);
                self.dirty = true;
                Some(())
            }
            b'L' => {
                let count = p(0, 1);
                let grid = self.active_grid_mut();
                let r = grid.cursor.row;
                if r >= grid.scroll_top && r <= grid.scroll_bottom {
                    let prev_top = grid.scroll_top;
                    grid.scroll_top = r;
                    grid.scroll_down_in_region(count);
                    grid.scroll_top = prev_top;
                    grid.cursor.col = 0;
                    grid.cursor.wrap_pending = false;
                }
                self.dirty = true;
                Some(())
            }
            b'M' => {
                let count = p(0, 1);
                let grid = self.active_grid_mut();
                let r = grid.cursor.row;
                if r >= grid.scroll_top && r <= grid.scroll_bottom {
                    let prev_top = grid.scroll_top;
                    grid.scroll_top = r;
                    grid.scroll_up_in_region(count, false);
                    grid.scroll_top = prev_top;
                    grid.cursor.col = 0;
                    grid.cursor.wrap_pending = false;
                }
                self.dirty = true;
                Some(())
            }
            b'S' => {
                let count = p(0, 1);
                self.active_grid_mut().scroll_up_in_region(count, true);
                self.dirty = true;
                Some(())
            }
            b'T' => {
                let count = p(0, 1);
                self.active_grid_mut().scroll_down_in_region(count);
                self.dirty = true;
                Some(())
            }
            _ => None,
        }
    }

    /// SGR over flat parameter values (first value of every vte subparameter, missing = 0).
    /// Byte-identical in effect to `apply_sgr` for sequences without colon subparameters.
    pub fn apply_sgr_flat(&mut self, vals: &[u16]) {
        let grid = self.active_grid_mut();
        let link = grid.pen().link;
        let mut pen = grid.pen();
        if vals.is_empty() {
            pen = Style { link, ..Style::default() };
            grid.set_pen(pen);
            return;
        }
        let mut i = 0;
        while i < vals.len() {
            let code = vals[i];
            i += 1;
            match code {
                0 => pen = Style { link, ..Style::default() },
                1 => pen.attrs.set_bold(true),
                2 => pen.attrs.set_dim(true),
                3 => pen.attrs.set_italic(true),
                4 => pen.attrs.set_underline(true),
                7 => pen.attrs.set_inverse(true),
                8 => pen.attrs.set_hidden(true),
                9 => pen.attrs.set_strikethrough(true),
                21 => pen.attrs.set_underline(true),
                22 => {
                    pen.attrs.set_bold(false);
                    pen.attrs.set_dim(false);
                }
                23 => pen.attrs.set_italic(false),
                24 => pen.attrs.set_underline(false),
                27 => pen.attrs.set_inverse(false),
                28 => pen.attrs.set_hidden(false),
                29 => pen.attrs.set_strikethrough(false),
                30..=37 => pen.fg = Color::Indexed((code - 30) as u8),
                39 => pen.fg = Color::DefaultFg,
                40..=47 => pen.bg = Color::Indexed((code - 40) as u8),
                49 => pen.bg = Color::DefaultBg,
                90..=97 => pen.fg = Color::Indexed((code - 90 + 8) as u8),
                100..=107 => pen.bg = Color::Indexed((code - 100 + 8) as u8),
                38 | 48 | 58 => {
                    let parsed = match vals.get(i) {
                        Some(&5) => {
                            i += 1;
                            let n = vals.get(i).copied();
                            i += 1;
                            n.and_then(|n| u8::try_from(n).ok()).map(Color::Indexed)
                        }
                        Some(&2) => {
                            let r = vals.get(i + 1).copied().unwrap_or(0);
                            let g = vals.get(i + 2).copied().unwrap_or(0);
                            let b = vals.get(i + 3).copied().unwrap_or(0);
                            i += 4;
                            Some(Color::Rgb(r.min(255) as u8, g.min(255) as u8, b.min(255) as u8))
                        }
                        Some(_) => {
                            i += 1; // unknown kind: consumed cleanly, flags untouched
                            None
                        }
                        None => None,
                    };
                    if let Some(c) = parsed {
                        if code == 38 {
                            pen.fg = c;
                        } else if code == 48 {
                            pen.bg = c;
                        }
                        // code == 58 (underline colour) is consumed cleanly
                    }
                }
                59 => {}
                _ => {}
            }
        }
        grid.set_pen(pen);
    }
}
