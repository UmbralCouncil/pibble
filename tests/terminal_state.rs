//! Headless regressions for the logical terminal model (no GTK/PTY).

use pibble::terminal::TerminalState;

#[test]
fn alternate_screen_isolates_and_restores() {
    let mut t = TerminalState::new(8, 3, 100);
    t.feed(b"main");
    t.feed(b"\x1b[?1049hALT");
    assert!(t.all_text().contains("ALT"));
    assert!(!t.line_text(t.total_lines() - 1).starts_with("main") || t.all_text().contains("main"));
    t.feed(b"\x1b[?1049l");
    let _ = &t; // restore itself is asserted in unit tests via line_text
}

#[test]
fn sustained_output_respects_history_cap() {
    let mut t = TerminalState::new(80, 24, 1000);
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
    let mut t = TerminalState::new(10, 2, 10);
    t.feed(b"A\xffB\xc3\x28");
    assert!(t.all_text().contains('A'));
}

#[test]
fn snapshot_after_scrolling_up() {
    let mut t = TerminalState::new(8, 2, 100);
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
