use crate::config::Config;

/// Feature gates forwarded from `Config` to the terminal core (`Terminal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreFeatures {
    pub hyperlinks: bool,
    pub detect_plain_urls: bool,
    pub search_enabled: bool,
    pub clipboard_write: bool,
    pub title_changes: bool,
    pub color_queries: bool,
    pub device_reports: bool,
    pub wide_chars: bool,
}

impl Default for CoreFeatures {
    fn default() -> Self {
        Self {
            hyperlinks: true,
            detect_plain_urls: true,
            search_enabled: true,
            clipboard_write: true,
            title_changes: true,
            color_queries: true,
            device_reports: true,
            wide_chars: true,
        }
    }
}

pub struct SettingItem {
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub get: fn(&Config) -> bool,
    pub set: fn(&mut Config, bool),
}

pub const ITEMS: &[SettingItem] = &[
    SettingItem {
        key: "hyperlinks",
        label: "Hyperlinks (OSC 8)",
        help: "Clickable links via Ctrl+click",
        get: |c| c.hyperlinks,
        set: |c, v| c.hyperlinks = v,
    },
    SettingItem {
        key: "detect_plain_urls",
        label: "Detect plain URLs",
        help: "Underline plain http/https URLs on Ctrl+hover",
        get: |c| c.detect_plain_urls,
        set: |c, v| c.detect_plain_urls = v,
    },
    SettingItem {
        key: "search",
        label: "In-terminal search",
        help: "Ctrl+Shift+F scrollback & screen search",
        get: |c| c.search_enabled,
        set: |c, v| c.search_enabled = v,
    },
    SettingItem {
        key: "wide_chars",
        label: "Wide CJK & emoji cells",
        help: "Render double-width characters across two cells",
        get: |c| c.wide_chars,
        set: |c, v| c.wide_chars = v,
    },
    SettingItem {
        key: "clipboard_write",
        label: "Allow OSC 52 clipboard",
        help: "Let terminal programs write to the clipboard",
        get: |c| c.clipboard_write,
        set: |c, v| c.clipboard_write = v,
    },
    SettingItem {
        key: "title_changes",
        label: "Allow title updates",
        help: "Let apps update the window title (OSC 0/2)",
        get: |c| c.title_changes,
        set: |c, v| c.title_changes = v,
    },
    SettingItem {
        key: "color_queries",
        label: "Answer OSC color queries",
        help: "Reply to OSC 4/10/11/12 color queries",
        get: |c| c.color_queries,
        set: |c, v| c.color_queries = v,
    },
    SettingItem {
        key: "device_reports",
        label: "Answer device reports",
        help: "Reply to DA, DSR, and XTVERSION queries",
        get: |c| c.device_reports,
        set: |c, v| c.device_reports = v,
    },
    SettingItem {
        key: "auto_zoom",
        label: "Auto-zoom font size",
        help: "Adjust font size automatically on window resize",
        get: |c| c.auto_zoom,
        set: |c, v| c.auto_zoom = v,
    },
    SettingItem {
        key: "cursor_blink",
        label: "Cursor blink",
        help: "Blink the cursor when the window is focused",
        get: |c| c.cursor_blink,
        set: |c, v| c.cursor_blink = v,
    },
    SettingItem {
        key: "copy_on_select",
        label: "Copy on select",
        help: "Automatically copy mouse selections to clipboard",
        get: |c| c.copy_on_select,
        set: |c, v| c.copy_on_select = v,
    },
    SettingItem {
        key: "strip_trailing_spaces_on_copy",
        label: "Strip trailing spaces",
        help: "Trim trailing spaces when copying text",
        get: |c| c.strip_trailing_spaces_on_copy,
        set: |c, v| c.strip_trailing_spaces_on_copy = v,
    },
    SettingItem {
        key: "bracketed_paste",
        label: "Bracketed paste",
        help: "Wrap pasted text in ESC[200~ ... ESC[201~",
        get: |c| c.bracketed_paste,
        set: |c, v| c.bracketed_paste = v,
    },
    SettingItem {
        key: "shell_quote_dropped_paths",
        label: "Quote dropped paths",
        help: "Shell-quote filenames dropped onto the window",
        get: |c| c.shell_quote_dropped_paths,
        set: |c, v| c.shell_quote_dropped_paths = v,
    },
    SettingItem {
        key: "mouse_reporting",
        label: "Mouse reporting",
        help: "Forward mouse events to TUI applications",
        get: |c| c.mouse_reporting,
        set: |c, v| c.mouse_reporting = v,
    },
    SettingItem {
        key: "alternate_scroll",
        label: "Alternate screen scroll",
        help: "Send Up/Down keys when scrolling in pagers",
        get: |c| c.alternate_scroll,
        set: |c, v| c.alternate_scroll = v,
    },
    SettingItem {
        key: "alt_click_moves_cursor",
        label: "Alt+click moves cursor",
        help: "Move shell cursor to clicked column when holding Alt",
        get: |c| c.alt_click_moves_cursor,
        set: |c, v| c.alt_click_moves_cursor = v,
    },
];

#[derive(Debug, Default)]
pub struct SettingsUi {
    pub open: bool,
    pub selected: usize,
    pub scroll: usize,
    pub status: String,
}

impl SettingsUi {
    pub fn open(&mut self) {
        self.open = true;
        self.selected = 0;
        self.scroll = 0;
        self.status.clear();
    }

    pub fn close(&mut self) {
        self.open = false;
        self.status.clear();
    }

    pub fn move_by(&mut self, delta: isize) {
        let len = ITEMS.len() as isize;
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected as isize + delta).rem_euclid(len) as usize;
    }

    pub fn toggle(&mut self, config: &mut Config) -> &'static SettingItem {
        let idx = self.selected.min(ITEMS.len().saturating_sub(1));
        let item = &ITEMS[idx];
        let next = !(item.get)(config);
        (item.set)(config, next);
        item
    }

    pub fn ensure_visible(&mut self, visible: usize) {
        let visible = visible.max(1);
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + visible {
            self.scroll = self.selected + 1 - visible;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MagicResult {
    None,
    Trigger { typed_chars: usize },
}

const TRIGGER_LINE: &str = "///OpenTTY-Settings";
const MAX_MAGIC_BYTES: usize = 64;

/// Detects the `///OpenTTY-Settings` + Enter command at the shell prompt without interfering
/// with normal typing, editing, or escape sequences.
#[derive(Debug, Default)]
pub struct MagicLine {
    buf: String,
    spoiled: bool,
}

impl MagicLine {
    pub fn clear(&mut self) {
        self.buf.clear();
        self.spoiled = false;
    }

    pub fn feed(&mut self, bytes: &[u8]) -> MagicResult {
        if bytes.starts_with(&[0x1B]) {
            self.clear();
            return MagicResult::None;
        }

        for &b in bytes {
            match b {
                b'\r' | b'\n' => {
                    let matched = !self.spoiled && self.buf == TRIGGER_LINE;
                    let typed_chars = self.buf.chars().count();
                    self.clear();
                    if matched {
                        return MagicResult::Trigger { typed_chars };
                    }
                }
                0x7F | 0x08 => {
                    if !self.spoiled {
                        self.buf.pop();
                    }
                }
                0x03 | 0x04 | 0x15 | 0x17 | 0x18 => {
                    self.clear();
                }
                0x20..=0x7E => {
                    if !self.spoiled {
                        if self.buf.len() < MAX_MAGIC_BYTES {
                            self.buf.push(b as char);
                        } else {
                            self.spoiled = true;
                        }
                    }
                }
                _ => {
                    self.spoiled = true;
                }
            }
        }

        MagicResult::None
    }
}

/// Updates or inserts `key = true/false` lines in an `opentty.conf` string, preserving comments,
/// blank lines, and all unrelated settings.
pub fn upsert_bool_keys(existing: &str, pairs: &[(&str, bool)]) -> String {
    let mut seen = vec![false; pairs.len()];
    let mut out_lines: Vec<String> = Vec::new();

    for raw_line in existing.lines() {
        let (code_part, comment_part) = match raw_line.find('#') {
            Some(idx) => (&raw_line[..idx], Some(&raw_line[idx..])),
            None => (raw_line, None),
        };

        let mut replaced = None;
        if let Some((raw_key, _)) = code_part.split_once('=') {
            let key = raw_key.trim();
            for (idx, &(target_key, val)) in pairs.iter().enumerate() {
                if key == target_key {
                    seen[idx] = true;
                    replaced = Some(match comment_part {
                        Some(comment) => format!("{target_key} = {val} {comment}"),
                        None => format!("{target_key} = {val}"),
                    });
                    break;
                }
            }
        }

        out_lines.push(replaced.unwrap_or_else(|| raw_line.to_string()));
    }

    for (idx, &(key, val)) in pairs.iter().enumerate() {
        if !seen[idx] {
            out_lines.push(format!("{key} = {val}"));
        }
    }

    let mut out = out_lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magic_line_triggers_and_handles_backspace() {
        let mut m = MagicLine::default();
        for b in b"///OpenTTY-Setx\x7ftings" {
            assert_eq!(m.feed(&[*b]), MagicResult::None);
        }
        assert_eq!(
            m.feed(b"\r"),
            MagicResult::Trigger {
                typed_chars: "///OpenTTY-Settings".len()
            }
        );
        // Does not double-trigger on empty Enter.
        assert_eq!(m.feed(b"\r"), MagicResult::None);
    }

    #[test]
    fn magic_line_ignores_prefixed_or_escape_lines() {
        let mut m = MagicLine::default();
        assert_eq!(m.feed(b"echo ///OpenTTY-Settings\r"), MagicResult::None);
        assert_eq!(m.feed(b"///OpenTTY-Settings\x1b[D\r"), MagicResult::None);
    }

    #[test]
    fn upsert_preserves_comments_and_updates_existing() {
        let src = "# header\nshell = /bin/fish\nhyperlinks = true # keep\n";
        let out = upsert_bool_keys(src, &[("hyperlinks", false), ("search", false)]);
        assert!(out.contains("# header\nshell = /bin/fish\n"));
        assert!(out.contains("hyperlinks = false # keep\n"));
        assert!(out.contains("search = false\n"));
    }
}
