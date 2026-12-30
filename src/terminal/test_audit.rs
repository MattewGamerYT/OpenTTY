use super::*;
use crate::terminal::grid::CursorStyle;

fn t(cols: usize, rows: usize) -> TerminalState {
    TerminalState::new(cols, rows, 100, CursorStyle::Block)
}
fn row_text(ts: &TerminalState, r: usize) -> String {
    ts.term.visible_row(r).unwrap().cells.iter().filter(|c| !c.wide_spacer()).map(|c| c.ch()).collect::<String>().trim_end().to_string()
}

/// Style (colours, attributes, link) of a cell, resolved through the active grid's style table.
fn st(ts: &TerminalState, cell: crate::terminal::cell::Cell) -> crate::terminal::cell::Style {
    ts.term.active_grid().style_of(cell)
}

#[test]
fn basic_print_and_wrap() {
    let mut ts = t(5, 3);
    ts.feed_bytes(b"abcdefg");
    assert_eq!(row_text(&ts, 0), "abcde");
    assert_eq!(row_text(&ts, 1), "fg");
}

#[test]
fn ich_at_cursor_beyond_bounds_does_not_panic() {
    let mut ts = t(10, 3);
    ts.feed_bytes(b"\x1b[999@\x1b[999P\x1b[999X\x1b[999L\x1b[999M");
}

#[test]
fn huge_params_do_not_panic() {
    let mut ts = t(10, 3);
    ts.feed_bytes(b"\x1b[99999999999A\x1b[65535;65535H\x1b[999999b\x1b[999999S\x1b[999999T");
}

#[test]
fn decstbm_then_resize_ok() {
    let mut ts = t(10, 5);
    ts.feed_bytes(b"\x1b[2;4r");
    ts.term.resize(20, 3);
    ts.feed_bytes(b"\n\n\n\n\n");
}

#[test]
fn alt_screen_resize_then_write() {
    let mut ts = t(10, 5);
    ts.feed_bytes(b"\x1b[?1049h");
    ts.term.resize(4, 2);
    ts.feed_bytes(b"hello world\r\n\r\n\r\n");
    ts.feed_bytes(b"\x1b[?1049l");
}

#[test]
fn resize_while_scrolled_back_and_selection() {
    let mut ts = t(10, 3);
    for i in 0..30 { ts.feed_bytes(format!("line{i}\r\n").as_bytes()); }
    ts.term.scroll_view(10);
    ts.term.start_selection(1, 1);
    ts.term.update_selection(5, 2);
    ts.term.resize(3, 2);
    ts.term.resize(40, 10);
    let _ = ts.term.selected_text(true);
}

#[test]
fn tab_after_last_col() {
    let mut ts = t(10, 2);
    ts.feed_bytes(b"\t\t\tX");
}

#[test]
fn wide_char_takes_two_cells() {
    let mut ts = t(10, 2);
    ts.feed_bytes("日本".as_bytes());
    // correct terminals: cursor at col 4 after two wide chars
    assert_eq!(ts.term.active_grid().cursor.col, 4, "wide chars should advance 2 columns");
}

#[test]
fn combining_char_does_not_advance() {
    let mut ts = t(10, 2);
    ts.feed_bytes("e\u{0301}x".as_bytes());
    assert_eq!(ts.term.active_grid().cursor.col, 2, "combining mark must not take a cell");
}

#[test]
fn sgr_colon_truecolor_and_semicolon() {
    let mut ts = t(10, 2);
    ts.feed_bytes(b"\x1b[38;2;1;2;3mA\x1b[38:2::4:5:6mB\x1b[48;5;200mC");
    let r = ts.term.visible_row(0).unwrap();
    assert_eq!(st(&ts, r.cells[0]).fg, crate::terminal::color::Color::Rgb(1,2,3));
    assert_eq!(st(&ts, r.cells[1]).fg, crate::terminal::color::Color::Rgb(4,5,6));
    assert_eq!(st(&ts, r.cells[2]).bg, crate::terminal::color::Color::Indexed(200));
}

#[test]
fn sgr_256_overflow_wraps_silently() {
    let mut ts = t(10, 2);
    ts.feed_bytes(b"\x1b[38;5;300mA");
    // 300 as u8 = 44; should be rejected / ignored rather than silently wrapped
    let r = ts.term.visible_row(0).unwrap();
    assert_ne!(st(&ts, r.cells[0]).fg, crate::terminal::color::Color::Indexed(44), "out-of-range color index wrapped");
}

#[test]
fn reset_clears_pending_replies_and_modes() {
    let mut ts = t(10, 2);
    ts.feed_bytes(b"\x1b[?2004h\x1bc");
    assert!(!ts.term.bracketed_paste);
}

#[test]
fn cursor_visibility_survives_alt_screen_swap() {
    let mut ts = t(10, 2);
    ts.feed_bytes(b"\x1b[?25l\x1b[?1049h\x1b[?1049l");
    // cursor hidden on primary before swap should still be hidden (per-terminal mode, not per-grid)
    assert!(!ts.term.cursor_visible);
}

#[test]
fn cursor_hide_applies_across_alt_screen() {
    let mut ts = t(10, 2);
    ts.feed_bytes(b"\x1b[?1049h\x1b[?25l\x1b[?1049l");
    // vim hides cursor in alt, exits alt: DECTCEM is global, so cursor stays hidden in xterm
    assert!(!ts.term.cursor_visible);
}

#[test]
fn osc_title_bel_and_st() {
    let mut ts = t(10, 2);
    ts.feed_bytes(b"\x1b]0;hello\x07");
    assert_eq!(ts.term.pending_title.as_deref(), Some("hello"));
}

#[test]
fn erase_display_below_with_full_width() {
    let mut ts = t(5, 3);
    ts.feed_bytes(b"aaaaa\r\nbbbbb\r\nccccc\x1b[2;3H\x1b[J");
    assert_eq!(row_text(&ts, 1), "bb");
    assert_eq!(row_text(&ts, 2), "");
}

#[test]
fn csi_s_with_decslrm_conflict_ok() {
    let mut ts = t(10, 2);
    ts.feed_bytes(b"\x1b[s\x1b[u");
}

#[test]
fn ht_tab_stops_ok() {
    let mut ts = t(20, 2);
    ts.feed_bytes(b"a\tb");
    assert_eq!(ts.term.active_grid().cursor.col, 9);
}

#[test]
fn da1_reply_present() {
    let mut ts = t(10, 2);
    ts.feed_bytes(b"\x1b[c");
    assert!(!ts.term.pty_replies.is_empty());
}

#[test]
fn scroll_region_linefeed_below_region() {
    let mut ts = t(10, 6);
    ts.feed_bytes(b"\x1b[2;4r\x1b[6;1Hx\n\n");
}

#[test]
fn reflow_cursor_and_content_roundtrip() {
    let mut ts = t(10, 4);
    ts.feed_bytes(b"0123456789abcdef\r\nzz");
    ts.term.resize(5, 4);
    ts.term.resize(10, 4);
    assert_eq!(row_text(&ts, 0), "0123456789");
}

#[test]
fn many_resizes_never_panic() {
    let mut ts = t(10, 4);
    for i in 0..500 {
        for j in 0..20 { ts.feed_bytes(format!("x{i}{j} ").as_bytes()); }
        let c = (i * 7) % 60 + 1; let r = (i * 3) % 30 + 1;
        ts.term.resize(c, r);
        ts.feed_bytes(b"\r\n\x1b[2L\x1b[3M\x1b[5@\x1b[5P");
    }
}

#[test]
fn osc52_valid_huge_payload_bounded() {
    let mut ts = t(10, 2);
    let mut v = b"\x1b]52;c;".to_vec();
    v.extend(std::iter::repeat_n(b'A', 8 * 1024 * 1024));
    v.push(7);
    ts.feed_bytes(&v);
    let len = ts.term.pending_clipboard.as_ref().map(|s| s.len()).unwrap_or(0);
    eprintln!("OSC52 accepted bytes: {len}");
    assert!(len < 1024 * 1024, "OSC52 unbounded: {len} bytes accepted");
}

#[test]
fn osc52_can_be_set_without_user_gesture_note() {
    // informational: any program in the terminal can overwrite the clipboard
    let mut ts = t(10, 2);
    ts.feed_bytes(b"\x1b]52;c;aGVsbG8=\x07");
    assert_eq!(ts.term.pending_clipboard.as_deref(), Some("hello"));
}

#[test]
fn paste_strips_control_chars_when_not_bracketed() {
    let out = crate::wayland::clipboard::normalize_pasted_text(b"ls\x1b[2J\x03rm -rf ~\n", false);
    assert!(!out.contains(&0x1b), "raw ESC leaks into PTY on unbracketed paste");
}

#[test]
fn paste_strips_end_marker_in_bracketed() {
    let out = crate::wayland::clipboard::normalize_pasted_text(b"x\x1b[201~rm -rf ~", true);
    let s = String::from_utf8_lossy(&out);
    assert_eq!(s.matches("\x1b[201~").count(), 1);
}

#[test]
fn uri_percent_decode_trailing() {
    let s = crate::wayland::clipboard::parse_uri_list_for_terminal(b"file:///tmp/a%41", false);
    assert_eq!(s, "/tmp/aA");
}

#[test]
fn uri_list_basic_quoting() {
    let s = crate::wayland::clipboard::parse_uri_list_for_terminal(b"file:///tmp/my%20file's.txt\r\n", true);
    assert_eq!(s, "'/tmp/my file'\\''s.txt'");
}

#[test]
fn shell_quote_control_and_newline() {
    let q = crate::wayland::clipboard::shell_quote_arg("a\nb");
    assert_eq!(q, "'a\nb'");
}

#[test]
fn base64_garbage_in_middle_rejected_and_padding() {
    assert_eq!(crate::wayland::clipboard::decode_base64(b"aGk="), Some(b"hi".to_vec()));
    assert_eq!(crate::wayland::clipboard::decode_base64(b"aGk"), Some(b"hi".to_vec()));
    assert_eq!(crate::wayland::clipboard::decode_base64(b"a!k="), None);
}

#[test]
fn custom_tab_stops_hts_tbc_cbt() {
    let mut ts = t(40, 2);
    ts.feed_bytes(b"\x1b[3g\x1b[1;6H\x1bH\x1b[1;1H\tX");
    assert_eq!(ts.term.active_grid().cursor.col, 6);
    ts.feed_bytes(b"\x1b[Z");
    assert_eq!(ts.term.active_grid().cursor.col, 5, "CBT lands on the HTS stop");
    ts.feed_bytes(b"\x1b[Z");
    assert_eq!(ts.term.active_grid().cursor.col, 0);
}

#[test]
fn decsc_restores_wrap_pending() {
    let mut ts = t(5, 2);
    ts.feed_bytes(b"abcde\x1b7\x1b[1;1H\x1b8X");
    // cursor was in wrap-pending state: X must go to the next line, not overwrite 'e'
    assert_eq!(row_text(&ts, 0), "abcde");
    assert_eq!(row_text(&ts, 1), "X");
}

#[test]
fn wide_char_wraps_and_overwrite_clears_half() {
    let mut ts = t(5, 3);
    ts.feed_bytes("abcd日".as_bytes());
    assert_eq!(row_text(&ts, 0), "abcd");
    assert_eq!(row_text(&ts, 1), "日");
    ts.feed_bytes(b"\x1b[2;1HZ");
    let r = ts.term.visible_row(1).unwrap();
    assert!(!r.cells[1].wide_spacer(), "orphan spacer left after overwrite");
}

#[test]
fn combining_composes_precomposed() {
    let mut ts = t(10, 2);
    ts.feed_bytes("e\u{0301}a\u{0300}n\u{0303}".as_bytes());
    assert_eq!(row_text(&ts, 0), "éàñ");
}

#[test]
fn reset_clears_title_and_replies() {
    let mut ts = t(10, 2);
    ts.feed_bytes(b"\x1b]0;x\x07\x1b[c\x1bc");
    assert!(ts.term.pending_title.is_none());
    assert!(ts.term.pty_replies.is_empty());
}

fn search(ts: &mut TerminalState, q: &str) {
    ts.term.search.open();
    for c in q.chars() { ts.term.search.push_char(c); }
    ts.term.search_refresh();
}

#[test]
fn search_finds_case_insensitive_in_screen_and_scrollback() {
    let mut ts = t(20, 3);
    for i in 0..10 { ts.feed_bytes(format!("Hello {i}\r\n").as_bytes()); }
    search(&mut ts, "hello");
    assert_eq!(ts.term.search.matches.len(), 10);
    // newest match is selected first
    assert_eq!(ts.term.search.current, Some(9));
}

#[test]
fn search_next_prev_wraps_and_scrolls_into_view() {
    let mut ts = t(20, 3);
    for i in 0..30 { ts.feed_bytes(format!("row{i}\r\n").as_bytes()); }
    search(&mut ts, "row0");
    assert_eq!(ts.term.search.matches.len(), 1);
    // oldest line lives in scrollback, so view must have scrolled up
    assert!(ts.term.active_grid().scroll_offset > 0);
    ts.term.search_step(true);
    assert_eq!(ts.term.search.current, Some(0), "single match wraps to itself");
}

#[test]
fn search_no_match_and_empty_query() {
    let mut ts = t(20, 3);
    ts.feed_bytes(b"abc");
    search(&mut ts, "zzz");
    assert!(ts.term.search.matches.is_empty());
    assert!(ts.term.search.current.is_none());
    ts.term.search.close();
    search(&mut ts, "");
    assert!(ts.term.search.matches.is_empty());
}

#[test]
fn search_handles_wide_chars() {
    let mut ts = t(20, 3);
    ts.feed_bytes("x日本y".as_bytes());
    search(&mut ts, "日本");
    assert_eq!(ts.term.search.matches.len(), 1);
    let m = ts.term.search.matches[0];
    assert_eq!((m.start_col, m.end_col), (1, 4));
}

#[test]
fn search_survives_resize_and_close_resets() {
    let mut ts = t(20, 3);
    ts.feed_bytes(b"needle needle\r\n");
    search(&mut ts, "needle");
    assert_eq!(ts.term.search.matches.len(), 2);
    ts.term.resize(5, 3);
    ts.term.search_refresh();
    ts.term.search.close();
    assert!(!ts.term.search.active && ts.term.search.matches.is_empty());
}

#[test]
fn search_query_is_bounded_and_ignores_control() {
    let mut ts = t(20, 3);
    ts.term.search.open();
    for _ in 0..1000 { ts.term.search.push_char('a'); }
    ts.term.search.push_char('\x1b');
    assert_eq!(ts.term.search.query.chars().count(), 256);
}

#[test]
#[ignore]
fn bench_throughput() {
    use std::time::Instant;
    let mut ts = TerminalState::new(200, 50, 10_000, CursorStyle::Block);
    let line: Vec<u8> = (0..190).map(|i| b'a' + (i % 26) as u8).chain(*b"\r\n").collect();
    let mut data = Vec::new();
    for _ in 0..200_000 { data.extend_from_slice(&line); }
    let t0 = Instant::now();
    ts.feed_bytes(&data);
    let dt = t0.elapsed();
    eprintln!("BENCH plain text: {} MB in {:?} = {:.0} MB/s", data.len() / 1_000_000, dt, data.len() as f64 / 1e6 / dt.as_secs_f64());

    let mut sgr = Vec::new();
    for i in 0..100_000 { sgr.extend_from_slice(format!("\x1b[38;2;{};{};{}mcolor {i} text here\x1b[0m\r\n", i%256, (i*7)%256, (i*13)%256).as_bytes()); }
    let t0 = Instant::now();
    ts.feed_bytes(&sgr);
    let dt = t0.elapsed();
    eprintln!("BENCH sgr heavy: {} MB in {:?} = {:.0} MB/s", sgr.len() / 1_000_000, dt, sgr.len() as f64 / 1e6 / dt.as_secs_f64());

    let t0 = Instant::now();
    for i in 0..200 { ts.term.resize(80 + (i % 120), 20 + (i % 40)); }
    eprintln!("BENCH 200 reflow resizes w/ full scrollback: {:?}", t0.elapsed());
    eprintln!("BENCH scrollback rows: {}", ts.term.active_grid().scrollback.len());
}

#[test]
#[ignore]
fn bench_breakdown() {
    use std::time::Instant;
    let line: Vec<u8> = (0..190).map(|i| b'a' + (i % 26) as u8).chain(*b"\r\n").collect();
    let mut data = Vec::new();
    for _ in 0..100_000 { data.extend_from_slice(&line); }
    // A: parser only (vte with a no-op performer)
    struct Nop; impl vte::Perform for Nop { fn print(&mut self, _: char) {} fn execute(&mut self, _: u8) {} }
    let mut p = vte::Parser::new(); let mut n = Nop;
    let t0 = Instant::now(); p.advance(&mut n, &data);
    eprintln!("BENCH A vte parse only      : {:.0} MB/s", data.len() as f64/1e6/t0.elapsed().as_secs_f64());
    // B: no scrolling (stays in one row, wraps in place via CR)
    let flat: Vec<u8> = (0..190).map(|i| b'a' + (i % 26) as u8).chain(*b"\r").collect();
    let mut d2 = Vec::new(); for _ in 0..100_000 { d2.extend_from_slice(&flat); }
    let mut ts = TerminalState::new(200, 50, 10_000, CursorStyle::Block);
    let t0 = Instant::now(); ts.feed_bytes(&d2);
    eprintln!("BENCH B terminal, no scroll : {:.0} MB/s", d2.len() as f64/1e6/t0.elapsed().as_secs_f64());
    // C: full, with scrolling
    let mut ts = TerminalState::new(200, 50, 10_000, CursorStyle::Block);
    let t0 = Instant::now(); ts.feed_bytes(&data);
    eprintln!("BENCH C terminal, scrolling : {:.0} MB/s", data.len() as f64/1e6/t0.elapsed().as_secs_f64());
    // D: scrolling with scrollback disabled
    let mut ts = TerminalState::new(200, 50, 0, CursorStyle::Block);
    let t0 = Instant::now(); ts.feed_bytes(&data);
    eprintln!("BENCH D scrolling, no sbk   : {:.0} MB/s", data.len() as f64/1e6/t0.elapsed().as_secs_f64());
}

#[test]
fn cell_size_report() {
    eprintln!("SIZE Cell={} Color={}", std::mem::size_of::<crate::terminal::grid::Cell>(), std::mem::size_of::<crate::terminal::color::Color>());
}

#[test]
#[ignore]
fn bench_scrollback_sizes() {
    use std::time::Instant;
    let line: Vec<u8> = (0..190).map(|i| b'a' + (i % 26) as u8).chain(*b"\r\n").collect();
    let mut data = Vec::new();
    for _ in 0..100_000 { data.extend_from_slice(&line); }
    for sb in [0usize, 100, 1_000, 10_000, 100_000] {
        let mut ts = TerminalState::new(200, 50, sb, CursorStyle::Block);
        let t0 = Instant::now(); ts.feed_bytes(&data);
        eprintln!("BENCH scrollback={sb:>6}: {:.0} MB/s", data.len() as f64/1e6/t0.elapsed().as_secs_f64());
    }
}

#[test]
fn trimmed_scrollback_rows_work_everywhere() {
    let mut ts = t(40, 3);
    for i in 0..20 { ts.feed_bytes(format!("ab{i}\r\n").as_bytes()); }
    assert!(ts.term.active_grid().scrollback.iter().all(|r| r.cells.len() < 40), "rows should be trimmed");
    // scroll back, select across short rows, extract text, search, resize, reflow
    ts.term.scroll_view(15);
    ts.term.start_selection(0, 0);
    ts.term.update_selection(30, 2);
    let txt = ts.term.selected_text(true).expect("selection text");
    assert!(txt.contains("ab"), "{txt:?}");
    search(&mut ts, "ab1");
    assert!(!ts.term.search.matches.is_empty());
    ts.term.resize(10, 3);
    ts.term.resize(60, 5);
    ts.term.scroll_view(100);
    for r in 0..5 { let _ = ts.term.visible_row(r); }
}

#[test]
fn trimmed_rows_keep_colored_blank_cells() {
    let mut ts = t(10, 2);
    ts.feed_bytes(b"\x1b[41mab\x1b[K\r\n\x1b[0m\r\n\r\n");
    let sb = &ts.term.active_grid().scrollback;
    let first = sb.get(0).expect("scrolled row");
    assert_eq!(first.cells.len(), 10, "red background fill must survive trimming");
}

#[test]
#[ignore]
fn bench_realistic_scrollback() {
    use std::time::Instant;
    // realistic: lines averaging ~40 columns on a 200-col terminal
    let mut data = Vec::new();
    for i in 0..400_000u32 {
        let len = 10 + (i * 37 % 60) as usize;
        data.extend((0..len).map(|j| b'a' + ((i as usize + j) % 26) as u8));
        data.extend_from_slice(b"\r\n");
    }
    for sb in [10_000usize, 100_000] {
        let mut ts = TerminalState::new(200, 50, sb, CursorStyle::Block);
        let t0 = Instant::now(); ts.feed_bytes(&data);
        let mbs = data.len() as f64 / 1e6 / t0.elapsed().as_secs_f64();
        let g = ts.term.active_grid();
        let rows = g.scrollback.len();
        let cells: usize = g.scrollback.iter().map(|r| r.cells.len()).sum();
        let cell_sz = std::mem::size_of::<crate::terminal::grid::Cell>();
        let heap = g.scrollback.heap_bytes();
        eprintln!("BENCH realistic scrollback={sb:>6}: {mbs:.0} MB/s | {rows} rows, {cells} cells, cell data {:.1} MB (len), heap in use {:.1} MB total ({:.1} bytes/row overhead)",
            (cells * cell_sz) as f64 / 1e6, heap as f64 / 1e6, (heap as f64 - (cells * cell_sz) as f64) / rows as f64);
    }
}

#[test]
#[ignore]
fn bench_fill_vs_steady() {
    use std::time::Instant;
    let mut data = Vec::new();
    for i in 0..200_000u32 {
        let len = 10 + (i * 37 % 60) as usize;
        data.extend((0..len).map(|j| b'a' + ((i as usize + j) % 26) as u8));
        data.extend_from_slice(b"\r\n");
    }
    let mut ts = TerminalState::new(200, 50, 100_000, CursorStyle::Block);
    for pass in 0..4 {
        let t0 = Instant::now(); ts.feed_bytes(&data);
        eprintln!("BENCH pass {pass} (sb rows now {:>6}): {:.0} MB/s", ts.term.active_grid().scrollback.len(), data.len() as f64/1e6/t0.elapsed().as_secs_f64());
    }
}

// ---------------- round 2 bug hunt ----------------
#[test]
fn r2_el_through_wide_glyph_leaves_no_orphan() {
    let mut ts = t(10, 2);
    ts.feed_bytes("a日b".as_bytes()); // a(0) 日(1,2) b(3)
    ts.feed_bytes(b"\x1b[1;3H\x1b[K"); // erase from col 2 (the spacer) to end
    let r = ts.term.visible_row(0).unwrap();
    assert!(!r.cells[1].wide(), "wide head left without its spacer");
}

#[test]
fn r2_ech_dch_ich_through_wide_glyph() {
    let mut ts = t(10, 2);
    ts.feed_bytes("a日b".as_bytes());
    ts.feed_bytes(b"\x1b[1;3H\x1b[X");
    assert!(!ts.term.visible_row(0).unwrap().cells[1].wide(), "ECH orphan");
    let mut ts = t(10, 2);
    ts.feed_bytes("a日b".as_bytes());
    ts.feed_bytes(b"\x1b[1;3H\x1b[P");
    let r = ts.term.visible_row(0).unwrap();
    assert!(!r.cells[1].wide() || r.cells[2].wide_spacer(), "DCH orphan");
}

#[test]
fn r2_autowrap_off_mode_7() {
    let mut ts = t(5, 2);
    ts.feed_bytes(b"\x1b[?7labcdefgh");
    assert_eq!(row_text(&ts, 0), "abcdh", "with DECAWM off the last column is overwritten");
    assert_eq!(row_text(&ts, 1), "");
}

#[test]
fn r2_insert_mode_irm() {
    let mut ts = t(10, 2);
    ts.feed_bytes(b"abcd\x1b[1;2H\x1b[4hXY\x1b[4l");
    assert_eq!(row_text(&ts, 0), "aXYbcd");
}

#[test]
fn r2_origin_mode_decom() {
    let mut ts = t(10, 6);
    ts.feed_bytes(b"\x1b[3;5r\x1b[?6h\x1b[1;1HX");
    assert_eq!(row_text(&ts, 2), "X", "DECOM makes row 1 relative to the scroll region top");
}

#[test]
fn r2_il_dl_move_cursor_to_col0() {
    let mut ts = t(10, 4);
    ts.feed_bytes(b"abc\x1b[L");
    assert_eq!(ts.term.active_grid().cursor.col, 0);
}

#[test]
fn r2_scroll_up_csi_s_in_region_not_archived() {
    let mut ts = t(10, 4);
    ts.feed_bytes(b"1\r\n2\r\n3\r\n4\x1b[2;3r\x1b[S");
    assert_eq!(ts.term.active_grid().scrollback.len(), 0);
}

#[test]
fn r2_ed_clears_wrapped_flag_on_following_rows() {
    let mut ts = t(5, 3);
    ts.feed_bytes(b"abcdefghijkl\x1b[1;1H\x1b[J");
    assert!(!ts.term.visible_row(1).unwrap().wrapped);
}

#[test]
fn r2_decstr_soft_reset() {
    let mut ts = t(10, 3);
    ts.feed_bytes(b"\x1b[1;31m\x1b[?25l\x1b[!p");
    assert!(ts.term.cursor_visible, "DECSTR must show the cursor again");
    assert_eq!(ts.term.active_grid().pen().fg, crate::terminal::color::Color::DefaultFg);
}

#[test]
fn r2_osc_color_queries_answered() {
    let mut ts = t(10, 3);
    ts.feed_bytes(b"\x1b]11;?\x07");
    let reply = String::from_utf8_lossy(&ts.term.pty_replies).to_string();
    assert!(reply.starts_with("\x1b]11;rgb:"), "OSC 11 query unanswered: {reply:?}");
}

#[test]
fn r2_xtversion_and_dsr_extras() {
    let mut ts = t(10, 3);
    ts.feed_bytes(b"\x1b[>q");
    let reply = String::from_utf8_lossy(&ts.term.pty_replies).to_string();
    assert!(reply.contains("OpenTTY"), "XTVERSION: {reply:?}");
}

#[test]
fn r2_tab_after_resize_wider_has_stops() {
    let mut ts = t(10, 2);
    ts.term.resize(40, 2);
    ts.feed_bytes(b"\x1b[1;1H\t\t\t\tX");
    assert_eq!(ts.term.active_grid().cursor.col, 33);
}

#[test]
fn r2_backspace_over_wide_lands_on_head() {
    let mut ts = t(10, 2);
    ts.feed_bytes("日".as_bytes());
    ts.feed_bytes(b"\x08Z");
    let r = ts.term.visible_row(0).unwrap();
    assert!(!r.cells[0].wide() && !r.cells[1].wide_spacer(), "overwrote half a glyph");
}

#[test]
fn r2_sgr_underline_variants() {
    let mut ts = t(10, 2);
    ts.feed_bytes(b"\x1b[4:0mA\x1b[4mB\x1b[24mC");
    let r = ts.term.visible_row(0).unwrap();
    assert!(!st(&ts, r.cells[0]).attrs.underline() && st(&ts, r.cells[1]).attrs.underline() && !st(&ts, r.cells[2]).attrs.underline());
}

#[test]
fn r2_huge_params_do_not_panic() {
    let mut ts = t(10, 3);
    ts.feed_bytes(b"\x1b[99999999999A\x1b[99999;99999H\x1b[99999999@\x1b[99999999P\x1b[99999999X\x1b[99999999L\x1b[99999999M\x1b[99999999S\x1b[99999999T");
    ts.feed_bytes(b"\x1b[0;0r\x1b[5;2r\x1b[1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1m");
    ts.feed_bytes(b"\x1b[?1049h\x1b[?1049h\x1b[?1049l\x1b[?1049l");
}

#[test]
fn r2_zero_size_and_extreme_resize_do_not_panic() {
    let mut ts = t(10, 3);
    for (c, r) in [(1, 1), (2, 1), (1, 50), (500, 1), (3, 3), (80, 24), (1, 1)] {
        ts.term.resize(c, r);
        ts.feed_bytes("日本語abc\r\n\x1b[Hé".as_bytes());
    }
}

#[test]
fn r2_modes_edge_cases() {
    // insert mode with a wide glyph pushes text right and keeps spacers consistent
    let mut ts = t(8, 2);
    ts.feed_bytes(b"abcd\x1b[1;1H\x1b[4h");
    ts.feed_bytes("日".as_bytes());
    assert_eq!(row_text(&ts, 0), "日abcd");
    // insert at the edge never panics and never leaves a headless wide cell
    let mut ts = t(4, 2);
    ts.feed_bytes("abc\x1b[1;3H\x1b[4h日日日".as_bytes());
    let r = ts.term.visible_row(0).unwrap();
    for i in 0..4 {
        if r.cells[i].wide() { assert!(i + 1 < 4 && r.cells[i + 1].wide_spacer(), "headless wide at {i}"); }
        if r.cells[i].wide_spacer() { assert!(i > 0 && r.cells[i - 1].wide(), "orphan spacer at {i}"); }
    }
    // autowrap off + wide glyph at the edge
    let mut ts = t(4, 2);
    ts.feed_bytes("\x1b[?7lab日日日".as_bytes());
    assert_eq!(row_text(&ts, 1), "");
    // DECOM: cursor position report is region-relative is NOT required, but must not underflow
    let mut ts = t(10, 6);
    ts.feed_bytes(b"\x1b[3;5r\x1b[?6h\x1b[99;99H\x1b[6n");
    assert_eq!(ts.term.active_grid().cursor.row, 4);
    ts.feed_bytes(b"\x1b[?6l");
    assert_eq!(ts.term.active_grid().cursor.row, 0);
}

#[test]
fn r2_osc_replies_all_forms() {
    let mut ts = t(10, 3);
    ts.feed_bytes(b"\x1b]10;?\x1b\\\x1b]12;?\x07\x1b]4;1;?\x07");
    let reply = String::from_utf8_lossy(&ts.term.pty_replies).to_string();
    assert!(reply.contains("\x1b]10;rgb:fcfc/fcfc/fcfc\x1b\\"), "{reply:?}");
    assert!(reply.contains("\x1b]12;rgb:") && reply.contains("\x07"), "{reply:?}");
    assert!(reply.contains("\x1b]4;1;rgb:eded/1515/1515"), "{reply:?}");
}

// ---------------- round 2b: selection / scrollback / alt screen ----------------
#[test]
fn r2b_select_right_half_of_wide_copies_whole_glyph() {
    let mut ts = t(10, 2);
    ts.feed_bytes("a日b".as_bytes());
    // click on the spacer (col 2) only
    ts.term.start_selection(2, 0);
    ts.term.update_selection(2, 0);
    ts.term.finish_selection();
    // drag from the head through the spacer
    ts.term.start_selection(1, 0);
    ts.term.update_selection(2, 0);
    let txt = ts.term.selected_text(true).unwrap_or_default();
    assert_eq!(txt, "日", "got {txt:?}");
}

#[test]
fn r2b_selection_dropped_when_scrollback_cleared() {
    let mut ts = t(10, 3);
    for i in 0..20 { ts.feed_bytes(format!("line{i}\r\n").as_bytes()); }
    ts.term.scroll_view(10);
    ts.term.start_selection(0, 0);
    ts.term.update_selection(5, 0);
    ts.feed_bytes(b"\x1b[3J");
    let g = ts.term.active_grid();
    assert!(g.selection.is_none(), "selection must not survive CSI 3 J");
}

#[test]
fn r2b_selection_follows_text_when_scrollback_evicts() {
    let mut ts = TerminalState::new(10, 3, 5, CursorStyle::Block);
    for i in 0..10 { ts.feed_bytes(format!("L{i}\r\n").as_bytes()); }
    ts.term.start_selection(0, 0);
    ts.term.update_selection(1, 0);
    let before = ts.term.selected_text(true).unwrap();
    ts.feed_bytes(b"x\r\ny\r\n"); // two more scrolls evict old rows
    let after = ts.term.selected_text(true);
    // either still the same text (followed the row) or dropped, never different text
    assert!(after.is_none() || after.as_deref() == Some(before.as_str()), "{before:?} -> {after:?}");
}

#[test]
fn r2b_scroll_offset_clamped_after_resize_and_clear() {
    let mut ts = t(10, 3);
    for i in 0..50 { ts.feed_bytes(format!("l{i}\r\n").as_bytes()); }
    ts.term.scroll_view(40);
    ts.term.resize(40, 10);
    let g = ts.term.active_grid();
    assert!(g.scroll_offset <= g.scrollback.len());
    for r in 0..10 { let _ = ts.term.visible_row(r); }
    ts.feed_bytes(b"\x1b[3J");
    assert_eq!(ts.term.active_grid().scroll_offset, 0);
}

#[test]
fn r2b_alt_screen_scrollback_isolated_and_cursor_restored() {
    let mut ts = t(10, 3);
    ts.feed_bytes(b"abc\x1b[?1049hZZZ\r\n\r\n\r\n\r\n\x1b[?1049l");
    assert_eq!(row_text(&ts, 0), "abc");
    assert_eq!(ts.term.active_grid().scrollback.len(), 0, "alt screen output must not enter scrollback");
    assert_eq!(ts.term.active_grid().cursor.col, 3);
}

#[test]
fn r2b_resize_during_alt_screen_keeps_both_grids_consistent() {
    let mut ts = t(10, 3);
    ts.feed_bytes(b"abc\x1b[?1049hXYZ");
    ts.term.resize(20, 6);
    ts.feed_bytes(b"\x1b[?1049l");
    let g = ts.term.active_grid();
    assert_eq!((g.cols, g.rows), (20, 6));
    for r in 0..6 { assert_eq!(ts.term.visible_row(r).unwrap().cells.len(), 20); }
}

#[test]
fn r2b_search_in_alt_screen_does_not_panic_and_resize_keeps_state_sane() {
    let mut ts = t(10, 3);
    ts.feed_bytes(b"\x1b[?1049hhello");
    search(&mut ts, "hello");
    ts.term.resize(5, 2);
    ts.term.search_refresh();
    ts.term.search_step(true);
    ts.term.search_step(false);
}

#[test]
fn r2b_reflow_preserves_wide_glyphs() {
    let mut ts = t(10, 3);
    ts.feed_bytes("日本語日本語\r\n".as_bytes());
    ts.term.resize(5, 3);
    ts.term.resize(12, 3);
    for r in 0..3 {
        let row = ts.term.visible_row(r).unwrap();
        for i in 0..row.cells.len() {
            if row.cells[i].wide() { assert!(i + 1 < row.cells.len() && row.cells[i + 1].wide_spacer(), "headless wide row {r} col {i}"); }
            if row.cells[i].wide_spacer() { assert!(i > 0 && row.cells[i - 1].wide(), "orphan spacer row {r} col {i}"); }
        }
    }
}

#[test]
fn r2b_title_with_control_chars_and_huge_osc_are_bounded() {
    let mut ts = t(10, 3);
    ts.feed_bytes(b"\x1b]0;evil\x1b[31m\ntitle\x07");
    let title = ts.term.pending_title.clone().unwrap_or_default();
    assert!(!title.chars().any(|c| c.is_control()), "control chars in title: {title:?}");
    let mut big = b"\x1b]0;".to_vec();
    big.extend(std::iter::repeat_n(b'A', 5_000_000));
    big.push(7);
    ts.feed_bytes(&big);
    let len = ts.term.pending_title.as_ref().map_or(0, |t| t.len());
    assert!(len <= 4096, "title not bounded: {len}");
}

#[test]
fn r2b_osc52_huge_payload_bounded() {
    let mut ts = t(10, 3);
    let mut big = b"\x1b]52;c;".to_vec();
    big.extend(std::iter::repeat_n(b'A', 50_000_000));
    big.push(7);
    ts.feed_bytes(&big);
    let len = ts.term.pending_clipboard.as_ref().map_or(0, |t| t.len());
    assert!(len <= 65_536, "clipboard payload not bounded: {len}");
}

#[test]
fn r2b_sanity_probe_title_and_osc52() {
    let mut ts = t(10, 3);
    ts.feed_bytes(b"\x1b]0;evil\x1b[31m\ntitle\x07");
    eprintln!("PROBE title after control bytes = {:?}", ts.term.pending_title);
    ts.term.pending_title = None;
    ts.feed_bytes(b"\x1b]0;hello \xe2\x82\xac world\x07");
    eprintln!("PROBE normal title = {:?}", ts.term.pending_title);
    ts.feed_bytes(b"\x1b]52;c;aGVsbG8=\x07");
    eprintln!("PROBE small osc52 = {:?}", ts.term.pending_clipboard);
    ts.term.pending_clipboard = None;
    let mut big = b"\x1b]52;c;".to_vec();
    big.extend(std::iter::repeat_n(b'A', 5_000_000));
    big.push(7);
    ts.feed_bytes(&big);
    eprintln!("PROBE big osc52 len = {:?}", ts.term.pending_clipboard.as_ref().map(|s| s.len()));
}

#[test]
fn r2b_osc52_typical_yank_survives() {
    let mut ts = t(10, 3);
    // 20 KB of text, base64 encoded, as a vim yank would send
    let text = "x".repeat(20_000);
    let b64 = crate::wayland::clipboard::encode_base64_for_test(text.as_bytes());
    let mut seq = b"\x1b]52;c;".to_vec();
    seq.extend_from_slice(b64.as_bytes());
    seq.push(7);
    ts.feed_bytes(&seq);
    assert_eq!(ts.term.pending_clipboard.as_deref().map(str::len), Some(20_000), "yank was truncated");
}

// ---------------- feature gates ----------------
fn with(f: impl FnOnce(&mut crate::settings::CoreFeatures)) -> TerminalState {
    let mut ts = t(10, 3);
    let mut feat = crate::settings::CoreFeatures::default();
    f(&mut feat);
    ts.term.apply_features(feat);
    ts
}

#[test]
fn gate_title_off() {
    let mut ts = with(|f| f.title_changes = false);
    ts.feed_bytes(b"\x1b]0;nope\x07");
    assert!(ts.term.pending_title.is_none());
}

#[test]
fn gate_clipboard_off() {
    let mut ts = with(|f| f.clipboard_write = false);
    ts.feed_bytes(b"\x1b]52;c;aGVsbG8=\x07");
    assert!(ts.term.pending_clipboard.is_none());
}

#[test]
fn gate_color_queries_off() {
    let mut ts = with(|f| f.color_queries = false);
    ts.feed_bytes(b"\x1b]11;?\x07\x1b]4;1;?\x07");
    assert!(ts.term.pty_replies.is_empty());
}

#[test]
fn gate_device_reports_off_but_cursor_moves_still_work() {
    let mut ts = with(|f| f.device_reports = false);
    ts.feed_bytes(b"\x1b[c\x1b[>c\x1b[6n\x1b[5n\x1b[>q\x1b[18t\x1b[2;3Hx");
    assert!(ts.term.pty_replies.is_empty(), "{:?}", ts.term.pty_replies);
    assert_eq!(ts.term.visible_row(1).unwrap().cells[2].ch(), 'x');
}

#[test]
fn gate_wide_chars_off_uses_one_cell_and_survives_alt_screen() {
    let mut ts = with(|f| f.wide_chars = false);
    ts.feed_bytes("日b".as_bytes());
    let r = ts.term.visible_row(0).unwrap();
    assert!(!r.cells[0].wide());
    assert_eq!(r.cells[1].ch(), 'b');
    ts.feed_bytes("\x1b[?1049h日b".as_bytes());
    let r = ts.term.visible_row(0).unwrap();
    assert!(!r.cells[0].wide(), "alternate grid ignored the toggle");
    assert_eq!(r.cells[1].ch(), 'b');
}

#[test]
fn gate_toggle_back_on_restores_behaviour() {
    let mut ts = with(|f| f.title_changes = false);
    ts.term.apply_features(crate::settings::CoreFeatures::default());
    ts.feed_bytes(b"\x1b]0;yes\x07");
    assert_eq!(ts.term.pending_title.as_deref(), Some("yes"));
}

#[test]
fn gate_survives_esc_c_reset() {
    let mut ts = with(|f| f.wide_chars = false);
    ts.feed_bytes(b"\x1bc");
    ts.feed_bytes("日b".as_bytes());
    assert!(!ts.term.visible_row(0).unwrap().cells[0].wide(), "ESC c re-enabled wide chars");
    assert!(!ts.term.features.wide_chars);
}

#[test]
fn gate_survives_resize() {
    let mut ts = with(|f| f.wide_chars = false);
    ts.term.resize(20, 5);
    ts.term.resize(7, 2);
    ts.feed_bytes("日b".as_bytes());
    assert!(!ts.term.visible_row(0).unwrap().cells[0].wide(), "resize re-enabled wide chars");
}

// ---------------- OSC 8 hyperlinks ----------------
fn link_of(ts: &TerminalState, col: usize, row: usize) -> Option<String> {
    ts.term.link_at(col, row, false).map(|(u, _)| u)
}

#[test]
fn osc8_basic_link_both_terminators() {
    let mut ts = t(30, 3);
    ts.feed_bytes(b"\x1b]8;;https://example.com\x07click\x1b]8;;\x07 plain");
    assert_eq!(link_of(&ts, 0, 0).as_deref(), Some("https://example.com"));
    assert_eq!(link_of(&ts, 4, 0).as_deref(), Some("https://example.com"));
    assert_eq!(link_of(&ts, 5, 0), None, "space after the link is not linked");
    assert_eq!(link_of(&ts, 8, 0), None);
    let mut ts = t(30, 3);
    ts.feed_bytes(b"\x1b]8;;https://example.com\x1b\\ab\x1b]8;;\x1b\\c");
    assert!(link_of(&ts, 1, 0).is_some());
    assert!(link_of(&ts, 2, 0).is_none());
}

#[test]
fn osc8_span_covers_whole_link_and_wraps_per_row() {
    let mut ts = t(10, 3);
    ts.feed_bytes(b"ab\x1b]8;;https://example.com\x07cdefghijkl\x1b]8;;\x07");
    let (uri, span) = ts.term.link_at(5, 0, false).unwrap();
    assert_eq!(uri, "https://example.com");
    assert_eq!((span.start_col, span.end_col), (2, 9));
    let (_, span2) = ts.term.link_at(0, 1, false).unwrap();
    assert_eq!((span2.start_col, span2.end_col), (0, 1));
}

#[test]
fn osc8_uri_with_semicolons_and_id_param() {
    let mut ts = t(40, 3);
    ts.feed_bytes(b"\x1b]8;id=a1;https://example.com/p;q=1;r=2\x07x\x1b]8;;\x07");
    assert_eq!(link_of(&ts, 0, 0).as_deref(), Some("https://example.com/p;q=1;r=2"));
}

#[test]
fn osc8_unsafe_schemes_are_not_linked_but_text_prints() {
    let mut ts = t(40, 3);
    ts.feed_bytes(b"\x1b]8;;javascript:alert(1)\x07evil\x1b]8;;\x07");
    assert_eq!(row_text(&ts, 0), "evil");
    assert_eq!(link_of(&ts, 0, 0), None);
    ts.feed_bytes(b"\r\n\x1b]8;;ssh://host\x07x\x1b]8;;\x07\x1b]8;;file:///etc/passwd\x07y\x1b]8;;\x07");
    assert_eq!(link_of(&ts, 0, 1), None);
    assert!(link_of(&ts, 1, 1).is_some(), "file: is allowed");
}

#[test]
fn osc8_gate_off_ignores_links() {
    let mut ts = with(|f| f.hyperlinks = false);
    ts.feed_bytes(b"\x1b]8;;https://example.com\x07x\x1b]8;;\x07");
    assert_eq!(link_of(&ts, 0, 0), None);
    assert_eq!(ts.term.links.len(), 0);
}

#[test]
fn osc8_toggle_off_midway_closes_open_link() {
    let mut ts = t(20, 2);
    ts.feed_bytes(b"\x1b]8;;https://example.com\x07a");
    let f = crate::settings::CoreFeatures { hyperlinks: false, ..Default::default() };
    ts.term.apply_features(f);
    ts.feed_bytes(b"b");
    assert!(link_of(&ts, 1, 0).is_none(), "link must not leak after toggle off");
}

#[test]
fn osc8_erase_and_overwrite_drop_the_link() {
    let mut ts = t(20, 2);
    ts.feed_bytes(b"\x1b]8;;https://example.com\x07abcd\x1b]8;;\x07");
    ts.feed_bytes(b"\x1b[1;2H\x1b[X"); // ECH over 'b'
    assert!(link_of(&ts, 1, 0).is_none(), "erased cell kept link");
    ts.feed_bytes(b"\x1b[1;3HZ"); // overwrite 'c' with plain text
    assert!(link_of(&ts, 2, 0).is_none(), "overwritten cell kept link");
    assert!(link_of(&ts, 0, 0).is_some() && link_of(&ts, 3, 0).is_some());
    ts.feed_bytes(b"\x1b[1;1H\x1b[K");
    assert!(link_of(&ts, 0, 0).is_none() && link_of(&ts, 3, 0).is_none());
}

#[test]
fn osc8_wide_glyph_both_halves_linked() {
    let mut ts = t(10, 2);
    ts.feed_bytes("\x1b]8;;https://example.com\x07日\x1b]8;;\x07x".as_bytes());
    assert!(link_of(&ts, 0, 0).is_some() && link_of(&ts, 1, 0).is_some());
    assert!(link_of(&ts, 2, 0).is_none());
    let (_, span) = ts.term.link_at(1, 0, false).unwrap();
    assert_eq!((span.start_col, span.end_col), (0, 1));
}

#[test]
fn osc8_survives_scrollback_and_reflow_and_search_unaffected() {
    let mut ts = t(10, 3);
    ts.feed_bytes(b"\x1b]8;;https://example.com\x07link\x1b]8;;\x07\r\n");
    for i in 0..10 { ts.feed_bytes(format!("l{i}\r\n").as_bytes()); }
    ts.term.scroll_view(20);
    let found = (0..3).find_map(|r| link_of(&ts, 0, r));
    assert_eq!(found.as_deref(), Some("https://example.com"), "link lost in scrollback");
    ts.term.resize(3, 3);
    ts.term.resize(20, 3);
    ts.term.scroll_view(50);
    let found = (0..3).find_map(|r| link_of(&ts, 0, r));
    assert_eq!(found.as_deref(), Some("https://example.com"), "link lost after reflow");
}

#[test]
fn osc8_table_overflow_wipes_cleanly_without_wrong_links() {
    let mut ts = t(40, 3);
    ts.feed_bytes(b"\x1b]8;;https://first.example\x07first\x1b]8;;\x07\r\n");
    for i in 0..crate::terminal::links::MAX_LINKS + 5 {
        ts.feed_bytes(format!("\x1b]8;;https://e.example/{i}\x07x\x1b]8;;\x07").as_bytes());
    }
    assert!(ts.term.links.len() <= crate::terminal::links::MAX_LINKS);
    // whatever is still on screen must point at the URL it was printed with, never a recycled id
    for r in 0..3 {
        for c in 0..40 {
            if let Some(u) = link_of(&ts, c, r) {
                assert!(u.starts_with("https://"), "{u}");
                assert_ne!(u, "https://first.example", "stale id resolved after wipe");
            }
        }
    }
}

#[test]
fn osc8_reset_and_alt_screen_do_not_leak_links() {
    let mut ts = t(20, 2);
    ts.feed_bytes(b"\x1b]8;;https://example.com\x07a\x1bcb");
    assert!(link_of(&ts, 0, 0).is_none(), "ESC c must end the open link");
    ts.feed_bytes(b"\x1b]8;;https://example.com\x07a\x1b[?1049hb");
    // the alternate screen starts clean
    let alt = ts.term.link_at(0, 0, false);
    assert!(alt.is_none(), "link leaked into alternate screen: {alt:?}");
}

#[test]
fn osc8_malformed_inputs_never_panic() {
    let mut ts = t(20, 2);
    for seq in [
        &b"\x1b]8\x07"[..], b"\x1b]8;\x07", b"\x1b]8;;\x07", b"\x1b]8;;;;;\x07",
        b"\x1b]8;id=;https://x.y\x07a", b"\x1b]8;\xff\xfe;https://x.y\x07a",
        b"\x1b]8;;https://\xff\x07a", b"\x1b]8;;\x1b\\", b"\x1b]8;a;b\x1b\\",
    ] {
        ts.feed_bytes(seq);
        ts.feed_bytes(b"z\r\n");
    }
}

#[test]
fn plain_url_detection_via_link_at_and_toggle() {
    let mut ts = t(40, 2);
    ts.feed_bytes(b"go https://example.com/x now");
    assert!(ts.term.link_at(8, 0, true).is_some());
    assert!(ts.term.link_at(8, 0, false).is_none(), "plain detection must be optional");
    let (uri, span) = ts.term.link_at(8, 0, true).unwrap();
    assert_eq!(uri, "https://example.com/x");
    assert_eq!((span.start_col, span.end_col), (3, 23));
    assert!(ts.term.link_at(0, 0, true).is_none());
}

#[test]
fn plain_url_with_wide_chars_before_it_maps_columns_correctly() {
    let mut ts = t(40, 2);
    ts.feed_bytes("日本 https://example.com ok".as_bytes());
    let (uri, span) = ts.term.link_at(10, 0, true).unwrap();
    assert_eq!(uri, "https://example.com");
    assert_eq!(span.start_col, 5);
}

#[test]
fn cell_is_four_bytes() {
    assert_eq!(std::mem::size_of::<crate::terminal::grid::Cell>(), 4);
}

#[test]
fn osc8_overflow_test_is_not_vacuous() {
    let mut ts = t(40, 3);
    ts.feed_bytes(b"\x1b]8;;https://first.example\x07first\x1b]8;;\x07\r\n");
    let mut visible_links = 0;
    for i in 0..crate::terminal::links::MAX_LINKS + 5 {
        ts.feed_bytes(format!("\x1b]8;;https://e.example/{i}\x07x\x1b]8;;\x07").as_bytes());
    }
    for r in 0..3 { for c in 0..40 { if link_of(&ts, c, r).is_some() { visible_links += 1; } } }
    eprintln!("PROBE links visible after overflow: {visible_links}, table len {}", ts.term.links.len());
    assert!(visible_links > 0, "test would be vacuous: nothing linked on screen");
    // the very first link was evicted by the wipe: no cell anywhere (screen or scrollback) resolves to it
    let g = ts.term.active_grid();
    let stale = g.lines.iter().map(|r| r.as_ref()).chain(g.scrollback.iter()).flat_map(|r| r.cells.into_owned())
        .map(|c| g.style_of(c).link).filter(|&l| l != 0).filter(|&l| ts.term.links.get(l) == Some("https://first.example")).count();
    assert_eq!(stale, 0);
}

/// Stable micro-benchmarks: best of N runs, so scheduler noise does not decide the result.
#[test]
#[ignore]
fn bench_stable() {
    use std::time::Instant;
    fn best_mbs(runs: usize, bytes: usize, mut f: impl FnMut()) -> f64 {
        let mut best = f64::MAX;
        for _ in 0..runs {
            let t0 = Instant::now();
            f();
            best = best.min(t0.elapsed().as_secs_f64());
        }
        bytes as f64 / 1e6 / best
    }
    // plain ASCII, no scroll
    let flat: Vec<u8> = (0..190).map(|i| b'a' + (i % 26) as u8).chain(*b"\r").collect();
    let mut d_flat = Vec::new(); for _ in 0..100_000 { d_flat.extend_from_slice(&flat); }
    let mut ts = TerminalState::new(200, 50, 10_000, CursorStyle::Block);
    eprintln!("STABLE ascii no-scroll      : {:>6.0} MB/s", best_mbs(7, d_flat.len(), || ts.feed_bytes(&d_flat)));
    // plain ASCII with scrolling + scrollback
    let line: Vec<u8> = (0..190).map(|i| b'a' + (i % 26) as u8).chain(*b"\r\n").collect();
    let mut d_scroll = Vec::new(); for _ in 0..100_000 { d_scroll.extend_from_slice(&line); }
    let mut ts = TerminalState::new(200, 50, 10_000, CursorStyle::Block);
    eprintln!("STABLE ascii scrolling      : {:>6.0} MB/s", best_mbs(7, d_scroll.len(), || ts.feed_bytes(&d_scroll)));
    // SGR heavy (truecolor per line)
    let mut d_sgr = Vec::new();
    for i in 0..100_000 { d_sgr.extend_from_slice(format!("\x1b[38;2;{};{};{}mcolor {i} text here\x1b[0m\r\n", i%256, (i*7)%256, (i*13)%256).as_bytes()); }
    let mut ts = TerminalState::new(200, 50, 10_000, CursorStyle::Block);
    eprintln!("STABLE sgr truecolor        : {:>6.0} MB/s", best_mbs(7, d_sgr.len(), || ts.feed_bytes(&d_sgr)));
    // cursor-addressing heavy (a TUI redraw: CUP + short text + EL)
    let mut d_tui = Vec::new();
    for i in 0..200_000 { d_tui.extend_from_slice(format!("\x1b[{};{}H\x1b[Kitem {i}", 1 + i % 48, 1 + (i * 7) % 100).as_bytes()); }
    let mut ts = TerminalState::new(200, 50, 10_000, CursorStyle::Block);
    eprintln!("STABLE tui cursor+erase     : {:>6.0} MB/s", best_mbs(7, d_tui.len(), || ts.feed_bytes(&d_tui)));
    // unicode: mixed wide CJK + ASCII + accents
    let mut d_uni = Vec::new();
    for i in 0..60_000 { d_uni.extend_from_slice(format!("日本語のテキスト {i} héllo wörld café\r\n").as_bytes()); }
    let mut ts = TerminalState::new(200, 50, 10_000, CursorStyle::Block);
    eprintln!("STABLE unicode/wide mix     : {:>6.0} MB/s", best_mbs(7, d_uni.len(), || ts.feed_bytes(&d_uni)));
    // OSC 8 links on every line
    let mut d_link = Vec::new();
    for i in 0..60_000 { d_link.extend_from_slice(format!("\x1b]8;;https://example.com/{}\x07link {i}\x1b]8;;\x07 and text\r\n", i % 50).as_bytes()); }
    let mut ts = TerminalState::new(200, 50, 10_000, CursorStyle::Block);
    eprintln!("STABLE osc8 links           : {:>6.0} MB/s", best_mbs(7, d_link.len(), || ts.feed_bytes(&d_link)));
    // resize with reflow
    let mut ts = TerminalState::new(200, 50, 10_000, CursorStyle::Block);
    ts.feed_bytes(&d_scroll);
    let t0 = Instant::now();
    for i in 0..40 { ts.term.resize(80 + (i % 120), 20 + (i % 40)); }
    eprintln!("STABLE 40 reflow resizes    : {:>6.1} ms", t0.elapsed().as_secs_f64() * 1e3);
    // raw cell writes: no parsing, no scrolling, straight into row memory
    {
        let run: Vec<u8> = (0..190).map(|i| b'a' + (i % 26) as u8).collect();
        let mut ts = TerminalState::new(200, 50, 10_000, CursorStyle::Block);
        let writes = 400_000usize;
        let bytes = writes * run.len();
        let t0 = Instant::now();
        for _ in 0..writes {
            let g = ts.term.active_grid_mut();
            g.cursor.col = 0;
            g.cursor.wrap_pending = false;
            g.put_ascii_run(&run);
        }
        let dt = t0.elapsed().as_secs_f64();
        eprintln!("STABLE writing cells (put)  : {:>6.0} MB/s", bytes as f64 / 1e6 / dt);
    }
}


// ---------------- 4-byte cell: style table behaviour ----------------
#[test]
fn style_bce_erase_keeps_only_background() {
    let mut ts = t(10, 2);
    ts.feed_bytes(b"\x1b[1;4;31;44m\x1b[K"); // bold+underline+red fg+blue bg, erase line
    let r = ts.term.visible_row(0).unwrap();
    let s = st(&ts, r.cells[5]);
    assert_eq!(s.bg, crate::terminal::color::Color::Indexed(4), "erased cell must keep the background");
    assert_eq!(s.fg, crate::terminal::color::Color::DefaultFg, "erased cell must not keep the foreground");
    assert!(!s.attrs.bold() && !s.attrs.underline(), "erased cell must not keep attributes");
}

#[test]
fn style_same_sgr_many_times_does_not_grow_the_table() {
    let mut ts = t(80, 3);
    for i in 0..5000 {
        ts.feed_bytes(format!("\x1b[1;31mx\x1b[0m{}", i % 10).as_bytes());
    }
    assert!(ts.term.active_grid().styles.len() <= 3, "table grew to {}", ts.term.active_grid().styles.len());
}

#[test]
fn style_exhaustion_while_a_link_is_open_never_crashes_or_misroutes() {
    let mut ts = t(60, 10);
    ts.feed_bytes(b"\x1b]8;;https://example.com\x07");
    for i in 0..1500u32 {
        ts.feed_bytes(format!("\x1b[38;2;{};{};0mz", i % 256, i / 256).as_bytes());
    }
    ts.feed_bytes(b"\x1b]8;;\x07");
    for r in 0..10 { for c in 0..60 {
        if let Some((u, _)) = ts.term.link_at(c, r, false) { assert_eq!(u, "https://example.com"); }
    } }
}

#[test]
fn style_save_restore_cursor_keeps_colours_but_not_the_link() {
    let mut ts = t(20, 3);
    ts.feed_bytes(b"\x1b[31m\x1b7\x1b[0m\x1b]8;;https://example.com\x07\x1b8A\x1b]8;;\x07");
    let r = ts.term.visible_row(0).unwrap();
    let s = st(&ts, r.cells[0]);
    assert_eq!(s.fg, crate::terminal::color::Color::Indexed(1), "DECRC restores the colour");
    assert_ne!(s.link, 0, "link comes from the current pen, not the saved one");
    assert!(ts.term.link_at(0, 0, false).is_some(), "the link opened after DECSC is still the current one");
}

#[test]
fn style_alt_screen_has_its_own_table() {
    let mut ts = t(20, 3);
    ts.feed_bytes(b"\x1b[31mA\x1b[?1049h\x1b[32mB\x1b[?1049l");
    let r = ts.term.visible_row(0).unwrap();
    assert_eq!(st(&ts, r.cells[0]).fg, crate::terminal::color::Color::Indexed(1));
}

#[test]
fn style_reflow_and_scrollback_keep_colours() {
    let mut ts = t(10, 3);
    ts.feed_bytes(b"\x1b[32mgreen text here\x1b[0m\r\n");
    for i in 0..12 { ts.feed_bytes(format!("l{i}\r\n").as_bytes()); }
    ts.term.resize(4, 3);
    ts.term.resize(30, 3);
    ts.term.scroll_view(100);
    let g = ts.term.active_grid();
    let found = g.scrollback.iter().chain(g.lines.iter().map(|r| r.as_ref())).any(|row|
        row.cells.iter().any(|c| c.ch() == 'g' && g.style_of(*c).fg == crate::terminal::color::Color::Indexed(2)));
    assert!(found, "green text lost its colour through scrollback+reflow");
}

#[test]
fn style_hostile_sgr_floods_do_not_panic() {
    let mut ts = t(40, 5);
    for i in 0..3000u32 {
        ts.feed_bytes(format!("\x1b[{};{};{};4;1;7;9;38;5;{};48;2;{};{};{}mq", i % 108, (i * 3) % 108, (i * 5) % 108, i % 300, i % 400, i % 500, i % 600).as_bytes());
    }
    ts.feed_bytes(b"\x1b[0m\r\nok");
    let last = ts.term.rows() - 1;
    assert_eq!(row_text(&ts, last).trim(), "ok");
}



fn rgb_of(c: crate::terminal::color::Color) -> (i32, i32, i32) {
    let v = crate::terminal::color::resolve_rgba(c, 0xCCCC_CCFF, 0x0000_00FF);
    (((v >> 24) & 0xFF) as i32, ((v >> 16) & 0xFF) as i32, ((v >> 8) & 0xFF) as i32)
}

#[test]
fn style_compaction_frees_dead_styles_and_stays_exact() {
    // Each 'burst' uses 400 fresh colours then overwrites the screen, so old styles die and
    // compaction can reclaim them: colours must stay EXACT the whole time.
    let mut ts = t(100, 8);
    for burst in 0..6u32 {
        ts.feed_bytes(b"\x1b[H\x1b[2J");
        let mut want = Vec::new();
        for i in 0..400u32 {
            let (r, g, b) = (((i * 3 + burst) % 256) as u8, ((i * 5) % 256) as u8, ((burst * 40 + i) % 256) as u8);
            let ch = (b'a' + (i % 26) as u8) as char;
            ts.feed_bytes(format!("\x1b[38;2;{r};{g};{b}m{ch}").as_bytes());
            want.push((ch, r, g, b));
        }
        let g = ts.term.active_grid();
        for (i, &(ch, r, gc, b)) in want.iter().enumerate() {
            let cell = g.lines[i / 100].cells[i % 100];
            assert_eq!(cell.ch(), ch, "burst {burst} char {i}");
            assert_eq!(g.style_of(cell).fg, crate::terminal::color::Color::Rgb(r, gc, b), "burst {burst} colour {i}");
        }
    }
    assert!(ts.term.active_grid().styles.len() <= crate::terminal::cell::MAX_STYLES);
}

#[test]
fn style_saturation_degrades_to_nearby_colours() {
    let mut ts = t(120, 40);
    let mut want = Vec::new();
    for i in 0..2000u32 {
        let (r, g, b) = (((i * 37) % 256) as u8, ((i / 8) * 11 % 256) as u8, ((i * 53 + i / 256) % 256) as u8);
        ts.feed_bytes(format!("\x1b[38;2;{r};{g};{b}ma").as_bytes());
        want.push((r as i32, g as i32, b as i32));
        if (i + 1) % 100 == 0 { ts.feed_bytes(b"\r\n"); }
    }
    let g = ts.term.active_grid();
    assert_eq!(g.styles.len(), crate::terminal::cell::MAX_STYLES, "workload must saturate the table");
    let (mut sum, mut n, mut exact, mut worst) = (0f64, 0u32, 0u32, 0f64);
    for (ri, row) in g.lines.iter().enumerate() {
        for (ci, cell) in row.cells.iter().enumerate().take(100) {
            if cell.ch() == ' ' { continue; }
            let w = want[ri * 100 + ci];
            let got = rgb_of(g.style_of(*cell).fg);
            let d = (((w.0-got.0).pow(2) + (w.1-got.1).pow(2) + (w.2-got.2).pow(2)) as f64).sqrt();
            sum += d; n += 1; worst = worst.max(d); if d == 0.0 { exact += 1; }
        }
    }
    eprintln!("SATURATED: {n} cells, {exact} exact, mean error {:.1}/441, worst {:.1}/441", sum / n as f64, worst);
    assert!(sum / (n as f64) < 40.0, "mean colour error {:.1}", sum / n as f64);
    assert!(worst < 200.0, "worst colour error {worst:.1}");
}

#[test]
fn style_saturation_workload_fills_table() {
    let mut ts = t(120, 40);
    for i in 0..2000u32 {
        let (r, g, b) = (((i * 37) % 256) as u8, ((i / 8) * 11 % 256) as u8, ((i * 53 + i / 256) % 256) as u8);
        ts.feed_bytes(format!("\x1b[38;2;{r};{g};{b}ma").as_bytes());
        if (i + 1) % 100 == 0 { ts.feed_bytes(b"\r\n"); }
    }
    assert_eq!(ts.term.active_grid().styles.len(), crate::terminal::cell::MAX_STYLES, "workload must fill the table");
}




fn rss_kb() -> usize {
    std::fs::read_to_string("/proc/self/status").ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("VmRSS:")).map(|l| l.split_whitespace().nth(1).and_then(|v| v.parse().ok()).unwrap_or(0)))
        .unwrap_or(0)
}

#[test]
#[ignore]
fn bench_real_rss_100k_lines() {
    let mut data = Vec::new();
    for i in 0..400_000u32 {
        let len = 10 + (i * 37 % 60) as usize;
        data.extend((0..len).map(|j| b'a' + ((i as usize + j) % 26) as u8));
        data.extend_from_slice(b"\r\n");
    }
    let before = rss_kb();
    let mut ts = TerminalState::new(200, 50, 100_000, CursorStyle::Block);
    ts.feed_bytes(&data);
    let after = rss_kb();
    let rows = ts.term.active_grid().scrollback.len();
    eprintln!("BENCH RSS: {rows} scrollback rows, resident memory grew {:.1} MB (includes allocator overhead; excludes the {:.1} MB input buffer)",
        (after as f64 - before as f64) / 1024.0, data.len() as f64 / 1e6);
}

#[test]
#[ignore]
fn bench_rss_probe_exact_alloc() {
    // Lower bound: allocate exactly the same row lengths as 100k separate exact-size Vecs.
    let cell = std::mem::size_of::<crate::terminal::grid::Cell>();
    let before = rss_kb();
    let mut rows: Vec<Vec<crate::terminal::grid::Cell>> = Vec::new();
    let mut total_cells = 0usize;
    for i in 0..100_000u32 {
        let len = 10 + (i * 37 % 60) as usize;
        let mut v = Vec::with_capacity(len);
        v.resize(len, crate::terminal::grid::Cell::new('a', 0));
        total_cells += len;
        rows.push(v);
    }
    let after = rss_kb();
    eprintln!("BENCH RSS probe: {} exact Vecs, {:.1} MB of cells => resident grew {:.1} MB (overhead {:.1} bytes/row)",
        rows.len(), (total_cells * cell) as f64 / 1e6, (after as f64 - before as f64) / 1024.0,
        ((after - before) as f64 * 1024.0 - (total_cells * cell) as f64) / rows.len() as f64);
}

// ---------------- compact scrollback: stress through the terminal ----------------
/// Writes N numbered lines, so every scrollback row has unique, checkable content.
fn numbered(ts: &mut TerminalState, n: usize) {
    for i in 0..n { ts.feed_bytes(format!("line-{i:06}\r\n").as_bytes()); }
}

#[test]
fn sb_content_intact_across_many_chunks_and_eviction() {
    // 80-col rows trimmed to 11 cells: with 5000 max rows this exercises chunk alloc + free repeatedly
    let mut ts = TerminalState::new(80, 10, 5000, CursorStyle::Block);
    numbered(&mut ts, 40_000);
    let g = ts.term.active_grid();
    assert_eq!(g.scrollback.len(), 5000);
    let text = |i: usize| g.scrollback.get(i).unwrap().cells.iter().map(|c| c.ch()).collect::<String>();
    let total_written = 40_000usize;
    // strict check: scrollback rows are consecutive numbers
    let nums: Vec<usize> = (0..5000).map(|i| text(i)[5..11].parse().unwrap()).collect();
    for w in nums.windows(2) { assert_eq!(w[1], w[0] + 1, "gap in scrollback: {} -> {}", w[0], w[1]); }
    assert_eq!(*nums.last().unwrap() + 1 + g.lines.iter().filter(|r| r.cells[0].ch() == 'l').count(), total_written,
        "newest scrollback row must be directly followed by the on-screen lines");
}

#[test]
fn sb_search_finds_exact_rows_across_chunks() {
    let mut ts = TerminalState::new(80, 10, 20_000, CursorStyle::Block);
    numbered(&mut ts, 30_000);
    search(&mut ts, "line-025000");
    assert_eq!(ts.term.search.matches.len(), 1);
    let m = ts.term.search.matches[0];
    let g = ts.term.active_grid();
    let row = g.row_by_abs(m.start_row).unwrap();
    let txt: String = row.cells.iter().map(|c| c.ch()).collect();
    assert!(txt.starts_with("line-025000"), "{txt:?}");
    assert_eq!((m.start_col, m.end_col), (0, 10));
}

#[test]
fn sb_selection_text_exact_across_rows_and_chunks() {
    let mut ts = TerminalState::new(80, 10, 20_000, CursorStyle::Block);
    numbered(&mut ts, 30_000);
    ts.term.scroll_view(15_000);
    ts.term.start_selection(0, 0);
    ts.term.update_selection(10, 3);
    let txt = ts.term.selected_text(true).unwrap();
    let lines: Vec<&str> = txt.lines().collect();
    assert_eq!(lines.len(), 4, "{txt:?}");
    let n0: usize = lines[0][5..11].parse().unwrap();
    for (k, l) in lines.iter().enumerate() { assert_eq!(l.trim(), format!("line-{:06}", n0 + k), "{txt:?}"); }
}

#[test]
fn sb_selection_follows_text_while_chunks_are_freed() {
    let mut ts = TerminalState::new(80, 10, 3000, CursorStyle::Block);
    numbered(&mut ts, 5000);
    ts.term.scroll_view(100);
    ts.term.start_selection(0, 2);
    ts.term.update_selection(10, 2);
    let before = ts.term.selected_text(true).unwrap();
    numbered(&mut ts, 1000); // evicts ~1000 rows, freeing chunks underneath the selection
    match ts.term.selected_text(true) {
        None => {}
        Some(after) => assert_eq!(after, before, "selection text changed while rows were evicted"),
    }
}

#[test]
fn sb_reflow_round_trip_keeps_every_line_and_trims_again() {
    let mut ts = TerminalState::new(80, 10, 10_000, CursorStyle::Block);
    numbered(&mut ts, 3000);
    let collect = |ts: &TerminalState| -> Vec<String> {
        let g = ts.term.active_grid();
        g.scrollback.iter().map(|r| r.cells.into_owned()).chain(g.lines.iter().map(|r| r.cells.clone()))
            .map(|c| c.iter().map(|x| x.ch()).collect::<String>().trim_end().to_string())
            .filter(|l| !l.is_empty()).collect()
    };
    let before = collect(&ts);
    ts.term.resize(7, 10);   // narrow: lines wrap
    ts.term.resize(120, 10); // wide again: lines unwrap
    let after = collect(&ts);
    assert_eq!(before, after, "reflow lost or reordered lines");
    // rows must be trimmed again after reflow (not padded to 120)
    let g = ts.term.active_grid();
    assert!(g.scrollback.iter().all(|r| r.cells.len() <= 11), "scrollback rows were padded by reflow");
}

#[test]
fn sb_clear_scrollback_and_alt_screen_do_not_corrupt() {
    let mut ts = TerminalState::new(80, 10, 5000, CursorStyle::Block);
    numbered(&mut ts, 2000);
    ts.feed_bytes(b"\x1b[3J");
    assert_eq!(ts.term.active_grid().scrollback.len(), 0);
    numbered(&mut ts, 300);
    assert!(ts.term.active_grid().scrollback.len() > 200);
    ts.feed_bytes(b"\x1b[?1049h");
    numbered(&mut ts, 500);
    ts.feed_bytes(b"\x1b[?1049l");
    let g = ts.term.active_grid();
    // everything archived after the clear must be intact lines (blank screen rows are allowed)
    let mut nums = Vec::new();
    for i in 0..g.scrollback.len() {
        let txt: String = g.scrollback.get(i).unwrap().cells.iter().map(|c| c.ch()).collect();
        if !txt.is_empty() {
            assert!(txt.starts_with("line-") && txt.len() == 11, "row {i}: {txt:?}");
            nums.push(txt[5..11].parse::<usize>().unwrap());
        }
    }
    assert!(nums.len() > 200, "{}", nums.len());
    assert!(nums.windows(2).all(|w| w[1] == w[0] + 1), "scrollback not consecutive after clear");
}

#[test]
fn sb_scrolled_view_renders_correct_rows_at_every_offset() {
    let mut ts = TerminalState::new(80, 6, 4000, CursorStyle::Block);
    numbered(&mut ts, 9000);
    let total = ts.term.active_grid().scrollback.len();
    for off in [0usize, 1, 5, 6, 7, 1000, total - 1, total] {
        ts.term.active_grid_mut().scroll_offset = off;
        let mut prev: Option<usize> = None;
        for r in 0..6 {
            let row = ts.term.visible_row(r).expect("visible row");
            let txt: String = row.cells.iter().map(|c| c.ch()).collect();
            if txt.starts_with("line-") {
                let n: usize = txt[5..11].parse().unwrap();
                if let Some(p) = prev { assert_eq!(n, p + 1, "offset {off} row {r}"); }
                prev = Some(n);
            }
        }
        assert!(prev.is_some(), "offset {off}: nothing visible");
    }
}


// ---------------- differential test: fast ASCII path vs plain parser ----------------
impl TerminalState {
    /// Reference feed: every byte goes through the parser, no fast path.
    fn feed_reference(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.term.parser_ground = false;
            self.parser.advance(&mut self.term, std::slice::from_ref(b));
        }
    }
}

fn snapshot(ts: &TerminalState) -> String {
    let g = ts.term.active_grid();
    let mut out = format!("size {}x{} cur ({},{}) wp {} alt {}\n", g.cols, g.rows, g.cursor.row, g.cursor.col, g.cursor.wrap_pending, ts.term.is_alt_screen());
    for r in g.lines.iter() {
        for c in &r.cells { out.push_str(&format!("{:x}:{:?}|", c.ch() as u32, g.style_of(*c))); }
        out.push_str(&format!(" wrapped={}\n", r.wrapped));
    }
    out.push_str(&format!("sb {} title {:?} replies {:?}\n", g.scrollback.len(), ts.term.pending_title, ts.term.pty_replies));
    out
}

fn random_stream(seed: &mut u64, len: usize) -> Vec<u8> {
    let mut rnd = |m: u64| { *seed ^= *seed << 13; *seed ^= *seed >> 7; *seed ^= *seed << 17; *seed % m };
    let pieces: [&[u8]; 54] = [
        "\u{9b}31m".as_bytes(), "\u{85}".as_bytes(), "привет мир".as_bytes(), "ñandú çà".as_bytes(), "🇮🇹".as_bytes(), "e\u{0301}".as_bytes(), "\u{200d}".as_bytes(), "한국어".as_bytes(), "\u{feff}".as_bytes(), b"\xc3",
        b"\x18", b"\x1a", b"\x1b", b"\x1bX", b"\x1b^", b"\x1b_", b"\x1bP1$r", b"\x9b31m", b"\x90", b"\x9c", b"\x7f",
        "😀".as_bytes(), b"\xf0\x9f", b"\xf0", b"\x1b\\", b"\x0b\x0c",
        b"hello world ", b"abcdefghijklmnopqrstuvwxyz0123456789", b"\r\n", b"\r", b"\n", b"\t", b"\x08",
        b"\x1b[31m", b"\x1b[0m", b"\x1b[1;4;38;2;10;20;30m", b"\x1b[2J", b"\x1b[H", b"\x1b[5;7H", b"\x1b[K",
        b"\x1b[?7l", b"\x1b[?7h", b"\x1b[4h", b"\x1b[4l", b"\x1b]0;title\x07", b"\x1b]8;;https://e.example\x07",
        b"\x1b]8;;\x07", b"\x1bPq#0;2;0;0;0\x1b\\", "日本語".as_bytes(), "é".as_bytes(), b"\xe6\x97", b"\xa5", b"\x1b[3", b"7m",
    ];
    let mut v = Vec::new();
    while v.len() < len {
        v.extend_from_slice(pieces[rnd(pieces.len() as u64) as usize]);
        if rnd(7) == 0 { v.push((0x20 + rnd(95)) as u8); }
    }
    v
}

#[test]
fn fast_path_matches_reference_on_random_streams() {
    for base in [0x1234_5678_9ABC_DEF1u64, 0xDEAD_BEEF_CAFE_F00D, 0x0F0F_0F0F_1234_9876, 0x7777_AAAA_5555_3333, 42, 0xFFFF_0000_FFFF_0001] {
        diff_round(base);
    }
}

fn diff_round(base: u64) {
    let mut seed = base;
    for round in 0..3000 {
        let (cols, rows) = [(5usize, 3usize), (10, 4), (20, 6), (80, 24), (1, 2), (2, 2)][round % 6];
        let stream = random_stream(&mut seed, 200 + (round % 700));
        // feed the same stream in randomly sized chunks to the fast terminal
        let mut fast = t(cols, rows);
        let mut refr = t(cols, rows);
        refr.feed_reference(&stream);
        let mut i = 0;
        let mut s2 = seed ^ (round as u64);
        while i < stream.len() {
            s2 ^= s2 << 13; s2 ^= s2 >> 7; s2 ^= s2 << 17;
            let n = 1 + (s2 % 40) as usize;
            let end = (i + n).min(stream.len());
            fast.feed_bytes(&stream[i..end]);
            i = end;
        }
        let (a, b) = (snapshot(&fast), snapshot(&refr));
        if a != b {
            let (fa, fb) = (fast.term.active_grid(), refr.term.active_grid());
            let mut why = format!("cursor fast ({},{}) wp {} / ref ({},{}) wp {}; ", fa.cursor.row, fa.cursor.col, fa.cursor.wrap_pending, fb.cursor.row, fb.cursor.col, fb.cursor.wrap_pending);
            'find: for r in 0..fa.rows { for c in 0..fa.cols {
                let (x, y) = (fa.lines[r].cells[c], fb.lines[r].cells[c]);
                if x != y || fa.style_of(x) != fb.style_of(y) { why += &format!("first cell diff at row {r} col {c}: fast {:?} vs ref {:?}", x, y); break 'find; }
            } }
            for (la, lb) in a.lines().zip(b.lines()) {
                if la != lb { why += &format!(" | snapshot line differs: fast `{}` vs ref `{}`", la.chars().take(160).collect::<String>(), lb.chars().take(160).collect::<String>()); break; }
            }
            let esc: String = stream.iter().map(|&b| if (0x20..0x7f).contains(&b) { (b as char).to_string() } else { format!("\\x{b:02x}") }).collect();
            panic!("round {round} ({cols}x{rows}) diverged: {why}\nstream: {esc}");
        }
    }
}

#[test]
fn fast_path_never_prints_escape_sequence_bytes_as_text() {
    // ESC [ 3 1 m split across feed calls: the digits must not be printed
    let mut ts = t(20, 2);
    ts.feed_bytes(b"ab\x1b[3");
    ts.feed_bytes(b"1mcd");
    assert_eq!(row_text(&ts, 0), "abcd");
    let mut ts = t(20, 2);
    ts.feed_bytes(b"\x1b]0;ti");
    ts.feed_bytes(b"tle\x07xy");
    assert_eq!(row_text(&ts, 0), "xy");
    // DCS string containing printable text
    let mut ts = t(20, 2);
    ts.feed_bytes(b"\x1bPhello world");
    ts.feed_bytes(b"\x1b\\ok");
    assert_eq!(row_text(&ts, 0), "ok");
    // incomplete UTF-8 followed by ASCII
    let mut ts = t(20, 2);
    ts.feed_bytes(b"\xe6\x97");
    ts.feed_bytes(b"abc");
    let r = row_text(&ts, 0);
    let mut refr = t(20, 2);
    refr.feed_reference(b"\xe6\x97abc");
    assert_eq!(r, row_text(&refr, 0));
}

#[test]
fn fast_path_minimal_utf8_then_escape() {
    for stream in [&b"%\xe6\x97\x1b[Kabc"[..], b"\xe6\x97abc", b"\xe6\x97\x1b[Kabc", b"x\xe6abc", b"\xe6\x97\xa5abc"] {
        let mut fast = t(20, 2);
        let mut refr = t(20, 2);
        fast.feed_bytes(stream);
        refr.feed_reference(stream);
        eprintln!("PROBE {:?}: fast {:?} ref {:?}", String::from_utf8_lossy(stream), row_text(&fast, 0), row_text(&refr, 0));
    }
}

/// Shrinks a diverging stream by deleting chunks while it still diverges.
fn diverges(cols: usize, rows: usize, stream: &[u8]) -> bool {
    let mut fast = t(cols, rows);
    let mut refr = t(cols, rows);
    fast.feed_bytes(stream);
    refr.feed_reference(stream);
    snapshot(&fast) != snapshot(&refr)
}

#[test]
#[ignore]
fn shrink_divergence() {
    let mut seed = 0x1234_5678_9ABC_DEF1u64;
    for round in 0..3000 {
        let (cols, rows) = [(5usize, 3usize), (10, 4), (20, 6), (80, 24), (1, 2), (2, 2)][round % 6];
        let stream = random_stream(&mut seed, 200 + (round % 700));
        let mut s2 = seed ^ (round as u64);
        let _ = &mut s2;
        if diverges(cols, rows, &stream) {
            let mut cur = stream.clone();
            let mut chunk = cur.len() / 2;
            while chunk >= 1 {
                let mut i = 0;
                while i < cur.len() {
                    let end = (i + chunk).min(cur.len());
                    let mut cand = cur.clone();
                    cand.drain(i..end);
                    if diverges(cols, rows, &cand) { cur = cand; } else { i += chunk; }
                }
                chunk /= 2;
            }
            let esc: String = cur.iter().map(|&b| if (0x20..0x7f).contains(&b) { (b as char).to_string() } else { format!("\\x{b:02x}") }).collect();
            eprintln!("SHRUNK {cols}x{rows}: {esc}");
            return;
        }
    }
}

#[test]
fn feed_cost_scales_linearly_with_input_size() {
    // Guards against accidentally quadratic scanning (re-validating the whole remaining input on
    // every call), which once turned a 19 MB benchmark into minutes.
    use std::time::Instant;
    let mixed: Vec<u8> = {
        let mut v = Vec::new();
        for i in 0..40 { v.extend_from_slice(format!("line {i} caf\u{e9} \u{65e5}\u{672c}\x1b[3{}mcolor\x1b[0m\r", i % 8).as_bytes()); }
        v
    };
    let ascii: Vec<u8> = (0..190).map(|i| b'a' + (i % 26) as u8).chain(*b"\r").collect();
    for (name, unit) in [("ascii", &ascii), ("mixed", &mixed)] {
        let time = |reps: usize| {
            let mut data = Vec::new();
            for _ in 0..reps { data.extend_from_slice(unit); }
            let mut best = f64::MAX;
            for _ in 0..5 {
                let mut ts = TerminalState::new(200, 50, 1000, CursorStyle::Block);
                let t0 = Instant::now();
                ts.feed_bytes(&data);
                best = best.min(t0.elapsed().as_secs_f64());
            }
            best
        };
        let (small, large) = (time(2_000), time(20_000)); // 10x the input
        let ratio = large / small.max(1e-9);
        assert!(ratio < 30.0, "{name}: 10x input took {ratio:.1}x time (expected ~10x, quadratic would be ~100x)");
    }
}

#[test]
#[ignore]
fn bench_unicode_breakdown() {
    use std::time::Instant;
    fn mbs(data: &[u8], runs: usize) -> f64 {
        let mut best = f64::MAX;
        for _ in 0..runs {
            let mut ts = TerminalState::new(200, 50, 10_000, CursorStyle::Block);
            let t0 = Instant::now(); ts.feed_bytes(data); best = best.min(t0.elapsed().as_secs_f64());
        }
        data.len() as f64 / 1e6 / best
    }
    let mk = |unit: &str, n: usize| { let mut v = Vec::new(); for i in 0..n { v.extend_from_slice(format!("{unit} {i}\r\n").as_bytes()); } v };
    eprintln!("UNI ascii only          : {:>6.0} MB/s", mbs(&mk("hello world and some more text here", 100_000), 5));
    eprintln!("UNI latin accents       : {:>6.0} MB/s", mbs(&mk("héllo wörld café ñandú çà", 100_000), 5));
    eprintln!("UNI cyrillic            : {:>6.0} MB/s", mbs(&mk("привет мир как дела", 100_000), 5));
    eprintln!("UNI cjk wide            : {:>6.0} MB/s", mbs(&mk("日本語のテキストです", 100_000), 5));
}

#[test]
fn probe_width_one_ranges() {
    use unicode_width::UnicodeWidthChar;
    for (name, lo, hi) in [("latin1+ext", 0xA0u32, 0x2FF), ("greek-armenian", 0x370, 0x58F), ("cyrillic", 0x400, 0x52F)] {
        let bad: Vec<String> = (lo..=hi).filter_map(char::from_u32).filter(|c| c.width() != Some(1)).map(|c| format!("U+{:04X}={:?}", c as u32, c.width())).collect();
        eprintln!("PROBE {name} {lo:#x}..={hi:#x}: {} chars not width 1: {:?}", bad.len(), &bad[..bad.len().min(8)]);
    }
}

#[test]
fn width_table_is_exact_for_every_code_point() {
    use unicode_width::UnicodeWidthChar;
    for cp in 0u32..=0x10FFFF {
        if let Some(c) = char::from_u32(cp) {
            assert_eq!(crate::terminal::grid::char_width_for_test(c), c.width().unwrap_or(0), "U+{cp:04X}");
        }
    }
}

#[test]
#[ignore]
fn bench_unicode_stages() {
    use std::time::Instant;
    let text: String = "héllo wörld café ñandú çà привет мир ".repeat(40);
    let n_chars = text.chars().count();
    let reps = 20_000usize;
    // stage 1: pure UTF-8 scan
    let t0 = Instant::now(); let mut acc = 0usize;
    for _ in 0..reps { acc += TerminalState::printable_utf8_prefix_for_test(text.as_bytes()); }
    let scan = t0.elapsed().as_secs_f64(); std::hint::black_box(acc);
    // stage 2: put_char loop
    let mut ts = TerminalState::new(200, 50, 10_000, CursorStyle::Block);
    let t0 = Instant::now();
    for _ in 0..reps { ts.term.print_text_run(&text); ts.term.active_grid_mut().cursor.col = 0; }
    let put = t0.elapsed().as_secs_f64();
    let per = |s: f64| s / (reps as f64 * n_chars as f64) * 1e9;
    eprintln!("UNISTAGE utf8 scan {:.2} ns/char | print_text_run {:.2} ns/char ({} chars)", per(scan), per(put), n_chars);
}

#[test]
#[ignore]
fn bench_per_line_cost() {
    use std::time::Instant;
    for (name, scrollback) in [("no scrollback", 0usize), ("10k scrollback", 10_000)] {
        for width in [200usize, 80] {
            let mut ts = TerminalState::new(width, 50, scrollback, CursorStyle::Block);
            let n = 400_000usize;
            let line = b"short line of text\r\n";
            let mut data = Vec::with_capacity(n * line.len());
            for _ in 0..n { data.extend_from_slice(line); }
            let t0 = Instant::now();
            ts.feed_bytes(&data);
            let dt = t0.elapsed().as_secs_f64();
            eprintln!("LINE {name:>15}, {width:>3} cols: {:.0} ns/line  ({:.0} MB/s)", dt / n as f64 * 1e9, data.len() as f64 / 1e6 / dt);
        }
    }
}

#[test]
fn used_len_matches_naive_scan_on_random_rows() {
    let mut seed = 0xABCDEF12345u64;
    let mut rnd = |m: u64| { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; seed % m };
    for _ in 0..20_000 {
        let len = rnd(260) as usize;
        let mut cells = vec![crate::terminal::grid::Cell::default(); len];
        for _ in 0..rnd(4) {
            if len > 0 { let i = rnd(len as u64) as usize; cells[i] = crate::terminal::grid::Cell::new('x', rnd(3) as u16); }
        }
        let naive = cells.iter().rposition(|c| !c.is_blank_default()).map_or(0, |i| i + 1);
        assert_eq!(crate::terminal::grid::used_len_for_test(&cells), naive, "len {len}");
    }
    for len in 0..40 { // exhaustive over tiny rows incl. block boundaries
        for pos in 0..len {
            let mut cells = vec![crate::terminal::grid::Cell::default(); len];
            cells[pos] = crate::terminal::grid::Cell::new('y', 0);
            assert_eq!(crate::terminal::grid::used_len_for_test(&cells), pos + 1);
        }
        assert_eq!(crate::terminal::grid::used_len_for_test(&vec![crate::terminal::grid::Cell::default(); len]), 0);
    }
}

// ---------------- search: behaviour ----------------
fn hits(ts: &TerminalState) -> Vec<(usize, usize, usize, usize)> {
    ts.term.search.matches.iter().map(|m| (m.start_row, m.start_col, m.end_row, m.end_col)).collect()
}

fn find(ts: &mut TerminalState, q: &str) -> Vec<(usize, usize, usize, usize)> {
    ts.term.search.close();
    search(ts, q);
    hits(ts)
}

#[test]
fn srch_non_overlapping_hits() {
    let mut ts = t(20, 3);
    ts.feed_bytes(b"aaaa");
    assert_eq!(find(&mut ts, "aa"), vec![(0, 0, 0, 1), (0, 2, 0, 3)]);
}

#[test]
fn srch_finds_text_broken_by_soft_wrap() {
    let mut ts = t(10, 4);
    ts.feed_bytes(b"0123456hello world"); // "hel" on row 0, "lo" on row 1
    assert_eq!(find(&mut ts, "hello"), vec![(0, 7, 1, 1)]);
    // cells on both rows highlight, nothing else does
    assert!(ts.term.search.is_match_cell(0, 7) && ts.term.search.is_match_cell(0, 9));
    assert!(ts.term.search.is_match_cell(1, 0) && ts.term.search.is_match_cell(1, 1));
    assert!(!ts.term.search.is_match_cell(0, 6) && !ts.term.search.is_match_cell(1, 2));
}

#[test]
fn srch_match_can_span_three_rows_and_hard_newlines_still_split() {
    let mut ts = t(4, 6);
    ts.feed_bytes(b"abcdefghijkl"); // exactly three wrapped rows
    assert_eq!(find(&mut ts, "cdefghij"), vec![(0, 2, 2, 1)]);
    let mut ts = t(10, 4);
    ts.feed_bytes(b"hel\r\nlo"); // a real newline: not one word
    assert!(find(&mut ts, "hello").is_empty());
}

#[test]
fn srch_case_accent_and_unicode_folding() {
    let mut ts = t(40, 3);
    ts.feed_bytes("STRASSE Straße İstanbul ΣΑΣ cafe café cafe\u{301}".as_bytes());
    assert_eq!(find(&mut ts, "strasse").len(), 1);
    assert_eq!(find(&mut ts, "STRAßE").len(), 1);
    assert_eq!(find(&mut ts, "istanbul").len(), 1);
    assert_eq!(find(&mut ts, "σας").len(), 1, "final sigma");
    assert_eq!(find(&mut ts, "cafe").len(), 3, "plain, precomposed and decomposed all match");
    assert_eq!(find(&mut ts, "café").len(), 3);
    assert_eq!(find(&mut ts, "cafe\u{301}").len(), 3);
}

#[test]
fn srch_wide_glyphs_report_both_columns() {
    let mut ts = t(30, 3);
    ts.feed_bytes("日本語 テスト".as_bytes());
    assert_eq!(find(&mut ts, "本語"), vec![(0, 2, 0, 5)]);
    assert_eq!(find(&mut ts, "ス"), vec![(0, 9, 0, 10)]);
    // a wide glyph pushed to the next row by the margin keeps its own columns
    let mut ts = t(5, 4);
    ts.feed_bytes("abcd日x".as_bytes());
    assert_eq!(find(&mut ts, "日x").len(), 1);
}

#[test]
fn srch_degenerate_queries_are_safe() {
    let mut ts = t(20, 3);
    ts.feed_bytes(b"hello");
    assert!(find(&mut ts, "").is_empty());
    assert!(find(&mut ts, "\u{301}").is_empty(), "a lone combining mark folds to nothing");
    assert!(find(&mut ts, &"x".repeat(300)).is_empty());
    assert!(find(&mut ts, "hellohello").is_empty(), "query longer than the line");
    let _ = find(&mut ts, " "); // a space query is legal; this only checks that it does not panic
    let empty = t(20, 3);
    let mut e = empty; assert!(find(&mut e, "a").is_empty());
}

#[test]
fn srch_navigation_wraps_and_selects_newest_first() {
    let mut ts = t(20, 3);
    for i in 0..10 { ts.feed_bytes(format!("Hello {i}\r\n").as_bytes()); }
    search(&mut ts, "hello");
    assert_eq!(ts.term.search.matches.len(), 10);
    assert_eq!(ts.term.search.current, Some(9), "newest first");
    ts.term.search_step(true);
    assert_eq!(ts.term.search.current, Some(0), "forward wraps to the oldest");
    ts.term.search_step(false);
    assert_eq!(ts.term.search.current, Some(9), "backward wraps to the newest");
    assert!(ts.term.search.matches.windows(2).all(|w| (w[0].start_row, w[0].start_col) < (w[1].start_row, w[1].start_col)), "sorted");
}

/// Brute-force reference on plain ASCII, independent of the optimized scanner.
fn reference_hits(rows: &[String], q: &str) -> Vec<(usize, usize)> {
    // logical lines are not wrapped here (each row ends with a hard newline)
    let q = q.to_lowercase();
    let mut out = vec![];
    for (r, line) in rows.iter().enumerate() {
        let l = line.to_lowercase();
        let lb = l.as_bytes(); let qb = q.as_bytes();
        let mut i = 0;
        while i + qb.len() <= lb.len() {
            if &lb[i..i + qb.len()] == qb { out.push((r, i)); i += qb.len(); } else { i += 1; }
        }
    }
    out
}

#[test]
fn srch_matches_brute_force_reference_on_random_text() {
    let mut seed = 0x5EED_1234u64;
    let mut rnd = |m: u64| { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; seed % m };
    for round in 0..300 {
        let mut ts = TerminalState::new(60, 8, 1000, CursorStyle::Block);
        let mut rows = Vec::new();
        for _ in 0..(5 + rnd(40)) {
            let len = rnd(50) as usize;
            let line: String = (0..len).map(|_| ['a', 'b', 'A', 'B', ' ', 'c'][rnd(6) as usize]).collect();
            ts.feed_bytes(format!("{line}\r\n").as_bytes());
            rows.push(line);
        }
        let q: String = (0..1 + rnd(3)).map(|_| ['a', 'b', 'A', 'c'][rnd(4) as usize]).collect();
        let got: Vec<(usize, usize)> = find(&mut ts, &q).iter().map(|h| (h.0, h.1)).collect();
        // rows scroll into scrollback in order, so row i of the text is abs row i
        let want = reference_hits(&rows, &q);
        assert_eq!(got, want, "round {round} query {q:?}");
    }
}

#[test]
fn srch_find_is_linear_in_the_amount_of_text() {
    use std::time::Instant;
    let time = |lines: usize| {
        let mut ts = TerminalState::new(120, 40, lines + 100, CursorStyle::Block);
        for i in 0..lines { ts.feed_bytes(format!("log line {i} some typical output text here\r\n").as_bytes()); }
        ts.term.search.open(); ts.term.search.push_char('z'); ts.term.search.push_char('q');
        let mut best = f64::MAX;
        for _ in 0..5 { let t0 = Instant::now(); ts.term.search_refresh(); best = best.min(t0.elapsed().as_secs_f64()); }
        best
    };
    let (small, large) = (time(4_000), time(40_000));
    assert!(large / small.max(1e-9) < 30.0, "10x text took {:.1}x time", large / small.max(1e-9));
}

#[test]
#[ignore]
fn bench_search_100k_lines() {
    use std::time::Instant;
    let mut ts = TerminalState::new(120, 40, 100_000, CursorStyle::Block);
    for i in 0..110_000 { ts.feed_bytes(format!("log line {i} some typical output text here with words\r\n").as_bytes()); }
    for q in ["l", "lo", "log line 5", "zzzz"] {
        ts.term.search.close(); ts.term.search.open();
        let mut total = 0.0; let mut n = 0;
        for c in q.chars() {
            ts.term.search.push_char(c);
            let t0 = Instant::now(); ts.term.search_refresh(); total += t0.elapsed().as_secs_f64() * 1e3; n += 1;
        }
        eprintln!("SEARCH100K query {q:?}: {:.1} ms avg per keystroke, {} matches", total / n as f64, ts.term.search.matches.len());
    }
}

#[test]
#[ignore]
fn bench_search_stages() {
    use std::time::Instant;
    let mut ts = TerminalState::new(120, 40, 100_000, CursorStyle::Block);
    for i in 0..110_000 { ts.feed_bytes(format!("log line {i} some typical output text here with words\r\n").as_bytes()); }
    let g = ts.term.active_grid();
    let total = g.total_rows();
    // stage A: just walking rows via row_by_abs
    let t0 = Instant::now(); let mut cells = 0usize;
    for r in 0..total { if let Some(row) = g.row_by_abs(r) { cells += row.cells.len(); } }
    let walk = t0.elapsed().as_secs_f64() * 1e3;
    // stage B: walking + touching every cell (wide/combining checks + ch())
    let t0 = Instant::now(); let mut n = 0usize;
    for r in 0..total { if let Some(row) = g.row_by_abs(r) { for c in row.cells.iter() { if !c.wide_spacer() && c.ch() != ' ' { n += 1; } } } }
    let touch = t0.elapsed().as_secs_f64() * 1e3;
    eprintln!("SSTAGE rows {total}, cells {cells}: walk {walk:.2} ms | touch every cell {touch:.2} ms (n={n})");
}

#[test]
#[ignore]
fn bench_reflow_phases() {
    use std::time::Instant;
    let line: Vec<u8> = (0..190).map(|i| b'a' + (i % 26) as u8).chain(*b"\r\n").collect();
    let mut d = Vec::new(); for _ in 0..100_000 { d.extend_from_slice(&line); }
    let mut ts = TerminalState::new(200, 50, 10_000, CursorStyle::Block);
    ts.feed_bytes(&d);
    let g = ts.term.active_grid();
    let t0 = Instant::now();
    let mut n = 0usize;
    for r in g.scrollback.iter() { n += r.cells.len(); }
    eprintln!("PHASE decode all {} rows ({} cells): {:?}", g.scrollback.len(), n, t0.elapsed());
    let rows: Vec<Vec<Cell>> = g.scrollback.iter().map(|r| r.cells.into_owned()).collect();
    let t0 = Instant::now();
    let mut sb = crate::terminal::scrollback::Scrollback::new();
    for r in &rows { sb.push_back(r, false); }
    eprintln!("PHASE encode all rows: {:?}", t0.elapsed());
}

#[test]
#[ignore]
fn bench_parser_ceiling() {
    use std::time::Instant;
    struct Nop; impl vte::Perform for Nop {
        fn print(&mut self, _: char) {} fn execute(&mut self, _: u8) {}
        fn csi_dispatch(&mut self, _: &vte::Params, _: &[u8], _: bool, _: char) {}
        fn osc_dispatch(&mut self, _: &[&[u8]], _: bool) {}
    }
    fn mbs(d: &[u8]) -> f64 {
        let mut best = f64::MAX;
        for _ in 0..5 { let mut p = vte::Parser::new(); let mut n = Nop; let t = Instant::now(); p.advance(&mut n, d); best = best.min(t.elapsed().as_secs_f64()); }
        d.len() as f64 / 1e6 / best
    }
    let mut sgr = Vec::new();
    for i in 0..100_000 { sgr.extend_from_slice(format!("\x1b[38;2;{};{};{}mcolor {i} text here\x1b[0m\r\n", i%256, (i*7)%256, (i*13)%256).as_bytes()); }
    eprintln!("CEIL vte on sgr stream   : {:.0} MB/s", mbs(&sgr));
    let mut tui = Vec::new();
    for i in 0..200_000 { tui.extend_from_slice(format!("\x1b[{};{}H\x1b[Kitem {i}", 1 + i % 48, 1 + (i * 7) % 100).as_bytes()); }
    eprintln!("CEIL vte on tui stream   : {:.0} MB/s", mbs(&tui));
    let mut link = Vec::new();
    for i in 0..60_000 { link.extend_from_slice(format!("\x1b]8;;https://example.com/{}\x07link {i}\x1b]8;;\x07 and text\r\n", i % 50).as_bytes()); }
    eprintln!("CEIL vte on osc8 stream  : {:.0} MB/s", mbs(&link));
    let mut uni = Vec::new();
    for i in 0..60_000 { uni.extend_from_slice(format!("日本語のテキスト {i} héllo wörld café\r\n").as_bytes()); }
    eprintln!("CEIL vte on unicode      : {:.0} MB/s", mbs(&uni));
}


#[test]
fn fast_width_blocks_match_unicode_width() {
    use unicode_width::UnicodeWidthChar;
    for cp in (0x800u32..0x1_0000).chain(0x1_0000..0x3_0000) {
        let Some(c) = char::from_u32(cp) else { continue };
        let want = c.width().unwrap_or(0);
        assert_eq!(crate::terminal::grid::char_width_for_test(c), want, "U+{cp:04X}");
    }
}

#[test]
fn wide_fast_path_matches_general_path_on_random_streams() {
    // Same stream through the fast path and through a parser that never takes it (one byte at a
    // time keeps `parser_ground` false after multi-byte starts), at several widths so wraps happen.
    let mut seed = 0xC0FFEEu64;
    let mut rnd = move |m: u64| { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; seed % m };
    for cols in [7usize, 8, 9, 20, 33] {
        let mut data = Vec::new();
        for _ in 0..3000 {
            match rnd(8) {
                0 => data.extend_from_slice(b"\r\n"),
                1 => data.extend_from_slice(format!("\x1b[{}G", 1 + rnd(cols as u64)).as_bytes()),
                2 => data.extend_from_slice(format!("\x1b[{}C", 1 + rnd(3)).as_bytes()),
                3 | 4 => data.extend_from_slice("日本語".as_bytes()),
                5 => data.extend_from_slice("é".as_bytes()),
                _ => data.extend_from_slice(b"ab"),
            }
        }
        let mut fast = TerminalState::new(cols, 12, 100, CursorStyle::Block);
        fast.feed_bytes(&data);
        let mut slow = TerminalState::new(cols, 12, 100, CursorStyle::Block);
        let mut parser = vte::Parser::<1024>::new_with_size();
        parser.advance(&mut slow.term, &data);
        let g1 = fast.term.active_grid();
        let g2 = slow.term.active_grid();
        for r in 0..g1.rows {
            assert_eq!(g1.lines[r].cells, g2.lines[r].cells, "cols {cols} row {r}");
        }
        assert_eq!((g1.cursor.row, g1.cursor.col, g1.cursor.wrap_pending), (g2.cursor.row, g2.cursor.col, g2.cursor.wrap_pending), "cols {cols} cursor");
    }
}


/// The single-pass scanner must agree with the obvious std-based definition on arbitrary bytes.
#[test]
fn printable_utf8_prefix_matches_reference_on_random_bytes() {
    fn reference(bytes: &[u8]) -> usize {
        let window = bytes.iter().position(|&b| b < 0x20 || b == 0x7F).unwrap_or(bytes.len());
        let candidate = &bytes[..window];
        let valid = match std::str::from_utf8(candidate) { Ok(s) => s.len(), Err(e) => e.valid_up_to() };
        let mut end = 0;
        let mut saw = false;
        for (i, ch) in std::str::from_utf8(&candidate[..valid]).unwrap_or("").char_indices() {
            if ch.is_control() { break; }
            saw |= !ch.is_ascii();
            end = i + ch.len_utf8();
        }
        if saw { end } else { 0 }
    }
    let mut seed = 0xDEADBEEFu64;
    let mut rnd = move |m: u64| { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; seed % m };
    let pieces: [&[u8]; 14] = [b"a", b" ", "é".as_bytes(), "日".as_bytes(), "😀".as_bytes(), b"\x1b", b"\n", b"\x7f",
        &[0xC2, 0x85], &[0xE0, 0x80, 0x80], &[0xED, 0xA0, 0x80], &[0xF4, 0x90, 0x80, 0x80], &[0xC0, 0xAF], &[0xE6, 0x97]];
    for _ in 0..200_000 {
        let mut v = Vec::new();
        for _ in 0..(1 + rnd(8)) {
            if rnd(6) == 0 { v.push(rnd(256) as u8); } else { v.extend_from_slice(pieces[rnd(pieces.len() as u64) as usize]); }
        }
        assert_eq!(TerminalState::printable_utf8_prefix_for_test(&v), reference(&v), "{v:02X?}");
    }
}








#[test]
fn blank_tail_hint_never_lies() {
    // After random streams, every row's hint must not claim more blank tail than is real:
    // cells [blank_from, cols) must all equal the default cell.
    let mut seed = 0xABCD_1234_FEDC_5678u64;
    let mut rnd = move |m: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % m
    };
    let pieces: [&[u8]; 24] = [
        b"hello world", b"\r\n", b"\r", b"\n", b"\t", b"\x08", b"\x1b[38;2;9;8;7m", b"\x1b[0m",
        b"\x1b[K", b"\x1b[2K", b"\x1b[1K", b"\x1b[2J", b"\x1b[H", b"\x1b[5;7H", b"\x1b[3;20H",
        b"\x1b[10X", b"\x1b[5P", b"\x1b[5@", b"\x1b[3L", b"\x1b[2M", b"\x1b[S", b"\x1b[3T",
        b"\x1b[7m", b"\x1b[41m",
    ];
    for (cols, rows) in [(10usize, 4usize), (40, 8), (80, 24)] {
        let mut ts = t(cols, rows);
        for step in 0..3000 {
            let mut buf = Vec::new();
            for _ in 0..(1 + rnd(6)) {
                buf.extend_from_slice(pieces[rnd(pieces.len() as u64) as usize]);
            }
            ts.feed_bytes(&buf);
            if step % 13 == 0 {
                let g = ts.term.active_grid();
                for r in 0..g.rows {
                    let hint = g.lines[r].blank_from as usize;
                    if hint == u16::MAX as usize {
                        continue;
                    }
                    for c in hint..g.cols {
                        assert_eq!(
                            g.lines[r].cells[c],
                            crate::terminal::grid::Cell::default(),
                            "row {r}: hint {hint} claims col {c} blank but it is {:?}",
                            g.lines[r].cells[c]
                        );
                    }
                }
            }
        }
        // final full check
        let g = ts.term.active_grid();
        for r in 0..g.rows {
            let hint = g.lines[r].blank_from as usize;
            if hint == u16::MAX as usize {
                continue;
            }
            for c in hint..g.cols {
                assert!(g.lines[r].cells[c] == crate::terminal::grid::Cell::default(), "final row {r} col {c}");
            }
        }
    }
}


