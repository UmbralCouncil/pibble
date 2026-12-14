//! Phase 3 protocol tests: OSC 133/8, kitty keyboard modes, synchronized
//! output, and hostile/oversized graphics payloads (must be inert).

use pibble::terminal::{new_pibble_engine, EngineEvent, SemanticKind, TerminalEngine};

fn engine() -> Box<dyn TerminalEngine> {
    new_pibble_engine(80, 24, 1000)
}

#[test]
fn osc133_markers_in_order_with_exit_code() {
    let mut e = engine();
    let trace: &[&[u8]] = &[
        b"\x1b]133;A\x07$ ",
        b"\x1b]133;B\x07echo hi\r\n",
        b"\x1b]133;C\x07hi\r\n",
        b"\x1b]133;D;0\x07",
    ];
    let mut events = Vec::new();
    for chunk in trace {
        events.extend(e.feed(chunk));
    }
    let markers: Vec<(SemanticKind, Option<i32>)> = events
        .iter()
        .filter_map(|ev| match ev {
            EngineEvent::SemanticMarker {
                kind, exit_code, ..
            } => Some((*kind, *exit_code)),
            _ => None,
        })
        .collect();
    assert_eq!(
        markers,
        vec![
            (SemanticKind::PromptStart, None),
            (SemanticKind::CommandStart, None),
            (SemanticKind::OutputStart, None),
            (SemanticKind::CommandFinished, Some(0)),
        ]
    );
    // Offsets are increasing char positions in the projection.
    let offsets: Vec<usize> = events
        .iter()
        .filter_map(|ev| match ev {
            EngineEvent::SemanticMarker { offset, .. } => Some(*offset),
            _ => None,
        })
        .collect();
    assert!(offsets.windows(2).all(|w| w[0] <= w[1]), "{offsets:?}");
    assert!(e.all_text().contains("echo hi"));
}

#[test]
fn osc133_split_across_feeds() {
    let sequence = b"\x1b]133;D;3\x1b\\";
    for split in 1..sequence.len() {
        let mut e = engine();
        assert!(e.feed(&sequence[..split]).is_empty(), "split {split}");
        let events = e.feed(&sequence[split..]);
        assert!(
            matches!(
                &events[..],
                [EngineEvent::SemanticMarker {
                    kind: SemanticKind::CommandFinished,
                    exit_code: Some(3),
                    ..
                }]
            ),
            "split {split}"
        );
    }
}

#[test]
fn osc133_drives_command_block_index() {
    use pibble::command_blocks::CommandBlocks;

    let mut e = engine();
    let mut blocks = CommandBlocks::new();
    for chunk in [
        &b"\x1b]133;A\x07$ "[..],
        &b"\x1b]133;B\x07echo hello\r\n"[..],
        &b"\x1b]133;C\x07hello\r\n"[..],
        &b"\x1b]133;D;0\x07"[..],
    ] {
        for ev in e.feed(chunk) {
            if let EngineEvent::SemanticMarker {
                kind,
                exit_code,
                offset,
            } = ev
            {
                blocks.on_marker(kind, exit_code, offset);
            }
        }
    }
    let text = e.all_text();
    let slice = |start: usize, end: usize| -> String {
        text.chars().skip(start).take(end - start).collect()
    };
    assert_eq!(blocks.blocks().len(), 1);
    let b = &blocks.blocks()[0];
    assert_eq!(slice(b.prompt_start, b.command_start.unwrap()), "$ ");
    assert_eq!(
        slice(b.command_start.unwrap(), b.output_start.unwrap()),
        "echo hello\n"
    );
    assert_eq!(slice(b.output_start.unwrap(), b.end.unwrap()), "hello\n");
    assert_eq!(b.exit_code, Some(0));
}

#[test]
fn osc8_hyperlink_cells_surfaced() {
    let mut e = engine();
    let _ = e.feed(b"\x1b]8;;https://example.com\x07link\x1b]8;;\x07 plain");
    let snap = e.snapshot(0);
    let row = &snap.lines[0];
    assert_eq!(row[0].hyperlink.as_deref(), Some("https://example.com"));
    assert_eq!(row[3].hyperlink.as_deref(), Some("https://example.com"));
    assert_eq!(row[4].hyperlink, None);
    assert_eq!(row[5].text, "p");
}

#[test]
fn kitty_keyboard_modes_tracked() {
    let mut e = engine();
    assert_eq!(e.keyboard_modes(), 0);
    let _ = e.feed(b"\x1b[>1u"); // push disambiguate
    assert_eq!(e.keyboard_modes(), 1);
    let _ = e.feed(b"\x1b[>15u"); // push all flags
    assert_eq!(e.keyboard_modes(), 15);
    let _ = e.feed(b"\x1b[<u"); // pop one
    assert_eq!(e.keyboard_modes(), 1);
    let _ = e.feed(b"\x1b[=0u"); // replace with none (mode 0 behavior=replace? vte maps = flags;behavior)
    assert_eq!(e.keyboard_modes(), 0);
}

#[test]
fn synchronized_output_applies_on_esu() {
    let mut e = engine();
    let _ = e.feed(b"\x1b[?2026hSYNCED-TEXT");
    let _ = e.feed(b"\x1b[?2026l");
    assert!(e.all_text().contains("SYNCED-TEXT"), "{:?}", e.all_text());
}

#[test]
fn hostile_graphics_payloads_are_inert() {
    let mut e = engine();
    // Sixel-style DCS payload (unterminated garbage then ST), kitty APC
    // payload, and an oversized OSC — none may corrupt the grid or panic.
    let mut payload: Vec<u8> = Vec::new();
    payload.extend_from_slice(b"\x1bPq#0;2;0;0;0~");
    payload.extend(vec![b'~'; 4096]);
    payload.extend_from_slice(b"\x1b\\");
    payload.extend_from_slice(b"\x1b_Ga=T,f=100;");
    payload.extend(vec![b'A'; 8192]);
    payload.extend_from_slice(b"\x1b\\");
    payload.extend_from_slice(b"\x1b]1337;File=size=999999999:xxxx\x07");
    payload.extend_from_slice(b"after-graphics");
    let _ = e.feed(&payload);
    let text = e.all_text();
    assert!(text.contains("after-graphics"), "{text:?}");
    // Engine still fully functional afterwards.
    let _ = e.feed(b"\r\nstill-works");
    assert!(e.all_text().contains("still-works"));
}

#[test]
fn osc52_load_event_carries_formatter() {
    let mut e = engine();
    let events = e.feed(b"\x1b]52;c;?\x07");
    let loaded = events.iter().find_map(|ev| match ev {
        EngineEvent::ClipboardLoad { format, .. } => Some(format),
        _ => None,
    });
    // vte may or may not surface load queries depending on form; if it
    // does, the formatter must produce a well-formed OSC 52 reply.
    if let Some(format) = loaded {
        let reply = format.call("hello");
        assert!(reply.starts_with("\x1b]52;c;"), "{reply:?}");
        assert!(reply.contains("aGVsbG8="), "{reply:?}");
    }
}

#[test]
fn narrow_terminal_wide_char_no_panic() {
    // Audit regression: a wide char in a 1-column terminal must not
    // index out of bounds writing its spacer cell.
    let mut e = new_pibble_engine(1, 3, 10);
    let _ = e.feed("界a界".as_bytes());
    let _ = e.snapshot(0);
    assert!(!e.all_text().is_empty());
    let mut e2 = new_pibble_engine(2, 3, 10);
    let _ = e2.feed("ab界cd".as_bytes());
    assert!(e2.all_text().contains("界"));
}

#[test]
fn projection_oob_guards() {
    let e = new_pibble_engine(10, 2, 10);
    assert_eq!(e.line_char_len(9999), 0);
    assert_eq!(e.line_text(9999), "");
}
#[test]
fn modify_other_keys_negotiation_and_reset() {
    let mut engine = pibble::terminal::new_engine(80, 24, 0);
    engine.feed(b"\x1b[>4;2m");
    assert_eq!(engine.modify_other_keys(), 2);
    engine.feed(b"\x1b[>4m");
    assert_eq!(engine.modify_other_keys(), 0);
}

