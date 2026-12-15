//! Logical terminal state: the `TerminalEngine` trait, engine events,
//! snapshots and plain-text projection types. The concrete engine is
//! Pibble-owned (`pibble_engine`); no third-party terminal engine is
//! linked (alacritty_terminal was removed entirely in Phase 2 Stage 5).
//!
//! This module has no GTK or PTY dependency. Rendering and accessibility
//! consume [`Snapshot`]/[`TerminalEngine::all_text`] read-only; neither mutates
//! terminal contents. Unicode is handled at the *cell* level: a wide cell
//! holds one `char` plus zero-width combining characters and occupies two
//! columns. Text offsets are Unicode scalar counts (matching GTK's
//! `GtkAccessibleText` character offsets) and wide-spacer filler cells
//! contribute no characters to the text projection.

use std::sync::Arc;
use vte::ansi::{Color, NamedColor, Rgb as TermRgb};

/// An sRGB color resolved to concrete bytes (theme/indexed colors resolved).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const fn to_f32(self) -> (f32, f32, f32) {
        (
            self.0 as f32 / 255.0,
            self.1 as f32 / 255.0,
            self.2 as f32 / 255.0,
        )
    }
}

/// Default terminal colors, coordinated with the GTK theme.
pub const DEFAULT_FG: Rgb = Rgb(0xed, 0xf0, 0xf8);
pub const DEFAULT_BG: Rgb = Rgb(0x0d, 0x10, 0x17);
pub const CURSOR_COLOR: Rgb = Rgb(0xb7, 0xa0, 0xff);

const NAMED: [Rgb; 16] = [
    Rgb(0x2e, 0x34, 0x40), // Black
    Rgb(0xbf, 0x61, 0x6a), // Red
    Rgb(0xa3, 0xbe, 0x8c), // Green
    Rgb(0xeb, 0xcb, 0x8b), // Yellow
    Rgb(0x81, 0xa1, 0xc1), // Blue
    Rgb(0xb4, 0x8e, 0xad), // Magenta
    Rgb(0x88, 0xc0, 0xd0), // Cyan
    Rgb(0xe5, 0xe9, 0xf0), // White
    Rgb(0x4c, 0x56, 0x6a), // BrightBlack
    Rgb(0xff, 0x5f, 0x56), // BrightRed
    Rgb(0x27, 0xc3, 0x3c), // BrightGreen
    Rgb(0xff, 0xbd, 0x2e), // BrightYellow
    Rgb(0x4d, 0x9f, 0xff), // BrightBlue
    Rgb(0xff, 0x7a, 0xb2), // BrightMagenta
    Rgb(0x00, 0xd6, 0xff), // BrightCyan
    Rgb(0xff, 0xff, 0xff), // BrightWhite
];

fn resolve_named(named: NamedColor) -> Rgb {
    match named {
        NamedColor::Foreground => DEFAULT_FG,
        NamedColor::Cursor => CURSOR_COLOR,
        NamedColor::Background => DEFAULT_BG,
        NamedColor::Black => NAMED[0],
        NamedColor::Red => NAMED[1],
        NamedColor::Green => NAMED[2],
        NamedColor::Yellow => NAMED[3],
        NamedColor::Blue => NAMED[4],
        NamedColor::Magenta => NAMED[5],
        NamedColor::Cyan => NAMED[6],
        NamedColor::White => NAMED[7],
        NamedColor::BrightBlack => NAMED[8],
        NamedColor::BrightRed => NAMED[9],
        NamedColor::BrightGreen => Rgb(0x27, 0xc3, 0x3c),
        NamedColor::BrightYellow => NAMED[11],
        NamedColor::BrightBlue => Rgb(0x4d, 0x9f, 0xff),
        NamedColor::BrightMagenta => NAMED[13],
        NamedColor::BrightCyan => NAMED[14],
        NamedColor::BrightWhite => NAMED[15],
        NamedColor::DimBlack => NAMED[0],
        NamedColor::DimRed => NAMED[1],
        NamedColor::DimGreen => NAMED[2],
        NamedColor::DimYellow => NAMED[3],
        NamedColor::DimBlue => NAMED[4],
        NamedColor::DimMagenta => NAMED[5],
        NamedColor::DimCyan => NAMED[6],
        NamedColor::DimWhite => NAMED[7],
        NamedColor::BrightForeground | NamedColor::DimForeground => DEFAULT_FG,
    }
}

/// Standard xterm 256-color palette for indexed colors 16..=255.
fn indexed(index: u8) -> Rgb {
    match index {
        0..=15 => NAMED[index as usize],
        16..=231 => {
            const STEPS: [u8; 6] = [0, 95, 135, 175, 215, 255];
            let i = index - 16;
            Rgb(
                STEPS[(i / 36) as usize],
                STEPS[((i % 36) / 6) as usize],
                STEPS[(i % 6) as usize],
            )
        }
        232..=255 => {
            let v = 8 + (index - 232) * 10;
            Rgb(v, v, v)
        }
    }
}

pub fn resolve_color(color: Color) -> Rgb {
    match color {
        Color::Named(named) => resolve_named(named),
        Color::Spec(TermRgb { r, g, b }) => Rgb(r, g, b),
        Color::Indexed(i) => indexed(i),
    }
}

/// One terminal cell in a snapshot. `text` is the base char plus any
/// zero-width combining characters. Wide-spacer filler cells have
/// `wide_spacer == true` and empty text.
#[derive(Clone, Debug, PartialEq)]
pub struct CellSnap {
    pub text: String,
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub wide_spacer: bool,
    /// OSC 8 hyperlink URI covering this cell, if any.
    pub hyperlink: Option<String>,
    /// Global character offset of this cell in [`TerminalEngine::all_text`]
    /// coordinates (for spacers: the offset of the preceding wide char + its
    /// char count; rendering/selection only use non-spacer cells).
    pub offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorPos {
    pub col: usize,
    pub row: usize, // visible row, 0-based from the top of the screen
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    /// Viewport rows, top first. Each row has exactly `cols` cells.
    pub lines: Vec<Vec<CellSnap>>,
    /// Absolute line index for each viewport row (parallel to `lines`).
    /// Indices follow the engine's line numbering and shift when history
    /// evicts; treat them as identity hints for damage tracking, not as
    /// stable addresses across calls.
    pub row_ids: Vec<usize>,
    /// Content generation per viewport row (parallel to `lines`): a
    /// deterministic hash of the row's resolved cells. Identical rows
    /// produce identical generations across snapshots, so a renderer can
    /// diff successive snapshots row-by-row and repaint only rows whose
    /// generation changed. Additive only — never affects cell contents.
    pub row_gens: Vec<u64>,
    pub cursor: Option<CursorPos>,
    pub cols: usize,
    pub rows: usize,
    pub history_size: usize,
    /// Lines scrolled up from the bottom (0 = live bottom).
    pub scroll_offset: usize,
}

/// Which clipboard an OSC 52 sequence targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardKind {
    Clipboard,
    Selection,
}

/// Formatter carried by a clipboard-load request: given the clipboard text,
/// produces the bytes to write back to the PTY. Retained so a future
/// allow-policy can honour the request without engine involvement.
pub struct ClipboardFormatter(pub Arc<dyn Fn(&str) -> String + Send + Sync + 'static>);
impl std::fmt::Debug for ClipboardFormatter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ClipboardFormatter(..)")
    }
}
impl ClipboardFormatter {
    pub fn call(&self, text: &str) -> String {
        (self.0)(text)
    }
}

/// Formatter carried by a colour query (OSC 4/10/11/12 replies).
pub struct ColorFormatter(pub Arc<dyn Fn(Rgb) -> String + Send + Sync + 'static>);
impl std::fmt::Debug for ColorFormatter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ColorFormatter(..)")
    }
}
impl ColorFormatter {
    pub fn call(&self, rgb: Rgb) -> String {
        (self.0)(rgb)
    }
}

/// Pixel size snapshot supplied to a text-area-size reply formatter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextAreaSize {
    pub cols: u16,
    pub rows: u16,
    pub cell_width_px: u16,
    pub cell_height_px: u16,
}

/// Formatter carried by a text-area-size request (XTWINOPS 14 reply).
pub struct TextAreaSizeFormatter(pub Arc<dyn Fn(TextAreaSize) -> String + Send + Sync + 'static>);
impl std::fmt::Debug for TextAreaSizeFormatter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TextAreaSizeFormatter(..)")
    }
}
impl TextAreaSizeFormatter {
    pub fn call(&self, size: TextAreaSize) -> String {
        (self.0)(size)
    }
}

/// Side-effect events emitted by the terminal engine while parsing.
///
/// Ownership (Stage 1 pipeline): the *engine* decides an event occurred;
/// `TerminalEngine::feed` collects and returns them; the *widget* applies
/// policy (PTY write-back, window title, clipboard deny-by-default, bell
/// log); the *PTY layer* only transports bytes. The engine never touches
/// GTK, the clipboard, or the PTY directly.
#[derive(Debug)]
pub enum EngineEvent {
    /// Bytes the application must write back to the PTY (CPR, DA, mode and
    /// colour replies). Dropping these breaks apps that query the terminal.
    PtyWrite(Vec<u8>),
    /// OSC 0/2 window title.
    Title(String),
    /// Title reset requested.
    ResetTitle,
    /// BEL received.
    Bell,
    /// OSC 52 store request (application wants to set our clipboard).
    ClipboardStore { kind: ClipboardKind, text: String },
    /// OSC 52 load request (application wants clipboard contents written
    /// back via `format`).
    ClipboardLoad {
        kind: ClipboardKind,
        format: ClipboardFormatter,
    },
    /// Colour query reply formatter (OSC 4/10/11/12).
    ColorRequest {
        index: usize,
        format: ColorFormatter,
    },
    /// Text-area-size reply formatter (XTWINOPS 14).
    TextAreaSizeRequest { format: TextAreaSizeFormatter },
    /// Cursor blink state changed (informational).
    CursorBlinkingChange,
    /// Mouse cursor shape may need updating (informational).
    MouseCursorDirty,
    /// New content available (informational; polling already covers us).
    Wakeup,
    /// Engine requested shutdown.
    Exit,
    /// Child process exited (from engines that track it; ours does not
    /// currently emit this — the PTY waiter owns child lifecycle).
    ChildExit(Option<i32>),
    /// OSC 133 semantic marker (shell integration). `offset` is the char
    /// offset in the text projection at the moment the marker was parsed.
    SemanticMarker {
        kind: SemanticKind,
        exit_code: Option<i32>,
        offset: usize,
    },
}

/// OSC 133 marker kinds (FinalTerm / iTerm2 shell integration spec).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SemanticKind {
    /// `A` — prompt start.
    PromptStart,
    /// `B` — prompt end / command input start.
    CommandStart,
    /// `C` — command output start.
    OutputStart,
    /// `D` — command finished (carries exit code when reported).
    CommandFinished,
}

/// The engine contract the rest of Pibble depends on. Stage 1: only the
/// implemented by the Pibble-owned engine (`pibble_engine`); the widget,
/// renderer, and accessibility layers depend only on this trait.
pub trait TerminalEngine {
    fn set_cell_size(&mut self, _width: u16, _height: u16) {}
    fn cell_size(&self) -> (u16, u16) {
        (0, 0)
    }
    fn graphics(&self, _scroll_offset: usize) -> Vec<sixel::Graphic> {
        Vec::new()
    }
    /// Feed PTY bytes; returns engine events (replies, title, ...) in order.
    fn feed(&mut self, bytes: &[u8]) -> Vec<EngineEvent>;
    fn resize(&mut self, cols: u16, rows: u16);
    fn columns(&self) -> usize;
    fn rows(&self) -> usize;
    fn history_size(&self) -> usize;
    fn total_lines(&self) -> usize;
    fn total_chars(&self) -> usize;
    fn snapshot(&self, scroll_offset: usize) -> Snapshot;
    fn all_text(&self) -> String;
    fn line_text(&self, abs_line: usize) -> String;
    fn line_char_len(&self, abs_line: usize) -> usize;
    fn char_offset(&self, abs_line: usize, col: usize) -> usize;
    fn position_of_offset(&self, offset: usize) -> (usize, usize);
    fn caret_offset(&self) -> u32;
    fn bracketed_paste(&self) -> bool;
    /// `(absolute_line, col)` of the cursor.
    fn cursor_abs(&self) -> (usize, usize);
    /// Kitty keyboard protocol flags currently in effect (0 = none).
    fn keyboard_modes(&self) -> u32 {
        0
    }
    fn modify_other_keys(&self) -> u8 {
        0
    }
    /// Whether DEC application cursor key mode (DECCKM) is active.
    fn application_cursor_keys(&self) -> bool {
        false
    }
    /// Whether the application requested DEC focus-in/focus-out reports.
    fn focus_reporting(&self) -> bool {
        false
    }
    /// Whether the application enabled mouse reporting (1000/1002/1003):
    /// wheel and button events belong to the application, not scrollback.
    fn mouse_reporting(&self) -> bool {
        false
    }
    /// Whether SGR (1006) mouse encoding was requested.
    fn sgr_mouse(&self) -> bool {
        false
    }
    /// Whether mouse motion reporting (1002/1003) was requested.
    fn mouse_motion_reporting(&self) -> bool {
        false
    }
    /// Whether the alternate screen buffer is currently active.
    fn on_alternate_screen(&self) -> bool {
        false
    }
}

/// Encode a mouse report for applications that enabled mouse reporting
/// (modes 1000/1002/1003; 1006 = SGR encoding).
/// `button` is the protocol button code (0 left, 1 middle, 2 right,
/// 64 wheel-up, 65 wheel-down) — motion adds 32. `col`/`row` are
/// 1-based cell coordinates, clamped to the encodable range.
pub fn mouse_report(button: u32, col: i32, row: i32, sgr: bool, release: bool) -> Vec<u8> {
    let col = col.clamp(1, 223);
    let row = row.clamp(1, 223);
    if sgr {
        let fin = if release && button < 64 { 'm' } else { 'M' };
        format!("\x1b[<{};{};{}{}", button, col, row, fin).into_bytes()
    } else {
        // X10: release is encoded as button 3.
        let code = if release && button < 64 { 3 } else { button };
        vec![
            0x1b,
            b'[',
            b'M',
            (code + 32) as u8,
            (col + 32) as u8,
            (row + 32) as u8,
        ]
    }
}

pub mod pibble_engine;
pub mod sixel;

/// Construct the Pibble-owned engine as a trait object.
pub fn new_pibble_engine(cols: u16, rows: u16, scrollback: usize) -> Box<dyn TerminalEngine> {
    Box::new(pibble_engine::PibbleEngine::new(cols, rows, scrollback))
}

/// Construct the terminal engine. (The `PIBBLE_ENGINE` env var is
/// ignored now that only the Pibble-owned engine remains.)
pub fn new_engine(cols: u16, rows: u16, scrollback: usize) -> Box<dyn TerminalEngine> {
    new_pibble_engine(cols, rows, scrollback)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> Box<dyn TerminalEngine> {
        new_pibble_engine(8, 3, 100)
    }

    #[test]
    fn grid_scrollback_and_alt_screen() {
        let mut t = state();
        t.feed(b"one\r\ntwo\r\nthree\r\nfour");
        assert_eq!(t.line_text(t.total_lines() - 3), "two");
        assert_eq!(t.line_text(t.total_lines() - 1), "four");
        assert_eq!(t.history_size(), 1);
        t.feed(b"\x1b[?1049hALT");
        assert!(t.line_text(t.total_lines() - 1).ends_with("ALT"));
        t.feed(b"\x1b[?1049l");
        assert_eq!(t.line_text(t.total_lines() - 1), "four");
    }

    #[test]
    fn resize_keeps_state() {
        let mut t = state();
        t.feed(b"hello");
        t.resize(10, 4);
        assert_eq!(t.columns(), 10);
        assert_eq!(t.rows(), 4);
        assert!(t.all_text().contains("hello"));
    }

    #[test]
    fn scrollback_is_capped() {
        let mut t = new_pibble_engine(80, 24, 50);
        for i in 0..200 {
            t.feed(format!("line{i}\r\n").as_bytes());
        }
        assert_eq!(t.history_size(), 50);
    }

    #[test]
    fn wide_and_combining_chars() {
        let mut t = new_pibble_engine(30, 3, 10);
        t.feed("界 e\u{301} 😀".as_bytes());
        let text = t.all_text();
        assert!(text.contains('界'));
        assert!(text.contains("\u{301}"));
        // Char offsets count scalars, not cells: "界" is 1 char in 2 cells.
        let (line, col_after_wide) = (0usize, 1usize);
        assert_eq!(t.char_offset(line, col_after_wide), 1);
    }

    #[test]
    fn snapshot_offsets_match_text() {
        let mut t = state();
        t.feed(b"ab\r\ncdef");
        let all = t.all_text();
        let snap = t.snapshot(0);
        for row in &snap.lines {
            for cell in row {
                if cell.wide_spacer || cell.text.trim().is_empty() && cell.text == " " {
                    continue;
                }
                if !cell.text.is_empty() && cell.text != " " {
                    let got: String = all
                        .chars()
                        .skip(cell.offset)
                        .take(cell.text.chars().count())
                        .collect();
                    assert_eq!(got, cell.text, "offset {} in {all:?}", cell.offset);
                }
            }
        }
    }

    #[test]
    fn row_generations_track_content() {
        let mut t = state();
        let a = t.snapshot(0);
        let b = t.snapshot(0);
        assert_eq!(a.row_ids, b.row_ids);
        assert_eq!(a.row_gens, b.row_gens, "unchanged rows keep generations");

        t.feed(b"x");
        let c = t.snapshot(0);
        let changed: Vec<usize> = (0..c.rows)
            .filter(|&r| c.row_gens[r] != a.row_gens[r])
            .collect();
        assert_eq!(changed, vec![0], "only the written row is damaged");

        t.feed(b"\r\ny");
        let d = t.snapshot(0);
        assert_ne!(d.row_gens[1], c.row_gens[1]);
        assert_eq!(d.row_gens[0], c.row_gens[0], "untouched row stable");

        // Scrolling shifts which absolute lines are visible; ids point at
        // the shifted lines (use a 2-row engine so history exists).
        let mut t2 = new_pibble_engine(10, 2, 10);
        t2.feed(b"a\r\nb\r\nc");
        let live = t2.snapshot(0);
        let scrolled = t2.snapshot(1);
        assert_eq!(scrolled.row_ids.len(), scrolled.rows);
        assert_eq!(scrolled.row_ids[0] + 1, live.row_ids[0]);
    }

    #[test]
    fn caret_offset_tracks_cursor() {
        let mut t = state();
        t.feed(b"ab");
        assert_eq!(t.caret_offset(), 2);
        t.feed(b"\r\nxyz");
        assert_eq!(t.caret_offset(), 6); // "ab\nxyz" -> cursor after z
    }
}
