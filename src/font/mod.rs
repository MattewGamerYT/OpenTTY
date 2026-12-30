use std::collections::HashMap;
use std::sync::Arc;

use fontdb::{Database, Family, Query, Style, Weight};
use fontdue::{Font, FontSettings};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GlyphKey {
    pub ch: char,
    pub bold: bool,
    pub italic: bool,
    /// Number of terminal cells the glyph may occupy horizontally (1 or 2).
    /// Only relevant for icon glyphs (Nerd Font / private use area), which are scaled to fit.
    pub cells: u8,
}

impl GlyphKey {
    pub fn new(ch: char, bold: bool, italic: bool) -> Self {
        Self { ch, bold, italic, cells: 1 }
    }
}

#[derive(Debug, Clone)]
pub struct RasterizedGlyph {
    pub width: u32,
    pub height: u32,
    pub xmin: i32,
    pub ymin: i32,
    pub bitmap: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
pub struct CellMetrics {
    pub cell_width: f32,
    pub cell_height: f32,
    pub baseline: f32,
}

/// How a code point is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlyphClass {
    /// Ordinary text taken from the font as-is.
    Text,
    /// Powerline / Powerline-extra separators: drawn procedurally so they fill the cell exactly
    /// (no seams against the coloured segment background).
    Powerline,
    /// Box drawing, block elements and braille: drawn procedurally to tile perfectly.
    Block,
    /// Nerd Font / Font Awesome / Devicons / Material icons etc. in the private use areas.
    /// Scaled to fit the cell box and may spill into the next (empty) cell.
    Icon,
}

pub fn classify(ch: char) -> GlyphClass {
    let c = ch as u32;
    match c {
        0xE0B0..=0xE0BF => GlyphClass::Powerline,
        0x2500..=0x259F => GlyphClass::Block,
        0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD => GlyphClass::Icon,
        // Misc symbols that Nerd Fonts patch to be icon-sized.
        0x23FB..=0x23FE | 0x2665 | 0x26A1 | 0x2B58 => GlyphClass::Icon,
        _ => GlyphClass::Text,
    }
}

pub struct FontEngine {
    regular: Font,
    bold: Option<Font>,
    italic: Option<Font>,
    /// Nerd Font / symbol fonts, tried first for icon code points.
    symbol_fonts: Vec<Font>,
    /// General fallbacks for text that the primary font lacks.
    fallback_fonts: Vec<Font>,
    px_size: f32,
    metrics: CellMetrics,
    cache: HashMap<GlyphKey, RasterizedGlyph>,
}

/// Families that contain the Nerd Font icon set, best first.
const NERD_FAMILIES: &[&str] = &[
    "Symbols Nerd Font Mono",
    "Symbols Nerd Font",
    "JetBrainsMono Nerd Font Mono",
    "JetBrainsMono Nerd Font",
    "JetBrainsMono NFM",
    "JetBrainsMono NF",
    "FiraCode Nerd Font Mono",
    "FiraCode Nerd Font",
    "FiraCode NFM",
    "Hack Nerd Font Mono",
    "Hack Nerd Font",
    "CaskaydiaCove Nerd Font Mono",
    "CaskaydiaCove Nerd Font",
    "CaskaydiaMono Nerd Font Mono",
    "MesloLGS NF",
    "MesloLGS Nerd Font Mono",
    "MesloLGM Nerd Font Mono",
    "DejaVuSansM Nerd Font Mono",
    "DejaVuSansM Nerd Font",
    "UbuntuMono Nerd Font Mono",
    "SauceCodePro Nerd Font Mono",
    "Iosevka Nerd Font Mono",
    "FiraMono Nerd Font Mono",
    "RobotoMono Nerd Font Mono",
    "Noto Sans Mono Nerd Font Mono",
    "Terminess Nerd Font Mono",
];

const TEXT_FALLBACKS: &[&str] = &[
    "DejaVu Sans Mono",
    "Noto Sans Mono",
    "Noto Sans Symbols 2",
    "Noto Sans Symbols",
    "Noto Sans CJK JP",
    "Noto Sans CJK SC",
    "Unifont",
    "Noto Color Emoji",
];

impl FontEngine {
    pub fn load(preferences: &[String], font_size_pt: f32, scale_factor: f32) -> Result<Self, String> {
        let mut db = Database::new();
        db.load_system_fonts();
        // Fonts that ship next to the binary / inside the AppImage.
        for dir in bundled_font_dirs() {
            if dir.is_dir() {
                db.load_fonts_dir(dir);
            }
        }

        let regular = load_best_font(&db, preferences, Weight::NORMAL, Style::Normal)
            .ok_or_else(|| "no suitable system monospace font found".to_string())?;
        let bold = load_best_font(&db, preferences, Weight::BOLD, Style::Normal);
        let italic = load_best_font(&db, preferences, Weight::NORMAL, Style::Italic);

        // Nerd Font icon sources: well-known names first, then anything installed that looks like one.
        let mut symbol_fonts = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for name in NERD_FAMILIES {
            if let Some(font) = load_family_font(&db, name, Weight::NORMAL, Style::Normal) {
                seen.push((*name).to_string());
                symbol_fonts.push(font);
            }
        }
        for face in db.faces() {
            if face.style != Style::Normal || face.weight != Weight::NORMAL {
                continue;
            }
            for (family, _) in &face.families {
                let lower = family.to_lowercase();
                let nerdish = lower.contains("nerd font")
                    || lower.ends_with(" nfm")
                    || lower.ends_with(" nf")
                    || lower.contains("symbols");
                if nerdish && !seen.iter().any(|s| s == family) {
                    seen.push(family.clone());
                    if let Some(font) = load_face_by_id(&db, face.id) {
                        symbol_fonts.push(font);
                    }
                }
            }
            if symbol_fonts.len() >= 6 {
                break;
            }
        }

        let mut fallback_fonts = Vec::new();
        for family_name in TEXT_FALLBACKS {
            if let Some(font) = load_family_font(&db, family_name, Weight::NORMAL, Style::Normal) {
                fallback_fonts.push(font);
            }
        }

        let px_size = px_for(font_size_pt, scale_factor);
        let metrics = compute_cell_metrics(&regular, px_size);

        Ok(Self {
            regular,
            bold,
            italic,
            symbol_fonts,
            fallback_fonts,
            px_size,
            metrics,
            cache: HashMap::new(),
        })
    }

    pub fn set_scale(&mut self, font_size_pt: f32, scale_factor: f32) {
        let new_px = px_for(font_size_pt, scale_factor);
        if (new_px - self.px_size).abs() > 0.25 {
            self.px_size = new_px;
            self.metrics = compute_cell_metrics(&self.regular, new_px);
            self.cache.clear();
        }
    }

    pub fn metrics(&self) -> CellMetrics {
        self.metrics
    }

    pub fn has_symbol_font(&self) -> bool {
        !self.symbol_fonts.is_empty()
    }

    pub fn rasterize(&mut self, key: GlyphKey) -> &RasterizedGlyph {
        if !self.cache.contains_key(&key) {
            let glyph = self.build_glyph(key);
            self.cache.insert(key, glyph);
        }
        &self.cache[&key]
    }

    fn build_glyph(&self, key: GlyphKey) -> RasterizedGlyph {
        let cw = self.metrics.cell_width.round().max(1.0) as u32;
        let ch = self.metrics.cell_height.round().max(1.0) as u32;
        match classify(key.ch) {
            GlyphClass::Powerline => {
                if let Some(g) = draw_powerline(key.ch, cw, ch, key.cells.max(1) as u32) {
                    return self.place_cell_bitmap(g, cw * key.cells.max(1) as u32, ch);
                }
            }
            GlyphClass::Block => {
                if let Some(g) = draw_block(key.ch, cw, ch) {
                    return self.place_cell_bitmap(g, cw, ch);
                }
            }
            GlyphClass::Icon => return self.build_icon(key),
            GlyphClass::Text => {}
        }
        self.build_text(key)
    }

    /// Wraps a full-cell bitmap so that it lands exactly on the cell (xmin 0, top of cell).
    fn place_cell_bitmap(&self, bitmap: Vec<u8>, w: u32, h: u32) -> RasterizedGlyph {
        // Renderer positions a glyph at y = baseline - height - ymin, so ymin = baseline - height
        // puts the top at y = 0 of the cell.
        let ymin = self.metrics.baseline.round() as i32 - h as i32;
        RasterizedGlyph { width: w, height: h, xmin: 0, ymin, bitmap }
    }

    fn build_text(&self, key: GlyphKey) -> RasterizedGlyph {
        let font = self.select_text_font(key);
        let (m, bitmap) = font.rasterize(key.ch, self.px_size);
        RasterizedGlyph {
            width: m.width as u32,
            height: m.height as u32,
            xmin: m.xmin,
            ymin: m.ymin,
            bitmap,
        }
    }

    /// Icons: find a font that has the glyph, then scale it down (never up past 1.0x of its natural
    /// size) so it fits inside `cells` cells wide and one cell tall, and centre it.
    fn build_icon(&self, key: GlyphKey) -> RasterizedGlyph {
        let font = self
            .symbol_fonts
            .iter()
            .find(|f| f.lookup_glyph_index(key.ch) != 0)
            .or_else(|| (self.regular.lookup_glyph_index(key.ch) != 0).then_some(&self.regular))
            .or_else(|| self.fallback_fonts.iter().find(|f| f.lookup_glyph_index(key.ch) != 0));
        let Some(font) = font else {
            return self.build_text(key);
        };

        let cw = self.metrics.cell_width;
        let chh = self.metrics.cell_height;
        let box_w = cw * key.cells.max(1) as f32;
        let (m, _) = font.rasterize(key.ch, self.px_size);
        if m.width == 0 || m.height == 0 {
            return RasterizedGlyph { width: 0, height: 0, xmin: 0, ymin: 0, bitmap: Vec::new() };
        }
        // Scale so the ink box fits the target box (with a hair of margin), preserving aspect.
        let sx = box_w / m.width as f32;
        let sy = chh / m.height as f32;
        let scale = sx.min(sy).min(1.0);
        let px = (self.px_size * scale).max(4.0);
        let (m2, bitmap) = font.rasterize(key.ch, px);

        // Centre horizontally within the box when the glyph is narrower than the box (icons are
        // designed to sit centred in their cell); keep its natural left edge otherwise.
        let natural_left = m2.xmin as f32;
        let free = box_w - m2.width as f32;
        let xmin = if free > 0.0 && key.cells >= 1 {
            // Mono-width patched fonts already position the glyph; only centre when it hugs the edge.
            if natural_left < 0.0 || natural_left + m2.width as f32 > box_w {
                (free / 2.0).round() as i32
            } else {
                m2.xmin
            }
        } else {
            0
        };
        RasterizedGlyph {
            width: m2.width as u32,
            height: m2.height as u32,
            xmin,
            ymin: m2.ymin,
            bitmap,
        }
    }

    fn select_text_font(&self, key: GlyphKey) -> &Font {
        let primary = if key.bold {
            self.bold.as_ref().unwrap_or(&self.regular)
        } else if key.italic {
            self.italic.as_ref().unwrap_or(&self.regular)
        } else {
            &self.regular
        };

        if primary.lookup_glyph_index(key.ch) != 0 {
            return primary;
        }
        if self.regular.lookup_glyph_index(key.ch) != 0 {
            return &self.regular;
        }
        for fallback in self.fallback_fonts.iter().chain(self.symbol_fonts.iter()) {
            if fallback.lookup_glyph_index(key.ch) != 0 {
                return fallback;
            }
        }
        primary
    }
}

fn px_for(font_size_pt: f32, scale_factor: f32) -> f32 {
    (font_size_pt * (96.0 / 72.0) * scale_factor).max(8.0)
}

fn bundled_font_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(extra) = std::env::var("OPENTTY_FONT_DIR") {
        dirs.push(std::path::PathBuf::from(extra));
    }
    // Source-tree fonts (cargo run / cargo test).
    dirs.push(std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts-slim")));
    if let Ok(appdir) = std::env::var("APPDIR") {
        dirs.push(std::path::PathBuf::from(&appdir).join("usr/share/fonts"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(bin) = exe.parent() {
            dirs.push(bin.join("../share/fonts"));
            dirs.push(bin.join("fonts"));
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = std::path::PathBuf::from(home);
        dirs.push(home.join(".local/share/fonts"));
        dirs.push(home.join(".fonts"));
    }
    dirs
}

fn compute_cell_metrics(font: &Font, px_size: f32) -> CellMetrics {
    let (m_metrics, _) = font.rasterize('M', px_size);
    let line_metrics = font.horizontal_line_metrics(px_size);

    let cell_width = m_metrics.advance_width.max(px_size * 0.48).round().max(1.0);
    let (ascent, descent, line_gap) = match line_metrics {
        Some(lm) => (lm.ascent, lm.descent, lm.line_gap),
        None => (px_size * 0.8, -px_size * 0.2, 0.0),
    };
    let baseline = ascent.round().max(1.0);
    let min_span = baseline + (-descent).round();
    let cell_height = (ascent - descent + line_gap * 0.25)
        .round()
        .max(min_span)
        .max((px_size * 1.1).round())
        .max(1.0);

    CellMetrics {
        cell_width,
        cell_height,
        baseline,
    }
}

// ---------------------------------------------------------------------------------------------
// Procedural glyphs
// ---------------------------------------------------------------------------------------------

/// Anti-aliased coverage of a convex/concave region given by an inside test, using 4x4 supersampling.
fn raster_shape(w: u32, h: u32, inside: impl Fn(f32, f32) -> bool) -> Vec<u8> {
    let mut out = vec![0u8; (w * h) as usize];
    const N: u32 = 4;
    for y in 0..h {
        for x in 0..w {
            let mut hits = 0u32;
            for sy in 0..N {
                for sx in 0..N {
                    let fx = (x as f32 + (sx as f32 + 0.5) / N as f32) / w as f32;
                    let fy = (y as f32 + (sy as f32 + 0.5) / N as f32) / h as f32;
                    if inside(fx, fy) {
                        hits += 1;
                    }
                }
            }
            out[(y * w + x) as usize] = ((hits * 255) / (N * N)) as u8;
        }
    }
    out
}

/// Powerline separators drawn to fill the cell. `cells` > 1 stretches them across several cells.
fn draw_powerline(ch: char, cw: u32, chh: u32, cells: u32) -> Option<Vec<u8>> {
    let w = cw * cells;
    let h = chh;
    let wf = w as f32;
    let hf = h as f32;
    // Thin-line variants use a stroke about 1/8 of a cell wide, at least 1px.
    let stroke = (1.0f32.max(cw as f32 / 7.0)) / wf;
    let shape: Box<dyn Fn(f32, f32) -> bool> = match ch as u32 {
        // Solid right-pointing triangle.
        0xE0B0 => Box::new(|x, y| {
            let edge = if y < 0.5 { y * 2.0 } else { (1.0 - y) * 2.0 };
            x <= edge
        }),
        // Thin right-pointing chevron.
        0xE0B1 => Box::new(move |x, y| {
            let edge = if y < 0.5 { y * 2.0 } else { (1.0 - y) * 2.0 };
            x <= edge && x >= edge - stroke * 1.4
        }),
        // Solid left-pointing triangle.
        0xE0B2 => Box::new(|x, y| {
            let edge = if y < 0.5 { y * 2.0 } else { (1.0 - y) * 2.0 };
            (1.0 - x) <= edge
        }),
        // Thin left-pointing chevron.
        0xE0B3 => Box::new(move |x, y| {
            let edge = if y < 0.5 { y * 2.0 } else { (1.0 - y) * 2.0 };
            (1.0 - x) <= edge && (1.0 - x) >= edge - stroke * 1.4
        }),
        // Solid right half-circle (rounded).
        0xE0B4 => Box::new(move |x, y| {
            let rx = x * wf;
            let ry = (y - 0.5) * hf;
            let r = hf / 2.0;
            // Ellipse with horizontal radius = cell width, vertical radius = half height.
            let ex = rx / wf;
            let ey = ry / r;
            ex * ex + ey * ey <= 1.0
        }),
        // Thin right half-circle outline.
        0xE0B5 => Box::new(move |x, y| {
            let ex = x;
            let ey = (y - 0.5) * 2.0;
            let d = (ex * ex + ey * ey).sqrt();
            d <= 1.0 && d >= 1.0 - stroke * 1.4
        }),
        // Solid left half-circle.
        0xE0B6 => Box::new(move |x, y| {
            let ex = 1.0 - x;
            let ey = (y - 0.5) * 2.0;
            ex * ex + ey * ey <= 1.0
        }),
        // Thin left half-circle outline.
        0xE0B7 => Box::new(move |x, y| {
            let ex = 1.0 - x;
            let ey = (y - 0.5) * 2.0;
            let d = (ex * ex + ey * ey).sqrt();
            d <= 1.0 && d >= 1.0 - stroke * 1.4
        }),
        // Lower-left triangle.
        0xE0B8 => Box::new(|x, y| y >= 1.0 - (1.0 - x) * 1.0 - 0.0 && y >= x),
        // Lower-left diagonal line.
        0xE0B9 => Box::new(move |x, y| (y - x).abs() <= stroke * 0.9),
        // Lower-right triangle.
        0xE0BA => Box::new(|x, y| y >= 1.0 - x),
        // Lower-right diagonal line.
        0xE0BB => Box::new(move |x, y| (y - (1.0 - x)).abs() <= stroke * 0.9),
        // Upper-left triangle.
        0xE0BC => Box::new(|x, y| y <= 1.0 - x),
        // Upper-left diagonal line.
        0xE0BD => Box::new(move |x, y| (y - (1.0 - x)).abs() <= stroke * 0.9),
        // Upper-right triangle.
        0xE0BE => Box::new(|x, y| y <= x),
        // Upper-right diagonal line.
        0xE0BF => Box::new(move |x, y| (y - x).abs() <= stroke * 0.9),
        _ => return None,
    };
    Some(raster_shape(w, h, shape))
}

/// Box drawing (U+2500..257F) and block elements (U+2580..259F) as exact cell fills.
fn draw_block(ch: char, cw: u32, chh: u32) -> Option<Vec<u8>> {
    let c = ch as u32;
    let (w, h) = (cw, chh);
    let mut buf = vec![0u8; (w * h) as usize];
    let fill = |buf: &mut Vec<u8>, x0: u32, y0: u32, x1: u32, y1: u32, v: u8| {
        for y in y0.min(h)..y1.min(h) {
            for x in x0.min(w)..x1.min(w) {
                buf[(y * w + x) as usize] = v;
            }
        }
    };
    match c {
        0x2580 => fill(&mut buf, 0, 0, w, h / 2, 255),                  // upper half
        0x2581..=0x2587 => {
            let n = c - 0x2580; // lower n/8
            let top = h - (h * n + 4) / 8;
            fill(&mut buf, 0, top, w, h, 255);
        }
        0x2588 => fill(&mut buf, 0, 0, w, h, 255),                      // full block
        0x2589..=0x258F => {
            let n = 0x2590 - c; // left n/8
            let right = (w * n + 4) / 8;
            fill(&mut buf, 0, 0, right.max(1), h, 255);
        }
        0x2590 => fill(&mut buf, w / 2, 0, w, h, 255),                  // right half
        0x2591 => fill(&mut buf, 0, 0, w, h, 64),                       // light shade
        0x2592 => fill(&mut buf, 0, 0, w, h, 128),
        0x2593 => fill(&mut buf, 0, 0, w, h, 192),
        0x2594 => fill(&mut buf, 0, 0, w, (h / 8).max(1), 255),         // upper eighth
        0x2595 => fill(&mut buf, w - (w / 8).max(1), 0, w, h, 255),     // right eighth
        0x2596 => fill(&mut buf, 0, h / 2, w / 2, h, 255),
        0x2597 => fill(&mut buf, w / 2, h / 2, w, h, 255),
        0x2598 => fill(&mut buf, 0, 0, w / 2, h / 2, 255),
        0x2599 => {
            fill(&mut buf, 0, 0, w / 2, h, 255);
            fill(&mut buf, w / 2, h / 2, w, h, 255);
        }
        0x259A => {
            fill(&mut buf, 0, 0, w / 2, h / 2, 255);
            fill(&mut buf, w / 2, h / 2, w, h, 255);
        }
        0x259B => {
            fill(&mut buf, 0, 0, w, h / 2, 255);
            fill(&mut buf, 0, h / 2, w / 2, h, 255);
        }
        0x259C => {
            fill(&mut buf, 0, 0, w, h / 2, 255);
            fill(&mut buf, w / 2, h / 2, w, h, 255);
        }
        0x259D => fill(&mut buf, w / 2, 0, w, h / 2, 255),
        0x259E => {
            fill(&mut buf, w / 2, 0, w, h / 2, 255);
            fill(&mut buf, 0, h / 2, w / 2, h, 255);
        }
        0x259F => {
            fill(&mut buf, w / 2, 0, w, h, 255);
            fill(&mut buf, 0, h / 2, w / 2, h, 255);
        }
        0x2500..=0x257F => return draw_box_line(c, w, h),
        _ => return None,
    }
    Some(buf)
}

/// Box-drawing lines: each of the four arms (left, right, up, down) is none / light / heavy / double.
fn draw_box_line(c: u32, w: u32, h: u32) -> Option<Vec<u8>> {
    // (left, right, up, down) weights: 0 none, 1 light, 2 heavy, 3 double
    let (l, r, u, d): (u8, u8, u8, u8) = match c {
        0x2500 => (1, 1, 0, 0), 0x2501 => (2, 2, 0, 0), 0x2502 => (0, 0, 1, 1), 0x2503 => (0, 0, 2, 2),
        0x250C => (0, 1, 0, 1), 0x250D => (0, 2, 0, 1), 0x250E => (0, 1, 0, 2), 0x250F => (0, 2, 0, 2),
        0x2510 => (1, 0, 0, 1), 0x2511 => (2, 0, 0, 1), 0x2512 => (1, 0, 0, 2), 0x2513 => (2, 0, 0, 2),
        0x2514 => (0, 1, 1, 0), 0x2515 => (0, 2, 1, 0), 0x2516 => (0, 1, 2, 0), 0x2517 => (0, 2, 2, 0),
        0x2518 => (1, 0, 1, 0), 0x2519 => (2, 0, 1, 0), 0x251A => (1, 0, 2, 0), 0x251B => (2, 0, 2, 0),
        0x251C => (0, 1, 1, 1), 0x251D => (0, 2, 1, 1), 0x251E => (0, 1, 2, 1), 0x251F => (0, 1, 1, 2),
        0x2520 => (0, 1, 2, 2), 0x2521 => (0, 2, 2, 1), 0x2522 => (0, 2, 1, 2), 0x2523 => (0, 2, 2, 2),
        0x2524 => (1, 0, 1, 1), 0x2525 => (2, 0, 1, 1), 0x2526 => (1, 0, 2, 1), 0x2527 => (1, 0, 1, 2),
        0x2528 => (1, 0, 2, 2), 0x2529 => (2, 0, 2, 1), 0x252A => (2, 0, 1, 2), 0x252B => (2, 0, 2, 2),
        0x252C => (1, 1, 0, 1), 0x252D => (2, 1, 0, 1), 0x252E => (1, 2, 0, 1), 0x252F => (2, 2, 0, 1),
        0x2530 => (1, 1, 0, 2), 0x2531 => (2, 1, 0, 2), 0x2532 => (1, 2, 0, 2), 0x2533 => (2, 2, 0, 2),
        0x2534 => (1, 1, 1, 0), 0x2535 => (2, 1, 1, 0), 0x2536 => (1, 2, 1, 0), 0x2537 => (2, 2, 1, 0),
        0x2538 => (1, 1, 2, 0), 0x2539 => (2, 1, 2, 0), 0x253A => (1, 2, 2, 0), 0x253B => (2, 2, 2, 0),
        0x253C => (1, 1, 1, 1), 0x253D => (2, 1, 1, 1), 0x253E => (1, 2, 1, 1), 0x253F => (2, 2, 1, 1),
        0x2540 => (1, 1, 2, 1), 0x2541 => (1, 1, 1, 2), 0x2542 => (1, 1, 2, 2), 0x2543 => (2, 1, 2, 1),
        0x2544 => (1, 2, 2, 1), 0x2545 => (2, 1, 1, 2), 0x2546 => (1, 2, 1, 2), 0x2547 => (2, 2, 2, 1),
        0x2548 => (2, 2, 1, 2), 0x2549 => (2, 1, 2, 2), 0x254A => (1, 2, 2, 2), 0x254B => (2, 2, 2, 2),
        // dashed variants rendered as solid lines
        0x254C | 0x2504 | 0x2508 => (1, 1, 0, 0), 0x254D | 0x2505 | 0x2509 => (2, 2, 0, 0),
        0x254E | 0x2506 | 0x250A => (0, 0, 1, 1), 0x254F | 0x2507 | 0x250B => (0, 0, 2, 2),
        0x2550 => (3, 3, 0, 0), 0x2551 => (0, 0, 3, 3),
        0x2552 => (0, 3, 0, 1), 0x2553 => (0, 1, 0, 3), 0x2554 => (0, 3, 0, 3),
        0x2555 => (3, 0, 0, 1), 0x2556 => (1, 0, 0, 3), 0x2557 => (3, 0, 0, 3),
        0x2558 => (0, 3, 1, 0), 0x2559 => (0, 1, 3, 0), 0x255A => (0, 3, 3, 0),
        0x255B => (3, 0, 1, 0), 0x255C => (1, 0, 3, 0), 0x255D => (3, 0, 3, 0),
        0x255E => (0, 3, 1, 1), 0x255F => (0, 1, 3, 3), 0x2560 => (0, 3, 3, 3),
        0x2561 => (3, 0, 1, 1), 0x2562 => (1, 0, 3, 3), 0x2563 => (3, 0, 3, 3),
        0x2564 => (3, 3, 0, 1), 0x2565 => (1, 1, 0, 3), 0x2566 => (3, 3, 0, 3),
        0x2567 => (3, 3, 1, 0), 0x2568 => (1, 1, 3, 0), 0x2569 => (3, 3, 3, 0),
        0x256A => (3, 3, 1, 1), 0x256B => (1, 1, 3, 3), 0x256C => (3, 3, 3, 3),
        // rounded corners: drawn as light corners
        0x256D => (0, 1, 0, 1), 0x256E => (1, 0, 0, 1), 0x256F => (1, 0, 1, 0), 0x2570 => (0, 1, 1, 0),
        0x2574 => (1, 0, 0, 0), 0x2575 => (0, 0, 1, 0), 0x2576 => (0, 1, 0, 0), 0x2577 => (0, 0, 0, 1),
        0x2578 => (2, 0, 0, 0), 0x2579 => (0, 0, 2, 0), 0x257A => (0, 2, 0, 0), 0x257B => (0, 0, 0, 2),
        0x257C => (1, 2, 0, 0), 0x257D => (0, 0, 1, 2), 0x257E => (2, 1, 0, 0), 0x257F => (0, 0, 2, 1),
        _ => return None,
    };

    let light = ((w.min(h) as f32 / 10.0).round() as u32).max(1);
    let heavy = (light * 2).max(light + 1);
    let cx = w / 2;
    let cy = h / 2;
    let mut buf = vec![0u8; (w * h) as usize];
    let mut put = |x0: u32, y0: u32, x1: u32, y1: u32| {
        for y in y0.min(h)..y1.min(h) {
            for x in x0.min(w)..x1.min(w) {
                buf[(y * w + x) as usize] = 255;
            }
        }
    };
    let th = |k: u8| -> u32 { if k == 2 { heavy } else { light } };
    // Extent of the centre joint so that corners and crossings meet without gaps.
    let hv = |a: u8, b: u8| th(a).max(th(b)).max(if a == 3 || b == 3 { light } else { 0 });
    let _ = hv;
    let gap = light + 1; // spacing between the two strokes of a double line

    // Horizontal arms
    for (present, is_left) in [(l, true), (r, false)] {
        if present == 0 {
            continue;
        }
        let (x0, x1) = if is_left { (0, cx + th(r.max(1)).max(th(l)) / 2 + 1) } else { (cx.saturating_sub(th(l.max(1)).max(th(r)) / 2), w) };
        if present == 3 {
            let t = light;
            put(x0, cy.saturating_sub(gap / 2 + t - 1), x1, cy.saturating_sub(gap / 2) + 1);
            put(x0, cy + gap / 2, x1, cy + gap / 2 + t);
        } else {
            let t = th(present);
            put(x0, cy.saturating_sub(t / 2), x1, cy.saturating_sub(t / 2) + t);
        }
    }
    // Vertical arms
    for (present, is_up) in [(u, true), (d, false)] {
        if present == 0 {
            continue;
        }
        let (y0, y1) = if is_up { (0, cy + th(d.max(1)).max(th(u)) / 2 + 1) } else { (cy.saturating_sub(th(u.max(1)).max(th(d)) / 2), h) };
        if present == 3 {
            let t = light;
            put(cx.saturating_sub(gap / 2 + t - 1), y0, cx.saturating_sub(gap / 2) + 1, y1);
            put(cx + gap / 2, y0, cx + gap / 2 + t, y1);
        } else {
            let t = th(present);
            put(cx.saturating_sub(t / 2), y0, cx.saturating_sub(t / 2) + t, y1);
        }
    }
    Some(buf)
}

// ---------------------------------------------------------------------------------------------
// Font loading
// ---------------------------------------------------------------------------------------------

fn load_best_font(
    db: &Database,
    preferences: &[String],
    weight: Weight,
    style: Style,
) -> Option<Font> {
    for family_name in preferences {
        if let Some(font) = load_family_font(db, family_name, weight, style) {
            return Some(font);
        }
    }

    let query = Query {
        families: &[Family::Monospace],
        weight,
        style,
        ..Default::default()
    };
    let id = db.query(&query)?;
    load_face_by_id(db, id)
}

fn load_family_font(
    db: &Database,
    family_name: &str,
    weight: Weight,
    style: Style,
) -> Option<Font> {
    let families = [Family::Name(family_name)];
    let query = Query {
        families: &families,
        weight,
        style,
        ..Default::default()
    };
    let id = db.query(&query)?;
    load_face_by_id(db, id)
}

fn load_face_by_id(db: &Database, id: fontdb::ID) -> Option<Font> {
    let mut loaded: Option<Font> = None;
    db.with_face_data(id, |data, face_index| {
        let settings = FontSettings {
            collection_index: face_index,
            scale: 40.0,
            ..Default::default()
        };
        if let Ok(font) = Font::from_bytes(Arc::from(data), settings) {
            loaded = Some(font);
        }
    });
    loaded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_nerd_font_ranges() {
        assert_eq!(classify('\u{E0B0}'), GlyphClass::Powerline);
        assert_eq!(classify('\u{E0B6}'), GlyphClass::Powerline);
        assert_eq!(classify('\u{F015}'), GlyphClass::Icon);
        assert_eq!(classify('\u{F0001}'), GlyphClass::Icon);
        assert_eq!(classify('\u{2588}'), GlyphClass::Block);
        assert_eq!(classify('a'), GlyphClass::Text);
    }

    #[test]
    fn powerline_triangle_fills_cell_edge() {
        let (w, h) = (9, 18);
        let bm = draw_powerline('\u{E0B0}', w, h, 1).unwrap();
        // Left column is solid at the vertical middle, right column is empty at the top.
        assert_eq!(bm[(h / 2 * w) as usize], 255);
        assert_eq!(bm[(w - 1) as usize], 0);
        // The tip reaches the right edge at mid height.
        assert!(bm[(h / 2 * w + w - 1) as usize] > 100);
        // Left edge is fully covered top to bottom (no seam against the previous segment).
        for y in 0..h {
            assert!(bm[(y * w) as usize] > 0, "row {y} has a seam");
        }
    }

    fn test_engine() -> FontEngine {
        let prefs = vec!["JetBrains Mono".to_string()];
        FontEngine::load(&prefs, 10.0, 1.0).expect("fonts load")
    }

    #[test]
    fn bundled_nerd_symbols_are_found_and_icons_render() {
        let mut fe = test_engine();
        assert!(fe.has_symbol_font(), "Symbols Nerd Font must be discoverable");
        // nf-fa-home, nf-md-git, nf-dev-rust, nf-oct-repo
        for ch in ['\u{F015}', '\u{E725}', '\u{E7A8}', '\u{F401}', '\u{F0E7}'] {
            let g = fe.rasterize(GlyphKey { ch, bold: false, italic: false, cells: 2 }).clone();
            assert!(g.width > 0 && g.height > 0, "icon {:04X} rendered empty", ch as u32);
            assert!(g.bitmap.iter().any(|&v| v > 128), "icon {:04X} has no ink", ch as u32);
            let m = fe.metrics();
            assert!(g.width as f32 <= m.cell_width * 2.0 + 0.5, "icon {:04X} wider than 2 cells", ch as u32);
            assert!(g.height as f32 <= m.cell_height + 0.5, "icon {:04X} taller than a cell", ch as u32);
        }
    }

    #[test]
    fn powerline_glyph_is_exact_cell_size() {
        let mut fe = test_engine();
        let m = fe.metrics();
        let g = fe.rasterize(GlyphKey::new('\u{E0B0}', false, false)).clone();
        assert_eq!(g.width, m.cell_width.round() as u32);
        assert_eq!(g.height, m.cell_height.round() as u32);
        assert_eq!(g.xmin, 0);
        // top of glyph sits at the top of the cell: baseline - height - ymin == 0
        assert_eq!(m.baseline.round() as i32 - g.height as i32 - g.ymin, 0);
    }

    /// Renders the starship prompt from the bug report to a PNG so the result can be inspected.
    /// Run: OPENTTY_RENDER_PNG=/tmp/prompt.png cargo test render_starship_prompt -- --nocapture
    #[test]
    fn render_starship_prompt() {
        let mut fe = test_engine();
        let m = fe.metrics();
        let (cw, chh, base) = (m.cell_width as i32, m.cell_height as i32, m.baseline as i32);
        // " \u{F015} ItzMattew \u{E0B0}\u{E0B0} \u{F489} \u{E0B6} 13:28 \u{E0B4}"
        type Rgb = (u8, u8, u8);
        let text = "\u{E0B6}\u{F015} ItzMattew \u{E0B0} ~ \u{E0B0}\u{E725} main \u{E0B0} 13:28 \u{E0B4}";
        let (orange, blue, grey): (Rgb, Rgb, Rgb) = ((0xe0, 0x5a, 0x10), (0x20, 0x70, 0xa0), (0x40, 0x44, 0x48));
        let segs: Vec<(char, Rgb, Rgb)> = text
            .chars()
            .enumerate()
            .map(|(i, c)| (c, (255, 255, 255), if i < 12 { orange } else if i < 16 { blue } else { grey }))
            .collect();
        let n = segs.len() as i32;
        let (w, h) = ((n + 2) * cw, chh * 2);
        let mut img = vec![(0x23u8, 0x26u8, 0x29u8); (w * h) as usize];
        for (i, (ch, fg, bg)) in segs.iter().enumerate() {
            let x0 = (i as i32 + 1) * cw;
            let y0 = chh / 2;
            let class = classify(*ch);
            let is_pl = class == GlyphClass::Powerline;
            // background of cell (powerline cells use previous segment colour as bg)
            let cell_bg = if is_pl && i > 0 { segs[i - 1].2 } else { *bg };
            for yy in 0..chh {
                for xx in 0..cw {
                    img[((y0 + yy) * w + x0 + xx) as usize] = cell_bg;
                }
            }
            let cells = if class == GlyphClass::Icon && segs.get(i + 1).map(|s| s.0 == ' ').unwrap_or(false) { 2 } else { 1 };
            let g = fe.rasterize(GlyphKey { ch: *ch, bold: false, italic: false, cells }).clone();
            let pl_fg = if is_pl { *bg } else { *fg };
            let gx = x0 + g.xmin;
            let gy = y0 + base - g.height as i32 - g.ymin;
            for yy in 0..g.height as i32 {
                for xx in 0..g.width as i32 {
                    let a = g.bitmap[(yy as u32 * g.width + xx as u32) as usize] as u32;
                    if a == 0 { continue; }
                    let (px, py) = (gx + xx, gy + yy);
                    if px < 0 || py < 0 || px >= w || py >= h { continue; }
                    let dst = &mut img[(py * w + px) as usize];
                    let mix = |d: u8, s: u8| ((d as u32 * (255 - a) + s as u32 * a) / 255) as u8;
                    *dst = (mix(dst.0, pl_fg.0), mix(dst.1, pl_fg.1), mix(dst.2, pl_fg.2));
                }
            }
        }
        if let Ok(path) = std::env::var("OPENTTY_RENDER_PNG") {
            let mut ppm = format!("P6\n{} {}\n255\n", w, h).into_bytes();
            for p in &img { ppm.extend_from_slice(&[p.0, p.1, p.2]); }
            std::fs::write(format!("{path}.ppm"), ppm).unwrap();
        }
    }

    #[test]
    fn full_block_is_solid() {
        let bm = draw_block('\u{2588}', 8, 16).unwrap();
        assert!(bm.iter().all(|&v| v == 255));
    }

    #[test]
    fn box_cross_has_all_arms() {
        let (w, h) = (9, 18);
        let bm = draw_block('\u{253C}', w, h).unwrap();
        assert!(bm[(h / 2 * w) as usize] == 255, "left arm");
        assert!(bm[(h / 2 * w + w - 1) as usize] == 255, "right arm");
        assert!(bm[(w / 2) as usize] == 255, "up arm");
        assert!(bm[((h - 1) * w + w / 2) as usize] == 255, "down arm");
    }
}
