//! Phase 2 golden regression tests.
//!
//! formerly the differential oracle suite (alacritty vs Pibble engine).
//! The oracle dependency has been removed entirely (Stage 5); these
//! traces now assert the golden values captured from the oracle while
//! parity held. Resize tests assert engine properties (the grow-resize
//! cursor remap intentionally diverges from the oracle — see
//! docs/phase-2.md).

use pibble::terminal::{new_pibble_engine, EngineEvent};

/// (expected all_text (Rust-escaped), caret, cursor col, cursor row, history)
type Golden = (&'static str, &'static str, u32, (usize, usize), usize);
const GOLDENS: &[Golden] = &[
    (
        "altscreen",
        "main-1\nmain-2\nmain-3\nmain-4\nmain-5-after",
        40,
        (12, 4),
        0,
    ),
    ("charset", "┌─┐\n│ plain\n\n", 11, (7, 1), 0),
    ("cursor", "\nbelow-clear\n\n\n\n\n\n", 12, (11, 1), 0),
    ("decaln", "EEEEEEEEEE\nEEEEEEEEEE\nEEEEEEEEEE", 0, (0, 0), 0),
    ("insdel", "new-line-1\ntailopqrst\n\n\n\n", 15, (4, 1), 0),
    ("insert-mode", "abXYZcdef\n\n\n\n", 5, (5, 0), 0),
    ("origin-mode", "top\n\n ORIGIN\n\n\n", 3, (3, 0), 0),
    (
        "plain",
        "hello world\nsecond line\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n",
        24,
        (0, 2),
        0,
    ),
    ("ris-reset", "plain after reset\n\n\n", 17, (17, 0), 0),
    (
        "scroll-region",
        "r1\nmore\nmoremore\nstill\nend\nbottom",
        33,
        (6, 5),
        0,
    ),
    (
        "sgr",
        "Bold plain redgreenbg\nidxrgb italundinv\ndim strike hidden end\n\n\n\n\n\n\n",
        61,
        (21, 2),
        0,
    ),
    (
        "tabs",
        "a\t      b\t      X  tabbed\t   e\nndxt\n    no-cr-line\n\n\n",
        33,
        (2, 1),
        0,
    ),
    ("wide", "界 界 e\u{301} 😀 done\n\n\n\n", 14, (0, 1), 0),
    ("wide-edge", "abc\n界\n", 5, (2, 1), 0),
    ("zwj", "👩\u{200d}💻\n\n", 3, (4, 0), 0),
];

fn run_pair(name: &str, cols: u16, rows: u16, chunks: &[&[u8]]) {
    let mut e = new_pibble_engine(cols, rows, 1000);
    let mut events = Vec::new();
    for chunk in chunks {
        events.extend(e.feed(chunk));
    }
    let _ = events;
    if name == "scrollback" {
        let expected: Vec<String> = (0..200).map(|i| format!("line {i}")).collect();
        let mut expected = expected.join("\n");
        expected.push('\n');
        assert_eq!(e.all_text(), expected, "scrollback text");
        assert_eq!(e.caret_offset(), 1690);
        assert_eq!(e.history_size(), 191);
        assert_eq!(e.snapshot(0).cursor.map(|c| (c.col, c.row)), Some((0, 9)));
        return;
    }
    let (_, text, caret, cursor, hist) = GOLDENS
        .iter()
        .find(|(n, ..)| *n == name)
        .unwrap_or_else(|| panic!("no golden for {name}"));
    assert_eq!(&e.all_text(), text, "{name}: all_text");
    assert_eq!(e.caret_offset(), *caret, "{name}: caret");
    assert_eq!(
        e.snapshot(0).cursor.map(|c| (c.col, c.row)),
        Some(*cursor),
        "{name}: cursor"
    );
    assert_eq!(e.history_size(), *hist, "{name}: history");
}

#[test]
fn plain_and_scrollback() {
    run_pair("plain", 80, 24, &[b"hello world\r\nsecond line\r\n"]);
    let mut big = String::new();
    for i in 0..200 {
        big.push_str(&format!("line {i}\r\n"));
    }
    run_pair("scrollback", 40, 10, &[big.as_bytes()]);
}

#[test]
fn sgr_colors_and_attrs() {
    run_pair(
        "sgr",
        40,
        10,
        &[
            b"\x1b[1mBold\x1b[0m plain \x1b[31mred\x1b[42mgreenbg\x1b[0m\r\n",
            b"\x1b[38;5;196midx\x1b[48;2;10;20;30mrgb\x1b[0m \x1b[3mital\x1b[4mund\x1b[7minv\x1b[0m\r\n",
            b"\x1b[2mdim\x1b[22m \x1b[9mstrike\x1b[29m \x1b[8mhidden\x1b[0m end",
        ],
    );
}

#[test]
fn cursor_addressing_and_erasure() {
    run_pair(
        "cursor",
        30,
        8,
        &[
            b"0123456789ABCDEFGHIJ\r\n",
            b"\x1b[1;5HXX\x1b[K\r\n",  // CUP + EL right
            b"second\x1b[2K\r\n",      // EL all
            b"\x1b[1Jabove-clear\r\n", // ED above (cursor anywhere)
            b"bottom text\x1b[2;1H\x1b[Jbelow-clear",
        ],
    );
}

#[test]
fn insert_delete_ops() {
    run_pair(
        "insdel",
        20,
        6,
        &[
            b"abcdefghij\r\nklmnopqrst\r\n",
            b"\x1b[H\x1b[4@\x1b[2P\r\n",         // ICH 4 at home, DCH 2
            b"\x1b[H\x1b[Lnew-line-1\r\n\x1b[M", // IL then DL at row2
            b"tail",
        ],
    );
}

#[test]
fn alt_screen_switch() {
    run_pair(
        "altscreen",
        20,
        5,
        &[
            b"main-1\r\nmain-2\r\nmain-3\r\nmain-4\r\nmain-5",
            b"\x1b[?1049hALT-A\r\nALT-B",
            b"\x1b[?1049l",
            b"-after",
        ],
    );
}

#[test]
fn scroll_region() {
    run_pair(
        "scroll-region",
        20,
        6,
        &[
            b"r1\r\nr2\r\nr3\r\nr4\r\nr5\r\nr6",
            b"\x1b[2;5r\x1b[2;1Hscrolled\r\nmore\r\nmoremore\r\nstill\r\nend",
            b"\x1b[r\x1b[6;1Hbottom",
        ],
    );
}

#[test]
fn tabs_backspace_cr_lf() {
    run_pair(
        "tabs",
        30,
        6,
        &[b"a\tb\tc\x08X\r\nnext\nno-cr-line\r\x1b[1;20Htabbed\tend"],
    );
}

#[test]
fn wide_and_combining() {
    run_pair("wide", 20, 5, &["界 界 e\u{301} 😀 done\r\n".as_bytes()]);
    run_pair("wide-edge", 4, 3, &["abc界".as_bytes()]);
    run_pair("zwj", 10, 3, &["👩\u{200d}💻".as_bytes()]);
}

#[test]
fn insert_mode_and_origin() {
    run_pair("insert-mode", 20, 5, &[b"abcdef\x1b[1;3H\x1b[4hXYZ\x1b[4l"]);
    run_pair(
        "origin-mode",
        20,
        6,
        &[b"\x1b[2;5r\x1b[?6h\x1b[2;2HORIGIN\x1b[?6l\x1b[1;1Htop"],
    );
}

#[test]
fn dec_special_charset() {
    // ESC ( 0 selects DEC special graphics as G0.
    run_pair("charset", 20, 4, &[b"\x1b(0lqk\r\nx\x1b(B plain"]);
}

#[test]
fn decaln_and_reset() {
    run_pair("decaln", 10, 3, &[b"\x1b#8"]);
    run_pair(
        "ris-reset",
        20,
        4,
        &[b"junk text\x1b[31mred\x1bcplain after reset"],
    );
}

#[test]
fn da2_shape_differs_by_design() {
    let mut mine = pibble::terminal::new_pibble_engine(80, 24, 100);
    let events = mine.feed(b"\x1b[>c");
    let writes: Vec<u8> = events
        .iter()
        .flat_map(|e| {
            if let EngineEvent::PtyWrite(b) = e {
                b.clone()
            } else {
                vec![]
            }
        })
        .collect();
    assert!(writes.starts_with(b"\x1b[>0;"), "{writes:?}");
    assert!(writes.ends_with(b"c"), "{writes:?}");
    assert_ne!(
        writes, b"\x1b[>0;2600;1c",
        "must not impersonate the previous engine version"
    );
}

#[test]
fn title_bell_clipboard_events_match_kinds() {
    let mut mine = pibble::terminal::new_pibble_engine(80, 24, 100);
    let events = mine.feed(b"\x1b]2;T\x07\x07\x1b]52;c;aGVsbG8=\x07");
    let kinds: Vec<&str> = events
        .iter()
        .map(|e| match e {
            EngineEvent::Title(_) => "title",
            EngineEvent::Bell => "bell",
            EngineEvent::ClipboardStore { .. } => "clipstore",
            _ => "other",
        })
        .collect();
    assert_eq!(kinds, ["title", "bell", "clipstore"]);
}

#[test]
fn shortening_a_pane_keeps_the_prompt_visible() {
    let mut e = new_pibble_engine(80, 40, 1000);
    e.feed(b"shell$ ");
    e.resize(80, 20);
    let view = e.snapshot(0);
    assert_eq!(view.lines[0][0].text, "s");
    assert_eq!(view.cursor.map(|c| (c.col, c.row)), Some((7, 0)));
    assert_eq!(view.history_size, 0);
}

#[test]
fn resize_reflow_properties() {
    let mut e = new_pibble_engine(20, 5, 1000);
    let _ = e.feed(b"hello world this is a long line");
    e.resize(10, 5);
    assert_eq!(e.columns(), 10);
    assert!(e.all_text().contains("hello worl"));
    assert!(e.all_text().contains("d this is"));
    let _ = e.feed(b" more text here\r\nnext line");
    e.resize(33, 8);
    assert_eq!(e.columns(), 33);
    assert_eq!(e.rows(), 8);
    let all = e.all_text();
    assert!(all.contains("hello world this is a long line"), "{all:?}");
    assert!(all.contains("next line"), "{all:?}");
    assert!((e.caret_offset() as usize) <= e.total_chars());
}

#[test]
fn resize_with_history_properties() {
    let mut e = new_pibble_engine(20, 4, 1000);
    let mut big = String::new();
    for i in 0..50 {
        big.push_str(&format!("history line {i} with some text\r\n"));
    }
    let _ = e.feed(big.as_bytes());
    e.resize(10, 4);
    // Wrapped lines contain '\n' in the projection; compare unwrapped.
    assert!(e.all_text().replace('\n', "").contains("history line 49"));
    e.resize(24, 6);
    let all = e.all_text().replace('\n', "");
    assert!(all.contains("history line 0"), "early history preserved");
    assert!(all.contains("history line 49"), "tail preserved");
}

#[test]
fn replies_cpr_and_decrqm() {
    let mut e = new_pibble_engine(80, 24, 100);
    let _ = e.feed(b"ab\x1b[3;5H");
    let events = e.feed(b"\x1b[6n\x1b[?25$p\x1b[?2004$p\x1b[5n");
    let writes: Vec<u8> = events
        .iter()
        .flat_map(|ev| {
            if let EngineEvent::PtyWrite(b) = ev {
                b.clone()
            } else {
                vec![]
            }
        })
        .collect();
    assert_eq!(writes, b"\x1b[3;5R\x1b[?25;1$y\x1b[?2004;2$y\x1b[0n");
}
