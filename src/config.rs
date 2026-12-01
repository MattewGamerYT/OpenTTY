use std::fs;
use std::path::PathBuf;

use crate::terminal::grid::CursorStyle;

#[derive(Debug, Clone)]
pub struct Config {
    pub app_id: String,
    pub title: String,
    pub shell: String,
    pub font_family_preferences: Vec<String>,
    pub font_size_pt: f32,
    pub auto_zoom: bool,
    pub auto_zoom_min_pt: f32,
    pub auto_zoom_max_pt: f32,
    pub auto_zoom_target_cols: u16,
    pub auto_zoom_target_rows: u16,
    pub padding_px: f32,
    pub initial_cols: u16,
    pub initial_rows: u16,
    pub scrollback_lines: usize,
    pub scroll_lines_per_step: isize,
    pub cursor_style: CursorStyle,
    pub cursor_blink: bool,
    pub cursor_blink_ms: u64,
    pub copy_on_select: bool,
    pub strip_trailing_spaces_on_copy: bool,
    pub bracketed_paste: bool,
    pub shell_quote_dropped_paths: bool,
    pub mouse_reporting: bool,
    pub alternate_scroll: bool,
    pub alt_click_moves_cursor: bool,
    pub hyperlinks: bool,
    pub detect_plain_urls: bool,
    pub search_enabled: bool,
    pub clipboard_write: bool,
    pub title_changes: bool,
    pub color_queries: bool,
    pub device_reports: bool,
    pub wide_chars: bool,
    pub default_fg: u32,
    pub default_bg: u32,
    pub cursor_color: u32,
    pub selection_fg: u32,
    pub selection_bg: u32,
    pub search_match_bg: u32,
    pub search_current_bg: u32,
}

impl Default for Config {
    fn default() -> Self {
        // Respect the user's own choice ($SHELL, then their login shell) instead of whichever
        // shell happens to be installed.
        let shell = crate::shell::detect_login_shell();

        Self {
            app_id: "org.opentty.OpenTTY".to_string(),
            title: "OpenTTY".to_string(),
            shell,
            font_family_preferences: vec![
                "JetBrains Mono".to_string(),
                "Fira Code".to_string(),
                "Cascadia Mono".to_string(),
                "Hack".to_string(),
                "DejaVu Sans Mono".to_string(),
                "Noto Sans Mono".to_string(),
                "Liberation Mono".to_string(),
            ],
            font_size_pt: 10.0,
            auto_zoom: true,
            auto_zoom_min_pt: 7.5,
            auto_zoom_max_pt: 10.5,
            auto_zoom_target_cols: 110,
            auto_zoom_target_rows: 32,
            padding_px: 8.0,
            initial_cols: 110,
            initial_rows: 32,
            scrollback_lines: 10_000,
            scroll_lines_per_step: 3,
            cursor_style: CursorStyle::Block,
            cursor_blink: false,
            cursor_blink_ms: 530,
            copy_on_select: false,
            strip_trailing_spaces_on_copy: true,
            bracketed_paste: true,
            shell_quote_dropped_paths: true,
            mouse_reporting: true,
            alternate_scroll: true,
            alt_click_moves_cursor: true,
            hyperlinks: true,
            detect_plain_urls: true,
            search_enabled: true,
            clipboard_write: true,
            title_changes: true,
            color_queries: true,
            device_reports: true,
            wide_chars: true,
            // KDE Konsole Breeze palette (RGBA8)
            default_fg: 0xFCFC_FCFF,
            default_bg: 0x2326_29FF,
            cursor_color: 0xEFF0_F1FF,
            selection_fg: 0xFCFC_FCFF,
            selection_bg: 0x2D5F_85FF,
            search_match_bg: 0x7A5C00FF,
            search_current_bg: 0xF67400FF,
        }
    }
}

impl Config {
    /// Loads default configuration and applies overrides from
    /// `$XDG_CONFIG_HOME/opentty/opentty.conf` (or `~/.config/opentty/opentty.conf`) if present.
    pub fn load() -> Self {
        let mut cfg = Self::default();
        let Some(path) = config_file_path() else {
            return cfg;
        };
        let Ok(contents) = fs::read_to_string(&path) else {
            return cfg;
        };

        for (line_no, raw_line) in contents.lines().enumerate() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((raw_key, raw_val)) = line.split_once('=') else {
                log::warn!("{}:{}: expected key = value", path.display(), line_no + 1);
                continue;
            };
            let key = raw_key.trim();
            let val = raw_val.trim().trim_matches('"').trim_matches('\'');

            if let Some(item) = crate::settings::ITEMS.iter().find(|i| i.key == key) {
                if let Some(b) = parse_bool(val) {
                    (item.set)(&mut cfg, b);
                } else {
                    log::warn!("{}:{}: '{key}' expects true/false", path.display(), line_no + 1);
                }
                continue;
            }

            match key {
                "shell" if !val.is_empty() => cfg.shell = val.to_string(),
                "title" if !val.is_empty() => cfg.title = val.to_string(),
                "font_family" if !val.is_empty() => {
                    cfg.font_family_preferences.insert(0, val.to_string());
                }
                "font_size_pt" => {
                    if let Ok(v) = val.parse::<f32>() {
                        cfg.font_size_pt = v.clamp(6.0, 48.0);
                    }
                }
                "auto_zoom_min_pt" => {
                    if let Ok(v) = val.parse::<f32>() {
                        cfg.auto_zoom_min_pt = v.clamp(6.0, 24.0);
                    }
                }
                "auto_zoom_max_pt" => {
                    if let Ok(v) = val.parse::<f32>() {
                        cfg.auto_zoom_max_pt = v.clamp(6.0, 48.0);
                    }
                }
                "auto_zoom_target_cols" => {
                    if let Ok(v) = val.parse::<u16>() {
                        cfg.auto_zoom_target_cols = v.clamp(40, 300);
                    }
                }
                "auto_zoom_target_rows" => {
                    if let Ok(v) = val.parse::<u16>() {
                        cfg.auto_zoom_target_rows = v.clamp(12, 120);
                    }
                }
                "padding_px" => {
                    if let Ok(v) = val.parse::<f32>() {
                        cfg.padding_px = v.clamp(0.0, 64.0);
                    }
                }
                "initial_cols" => {
                    if let Ok(v) = val.parse::<u16>() {
                        cfg.initial_cols = v.clamp(10, 512);
                    }
                }
                "initial_rows" => {
                    if let Ok(v) = val.parse::<u16>() {
                        cfg.initial_rows = v.clamp(4, 256);
                    }
                }
                "scrollback_lines" => {
                    if let Ok(v) = val.parse::<usize>() {
                        cfg.scrollback_lines = v.min(200_000);
                    }
                }
                "scroll_lines_per_step" => {
                    if let Ok(v) = val.parse::<isize>() {
                        cfg.scroll_lines_per_step = v.clamp(1, 50);
                    }
                }
                "cursor_style" => match val.to_ascii_lowercase().as_str() {
                    "block" => cfg.cursor_style = CursorStyle::Block,
                    "beam" | "bar" => cfg.cursor_style = CursorStyle::Beam,
                    "underline" => cfg.cursor_style = CursorStyle::Underline,
                    _ => log::warn!("{}:{}: unknown cursor_style '{val}'", path.display(), line_no + 1),
                },
                "cursor_blink_ms" => {
                    if let Ok(v) = val.parse::<u64>() {
                        cfg.cursor_blink_ms = v.clamp(150, 2000);
                    }
                }
                "default_fg" => {
                    if let Some(c) = parse_hex_rgba(val) {
                        cfg.default_fg = c;
                    }
                }
                "default_bg" => {
                    if let Some(c) = parse_hex_rgba(val) {
                        cfg.default_bg = c;
                    }
                }
                "cursor_color" => {
                    if let Some(c) = parse_hex_rgba(val) {
                        cfg.cursor_color = c;
                    }
                }
                "selection_fg" => {
                    if let Some(c) = parse_hex_rgba(val) {
                        cfg.selection_fg = c;
                    }
                }
                "search_match_bg" => {
                    if let Some(c) = parse_hex_rgba(val) {
                        cfg.search_match_bg = c;
                    }
                }
                "search_current_bg" => {
                    if let Some(c) = parse_hex_rgba(val) {
                        cfg.search_current_bg = c;
                    }
                }
                "selection_bg" => {
                    if let Some(c) = parse_hex_rgba(val) {
                        cfg.selection_bg = c;
                    }
                }
                "search_enabled" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.search_enabled = b;
                    }
                }
                _ => {
                    log::warn!("{}:{}: unknown config key '{key}'", path.display(), line_no + 1);
                }
            }
        }

        cfg
    }

    pub fn core_features(&self) -> crate::settings::CoreFeatures {
        crate::settings::CoreFeatures {
            hyperlinks: self.hyperlinks,
            detect_plain_urls: self.detect_plain_urls,
            search_enabled: self.search_enabled,
            clipboard_write: self.clipboard_write,
            title_changes: self.title_changes,
            color_queries: self.color_queries,
            device_reports: self.device_reports,
            wide_chars: self.wide_chars,
        }
    }
}

pub fn config_file_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("opentty").join("opentty.conf"));
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| PathBuf::from(home).join(".config").join("opentty").join("opentty.conf"))
}

fn parse_bool(s: &str) -> Option<bool> {
    match s.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn parse_hex_rgba(s: &str) -> Option<u32> {
    let hex = s.trim_start_matches('#').trim_start_matches("0x");
    match hex.len() {
        6 => u32::from_str_radix(hex, 16).ok().map(|rgb| (rgb << 8) | 0xFF),
        8 => u32::from_str_radix(hex, 16).ok(),
        _ => None,
    }
}
