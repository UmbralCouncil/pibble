//! Logical terminal state: owns the VT engine (`alacritty_terminal`) and
//! exposes immutable snapshots plus plain-text projections.
//!
//! This module has no GTK or PTY dependency. Rendering and accessibility
//! consume [`Snapshot`]/[`TerminalState::all_text`] read-only; neither mutates
//! terminal contents. Unicode is handled at the *cell* level: a wide cell
//! holds one `char` plus zero-width combining characters and occupies two
//! columns. Text offsets are Unicode scalar counts (matching GTK's
//! `GtkAccessibleText` character offsets) and wide-spacer filler cells
//! contribute no characters to the text projection.

use alacritty_terminal::event::{Event as TermEvent, EventListener, WindowSize};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{test::TermSize, ClipboardType, Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor, Rgb as TermRgb, StdSyncHandler};
use std::cell::RefCell;
use std::sync::{Arc, Mutex};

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

/// Default theme (Phase 1; theming is a later milestone).
pub const DEFAULT_FG: Rgb = Rgb(0xd8, 0xde, 0xe9);
pub const DEFAULT_BG: Rgb = Rgb(0x1e, 0x24, 0x30);
pub const CURSOR_COLOR: Rgb = Rgb(0xd8, 0xde, 0xe9);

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
        NamedColor::Foreground | NamedColor::Cursor => DEFAULT_FG,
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
    /// Global character offset of this cell in [`TerminalState::all_text`]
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
/// `TerminalState::feed` collects and returns them; the *widget* applies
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
}

fn map_clipboard_kind(kind: ClipboardType) -> ClipboardKind {
    match kind {
        ClipboardType::Clipboard => ClipboardKind::Clipboard,
        ClipboardType::Selection => ClipboardKind::Selection,
    }
}

/// Shared collecting listener cloned into the `Term`. `feed()` drains it.
#[derive(Clone, Default)]
struct CollectingListener {
    events: Arc<Mutex<Vec<EngineEvent>>>,
}

impl EventListener for CollectingListener {
    fn send_event(&self, event: TermEvent) {
        let mapped = match event {
            TermEvent::MouseCursorDirty => EngineEvent::MouseCursorDirty,
            TermEvent::Title(title) => EngineEvent::Title(title),
            TermEvent::ResetTitle => EngineEvent::ResetTitle,
            TermEvent::ClipboardStore(kind, text) => EngineEvent::ClipboardStore {
                kind: map_clipboard_kind(kind),
                text,
            },
            TermEvent::ClipboardLoad(kind, format) => EngineEvent::ClipboardLoad {
                kind: map_clipboard_kind(kind),
                format: ClipboardFormatter(format),
            },
            TermEvent::ColorRequest(index, format) => EngineEvent::ColorRequest {
                index,
                format: ColorFormatter(Arc::new(move |rgb: Rgb| {
                    format(TermRgb {
                        r: rgb.0,
                        g: rgb.1,
                        b: rgb.2,
                    })
                })),
            },
            TermEvent::PtyWrite(text) => EngineEvent::PtyWrite(text.into_bytes()),
            TermEvent::TextAreaSizeRequest(format) => EngineEvent::TextAreaSizeRequest {
                format: TextAreaSizeFormatter(Arc::new(move |size: TextAreaSize| {
                    format(WindowSize {
                        num_lines: size.rows,
                        num_cols: size.cols,
                        cell_width: size.cell_width_px,
                        cell_height: size.cell_height_px,
                    })
                })),
            },
            TermEvent::CursorBlinkingChange => EngineEvent::CursorBlinkingChange,
            TermEvent::Wakeup => EngineEvent::Wakeup,
            TermEvent::Bell => EngineEvent::Bell,
            TermEvent::Exit => EngineEvent::Exit,
            TermEvent::ChildExit(status) => EngineEvent::ChildExit(status.code()),
        };
        self.events.lock().unwrap().push(mapped);
    }
}

/// The engine contract the rest of Pibble depends on. Stage 1: only the
/// alacritty-backed implementation exists. Stage 2 (assessment §6) adds a
/// Pibble-owned grid/model implementation behind this same trait; the
/// widget, renderer, and accessibility layers must not change.
pub trait TerminalEngine {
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
}

/// Construct the current (alacritty-backed) engine as a trait object.
pub fn new_alacritty_engine(cols: u16, rows: u16, scrollback: usize) -> Box<dyn TerminalEngine> {
    Box::new(TerminalState::new(cols, rows, scrollback))
}

pub mod pibble_engine;

/// Construct the Pibble-owned engine (Phase 2) as a trait object.
pub fn new_pibble_engine(cols: u16, rows: u16, scrollback: usize) -> Box<dyn TerminalEngine> {
    Box::new(pibble_engine::PibbleEngine::new(cols, rows, scrollback))
}

/// Select the engine by `PIBBLE_ENGINE` env (`pibble` or `alacritty`,
/// default alacritty until the Phase 2 parity gates pass).
pub fn new_engine(cols: u16, rows: u16, scrollback: usize) -> Box<dyn TerminalEngine> {
    match std::env::var("PIBBLE_ENGINE").ok().as_deref() {
        Some("pibble") => new_pibble_engine(cols, rows, scrollback),
        _ => new_alacritty_engine(cols, rows, scrollback),
    }
}

/// Logical terminal state. The single owner of the `Term` grid.
pub struct TerminalState {
    term: Term<CollectingListener>,
    processor: Processor<StdSyncHandler>,
    listener_events: Arc<Mutex<Vec<EngineEvent>>>,
    /// Bumped on every feed/resize; invalidates `line_len_cache`.
    generation: u64,
    /// Per-absolute-line trimmed char lengths for the current generation.
    /// `snapshot()` needs the char offset of the first viewport line, which
    /// otherwise rescans every history line on every frame (measured
    /// ~167 ms per snapshot at 20k lines in a debug build, Phase 1.1 bench).
    /// A feed invalidates conservatively (the parser may touch any line);
    /// repeated snapshots without intervening output (scroll, repaint,
    /// resize-driven redraws) hit the cache.
    line_len_cache: RefCell<Option<(u64, Vec<usize>)>>,
}

impl TerminalState {
    pub fn new(cols: u16, rows: u16, scrollback: usize) -> Self {
        let config = Config {
            scrolling_history: scrollback,
            ..Default::default()
        };
        let listener_events = Arc::new(Mutex::new(Vec::new()));
        let listener = CollectingListener {
            events: Arc::clone(&listener_events),
        };
        let term = Term::new(
            config,
            &TermSize::new(cols as usize, rows as usize),
            listener,
        );
        Self {
            term,
            processor: Processor::new(),
            listener_events,
            generation: 0,
            line_len_cache: RefCell::new(None),
        }
    }

    /// Feed raw PTY bytes through the VT parser. Bytes are untrusted input;
    /// the parser handles malformed sequences by design. Returns engine
    /// events emitted while processing (device replies to write back to
    /// the PTY, title/clipboard/bell notifications) in order.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<EngineEvent> {
        self.generation = self.generation.wrapping_add(1);
        self.processor.advance(&mut self.term, bytes);
        std::mem::take(&mut *self.listener_events.lock().unwrap())
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        if cols == 0 || rows == 0 {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        self.term
            .resize(TermSize::new(cols as usize, rows as usize));
    }

    pub fn columns(&self) -> usize {
        self.term.columns()
    }

    pub fn rows(&self) -> usize {
        self.term.screen_lines()
    }

    pub fn history_size(&self) -> usize {
        self.term.grid().history_size()
    }

    /// Total addressable lines: scrollback + visible screen.
    pub fn total_lines(&self) -> usize {
        self.history_size() + self.rows()
    }

    pub fn bracketed_paste(&self) -> bool {
        self.term.mode().contains(TermMode::BRACKETED_PASTE)
    }

    fn cell_text(cell: &Cell) -> String {
        let mut s = String::with_capacity(4);
        s.push(cell.c);
        if let Some(zw) = cell.zerowidth() {
            for ch in zw {
                s.push(*ch);
            }
        }
        s
    }

    fn is_spacer(cell: &Cell) -> bool {
        cell.flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
    }

    /// Cell at absolute line (0 = oldest scrollback line) and column.
    fn cell_at(&self, abs_line: usize, col: usize) -> &Cell {
        let line = Line(abs_line as i32 - self.history_size() as i32);
        &self.term.grid()[line][Column(col)]
    }

    /// Number of characters in the trimmed text of one absolute line.
    pub fn line_char_len(&self, abs_line: usize) -> usize {
        let mut last_non_space: Option<usize> = None;
        let mut count = 0usize;
        for col in 0..self.columns() {
            let cell = self.cell_at(abs_line, col);
            if Self::is_spacer(cell) {
                continue;
            }
            count += Self::cell_text(cell).chars().count();
            if cell.c != ' ' {
                last_non_space = Some(count);
            }
        }
        last_non_space.unwrap_or(0)
    }

    /// Trimmed plain text of one absolute line.
    pub fn line_text(&self, abs_line: usize) -> String {
        let mut s = String::new();
        let mut chars = 0usize;
        let limit = self.line_char_len(abs_line);
        for col in 0..self.columns() {
            if chars >= limit {
                break;
            }
            let cell = self.cell_at(abs_line, col);
            if Self::is_spacer(cell) {
                continue;
            }
            let text = Self::cell_text(cell);
            chars += text.chars().count();
            s.push_str(&text);
        }
        s
    }

    /// Full text projection: every scrollback + visible line, `'\n'`-joined,
    /// trailing spaces trimmed per line. This is the string the accessible
    /// text interface exposes; offsets into it are character offsets.
    pub fn all_text(&self) -> String {
        let total = self.total_lines();
        let mut out = String::new();
        for line in 0..total {
            if line > 0 {
                out.push('\n');
            }
            out.push_str(&self.line_text(line));
        }
        out
    }

    /// Total number of characters in `all_text()` without building it.
    /// Used by the widget's poll loop to compute accessible insert/remove
    /// ranges without allocating the whole projection twice per batch.
    pub fn total_chars(&self) -> usize {
        let mut n = 0usize;
        for line in 0..self.total_lines() {
            n += self.line_char_len(line) + 1;
        }
        n.saturating_sub(1)
    }

    /// Character offset (in `all_text` coordinates) of the start of the cell
    /// at (`abs_line`, `col`), clamped to that line's trimmed length.
    pub fn char_offset(&self, abs_line: usize, col: usize) -> usize {
        let mut offset = 0usize;
        for line in 0..abs_line.min(self.total_lines()) {
            offset += self.line_char_len(line) + 1; // +1 for '\n'
        }
        if abs_line >= self.total_lines() {
            return offset.saturating_sub(1);
        }
        let limit = self.line_char_len(abs_line);
        let mut chars = 0usize;
        for c in 0..col.min(self.columns()) {
            let cell = self.cell_at(abs_line, c);
            if Self::is_spacer(cell) {
                continue;
            }
            chars += Self::cell_text(cell).chars().count();
            if chars >= limit {
                return offset + limit;
            }
        }
        offset + chars.min(limit)
    }

    /// `(absolute_line, column)` for a global char offset. Column is a cell
    /// column (wide chars advance it by 2 via their spacer cell).
    pub fn position_of_offset(&self, offset: usize) -> (usize, usize) {
        let mut remaining = offset;
        for abs_line in 0..self.total_lines() {
            let len = self.line_char_len(abs_line);
            if remaining <= len {
                // Walk cells counting chars until remaining is consumed.
                let mut chars = 0usize;
                for col in 0..self.columns() {
                    if chars >= remaining {
                        return (abs_line, col);
                    }
                    let cell = self.cell_at(abs_line, col);
                    if Self::is_spacer(cell) {
                        continue;
                    }
                    chars += Self::cell_text(cell).chars().count();
                }
                return (abs_line, self.columns());
            }
            remaining -= len + 1; // +1 newline
        }
        let last = self.total_lines().saturating_sub(1);
        (last, self.columns())
    }

    /// Absolute line of the visible cursor, and its column.
    pub fn cursor_abs(&self) -> (usize, usize) {
        let point = self.term.grid().cursor.point;
        (
            self.history_size() + point.line.0.max(0) as usize,
            point.column.0,
        )
    }

    pub fn cursor_offset(&self) -> usize {
        let (line, col) = self.cursor_abs();
        self.char_offset(line, col)
    }

    /// Caret offset for the accessibility interface. When scrolled up, the
    /// caret is still the live cursor position (review navigation is the
    /// widget's scroll offset, announced separately).
    pub fn caret_offset(&self) -> u32 {
        self.cursor_offset() as u32
    }

    /// Trimmed char lengths of every absolute line, cached per generation.
    fn line_lengths(&self) -> Vec<usize> {
        {
            let cache = self.line_len_cache.borrow();
            if let Some((gen, lengths)) = cache.as_ref() {
                if *gen == self.generation && lengths.len() == self.total_lines() {
                    return lengths.clone();
                }
            }
        }
        let lengths: Vec<usize> = (0..self.total_lines())
            .map(|line| self.line_char_len(line))
            .collect();
        *self.line_len_cache.borrow_mut() = Some((self.generation, lengths.clone()));
        lengths
    }

    /// Snapshot of the viewport. `scroll_offset` lines up from the bottom
    /// (0 = live). Clamped to available history.
    pub fn snapshot(&self, scroll_offset: usize) -> Snapshot {
        let rows = self.rows();
        let cols = self.columns();
        let history = self.history_size();
        let total = history + rows;
        let scroll = scroll_offset.min(history);
        let top = total - rows - scroll;

        // Character offset of the first viewport line (cached line lengths;
        // see `line_len_cache`).
        let lengths = self.line_lengths();
        let mut line_offset: usize = lengths[..top].iter().map(|len| len + 1).sum();

        let mut lines = Vec::with_capacity(rows);
        for r in 0..rows {
            let abs = top + r;
            let limit = lengths[abs];
            let mut chars = 0usize;
            let mut row_cells = Vec::with_capacity(cols);
            for col in 0..cols {
                let cell = self.cell_at(abs, col);
                let spacer = Self::is_spacer(cell);
                let text = if spacer {
                    String::new()
                } else {
                    Self::cell_text(cell)
                };
                let cell_chars = text.chars().count();
                let mut fg = resolve_color(cell.fg);
                let mut bg = resolve_color(cell.bg);
                if cell.flags.contains(Flags::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if cell.flags.contains(Flags::HIDDEN) {
                    fg = bg;
                }
                row_cells.push(CellSnap {
                    offset: line_offset + chars.min(limit),
                    text,
                    fg,
                    bg,
                    bold: cell.flags.intersects(Flags::BOLD | Flags::BOLD_ITALIC),
                    italic: cell.flags.intersects(Flags::ITALIC | Flags::BOLD_ITALIC),
                    underline: cell
                        .flags
                        .intersects(Flags::UNDERLINE | Flags::DOUBLE_UNDERLINE),
                    wide_spacer: spacer,
                });
                chars += cell_chars;
            }
            line_offset += limit + 1;
            lines.push(row_cells);
        }

        let cursor = if scroll == 0 {
            let point = self.term.grid().cursor.point;
            // Cursor row is relative to the visible screen (0 at top).
            let row = point.line.0;
            if (0..rows as i32).contains(&row) {
                Some(CursorPos {
                    col: point.column.0,
                    row: row as usize,
                })
            } else {
                None
            }
        } else {
            None
        };

        Snapshot {
            lines,
            cursor,
            cols,
            rows,
            history_size: history,
            scroll_offset: scroll,
        }
    }
}

impl TerminalEngine for TerminalState {
    fn feed(&mut self, bytes: &[u8]) -> Vec<EngineEvent> {
        TerminalState::feed(self, bytes)
    }
    fn resize(&mut self, cols: u16, rows: u16) {
        TerminalState::resize(self, cols, rows)
    }
    fn columns(&self) -> usize {
        TerminalState::columns(self)
    }
    fn rows(&self) -> usize {
        TerminalState::rows(self)
    }
    fn history_size(&self) -> usize {
        TerminalState::history_size(self)
    }
    fn total_lines(&self) -> usize {
        TerminalState::total_lines(self)
    }
    fn total_chars(&self) -> usize {
        TerminalState::total_chars(self)
    }
    fn snapshot(&self, scroll_offset: usize) -> Snapshot {
        TerminalState::snapshot(self, scroll_offset)
    }
    fn all_text(&self) -> String {
        TerminalState::all_text(self)
    }
    fn line_text(&self, abs_line: usize) -> String {
        TerminalState::line_text(self, abs_line)
    }
    fn line_char_len(&self, abs_line: usize) -> usize {
        TerminalState::line_char_len(self, abs_line)
    }
    fn char_offset(&self, abs_line: usize, col: usize) -> usize {
        TerminalState::char_offset(self, abs_line, col)
    }
    fn position_of_offset(&self, offset: usize) -> (usize, usize) {
        TerminalState::position_of_offset(self, offset)
    }
    fn caret_offset(&self) -> u32 {
        TerminalState::caret_offset(self)
    }
    fn bracketed_paste(&self) -> bool {
        TerminalState::bracketed_paste(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> TerminalState {
        TerminalState::new(8, 3, 100)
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
        let mut t = TerminalState::new(80, 24, 50);
        for i in 0..200 {
            t.feed(format!("line{i}\r\n").as_bytes());
        }
        assert_eq!(t.history_size(), 50);
    }

    #[test]
    fn wide_and_combining_chars() {
        let mut t = TerminalState::new(30, 3, 10);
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
    fn caret_offset_tracks_cursor() {
        let mut t = state();
        t.feed(b"ab");
        assert_eq!(t.caret_offset(), 2);
        t.feed(b"\r\nxyz");
        assert_eq!(t.caret_offset(), 6); // "ab\nxyz" -> cursor after z
    }
}
