mod config;
mod opener;
mod font;
mod pty;
mod settings;
mod shell;
mod terminal;
mod vulkan;
mod wayland;

use std::time::{Duration, Instant};

use nix::poll::{PollFd, PollFlags, PollTimeout, poll};

use crate::config::Config;
use crate::font::FontEngine;
use crate::pty::Pty;
use crate::terminal::{MouseMode, TerminalState};
use crate::vulkan::VulkanRenderer;
use crate::wayland::clipboard;
use crate::wayland::input::KeyAction;
use crate::wayland::{DropPayload, PointerAction, WaylandApp};

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;

fn compute_grid_dims(
    physical_w: u32,
    physical_h: u32,
    cell_w: f32,
    cell_h: f32,
    padding_px: f32,
    scale_factor: f32,
) -> (u16, u16) {
    let pad = (padding_px * scale_factor).round() * 2.0;
    let avail_w = (physical_w as f32 - pad).max(cell_w);
    let avail_h = (physical_h as f32 - pad).max(cell_h);
    let cols = (avail_w / cell_w).floor().clamp(2.0, 1024.0) as u16;
    let rows = (avail_h / cell_h).floor().clamp(1.0, 512.0) as u16;
    (cols, rows)
}

#[allow(clippy::too_many_arguments)]
fn logical_to_cell(
    logical_x: f64,
    logical_y: f64,
    scale_factor: f32,
    padding_px: f32,
    cell_w: f32,
    cell_h: f32,
    cols: usize,
    rows: usize,
) -> (usize, usize) {
    let pad = (padding_px * scale_factor).round();
    let px = (logical_x as f32) * scale_factor;
    let py = (logical_y as f32) * scale_factor;
    let col = ((px - pad) / cell_w)
        .floor()
        .clamp(0.0, cols.saturating_sub(1) as f32) as usize;
    let row = ((py - pad) / cell_h)
        .floor()
        .clamp(0.0, rows.saturating_sub(1) as f32) as usize;
    (col, row)
}

fn encode_mouse_event(button_code: u8, col: usize, row: usize, pressed: bool, sgr: bool) -> Vec<u8> {
    if sgr {
        let suffix = if pressed { 'M' } else { 'm' };
        format!("\x1b[<{};{};{}{suffix}", button_code, col + 1, row + 1).into_bytes()
    } else {
        let cb = if pressed { button_code } else { 3 };
        let x = (col.min(222) as u8).saturating_add(33);
        let y = (row.min(222) as u8).saturating_add(33);
        vec![0x1B, b'[', b'M', cb.saturating_add(32), x, y]
    }
}

fn compute_auto_font_size_pt(
    physical_w: u32,
    physical_h: u32,
    scale_factor: f32,
    base_width_per_pt: f32,
    base_height_per_pt: f32,
    config: &Config,
) -> f32 {
    let min_pt = config.auto_zoom_min_pt.min(config.auto_zoom_max_pt);
    let max_pt = config.font_size_pt.min(config.auto_zoom_max_pt).max(min_pt);
    if !config.auto_zoom {
        return config.font_size_pt;
    }

    let pad = (config.padding_px * scale_factor).round() * 2.0;
    let avail_w = (physical_w as f32 - pad).max(1.0);
    let avail_h = (physical_h as f32 - pad).max(1.0);

    let width_per_pt = (base_width_per_pt * scale_factor).max(0.1);
    let height_per_pt = (base_height_per_pt * scale_factor).max(0.1);

    let pt_for_cols = avail_w / (width_per_pt * config.auto_zoom_target_cols.max(1) as f32);
    let pt_for_rows = avail_h / (height_per_pt * config.auto_zoom_target_rows.max(1) as f32);

    let raw_pt = max_pt.min(pt_for_cols).min(pt_for_rows).clamp(min_pt, max_pt);
    ((raw_pt * 2.0).floor() / 2.0).clamp(min_pt, max_pt)
}

fn min_timeout(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let mut config = Config::load();
    let mut manual_zoom = false;

    // Load font at 1.0 scale first to determine clean initial logical window dimensions.
    let mut font = FontEngine::load(&config.font_family_preferences, config.font_size_pt, 1.0)?;
    if !font.has_symbol_font() {
        log::warn!(
            "no Nerd Font / Symbols font found: prompt icons (starship, powerlevel10k) will fall back \
             to the text font. Install `ttf-nerd-fonts-symbols-mono` or any *Nerd Font*."
        );
    }
    let base_metrics = font.metrics();
    let base_width_per_pt = base_metrics.cell_width / config.font_size_pt.max(1.0);
    let base_height_per_pt = base_metrics.cell_height / config.font_size_pt.max(1.0);
    let initial_logical_w =
        (base_metrics.cell_width * config.initial_cols as f32 + config.padding_px * 2.0).ceil()
            as u32;
    let initial_logical_h =
        (base_metrics.cell_height * config.initial_rows as f32 + config.padding_px * 2.0).ceil()
            as u32;

    let mut wayland = WaylandApp::connect(
        &config.app_id,
        &config.title,
        initial_logical_w,
        initial_logical_h,
    )?;

    let scale_factor = wayland.state.scale_factor();
    let (mut phys_w, mut phys_h) = wayland.state.physical_size();
    let mut font_size_pt = compute_auto_font_size_pt(
        phys_w,
        phys_h,
        scale_factor,
        base_width_per_pt,
        base_height_per_pt,
        &config,
    );
    font.set_scale(font_size_pt, scale_factor);

    let metrics = font.metrics();
    let (mut cols, mut rows) = compute_grid_dims(
        phys_w,
        phys_h,
        metrics.cell_width,
        metrics.cell_height,
        config.padding_px,
        scale_factor,
    );

    let (wl_display, wl_surface) = wayland.raw_handles();
    let mut renderer = VulkanRenderer::new(wl_display, wl_surface, phys_w, phys_h)?;

    let launch_shell = shell::classify(&config.shell);
    let mut pty = Pty::spawn(
        &config.shell,
        cols,
        rows,
        phys_w.min(u16::MAX as u32) as u16,
        phys_h.min(u16::MAX as u32) as u16,
    )?;

    let mut terminal = TerminalState::new(
        cols as usize,
        rows as usize,
        config.scrollback_lines,
        config.cursor_style,
    );
    terminal.term.apply_features(config.core_features());
    terminal.term.theme_fg = config.default_fg;
    terminal.term.theme_bg = config.default_bg;
    terminal.term.theme_cursor = config.cursor_color;
    terminal.term.set_pixel_size(
        phys_w.min(u16::MAX as u32) as u16,
        phys_h.min(u16::MAX as u32) as u16,
    );
    let mut pty_buf = vec![0u8; 64 * 1024];

    let mut left_mouse_down = false;
    let mut pressed_mouse_btn: Option<u8> = None;
    let mut last_reported_cell: Option<(usize, usize)> = None;
    let mut focused = true;
    let mut cursor_blink_on = true;
    let mut last_blink_toggle = Instant::now();
    let mut pending_font_resize = false;
    let mut settings_ui = settings::SettingsUi::default();
    let mut magic_line = settings::MagicLine::default();
    let mut hover_cell: Option<(usize, usize)> = None;
    let mut ctrl_held = false;

    // Clear initial flags so first frame renders immediately.
    wayland.state.size_changed = false;
    wayland.state.scale_changed = false;
    wayland.state.needs_redraw = true;

    loop {
        if wayland.state.should_close {
            break;
        }
        if pty.is_eof() {
            break;
        }
        if let Ok(Some(_status)) = pty.try_wait() {
            // Child is gone: pull whatever output is still buffered so the last lines are not lost,
            // then render one final frame before leaving.
            drain_pty(&mut pty, &mut terminal, &mut pty_buf)?;
            break;
        }

        // Flush any outbound Wayland requests (e.g. frame callbacks, clipboard, title updates).
        let _ = wayland.connection.flush();

        // Drain any already-queued Wayland events, or prepare to poll both FDs with zero busy-wait.
        if let Some(read_guard) = wayland.event_queue.prepare_read() {
            let mut next_timeout_ms = wayland.state.xkb.next_repeat_timeout_ms();

            if config.cursor_blink
                && focused
                && terminal.term.cursor_visible
                && terminal.term.active_grid().scroll_offset == 0
            {
                let blink_interval = Duration::from_millis(config.cursor_blink_ms);
                let remaining = blink_interval
                    .saturating_sub(last_blink_toggle.elapsed())
                    .as_millis() as u64;
                next_timeout_ms = min_timeout(next_timeout_ms, Some(remaining.max(1)));
            }

            if terminal.term.sync_update
                && let Some(started) = terminal.term.sync_started_at
            {
                let remaining = Duration::from_millis(50)
                    .saturating_sub(started.elapsed())
                    .as_millis() as u64;
                next_timeout_ms = min_timeout(next_timeout_ms, Some(remaining.max(1)));
            }

            let timeout = match next_timeout_ms {
                Some(ms) => PollTimeout::from(ms.min(u16::MAX as u64) as u16),
                None => PollTimeout::NONE,
            };

            let mut pty_watch = PollFlags::POLLIN;
            if pty.has_pending_writes() {
                pty_watch |= PollFlags::POLLOUT;
            }

            let wl_ready;
            let pty_readable;
            let pty_writable;
            {
                let wl_fd = read_guard.connection_fd();
                let pty_fd = pty.as_fd();
                let mut fds = [
                    PollFd::new(wl_fd, PollFlags::POLLIN),
                    PollFd::new(pty_fd, pty_watch),
                ];
                match poll(&mut fds, timeout) {
                    Ok(_) => {
                        wl_ready = fds[0]
                            .revents()
                            .is_some_and(|r| r.contains(PollFlags::POLLIN));
                        pty_readable = fds[1]
                            .revents()
                            .is_some_and(|r| r.intersects(PollFlags::POLLIN | PollFlags::POLLHUP));
                        pty_writable = fds[1]
                            .revents()
                            .is_some_and(|r| r.contains(PollFlags::POLLOUT));
                    }
                    Err(nix::errno::Errno::EINTR) => {
                        wl_ready = false;
                        pty_readable = false;
                        pty_writable = false;
                    }
                    Err(e) => return Err(Box::new(std::io::Error::other(e))),
                }
            }

            if wl_ready {
                let _ = read_guard.read();
            } else {
                drop(read_guard);
            }

            wayland.event_queue.dispatch_pending(&mut wayland.state)?;

            if pty_writable {
                pty.flush_writes()?;
            }
            if pty_readable {
                drain_pty(&mut pty, &mut terminal, &mut pty_buf)?;
            }
        } else {
            wayland.event_queue.dispatch_pending(&mut wayland.state)?;
            if pty.has_pending_writes() {
                pty.flush_writes()?;
            }
            drain_pty(&mut pty, &mut terminal, &mut pty_buf)?;
        }

        // Forward window title updates from OSC 0 / OSC 2 to KWin titlebar.
        if let Some(title) = terminal.term.pending_title.take() {
            wayland.set_title(&title);
        }
        if let Some(clip_text) = terminal.term.pending_clipboard.take() {
            wayland.set_clipboard(&clip_text);
        }
        wayland.state.app_cursor_keys = terminal.term.application_cursor_keys;

        // Focus reporting (?1004).
        if let Some(is_focused) = wayland.state.pending_focus_event.take() {
            focused = is_focused;
            if !focused {
                left_mouse_down = false;
                pressed_mouse_btn = None;
                cursor_blink_on = true;
            } else {
                last_blink_toggle = Instant::now();
            }
            if terminal.term.focus_reporting {
                let seq: &[u8] = if is_focused { b"\x1b[I" } else { b"\x1b[O" };
                let _ = pty.queue_write(seq);
            }
            wayland.state.needs_redraw = true;
        }

        // Handle dropped files, folders, or text from Wayland drag-and-drop.
        for drop in wayland.take_pending_drops(config.shell_quote_dropped_paths) {
            if settings_ui.open {
                continue;
            }
            match drop {
                DropPayload::Paths(paths) => {
                    terminal.term.clear_selection();
                    let _ = pty.queue_write(paths.as_bytes());
                }
                DropPayload::Text(bytes) => {
                    terminal.term.clear_selection();
                    let use_bracketed = config.bracketed_paste && terminal.term.bracketed_paste;
                    let payload = clipboard::normalize_pasted_text(&bytes, use_bracketed);
                    let _ = pty.queue_write(&payload);
                }
            }
            cursor_blink_on = true;
            last_blink_toggle = Instant::now();
        }

        // Handle pointer selection, mouse reporting, and scroll wheel events.
        let pointer_actions: Vec<_> = std::mem::take(&mut wayland.state.pending_pointer_actions);
        if !pointer_actions.is_empty() {
            let current_scale = wayland.state.scale_factor();
            let m = font.metrics();
            let term_cols = terminal.term.cols();
            let term_rows = terminal.term.rows();
            let shift_held = wayland.state.xkb.is_shift_active();
            let ctrl_now = wayland.state.xkb.is_ctrl_active();
            let alt_now = wayland.state.xkb.is_alt_active();
            let forward_mouse =
                terminal.term.mouse_reporting_active() && config.mouse_reporting && !shift_held;

            for ev in pointer_actions {
                match ev {
                    PointerAction::Button {
                        button,
                        pressed,
                        x,
                        y,
                    } => {
                        let (col, row) = logical_to_cell(
                            x,
                            y,
                            current_scale,
                            config.padding_px,
                            m.cell_width,
                            m.cell_height,
                            term_cols,
                            term_rows,
                        );
                        if forward_mouse {
                            let mouse_btn = match button {
                                BTN_LEFT => Some(0u8),
                                BTN_MIDDLE => Some(1u8),
                                BTN_RIGHT => Some(2u8),
                                _ => None,
                            };
                            if let Some(code) = mouse_btn {
                                pressed_mouse_btn = if pressed { Some(code) } else { None };
                                last_reported_cell = Some((col, row));
                                let seq = encode_mouse_event(
                                    code,
                                    col,
                                    row,
                                    pressed,
                                    terminal.term.sgr_mouse,
                                );
                                let _ = pty.queue_write(&seq);
                            }
                        } else if button == BTN_LEFT && settings_ui.open {
                            // clicks do nothing while the settings screen is open
                        } else if button == BTN_LEFT && ctrl_now && !alt_now && config.hyperlinks {
                            if pressed
                                && let Some((uri, _)) =
                                    terminal.term.link_at(col, row, config.detect_plain_urls)
                                && let Err(e) = opener::open_url(&uri)
                            {
                                log::warn!("open link failed: {e}");
                            }
                        } else if button == BTN_LEFT
                            && alt_now
                            && !ctrl_now
                            && !shift_held
                            && config.alt_click_moves_cursor
                        {
                            if pressed {
                                left_mouse_down = false;
                                terminal.term.clear_selection();
                                if let Some(bytes) = terminal.term.alt_click_move_bytes(col, row) {
                                    let _ = pty.queue_write(&bytes);
                                    cursor_blink_on = true;
                                    last_blink_toggle = Instant::now();
                                }
                            }
                        } else if button == BTN_LEFT {
                            if pressed {
                                left_mouse_down = true;
                                terminal.term.start_selection(col, row);
                            } else if left_mouse_down {
                                left_mouse_down = false;
                                terminal.term.update_selection(col, row);
                                terminal.term.finish_selection();
                                if config.copy_on_select
                                    && let Some(text) = terminal
                                        .term
                                        .selected_text(config.strip_trailing_spaces_on_copy)
                                {
                                    wayland.set_clipboard(&text);
                                }
                            }
                        }
                    }
                    PointerAction::Motion { x, y } => {
                        let (col, row) = logical_to_cell(
                            x,
                            y,
                            current_scale,
                            config.padding_px,
                            m.cell_width,
                            m.cell_height,
                            term_cols,
                            term_rows,
                        );
                        if hover_cell != Some((col, row)) {
                            hover_cell = Some((col, row));
                            if ctrl_held {
                                wayland.state.needs_redraw = true;
                            }
                        }
                        if forward_mouse {
                            let should_report = match terminal.term.mouse_mode {
                                MouseMode::AnyEvent => true,
                                MouseMode::ButtonEvent => pressed_mouse_btn.is_some(),
                                _ => false,
                            };
                            if should_report && last_reported_cell != Some((col, row)) {
                                last_reported_cell = Some((col, row));
                                let code = pressed_mouse_btn.unwrap_or(3) + 32;
                                let seq = encode_mouse_event(
                                    code,
                                    col,
                                    row,
                                    true,
                                    terminal.term.sgr_mouse,
                                );
                                let _ = pty.queue_write(&seq);
                            }
                        } else if left_mouse_down {
                            terminal.term.update_selection(col, row);
                        }
                    }
                    PointerAction::Scroll { steps, x, y } => {
                        if settings_ui.open {
                            settings_ui.move_by(-steps);
                            wayland.state.needs_redraw = true;
                        } else if forward_mouse {
                            let (col, row) = logical_to_cell(
                                x,
                                y,
                                current_scale,
                                config.padding_px,
                                m.cell_width,
                                m.cell_height,
                                term_cols,
                                term_rows,
                            );
                            let code = if steps > 0 { 64 } else { 65 };
                            for _ in 0..steps.abs() {
                                let seq = encode_mouse_event(
                                    code,
                                    col,
                                    row,
                                    true,
                                    terminal.term.sgr_mouse,
                                );
                                let _ = pty.queue_write(&seq);
                            }
                        } else if terminal.term.is_alt_screen() && config.alternate_scroll {
                            let seq: &[u8] = if steps > 0 {
                                if terminal.term.application_cursor_keys {
                                    b"\x1bOA"
                                } else {
                                    b"\x1b[A"
                                }
                            } else if terminal.term.application_cursor_keys {
                                b"\x1bOB"
                            } else {
                                b"\x1b[B"
                            };
                            let count = steps.unsigned_abs() * config.scroll_lines_per_step.max(1) as usize;
                            for _ in 0..count {
                                let _ = pty.queue_write(seq);
                            }
                        } else {
                            terminal
                                .term
                                .scroll_view(steps * config.scroll_lines_per_step);
                        }
                    }
                    PointerAction::Leave => {
                        if hover_cell.take().is_some() && ctrl_held {
                            wayland.state.needs_redraw = true;
                        }
                    }
                }
            }
        }

        // Handle keyboard & scroll actions + active key repeat.
        let mut repeat_from_hold = false;
        if let Some(repeat_action) = wayland
            .state
            .xkb
            .poll_repeat(terminal.term.application_cursor_keys)
        {
            wayland.state.pending_key_actions.push(repeat_action);
            repeat_from_hold = true;
        }

        let key_actions: Vec<_> = std::mem::take(&mut wayland.state.pending_key_actions);
        let mut queue: std::collections::VecDeque<KeyAction> = key_actions.into();
        while let Some(action) = queue.pop_front() {
            let mut pending_enter = false;
            match action {
                // The settings screen owns the keyboard while it is open.
                KeyAction::WritePty(bytes) if settings_ui.open => {
                    // Holding Space/Enter must not flip a setting back and forth: ignore auto-repeat
                    // for toggles (navigation keys still repeat).
                    let is_toggle = matches!(bytes.as_slice(), [b' '] | [b'\r']);
                    if !(repeat_from_hold && is_toggle) {
                        let prev_auto_zoom = config.auto_zoom;
                        handle_settings_input(&mut settings_ui, &mut config, &mut terminal.term, &bytes);
                        if !prev_auto_zoom && config.auto_zoom {
                            manual_zoom = false;
                            pending_font_resize = true;
                        }
                    }
                    wayland.state.needs_redraw = true;
                }
                KeyAction::ScrollLines(delta) if settings_ui.open => {
                    settings_ui.move_by(if delta > 0 { -1 } else { 1 });
                    wayland.state.needs_redraw = true;
                }
                KeyAction::Find | KeyAction::FindPrev | KeyAction::Copy | KeyAction::Paste
                    if settings_ui.open => {}
                KeyAction::Find if !config.search_enabled => {}
                KeyAction::WritePty(bytes) if terminal.term.search.active => {
                    handle_search_input(&mut terminal.term, &bytes);
                }
                KeyAction::Find => {
                    if terminal.term.search.active {
                        terminal.term.search_step(true);
                    } else {
                        terminal.term.search.open();
                        terminal.term.search_refresh();
                    }
                }
                KeyAction::FindPrev => {
                    if terminal.term.search.active {
                        terminal.term.search_step(false);
                    } else if settings_ui.open {
                        // ignored while the settings screen is open
                    } else {
                        // Outside search Shift+Enter behaves exactly like Enter (including the
                        // `///OpenTTY-Settings` shortcut).
                        pending_enter = true;
                    }
                }
                KeyAction::WritePty(bytes) => {
                    // Typing `///OpenTTY-Settings` + Enter opens the settings screen (primary screen only,
                    // never inside vim/less/etc.).
                    if terminal.term.is_alt_screen() {
                        magic_line.clear();
                    } else if let settings::MagicResult::Trigger { typed_chars } = magic_line.feed(&bytes) {
                        // Wipe the typed line with the key sequence of the shell actually at the
                        // prompt (a nested `zsh` inside bash is detected too).
                        let kind = pty.foreground_shell().unwrap_or(launch_shell);
                        let _ = pty.queue_write(&kind.erase_typed_line(typed_chars));
                        settings_ui.open();
                        terminal.term.clear_selection();
                        wayland.state.needs_redraw = true;
                        continue;
                    }
                    terminal.term.clear_selection();
                    let _ = pty.queue_write(&bytes);
                    cursor_blink_on = true;
                    last_blink_toggle = Instant::now();
                }
                KeyAction::ScrollLines(delta) => {
                    terminal.term.scroll_view(delta);
                }
                KeyAction::Copy => {
                    if let Some(text) = terminal
                        .term
                        .selected_text(config.strip_trailing_spaces_on_copy)
                    {
                        wayland.set_clipboard(&text);
                    }
                }
                KeyAction::Paste if terminal.term.search.active => {
                    if let Some(text) = wayland.read_clipboard_text() {
                        for c in text.chars().filter(|c| !c.is_control()) {
                            terminal.term.search.push_char(c);
                        }
                        terminal.term.search_refresh();
                    }
                }
                KeyAction::Paste => {
                    if let Some(text) = wayland.read_clipboard_text() {
                        terminal.term.clear_selection();
                        let use_bracketed = config.bracketed_paste && terminal.term.bracketed_paste;
                        let payload =
                            clipboard::normalize_pasted_text(text.as_bytes(), use_bracketed);
                        let _ = pty.queue_write(&payload);
                        cursor_blink_on = true;
                        last_blink_toggle = Instant::now();
                    }
                }
                KeyAction::Zoom(delta) => {
                    manual_zoom = true;
                    let next_pt = (font_size_pt + delta * 0.5).clamp(6.0, 48.0);
                    if (next_pt - font_size_pt).abs() > 0.05 {
                        font_size_pt = next_pt;
                        pending_font_resize = true;
                    }
                }
                KeyAction::ResetZoom => {
                    manual_zoom = false;
                    let target_pt = compute_auto_font_size_pt(
                        phys_w,
                        phys_h,
                        wayland.state.scale_factor(),
                        base_width_per_pt,
                        base_height_per_pt,
                        &config,
                    );
                    if (target_pt - font_size_pt).abs() > 0.05 {
                        font_size_pt = target_pt;
                        pending_font_resize = true;
                    }
                }
            }
            if pending_enter {
                queue.push_front(KeyAction::WritePty(b"\r".to_vec()));
            }
        }

        // Handle fractional scale, auto-zoom, font zoom, or window dimension changes atomically.
        if wayland.state.scale_changed || wayland.state.size_changed || pending_font_resize {
            let new_scale = wayland.state.scale_factor();
            let (new_phys_w, new_phys_h) = wayland.state.physical_size();

            if new_phys_w != phys_w || new_phys_h != phys_h || wayland.state.size_changed {
                phys_w = new_phys_w;
                phys_h = new_phys_h;
                renderer.recreate_swapchain(phys_w, phys_h)?;
                wayland.state.size_changed = false;
            }

            if !manual_zoom && config.auto_zoom {
                let auto_pt = compute_auto_font_size_pt(
                    phys_w,
                    phys_h,
                    new_scale,
                    base_width_per_pt,
                    base_height_per_pt,
                    &config,
                );
                if (auto_pt - font_size_pt).abs() > 0.05 {
                    font_size_pt = auto_pt;
                    pending_font_resize = true;
                }
            }

            if wayland.state.scale_changed || pending_font_resize {
                font.set_scale(font_size_pt, new_scale);
                renderer.clear_atlas();
                wayland.state.scale_changed = false;
                pending_font_resize = false;
            }

            let m = font.metrics();
            let (new_cols, new_rows) = compute_grid_dims(
                phys_w,
                phys_h,
                m.cell_width,
                m.cell_height,
                config.padding_px,
                new_scale,
            );
            if new_cols != cols || new_rows != rows {
                cols = new_cols;
                rows = new_rows;
                terminal.term.resize(cols as usize, rows as usize);
                terminal.term.set_pixel_size(
                    phys_w.min(u16::MAX as u32) as u16,
                    phys_h.min(u16::MAX as u32) as u16,
                );
                if let Err(err) = pty.resize(
                    cols,
                    rows,
                    phys_w.min(u16::MAX as u32) as u16,
                    phys_h.min(u16::MAX as u32) as u16,
                ) {
                    log::warn!("PTY resize failed: {err}");
                } else {
                    log::info!("PTY resized to {cols}x{rows} ({phys_w}x{phys_h} px)");
                }
            } else {
                terminal.term.set_pixel_size(
                    phys_w.min(u16::MAX as u32) as u16,
                    phys_h.min(u16::MAX as u32) as u16,
                );
            }
            wayland.state.needs_redraw = true;
        }

        if terminal.term.sync_timed_out() {
            wayland.state.needs_redraw = true;
        }

        if config.cursor_blink
            && focused
            && terminal.term.cursor_visible
            && terminal.term.active_grid().scroll_offset == 0
            && last_blink_toggle.elapsed() >= Duration::from_millis(config.cursor_blink_ms)
        {
            cursor_blink_on = !cursor_blink_on;
            last_blink_toggle = Instant::now();
            wayland.state.needs_redraw = true;
        }

        let cursor_blink_visible = !config.cursor_blink || !focused || cursor_blink_on;

        // Ctrl+hover underlines the link under the pointer.
        let ctrl_now = wayland.state.xkb.is_ctrl_active();
        if ctrl_now != ctrl_held {
            ctrl_held = ctrl_now;
            wayland.state.needs_redraw = true;
        }
        let mut overlay = vulkan::Overlay::default();
        if ctrl_held
            && config.hyperlinks
            && !settings_ui.open
            && let Some((col, row)) = hover_cell
            && let Some((_, span)) = terminal.term.link_at(col, row, config.detect_plain_urls)
        {
            overlay.hover_link = Some((span.row, span.start_col, span.end_col));
        }
        if settings_ui.open {
            overlay.panel = Some(build_settings_panel(&mut settings_ui, &config, terminal.term.rows()));
        }

        // Frame-callback driven Vulkan rendering: only draw when dirty, compositor ready, and not inside ?2026 sync block.
        let dirty = wayland.state.needs_redraw || terminal.term.dirty;
        if dirty && !wayland.state.frame_pending && !terminal.term.sync_update {
            let current_scale = wayland.state.scale_factor();
            let suboptimal = renderer.render_and_present(
                &terminal.term,
                &mut font,
                &config,
                current_scale,
                cursor_blink_visible,
                &overlay,
                || wayland.prepare_frame_commit(),
            )?;

            if suboptimal {
                let (pw, ph) = wayland.state.physical_size();
                renderer.recreate_swapchain(pw, ph)?;
                wayland.state.needs_redraw = true;
            } else if renderer.glyphs_dropped() {
                // Some glyphs did not fit the upload buffer this frame; draw again to fill them in.
                wayland.state.needs_redraw = true;
            } else {
                wayland.state.needs_redraw = false;
                terminal.term.dirty = false;
            }
        }
    }

    Ok(())
}

/// Keyboard handling while the settings screen is open.
fn handle_settings_input(
    ui: &mut settings::SettingsUi,
    config: &mut Config,
    term: &mut crate::terminal::Terminal,
    bytes: &[u8],
) {
    match bytes {
        [0x1B] | [b'q'] => ui.close(),
        [0x1B, b'[', b'A'] | [0x1B, b'O', b'A'] | [b'k'] => ui.move_by(-1),
        [0x1B, b'[', b'B'] | [0x1B, b'O', b'B'] | [b'j'] => ui.move_by(1),
        [0x1B, b'[', b'H'] | [0x1B, b'O', b'H'] => ui.selected = 0,
        [0x1B, b'[', b'F'] | [0x1B, b'O', b'F'] => ui.selected = settings::ITEMS.len() - 1,
        [b' '] | [b'\r'] => {
            let item = ui.toggle(config);
            term.apply_features(config.core_features());
            ui.status = match save_setting(item.key, (item.get)(config)) {
                Ok(()) => format!("{} = {} (saved)", item.key, (item.get)(config)),
                Err(e) => format!("changed for this session only: {e}"),
            };
        }
        _ => {}
    }
    term.dirty = true;
}

/// Persists one toggle into the user's config file, keeping comments and other keys.
fn save_setting(key: &str, value: bool) -> Result<(), String> {
    let path = config::config_file_path().ok_or("no config directory")?;
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let updated = settings::upsert_bool_keys(&existing, &[(key, value)]);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    // Write to a temp file and rename, so a crash never leaves a half-written config.
    let tmp = path.with_extension("conf.tmp");
    std::fs::write(&tmp, updated).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

fn build_settings_panel(ui: &mut settings::SettingsUi, config: &Config, rows: usize) -> vulkan::Panel {
    // title + footer + status take 3 rows; the rest shows items.
    let visible = rows.saturating_sub(3).clamp(1, settings::ITEMS.len());
    ui.ensure_visible(visible);
    let mut lines = Vec::with_capacity(visible);
    for (i, item) in settings::ITEMS.iter().enumerate().skip(ui.scroll).take(visible) {
        let on = (item.get)(config);
        let mark = if on { "[x]" } else { "[ ]" };
        lines.push((
            format!(" {mark} {:<30} {}", item.label, item.help),
            i == ui.selected,
            false,
        ));
    }
    let more = if settings::ITEMS.len() > visible {
        format!("  ({}/{})", ui.selected + 1, settings::ITEMS.len())
    } else {
        String::new()
    };
    let footer = if ui.status.is_empty() {
        format!("Up/Down move, Space/Enter toggle, Esc close{more}")
    } else {
        format!("{}{more}", ui.status)
    };
    vulkan::Panel {
        title: "OpenTTY Settings".to_string(),
        lines,
        footer,
    }
}

/// Routes keyboard bytes into the search bar while it is open.
fn handle_search_input(term: &mut crate::terminal::Terminal, bytes: &[u8]) {
    match bytes {
        [0x1B] => term.search.close(),
        [b'\r'] => term.search_step(true),
        [0x7F] | [0x08] => {
            term.search.backspace();
            term.search_refresh();
        }
        [0x1B, 0x7F] | [0x1B, 0x08] | [0x17] => {
            term.search.backspace_word();
            term.search_refresh();
        }
        // ignore escape sequences (arrows, function keys) and other control input
        b if b.first() == Some(&0x1B) => {}
        b => {
            if let Ok(text) = std::str::from_utf8(b) {
                for c in text.chars() {
                    term.search.push_char(c);
                }
                term.search_refresh();
            }
        }
    }
    term.dirty = true;
}

fn drain_pty(
    pty: &mut Pty,
    terminal: &mut TerminalState,
    buf: &mut [u8],
) -> Result<(), Box<dyn std::error::Error>> {
    // Coalesce burst PTY output up to 512 KiB per tick to keep frame latency tight.
    let mut total = 0usize;
    while total < 512 * 1024 {
        let n = pty.read_nonblocking(buf)?;
        if n == 0 {
            break;
        }
        terminal.feed_bytes(&buf[..n]);
        total += n;
    }

    if !terminal.term.pty_replies.is_empty() {
        let replies: Vec<u8> = std::mem::take(&mut terminal.term.pty_replies);
        let _ = pty.queue_write(&replies);
    }

    Ok(())
}

#[cfg(test)]
mod settings_flow_tests {
    use super::*;
    use crate::terminal::grid::CursorStyle;

    fn term() -> crate::terminal::TerminalState {
        crate::terminal::TerminalState::new(80, 24, 100, CursorStyle::Block)
    }

    /// One sequential test: it changes XDG_CONFIG_HOME, which is process-global.
    #[test]
    fn settings_screen_end_to_end() {
        let dir = std::env::temp_dir().join(format!("opentty-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // SAFETY: only this test touches the environment, and it runs the whole flow itself.
        unsafe { std::env::set_var("XDG_CONFIG_HOME", &dir) };
        let conf = dir.join("opentty").join("opentty.conf");

        let mut config = Config::default();
        let mut ts = term();
        let mut ui = settings::SettingsUi::default();
        ui.open();
        assert!(ui.open);

        // first item is hyperlinks: toggle it off with Space
        assert_eq!(settings::ITEMS[0].key, "hyperlinks");
        handle_settings_input(&mut ui, &mut config, &mut ts.term, b" ");
        assert!(!config.hyperlinks);
        assert!(!ts.term.features.hyperlinks, "core feature must follow immediately");
        let saved = std::fs::read_to_string(&conf).unwrap();
        assert!(saved.contains("hyperlinks = false"), "{saved}");
        assert!(ui.status.contains("saved"), "{}", ui.status);

        // navigate down with the arrow key and toggle with Enter
        handle_settings_input(&mut ui, &mut config, &mut ts.term, b"\x1b[B");
        assert_eq!(ui.selected, 1);
        let key1 = settings::ITEMS[1].key;
        let before = (settings::ITEMS[1].get)(&config);
        handle_settings_input(&mut ui, &mut config, &mut ts.term, b"\r");
        assert_eq!((settings::ITEMS[1].get)(&config), !before);

        // wrap around upwards, and vi keys
        handle_settings_input(&mut ui, &mut config, &mut ts.term, b"k");
        handle_settings_input(&mut ui, &mut config, &mut ts.term, b"k");
        assert_eq!(ui.selected, settings::ITEMS.len() - 1);
        handle_settings_input(&mut ui, &mut config, &mut ts.term, b"j");
        assert_eq!(ui.selected, 0);

        // unknown keys change nothing
        let snapshot = format!("{config:?}");
        handle_settings_input(&mut ui, &mut config, &mut ts.term, b"x");
        handle_settings_input(&mut ui, &mut config, &mut ts.term, b"\x1b[Z");
        assert_eq!(snapshot, format!("{config:?}"));
        assert!(ui.open);

        // reloading the config file reproduces the toggles (round trip through the real parser)
        let reloaded = Config::load();
        assert!(!reloaded.hyperlinks);
        assert_eq!((settings::ITEMS[1].get)(&reloaded), !before, "{key1}");

        // Esc and q close
        handle_settings_input(&mut ui, &mut config, &mut ts.term, b"\x1b");
        assert!(!ui.open);
        ui.open();
        handle_settings_input(&mut ui, &mut config, &mut ts.term, b"q");
        assert!(!ui.open);

        // existing user config content survives a save
        std::fs::write(&conf, "# mine\nshell = /bin/zsh\nfont_size_pt = 12 # big\n").unwrap();
        save_setting("search", false).unwrap();
        let text = std::fs::read_to_string(&conf).unwrap();
        assert!(text.contains("# mine") && text.contains("shell = /bin/zsh") && text.contains("font_size_pt = 12 # big"));
        assert!(text.contains("search = false"));
        assert!(!conf.with_extension("conf.tmp").exists(), "temp file left behind");

        // panel rendering data is sane for tiny and large terminals
        for rows in [1usize, 3, 5, 24, 80] {
            let mut ui = settings::SettingsUi::default();
            ui.open();
            ui.selected = settings::ITEMS.len() - 1;
            let panel = build_settings_panel(&mut ui, &config, rows);
            assert!(!panel.lines.is_empty());
            assert!(panel.lines.iter().any(|l| l.1), "selected row must be visible at rows={rows}");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
