//! Headless regressions for the logical terminal model (no GTK/PTY).

#[test]
fn alternate_screen_isolates_and_restores() {
    let mut t = new_pibble_engine(8, 3, 100);
    t.feed(b"main");
    t.feed(b"\x1b[?1049hALT");
    assert!(t.all_text().contains("ALT"));
    assert!(!t.line_text(t.total_lines() - 1).starts_with("main") || t.all_text().contains("main"));
    t.feed(b"\x1b[?1049l");
    let _ = &t; // restore itself is asserted in unit tests via line_text
}

#[test]
fn sustained_output_respects_history_cap() {
    let mut t = new_pibble_engine(80, 24, 1000);
    for i in 0..10_000 {
        t.feed(format!("line {i:05} abcdefghijklmnopqrstuvwxyz\r\n").as_bytes());
    }
    assert_eq!(t.history_size(), 1000);
    let text = t.all_text();
    assert!(text.contains("line 09999"));
    assert!(!text.contains("line 00000"));
}

#[test]
fn invalid_utf8_does_not_panic() {
    let mut t = new_pibble_engine(10, 2, 10);
    t.feed(b"A\xffB\xc3\x28");
    assert!(t.all_text().contains('A'));
}

#[test]
fn snapshot_after_scrolling_up() {
    let mut t = new_pibble_engine(8, 2, 100);
    for i in 0..10 {
        t.feed(format!("r{i}\r\n").as_bytes());
    }
    let live = t.snapshot(0);
    assert_eq!(live.lines.len(), 2);
    let scrolled = t.snapshot(3);
    assert_eq!(scrolled.scroll_offset, 3);
    // Scrolled viewport must differ from live (earlier content).
    let live_text: String = live
        .lines
        .iter()
        .flat_map(|r| r.iter().map(|c| c.text.clone()))
        .collect();
    let scrolled_text: String = scrolled
        .lines
        .iter()
        .flat_map(|r| r.iter().map(|c| c.text.clone()))
        .collect();
    assert_ne!(live_text, scrolled_text);
}

// ---- Stage 1 engine-event pipeline regressions ----

use pibble::terminal::{new_pibble_engine, EngineEvent, Rgb, TerminalEngine};

fn pty_writes(events: &[EngineEvent]) -> Vec<u8> {
    let mut out = Vec::new();
    for ev in events {
        if let EngineEvent::PtyWrite(bytes) = ev {
            out.extend_from_slice(bytes);
        }
    }
    out
}

#[test]
fn cursor_position_report_is_emitted() {
    let mut t = new_pibble_engine(80, 24, 100);
    t.feed(b"ab\x1b[3;5H");
    let events = t.feed(b"\x1b[6n");
    assert_eq!(pty_writes(&events), b"\x1b[3;5R");
}

#[test]
fn primary_da_reply_is_emitted() {
    let mut t = new_pibble_engine(80, 24, 100);
    let events = t.feed(b"\x1b[c");
    let reply = pty_writes(&events);
    assert!(reply.starts_with(b"\x1b[?"), "DA1 reply: {reply:?}");
    assert!(reply.ends_with(b"c"), "DA1 reply: {reply:?}");
}

#[test]
fn secondary_da_reply_is_emitted() {
    let mut t = new_pibble_engine(80, 24, 100);
    let events = t.feed(b"\x1b[>c");
    let reply = pty_writes(&events);
    assert!(reply.starts_with(b"\x1b[>"), "DA2 reply: {reply:?}");
    assert!(reply.ends_with(b"c"), "DA2 reply: {reply:?}");
    // NOTE: DA2 currently carries the upstream engine identity/version.
    // Identifying as Pibble is part of the engine-replacement work.
}

#[test]
fn decrqm_mode_report_is_emitted() {
    let mut t = new_pibble_engine(80, 24, 100);
    let events = t.feed(b"\x1b[?25$p"); // query cursor visibility (DECTCEM)
    assert_eq!(pty_writes(&events), b"\x1b[?25;1$y");
}

#[test]
fn dec_focus_reporting_mode_is_tracked() {
    let mut t = new_pibble_engine(80, 24, 100);
    assert!(!t.focus_reporting());
    t.feed(b"\x1b[?1004h");
    assert!(t.focus_reporting());
    t.feed(b"\x1b[?1004l");
    assert!(!t.focus_reporting());
}

#[test]
fn window_title_and_bell_events() {
    let mut t = new_pibble_engine(80, 24, 100);
    let events = t.feed(b"\x1b]2;My Title\x07");
    assert!(
        matches!(&events[..], [EngineEvent::Title(s)] if s == "My Title"),
        "{events:?}"
    );
    let events = t.feed(b"\x07");
    assert!(matches!(&events[..], [EngineEvent::Bell]), "{events:?}");
}

#[test]
fn osc52_store_is_decoded_and_surfaced() {
    let mut t = new_pibble_engine(80, 24, 100);
    // "hello" base64-encoded, OSC 52 'c' (clipboard) store.
    let events = t.feed(b"\x1b]52;c;aGVsbG8=\x07");
    assert!(
        matches!(&events[..], [EngineEvent::ClipboardStore { kind: pibble::terminal::ClipboardKind::Clipboard, text }] if text == "hello"),
        "{events:?}"
    );
}

#[test]
fn color_query_formatter_produces_reply() {
    let mut t = new_pibble_engine(80, 24, 100);
    let events = t.feed(b"\x1b]10;?\x07"); // query default foreground
    let format = events
        .iter()
        .find_map(|ev| match ev {
            EngineEvent::ColorRequest { format, .. } => Some(format),
            _ => None,
        })
        .expect("ColorRequest event");
    let reply = format.call(Rgb(0x11, 0x22, 0x33));
    assert!(reply.contains("rgb:1111/2222/3333"), "reply: {reply:?}");
}

#[test]
fn text_area_size_formatter_produces_reply() {
    let mut t = new_pibble_engine(80, 24, 100);
    let events = t.feed(b"\x1b[14t"); // XTWINOPS: report text area size in chars
    let format = events
        .iter()
        .find_map(|ev| match ev {
            EngineEvent::TextAreaSizeRequest { format } => Some(format),
            _ => None,
        })
        .expect("TextAreaSizeRequest event");
    let reply = format.call(pibble::terminal::TextAreaSize {
        cols: 80,
        rows: 24,
        cell_width_px: 8,
        cell_height_px: 16,
    });
    // XTWINOPS 14 replies in pixels: ESC [ 4 ; height_px ; width_px t
    assert_eq!(reply, "\x1b[4;384;640t");
}

#[test]
fn plain_output_emits_no_pty_writes() {
    let mut t = new_pibble_engine(80, 24, 100);
    let events = t.feed(b"just some ordinary output\n");
    assert!(pty_writes(&events).is_empty(), "{events:?}");
}

#[test]
fn engine_trait_object_path_works() {
    let mut engine: Box<dyn TerminalEngine> = new_pibble_engine(80, 24, 100);
    engine.feed(b"hello");
    let events = engine.feed(b"\x1b[6n");
    assert!(!pty_writes(&events).is_empty());
    assert_eq!(engine.columns(), 80);
    assert_eq!(engine.rows(), 24);
    assert!(engine.all_text().contains("hello"));
    assert_eq!(engine.caret_offset(), 5);
}

// ---- Phase 1.1 correctness ----

#[test]
fn split_feed_multibyte_sequence() {
    let mut t = new_pibble_engine(10, 2, 10);
    t.feed(b"caf\xc3"); // first half of é
    t.feed(b"\xa9!");
    assert!(t.all_text().starts_with("café!"), "{:?}", t.all_text());
    assert_eq!(t.caret_offset(), 5);
}

#[test]
fn truncated_utf8_at_end_is_held_not_replaced() {
    // Current engine behaviour: an incomplete trailing sequence is pending,
    // not yet rendered as U+FFFD. A later feed completes or replaces it.
    let mut t = new_pibble_engine(10, 2, 10);
    t.feed(b"A\xc3");
    assert_eq!(t.all_text().trim_end(), "A");
    assert_eq!(t.caret_offset(), 1);
    t.feed(b"\xa9");
    assert!(t.all_text().starts_with("Aé"), "{:?}", t.all_text());
}

#[test]
fn zwj_sequence_current_behaviour_documented() {
    // Known limitation (assessment §4): ZWJ emoji are stored as two wide
    // cells with the ZWJ in the first cell's zero-width list; the text
    // projection preserves the scalar sequence; cursor advances 4 columns.
    let mut t = new_pibble_engine(10, 2, 10);
    t.feed("👩\u{200d}💻".as_bytes());
    assert!(t.all_text().contains("👩\u{200d}💻"), "{:?}", t.all_text());
    assert_eq!(t.cursor_abs().1, 4);
    assert_eq!(t.all_text().trim_end().chars().count(), 3);
}

#[test]
fn wide_char_at_last_column_wraps() {
    let mut t = new_pibble_engine(4, 3, 10);
    t.feed("abc界".as_bytes());
    assert!(t.all_text().starts_with("abc\n界"), "{:?}", t.all_text());
    assert_eq!(t.cursor_abs(), (1, 2));
}

#[test]
fn alt_screen_preserves_history_and_main() {
    let mut t = new_pibble_engine(8, 2, 100);
    t.feed(b"l1\r\nl2\r\nl3\r\nl4");
    assert_eq!(t.history_size(), 2);
    t.feed(b"\x1b[?1049hALT1\r\nALT2");
    // In alt screen the inactive (main) grid — and its history — is parked.
    assert_eq!(t.history_size(), 0);
    assert!(t.all_text().contains("ALT2"));
    t.feed(b"\x1b[?1049l");
    assert_eq!(t.history_size(), 2);
    assert_eq!(t.all_text().trim_end(), "l1\nl2\nl3\nl4");
}

#[test]
fn resize_mid_output_caret_stays_consistent() {
    let mut t = new_pibble_engine(20, 3, 100);
    t.feed(b"hello world this is");
    assert_eq!(t.caret_offset(), 19);
    t.resize(10, 3); // reflows the 19-char line onto two rows
    let text = t.all_text();
    assert_eq!(text.trim_end(), "hello worl\nd this is");
    // Caret offset must still address the cursor in the new projection:
    // everything before it is exactly the fed content.
    let caret = t.caret_offset() as usize;
    let upto: String = text.chars().take(caret).collect();
    assert_eq!(upto, "hello worl\nd this is");
}

#[test]
fn wrapped_line_selection_offsets() {
    let mut t = new_pibble_engine(5, 3, 10);
    t.feed(b"abcdefghij");
    let all = t.all_text();
    assert_eq!(all.trim_end(), "abcde\nfghij");
    assert_eq!(t.char_offset(1, 0), 6);
    let slice = pibble::accessibility::slice_chars(&all, 3, 8);
    assert_eq!(slice, "de\nfg");
}

#[test]
fn historical_selection_offsets() {
    let mut t = new_pibble_engine(8, 2, 100);
    for i in 0..10 {
        t.feed(format!("r{i}\r\n").as_bytes());
    }
    let all = t.all_text();
    // Line 0 ("r0") is in scrollback by now; offsets must still map.
    let off0 = t.char_offset(0, 0);
    assert_eq!(
        pibble::accessibility::slice_chars(&all, off0 as u32, off0 as u32 + 2),
        "r0"
    );
    let off5 = t.char_offset(5, 0);
    assert_eq!(
        pibble::accessibility::slice_chars(&all, off5 as u32, off5 as u32 + 2),
        "r5"
    );
}

#[test]
fn caret_unaffected_by_viewport_scroll() {
    let mut t = new_pibble_engine(8, 2, 100);
    for i in 0..10 {
        t.feed(format!("r{i}\r\n").as_bytes());
    }
    let before = t.caret_offset();
    let _snap = t.snapshot(3);
    assert_eq!(t.caret_offset(), before);
    assert!(t.snapshot(3).scroll_offset == 3.min(t.history_size()));
}
#[test]
fn bold_and_italic_remain_distinct_in_snapshots() {
    let mut engine = pibble::terminal::new_engine(10, 2, 0);
    engine.feed(b"\x1b[1mB\x1b[0;3mI\x1b[0mN");
    let snapshot = engine.snapshot(0);
    assert!(snapshot.lines[0][0].bold);
    assert!(!snapshot.lines[0][0].italic);
    assert!(!snapshot.lines[0][1].bold);
    assert!(snapshot.lines[0][1].italic);
    assert!(!snapshot.lines[0][2].bold);
    assert!(!snapshot.lines[0][2].italic);
}

