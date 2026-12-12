//! Phase 2 differential tests: the Pibble-owned engine must match the
//! alacritty-backed engine (oracle) cell-for-cell on the MUST corpus
//! (docs/engine-replacement-assessment.md §5). DA2 identity intentionally
//! differs and is checked by shape only.

use pibble::terminal::{EngineEvent, TerminalEngine, TerminalState};

type CellKey = (
    String,
    pibble::terminal::Rgb,
    pibble::terminal::Rgb,
    bool,
    bool,
    bool,
    bool,
);

#[allow(clippy::type_complexity)]
fn snap_key(
    e: &dyn TerminalEngine,
) -> (
    String,
    u32,
    Option<(usize, usize)>,
    usize,
    Vec<Vec<CellKey>>,
) {
    let snap = e.snapshot(0);
    let cells: Vec<Vec<CellKey>> = snap
        .lines
        .iter()
        .map(|row| {
            row.iter()
                .map(|c| {
                    (
                        c.text.clone(),
                        c.fg,
                        c.bg,
                        c.bold,
                        c.italic,
                        c.underline,
                        c.wide_spacer,
                    )
                })
                .collect()
        })
        .collect();
    let cursor = snap.cursor.map(|c| (c.col, c.row));
    (
        e.all_text(),
        e.caret_offset(),
        cursor,
        e.history_size(),
        cells,
    )
}

fn run_pair(name: &str, cols: u16, rows: u16, chunks: &[&[u8]]) {
    let mut oracle = TerminalState::new(cols, rows, 1000);
    let mut mine = pibble::terminal::new_pibble_engine(cols, rows, 1000);
    let mut oracle_events = Vec::new();
    let mut my_events = Vec::new();
    for chunk in chunks {
        oracle_events.extend(oracle.feed(chunk));
        my_events.extend(mine.feed(chunk));
    }
    let (o_text, o_caret, o_cursor, o_hist, o_cells) = snap_key(&oracle);
    let (m_text, m_caret, m_cursor, m_hist, m_cells) = snap_key(mine.as_mut());
    assert_eq!(o_text, m_text, "{name}: all_text diverged");
    assert_eq!(o_caret, m_caret, "{name}: caret diverged");
    assert_eq!(o_cursor, m_cursor, "{name}: cursor diverged");
    assert_eq!(o_hist, m_hist, "{name}: history size diverged");
    if o_cells != m_cells {
        for (r, (orow, mrow)) in o_cells.iter().zip(m_cells.iter()).enumerate() {
            if orow != mrow {
                let shown: Vec<String> = orow
                    .iter()
                    .zip(mrow.iter())
                    .enumerate()
                    .filter(|(_, (o, m))| o != m)
                    .map(|(c, (o, m))| format!("col{c}: oracle={o:?} mine={m:?}"))
                    .collect();
                panic!("{name}: row {r} diverged:\n{}", shown.join("\n"));
            }
        }
        panic!("{name}: cell grids diverged");
    }
    // Compare PTY-write replies byte-for-byte (DA2 excluded by not using
    // it here; its shape is checked in its own test).
    let o_writes: Vec<u8> = oracle_events
        .iter()
        .flat_map(|e| {
            if let EngineEvent::PtyWrite(b) = e {
                b.clone()
            } else {
                vec![]
            }
        })
        .collect();
    let m_writes: Vec<u8> = my_events
        .iter()
        .flat_map(|e| {
            if let EngineEvent::PtyWrite(b) = e {
                b.clone()
            } else {
                vec![]
            }
        })
        .collect();
    assert_eq!(o_writes, m_writes, "{name}: PTY replies diverged");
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
fn resize_reflow_shrink_and_grow() {
    {
        let chunks_after: &[&[u8]] = &[b" more text here", b"\r\nnext line"];
        let mut oracle = TerminalState::new(20, 5, 1000);
        let mut mine = pibble::terminal::new_pibble_engine(20, 5, 1000);
        let _ = oracle.feed(b"hello world this is a long line");
        let _ = mine.feed(b"hello world this is a long line");
        oracle.resize(10, 5);
        mine.resize(10, 5);
        assert_eq!(
            snap_key(&oracle).0,
            snap_key(mine.as_mut()).0,
            "shrink text"
        );
        assert_eq!(
            snap_key(&oracle).2,
            snap_key(mine.as_mut()).2,
            "shrink cursor"
        );
        for c in chunks_after {
            let _ = oracle.feed(c);
            let _ = mine.feed(c);
        }
        assert_eq!(
            snap_key(&oracle),
            snap_key(mine.as_mut()),
            "after shrink+feed"
        );
        oracle.resize(33, 8);
        mine.resize(33, 8);
        assert_eq!(snap_key(&oracle), snap_key(mine.as_mut()), "grow");
    }
}

#[test]
fn resize_with_history() {
    let mut oracle = TerminalState::new(20, 4, 1000);
    let mut mine = pibble::terminal::new_pibble_engine(20, 4, 1000);
    let mut big = String::new();
    for i in 0..50 {
        big.push_str(&format!("history line {i} with some text\r\n"));
    }
    let _ = oracle.feed(big.as_bytes());
    let _ = mine.feed(big.as_bytes());
    oracle.resize(10, 4);
    mine.resize(10, 4);
    assert_eq!(
        snap_key(&oracle),
        snap_key(mine.as_mut()),
        "history shrink reflow"
    );
    oracle.resize(24, 6);
    mine.resize(24, 6);
    assert_eq!(
        snap_key(&oracle),
        snap_key(mine.as_mut()),
        "history grow reflow"
    );
}

#[test]
fn replies_cpr_and_decrqm() {
    let mut oracle = TerminalState::new(80, 24, 100);
    let mut mine = pibble::terminal::new_pibble_engine(80, 24, 100);
    let _ = oracle.feed(b"ab\x1b[3;5H");
    let _ = mine.feed(b"ab\x1b[3;5H");
    let oe = oracle.feed(b"\x1b[6n\x1b[?25$p\x1b[?2004$p\x1b[5n");
    let me = mine.feed(b"\x1b[6n\x1b[?25$p\x1b[?2004$p\x1b[5n");
    let ow: Vec<u8> = oe
        .iter()
        .flat_map(|e| {
            if let EngineEvent::PtyWrite(b) = e {
                b.clone()
            } else {
                vec![]
            }
        })
        .collect();
    let mw: Vec<u8> = me
        .iter()
        .flat_map(|e| {
            if let EngineEvent::PtyWrite(b) = e {
                b.clone()
            } else {
                vec![]
            }
        })
        .collect();
    assert_eq!(ow, mw);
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
        "must not impersonate alacritty version"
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
