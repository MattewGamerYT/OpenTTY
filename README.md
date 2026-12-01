# OpenTTY

GPU-accelerated terminal emulator in Rust (edition 2024) targeting native Wayland (KDE Plasma / KWin) and Vulkan on CachyOS (`x86_64`).

## Architecture

- **Wayland (`src/wayland/`)**: Native `wayland-client` with `xdg_wm_base`, `zxdg_decoration_manager_v1` (KWin Breeze server-side decorations), `wp_fractional_scale_manager_v1`, `wp_viewporter`, `wl_surface::frame` callbacks, `wl_data_device` clipboard & drag-and-drop, and `xkbcommon` keyboard handling. Zero X11, zero OpenGL.
- **Vulkan (`src/vulkan/`)**: Direct `ash` Vulkan renderer preferring `MAILBOX` present mode, single-draw-call instanced rendering (`vkCmdDraw(6, cell_count, 0, 0)`), and a dynamic `R8_UNORM` glyph atlas.
- **Terminal & PTY (`src/terminal/`, `src/pty.rs`)**: Non-blocking PTY launching `/usr/bin/fish` with `TERM=xterm-256color`, `COLORTERM=truecolor`, `SIGWINCH` resize via `TIOCSWINSZ`, reflowable scrollback, alternate screen, SGR/X10 mouse reporting, focus reporting (`?1004`), synchronized output (`?2026`), OSC 52 clipboard, and `vte` ANSI/CSI/OSC parsing.

## Shortcuts & Mouse

- **`Ctrl+Shift+C`**: Copy active mouse selection (drag, double-click word, triple-click logical line) to the Wayland clipboard.
- **`Ctrl+Shift+V`**: Paste clipboard text cleanly (honoring bracketed paste `\x1b[200~...\x1b[201~`).
- **Drag & Drop**: Drop files or folders into the terminal to insert shell-quoted filesystem paths, or drop selected text directly.
- **`Ctrl++` / `Ctrl+-` / `Ctrl+0`**: Zoom font size in, out, or reset at runtime.
- **`Shift+PageUp` / `Shift+PageDown`** or **Mouse Wheel**: Scroll scrollback (or hold `Shift` while clicking/selecting to bypass TUI mouse reporting).

## Configuration (`~/.config/opentty/opentty.conf`)

Optional `key = value` overrides (also respects `$XDG_CONFIG_HOME/opentty/opentty.conf`):

```ini
font_family = JetBrains Mono
font_size_pt = 10.0
auto_zoom = true
auto_zoom_min_pt = 7.5
auto_zoom_max_pt = 10.5
auto_zoom_target_cols = 110
auto_zoom_target_rows = 32
padding_px = 8
scrollback_lines = 10000
scroll_lines_per_step = 3
cursor_style = block        # block | beam | underline
cursor_blink = false
cursor_blink_ms = 530
copy_on_select = false
strip_trailing_spaces_on_copy = true
bracketed_paste = true
shell_quote_dropped_paths = true
mouse_reporting = true
alternate_scroll = true
default_fg = #FCFCFC
default_bg = #232629
cursor_color = #EFF0F1
selection_fg = #FCFCFC
selection_bg = #2D5F85
```

## Prerequisites (CachyOS / Arch Linux)

```bash
sudo pacman -S rustup vulkan-icd-loader wayland libxkbcommon
```

## Build & Run

```bash
cargo run --release
```
-----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------

## What is new in V0.6

## ⚡ Headline Performance Benchmarks

| Metric | Before (v0.5) | After (v0.6.0) | Improvement |
| :--- | :---: | :---: | :---: |
| **Cell Size** | 16 B | **4 B** | **4× smaller** |
| **100k Scrollback Lines (RAM)** | ~63 MB | **16.7 MB** | **~3.8× less RAM** |
| **Writing Cells (No Scrolling)** | 269 MB/s | **1,142 MB/s** | **4.2× faster** |
| **Plain Text Throughput** | 205 MB/s | **917 MB/s** | **4.5× faster** |
| **SGR TrueColor Throughput** | 129 MB/s | **209 MB/s** | **+62% faster** |
| **TUI Cursor + Erase** | 141 MB/s | **308 MB/s** | **2.2× faster** |
| **Unicode / Wide-Glyph Mix** | 128 MB/s | **171 MB/s** | **+34% faster** |
| **OSC 8 Hyperlinks** | 91 MB/s | **106 MB/s** | **+16% faster** |
| **40 Reflow Resizes** | 62.6 ms | **44.5 ms** | **~29% faster** |

## 🛠️ What's New & Improved

### 1. 4-Byte Packed Cell Architecture
* **Ultra-Compact `u32` Cells:** Each terminal cell now fits in a single **4-byte** integer packing the glyph codepoint, wide-glyph flags, and a 9-bit `style_id`.
* **Shared Style Table with Auto-Compaction:** Full 24-bit TrueColor, text attributes, and OSC 8 hyperlink IDs live in a deduplicated shared side-table that automatically compacts when full—giving you full feature richness without bloating per-cell memory.

### 2. Chunked Compact Scrollback
* Replaced per-row heap allocations with contiguous back-to-back memory chunks, drastically improving CPU cache locality and cutting 100,000 lines of scrollback down to just **16.7 MB**.

### 3. Vectorized Input Fast-Path
* Contiguous printable ASCII and valid UTF-8 runs bypass the state-machine escape parser entirely and are written in bulk.
* Complete escape sequences are fed in single calls, pushing non-scrolling cell writes past **1.14 GB/s**.

### 4. Sub-Frame International Search Engine & Bug Fixes
Every search keystroke across **100,000 lines** now completes well under a single **60 Hz frame (16.7 ms)**:
* **`1` (300k hits):** `21.6 ms` → **`12.4 ms`**
* **`10` (100k hits):** `18.3 ms` → **`7.2 ms`**
* **`log line 5` (10k hits):** `17.9 ms` → **`6.9 ms`**
* **`zzzz` (0 hits):** `16.1 ms` → **`5.6 ms`**

**Search accuracy fixes (verified against 300 randomized brute-force screens):**
* **Soft-Wrap Matching:** Words broken across the right margin now match and highlight properly across wrapped lines.
* **Unicode Combining & Accent Equivalence:** `cafe`, `café`, and `e` + combining accent all match seamlessly.
* **Full International Case-Folding:** Fixed case-insensitive matching for scripts like Turkish (`İstanbul` ↔ `istanbul`) and Greek (`ΣΑΣ` ↔ `σας`).

### 5. Built-In Interactive Settings (`///OpenTTY-Settings`)
* Type `///OpenTTY-Settings` directly at any shell prompt and press **Enter** to open OpenTTY's native TUI configuration menu.
* Toggle **16 built-in features** (OSC 8 hyperlinks, search options, rendering/performance toggles, and more) on the fly and save your configuration persistently.

### 6. Stability & Hardening
* **176/176 automated tests passing** from a clean build, covering VT parsing, cell packing, reflow, OSC 8 links, search edge cases, and Vulkan/Wayland rendering.
