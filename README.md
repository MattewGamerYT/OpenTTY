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

## Scripts

| Script | What it does |
| :--- | :--- |
| `./build.sh` | optimized release binary (`target/release/opentty`) |
| `./run.sh` | build and run |
| `./test.sh [--bench]` | 198 tests, optionally the benchmarks |
| `./build-appimage.sh` | `OpenTTY-0.8.0-x86_64.AppImage` (about 2.3 MB, icon and fonts bundled) |

## Measured on the test machine (2 vCPU sandbox; multiply by ~2.6 for a modern desktop, v0.6.0 -> v0.8.0)

| Metric | v0.6.0 | v0.8.0 | Desktop estimate |
| :--- | :---: | :---: | :---: |
| 100k scrollback lines (RSS) | 16.6 MB | **5.4 MB** (1 byte/cell archive + 8 byte/row index) | 5.4 MB |
| Writing cells (no scrolling) | 1,142 MB/s | **6,356 MB/s** | **~16 GB/s** |
| Plain text, no scroll | 917 MB/s | **3,308 MB/s** | **~8.6 GB/s** |
| Plain text, scrolling | 838 MB/s | **991 MB/s** (rows are compressed as they scroll off) | ~2.6 GB/s |
| SGR truecolor | 209 MB/s | **216 MB/s** | **~560 MB/s** |
| TUI cursor + erase | 308 MB/s | **375 MB/s** | **~975 MB/s** |
| Unicode / wide mix | 171 MB/s | **90 MB/s** | **~234 MB/s** |
| OSC 8 hyperlinks | 106 MB/s | **135 MB/s** | **~350 MB/s** |
| 40 reflow resizes (100k lines) | 44.5 ms | **6.5 ms** | **~2.5 ms** |
| AppImage | 5.2 MB | **2.3 MB** | 2.3 MB |

The live grid still uses a 4-byte cell; archived scrollback is compressed to ~1 byte per cell.

## Build the AppImage

```bash
./build-appimage.sh          # -> OpenTTY-0.8.0-x86_64.AppImage (fonts + icon bundled)
chmod +x OpenTTY-0.8.0-x86_64.AppImage && ./OpenTTY-0.8.0-x86_64.AppImage
```

## Icons / Starship / Powerlevel10k (Nerd Font glyphs)

OpenTTY bundles *JetBrains Mono* and *Symbols Nerd Font Mono*, so Starship icons and Powerline
separators work with no setup. Powerline separators (U+E0B0..E0BF), box drawing and block elements
are drawn by OpenTTY itself so they always fill the cell exactly. Icons are scaled to the cell and may
use the next cell when it is empty (like Konsole). If you prefer your own patched font set
`font_family = JetBrainsMono Nerd Font Mono` in `opentty.conf`; any installed `*Nerd Font*` is used
automatically for icons. Extra font folder: `OPENTTY_FONT_DIR=/path`.
-----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------

## What is new in V0.8.0

### 1. Compressed scrollback: ~1 byte per cell
Rows that scroll off are encoded into an op-code byte stream (printable byte = one cell; style
changes, wide glyphs and space runs are op codes) stored in 256 KiB chunks. 100,000 lines of
190-character text now fit in **5.4 MB** of RSS including the 8-byte-per-row index (v0.6.0: 16.6 MB).
A row is **pure** when its stream is plain printable bytes in the default style — for those, one
byte *is* one cell, which is what makes the reflow fast path below possible.

### 2. Zero-copy reflow resizes (44.5 ms -> 2.5 ms desktop)
Resizing no longer decodes and re-encodes history. Standalone rows that fit, and soft-wrapped
chains of pure rows (contiguous bytes inside a chunk), are re-emitted by **moving whole chunks**
and writing only new 8-byte index entries that point into the moved bytes. Wrapped chains are
resplit by slicing the byte stream at the new column width. Only rows that genuinely change
(styled content, non-contiguous chains, the cursor's neighbourhood) are decoded.

### 3. SIMD fast paths (AVX2 / SSE4.1, runtime-detected)
Cell writes, plain-run scanning, ASCII narrowing (encode) and widening (decode) are explicit
intrinsics with a scalar fallback, so terminal throughput scales with the CPU instead of the
parser: bulk ASCII feed exceeds **3.3 GB/s** on a 2-vCPU sandbox, raw cell writes **6.4 GB/s**.

### 4. Parser fast paths + blank-tail hints
Printable-ASCII runs bypass the `vte` state machine entirely; common CSI sequences (SGR, CUP,
EL/ED/ECH, ICH/DCH, IL/DL, scrolls) and OSC 8 hyperlinks are parsed inline. Each row keeps a
*blank-tail hint* so TUI redraws skip erasing blank cells, and a full-screen scroll is O(1)
(ring-buffer pop/push).

### 5. Stability
- 198 tests, including randomized differential tests that replay the same byte streams through
  the fast paths and a reference `vte` parser and require identical grids.
- Fixed: DEL (0x7F) rendering as a glyph, OSC 8 links lost across screen switches and reflow,
  escape-partial panic on short `ESC ] 8` fragments, blank-hint miscounts after pen-coloured
  erases and scrolls, wide-glyph corruption at run boundaries.

