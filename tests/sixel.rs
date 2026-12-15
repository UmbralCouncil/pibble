use pibble::terminal::{new_engine, EngineEvent};

const RED: &[u8] = b"\x1bP0;1q\"1;1;2;6#1;2;100;0;0!2~\x1b\\";

#[test]
fn synchronized_redraw_finishes_without_another_pty_byte() {
    let data = b"\x1b[?2026hrestored text\x1b[?2026l";
    for split in 0..=data.len() {
        let mut engine = new_engine(40, 10, 100);
        engine.feed(&data[..split]);
        engine.feed(&data[split..]);
        assert!(engine.all_text().contains("restored text"), "split {split}");
    }
}

#[test]
fn split_dcs_payloads_render_identically() {
    for split in 0..=RED.len() {
        let mut engine = new_engine(40, 10, 100);
        engine.set_cell_size(8, 16);
        engine.feed(&RED[..split]);
        engine.feed(&RED[split..]);
        let graphics = engine.graphics(0);
        assert_eq!(graphics.len(), 1, "split {split}");
        let graphic = &graphics[0];
        assert_eq!((graphic.image.width, graphic.image.height), (2, 6));
        assert!(graphic
            .image
            .pixels
            .chunks_exact(4)
            .all(|pixel| pixel == [255, 0, 0, 255]));
        assert_eq!(engine.snapshot(0).cursor.unwrap().row, 1);
        assert!(!engine.all_text().contains("100"));
    }
}

#[test]
fn sixel_palette_bands_and_transparency() {
    let mut engine = new_engine(40, 10, 100);
    engine.feed(b"\x1bP0;1q\"1;1;2;12#1;2;100;0;0@$#2;2;0;100;0?@-#3;1;0;50;100A\x1b\\");
    let image = &engine.graphics(0)[0].image;
    assert_eq!(&image.pixels[..8], &[255, 0, 0, 255, 0, 255, 0, 255]);
    assert_eq!(&image.pixels[8..12], &[0, 0, 0, 0]);
    let blue = (7 * 2) * 4;
    assert_eq!(&image.pixels[blue..blue + 4], &[0, 0, 255, 255]);
}

#[test]
fn graphics_clear_scroll_resize_and_alternate_screen() {
    let mut engine = new_engine(40, 3, 100);
    engine.feed(RED);
    engine.resize(30, 3);
    assert_eq!(engine.graphics(0).len(), 1);
    assert_eq!(engine.graphics(0)[0].row, 0);
    engine.feed(b"\x1b[?1049h");
    assert!(engine.graphics(0).is_empty());
    engine.feed(RED);
    engine.feed(b"\x1b[?1049l");
    assert_eq!(engine.graphics(0).len(), 1);
    engine.feed(b"\n\n\n");
    assert!(engine.graphics(0).is_empty());
    assert_eq!(engine.graphics(2).len(), 1);
    engine.feed(b"\x1b[3J\x1b[2J");
    assert!(engine.graphics(2).is_empty());
}

#[test]
fn shrinking_the_pane_preserves_images_above_the_cursor() {
    let mut engine = new_engine(40, 10, 100);
    engine.feed(RED);
    engine.resize(20, 9);
    assert_eq!(engine.graphics(0)[0].row, 0);
    assert_eq!(engine.history_size(), 0);
}

#[test]
fn display_mode_preserves_the_text_cursor() {
    let mut engine = new_engine(40, 10, 100);
    engine.feed(b"\x1b[4;6H\x1b[?80h");
    engine.feed(RED);
    let graphic = &engine.graphics(0)[0];
    assert_eq!((graphic.col, graphic.row), (0, 0));
    let cursor = engine.snapshot(0).cursor.unwrap();
    assert_eq!((cursor.col, cursor.row), (5, 3));
}

#[test]
fn canceled_malformed_and_oversized_images_recover_to_text() {
    for sequence in [
        b"\x1bPq~\x18after".as_slice(),
        b"\x1bPq~\x1b[0mafter",
        b"\x1bPq!999999999999999999999~\x1b\\after",
        b"\x1bPq\"1;1;9999;9999~\x1b\\after",
        b"\x1bPq#999999~\x1b\\after",
    ] {
        let mut engine = new_engine(40, 10, 100);
        engine.feed(sequence);
        assert!(engine.graphics(0).is_empty());
        assert!(engine.all_text().contains("after"));
    }
}

#[test]
fn advertises_sixel() {
    let mut engine = new_engine(40, 10, 100);
    assert!(engine
        .feed(b"\x1b[c")
        .iter()
        .any(|event| matches!(event, EngineEvent::PtyWrite(bytes) if bytes == b"\x1b[?62;4c")));
}

#[test]
fn excessive_payload_is_discarded_and_following_text_survives() {
    let mut engine = new_engine(40, 10, 100);
    engine.feed(b"\x1bPq");
    let chunk = vec![b'?'; 8192];
    for _ in 0..513 {
        engine.feed(&chunk);
    }
    engine.feed(b"\x1b\\after");
    assert!(engine.graphics(0).is_empty());
    assert!(engine.all_text().contains("after"));
}

#[test]
fn synchronized_tmux_redraw_replaces_the_same_image_at_its_cursor() {
    let mut engine = new_engine(40, 10, 100);
    engine.feed(RED);
    engine.feed(b"\x1b[5;1H\x1b[?2026h\x1b[H");
    engine.feed(RED);
    engine.feed(b"\x1b[?2026l");
    let graphics = engine.graphics(0);
    assert_eq!(graphics.len(), 1);
    assert_eq!(graphics[0].row, 0);
}
