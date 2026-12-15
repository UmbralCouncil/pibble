//! Pibble-owned terminal engine (Phase 2, Stage 2): grid, scrollback,
//! modes, reflow and response generation, driven by the `vte` parser
//! through its semantic `Handler` interface. Parser replacement stays
//! possible by swapping the `Processor` driver behind this same
//! `Handler` surface.
//!
//! This engine deliberately mirrors the *observable* semantics of the
//! previous alacritty-backed engine (golden-tested in
//! `tests/engine_golden.rs`), with two intentional divergences:
//! DA2 identifies as Pibble, and colour-query replies are emitted as
//! `PtyWrite` events directly (the previous engine surfaced them as
//! widget-facing `ColorRequest` events; our widget drops both today).
//!
//! It knows nothing about GTK, Pango, AT-SPI or PTYs. Side effects leave
//! only as `EngineEvent`s returned from `feed()`.

use super::{
    CellSnap, ClipboardFormatter, ClipboardKind, CursorPos, EngineEvent, SemanticKind, Snapshot,
    TerminalEngine, TextAreaSize, TextAreaSizeFormatter,
};
use std::collections::{HashSet, VecDeque};
use unicode_width::UnicodeWidthChar;
use vte::ansi::{
    Attr, CharsetIndex, ClearMode, Color as VtColor, Handler, LineClearMode, Mode, NamedMode,
    NamedPrivateMode, PrivateMode, Processor, StandardCharset, StdSyncHandler, TabulationClearMode,
};

// ---------------------------------------------------------------- cells

#[derive(Clone, Debug, PartialEq)]
struct Cell {
    c: char,
    zerowidth: Vec<char>,
    fg: VtColor,
    bg: VtColor,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
    blink: bool,
    inverse: bool,
    hidden: bool,
    strike: bool,
    wide: bool,
    spacer: bool,
    hyperlink: Option<String>,
}

impl Cell {
    fn blank(pen: &Pen) -> Self {
        Self {
            c: ' ',
            zerowidth: Vec::new(),
            fg: pen.fg,
            bg: pen.bg,
            bold: false,
            dim: false,
            italic: false,
            underline: false,
            blink: false,
            inverse: false,
            hidden: false,
            strike: false,
            wide: false,
            spacer: false,
            hyperlink: None,
        }
    }
}

use vte::ansi::NamedColor as DefaultNamed;

#[derive(Clone, Debug)]
struct Pen {
    fg: VtColor,
    bg: VtColor,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
    underline_color: Option<VtColor>,
    blink: bool,
    inverse: bool,
    hidden: bool,
    strike: bool,
    hyperlink: Option<String>,
}

impl Default for Pen {
    fn default() -> Self {
        Self {
            fg: VtColor::Named(DefaultNamed::Foreground),
            bg: VtColor::Named(DefaultNamed::Background),
            bold: false,
            dim: false,
            italic: false,
            underline: false,
            underline_color: None,
            blink: false,
            inverse: false,
            hidden: false,
            strike: false,
            hyperlink: None,
        }
    }
}

#[derive(Clone)]
struct LineBuf {
    cells: Vec<Cell>,
    wrapped: bool,
    images: Vec<super::sixel::Graphic>,
}

impl LineBuf {
    fn blank(cols: usize, pen: &Pen) -> Self {
        Self {
            cells: vec![Cell::blank(pen); cols],
            wrapped: false,
            images: Vec::new(),
        }
    }
}

struct Buffer {
    /// History (front) followed by screen rows; screen is the last `rows`.
    lines: VecDeque<LineBuf>,
    cap_extra: usize, // scrollback capacity beyond the screen
    /// DECSC saved cursor — per buffer, like upstream's
    /// `grid.saved_cursor` (it travels with the buffer on alt swaps).
    saved_cursor: Option<SavedCursor>,
}

impl Buffer {
    fn new(rows: usize, cols: usize, cap_extra: usize) -> Self {
        Self {
            lines: (0..rows)
                .map(|_| LineBuf::blank(cols, &Pen::default()))
                .collect(),
            cap_extra,
            saved_cursor: Some(SavedCursor {
                row: 0,
                col: 0,
                pen_fg: VtColor::Named(DefaultNamed::Foreground),
                pen_bg: VtColor::Named(DefaultNamed::Background),
                bold: false,
                dim: false,
                italic: false,
                underline: false,
                blink: false,
                inverse: false,
                hidden: false,
                strike: false,
                origin: false,
                autowrap: true,
                active_charset: CharsetIndex::G0,
            }),
        }
    }
    fn history_len(&self, rows: usize) -> usize {
        self.lines.len().saturating_sub(rows)
    }
}

#[derive(Clone, Copy)]
struct SavedCursor {
    row: usize,
    col: usize,
    pen_fg: VtColor,
    pen_bg: VtColor,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
    blink: bool,
    inverse: bool,
    hidden: bool,
    strike: bool,
    origin: bool,
    autowrap: bool,
    active_charset: CharsetIndex,
}

pub struct PibbleEngine {
    cols: usize,
    rows: usize,
    scrollback: usize,
    main: Buffer,
    alt: Buffer,
    on_alt: bool,
    cursor_row: usize,
    cursor_col: usize,
    pending_wrap: bool,
    pen: Pen,
    insert_mode: bool,
    lnm: bool,
    origin: bool,
    autowrap: bool,
    show_cursor: bool,
    app_cursor: bool,
    app_keypad: bool,
    bracketed_paste: bool,
    private_modes: HashSet<u16>,
    public_modes: HashSet<u16>,
    keyboard_modes: u32,
    modify_other_keys: u8,
    scroll_region: (usize, usize),
    tabs: Vec<bool>,
    charsets: [StandardCharset; 4],
    active_charset: CharsetIndex,
    last_printed: Option<(usize, usize)>, // (abs line, col)
    title: Option<String>,
    title_stack: Vec<Option<String>>,
    events: Vec<EngineEvent>,
    osc_pending: Vec<u8>,
    processor: Processor<StdSyncHandler>,
    sixel: super::sixel::Parser,
    cell_size: (u16, u16),
    palette: std::collections::HashMap<usize, vte::ansi::Rgb>,
    keyboard_stack: Vec<u32>,
    generation: u64,
    line_len_cache: std::cell::RefCell<Option<(u64, Vec<usize>)>>,
}

impl PibbleEngine {
    pub fn new(cols: u16, rows: u16, scrollback: usize) -> Self {
        let (cols, rows) = (cols.max(1) as usize, rows.max(1) as usize);
        Self {
            cols,
            rows,
            scrollback,
            main: Buffer::new(rows, cols, scrollback),
            alt: Buffer::new(rows, cols, 0),
            on_alt: false,
            cursor_row: 0,
            cursor_col: 0,
            pending_wrap: false,
            pen: Pen::default(),
            insert_mode: false,
            lnm: false,
            origin: false,
            autowrap: true,
            show_cursor: true,
            app_cursor: false,
            app_keypad: false,
            bracketed_paste: false,
            private_modes: [7u16, 25, 1007, 1042].into_iter().collect(),
            public_modes: HashSet::new(),
            keyboard_modes: 0,
            modify_other_keys: 0,
            scroll_region: (0, rows - 1),
            tabs: default_tabs(cols),
            charsets: [StandardCharset::Ascii; 4],
            active_charset: CharsetIndex::G0,
            last_printed: None,
            title: None,
            title_stack: Vec::new(),
            events: Vec::new(),
            osc_pending: Vec::new(),
            processor: Processor::new(),
            sixel: Default::default(),
            cell_size: (8, 16),
            palette: std::collections::HashMap::new(),
            keyboard_stack: Vec::new(),
            generation: 0,
            line_len_cache: std::cell::RefCell::new(None),
        }
    }

    fn advance_parser(&mut self, bytes: &[u8]) {
        let mut processor = std::mem::replace(&mut self.processor, Processor::new());
        let mut start = 0;
        for (index, &byte) in bytes.iter().enumerate() {
            let image = self.sixel.advance(byte);
            let sync_end = self.sixel.take_sync_end();
            if image.is_some() || sync_end {
                processor.advance(self, &bytes[start..=index]);
                // The ANSI driver buffers synchronized updates. Apply its
                // queued cursor moves before anchoring this separately decoded image.
                // Also flush a complete ESU at the end of a PTY read: vte's
                // sync scanner otherwise needs one more byte to recognize it.
                if processor.sync_bytes_count() != 0 {
                    processor.stop_sync(self);
                }
                if let Some(image) = image {
                    self.insert_sixel(image);
                }
                start = index + 1;
            }
        }
        processor.advance(self, &bytes[start..]);
        self.processor = processor;
    }

    fn insert_sixel(&mut self, image: super::sixel::Image) {
        let bytes: usize = self
            .main
            .lines
            .iter()
            .chain(self.alt.lines.iter())
            .flat_map(|line| &line.images)
            .map(|graphic| graphic.image.pixels.len())
            .sum();
        let count: usize = self
            .main
            .lines
            .iter()
            .chain(self.alt.lines.iter())
            .map(|line| line.images.len())
            .sum();
        if bytes + image.pixels.len() > 64 * 1024 * 1024 || count >= 256 {
            for line in self.main.lines.iter_mut().chain(self.alt.lines.iter_mut()) {
                line.images.clear();
            }
        }
        let rows = (image.height as usize).div_ceil(usize::from(self.cell_size.1));
        let display_mode = self.private_modes.contains(&80);
        let abs = if display_mode {
            self.history()
        } else {
            self.cursor_abs().0
        };
        let col = if display_mode { 0 } else { self.cursor_col };
        self.erase_graphics(
            abs,
            col,
            col + (image.width as usize).div_ceil(usize::from(self.cell_size.0)),
        );
        let graphic = super::sixel::Graphic {
            image: std::sync::Arc::new(image),
            col,
            row: 0,
            cell_width: self.cell_size.0,
            cell_height: self.cell_size.1,
        };
        self.line_mut(abs).images.push(graphic);
        if display_mode {
            return;
        }
        for _ in 0..rows {
            self.linefeed();
        }
        self.cursor_col = 0;
        self.pending_wrap = false;
    }

    /// Char offset of the cursor in *untrimmed* line coordinates.
    /// Marker offsets must be stable when later output extends the line
    /// (the trimmed projection would clamp trailing-space positions at
    /// record time and shift as text arrives). Lines before the cursor
    /// line contribute their trimmed length (they are finished lines);
    /// the cursor line contributes its full cell count up to the cursor.
    fn marker_char_offset(&self) -> usize {
        let (abs_line, col) = self.cursor_abs();
        let mut offset = 0usize;
        for line in 0..abs_line.min(self.total_lines()) {
            offset += self.line_char_len(line) + 1;
        }
        if abs_line < self.total_lines() {
            for c in 0..col.min(self.cols) {
                let cell = self.cell_at(abs_line, c);
                if !cell.spacer {
                    offset += Self::cell_text(cell).chars().count();
                }
            }
        }
        offset
    }

    fn record_semantic_marker(&mut self, payload: &[u8]) {
        let text = String::from_utf8_lossy(payload);
        let mut parts = text.split(';');
        let Some(kind_s) = parts.next() else { return };
        let (kind, exit_code) = match kind_s {
            "A" => (SemanticKind::PromptStart, None),
            "B" => (SemanticKind::CommandStart, None),
            "C" => (SemanticKind::OutputStart, None),
            "D" => {
                let code = parts.next().and_then(|p| p.trim().parse::<i32>().ok());
                (SemanticKind::CommandFinished, code)
            }
            _ => return,
        };
        let offset = self.marker_char_offset();
        self.events.push(EngineEvent::SemanticMarker {
            kind,
            exit_code,
            offset,
        });
    }

    fn buf(&self) -> &Buffer {
        if self.on_alt {
            &self.alt
        } else {
            &self.main
        }
    }
    fn buf_mut(&mut self) -> &mut Buffer {
        if self.on_alt {
            &mut self.alt
        } else {
            &mut self.main
        }
    }
    fn history(&self) -> usize {
        self.buf().history_len(self.rows)
    }
    fn total_lines(&self) -> usize {
        self.buf().lines.len()
    }
    fn cursor_abs(&self) -> (usize, usize) {
        (self.history() + self.cursor_row, self.cursor_col)
    }
    fn cell_at(&self, abs: usize, col: usize) -> &Cell {
        &self.buf().lines[abs].cells[col]
    }
    fn cell_mut(&mut self, abs: usize, col: usize) -> &mut Cell {
        &mut self.buf_mut().lines[abs].cells[col]
    }
    fn line_mut(&mut self, abs: usize) -> &mut LineBuf {
        &mut self.buf_mut().lines[abs]
    }

    fn home_cursor(&mut self) {
        self.cursor_row = if self.origin { self.scroll_region.0 } else { 0 };
        self.cursor_col = 0;
        self.pending_wrap = false;
        self.last_printed = None;
    }

    fn clamp_row_screen(&self, row: i32) -> usize {
        row.clamp(0, self.rows as i32 - 1) as usize
    }

    /// Row bounds for vertical movement: scroll region when origin mode or
    /// cursor inside the region, else the whole screen.
    fn row_bounds(&self) -> (usize, usize) {
        (self.scroll_region.0, self.scroll_region.1)
    }

    fn move_row(&mut self, delta: i32) {
        let (top, bottom) =
            if self.cursor_row >= self.scroll_region.0 && self.cursor_row <= self.scroll_region.1 {
                self.row_bounds()
            } else {
                (0, self.rows - 1)
            };
        let r = self.cursor_row as i32 + delta;
        self.cursor_row = r.clamp(top as i32, bottom as i32) as usize;
        self.pending_wrap = false;
        self.last_printed = None;
    }

    fn scroll_up_region(&mut self, n: usize) {
        let hist = self.history();
        let (rt, rb) = self.scroll_region;
        let top_abs = hist + rt;
        let bottom_abs = hist + rb;
        let full = rt == 0 && rb == self.rows - 1;
        let cols = self.cols;
        let rows = self.rows;
        let pen = self.pen.clone();
        for _ in 0..n {
            if full {
                // Displaced top line becomes history (evicted only past cap).
                let buf = self.buf_mut();
                buf.lines.insert(bottom_abs + 1, LineBuf::blank(cols, &pen));
                let cap = rows + buf.cap_extra;
                while buf.lines.len() > cap {
                    buf.lines.pop_front();
                }
            } else {
                let buf = self.buf_mut();
                buf.lines.remove(top_abs);
                buf.lines.insert(bottom_abs, LineBuf::blank(cols, &pen));
            }
        }
    }

    fn scroll_down_region(&mut self, n: usize) {
        let hist = self.history();
        let (rt, rb) = self.scroll_region;
        let top_abs = hist + rt;
        let bottom_abs = hist + rb;
        let cols = self.cols;
        let pen = self.pen.clone();
        for _ in 0..n {
            let buf = self.buf_mut();
            buf.lines.insert(top_abs, LineBuf::blank(cols, &pen));
            buf.lines.remove(bottom_abs + 1);
        }
    }

    fn linefeed_inner(&mut self) {
        self.pending_wrap = false;
        if self.cursor_row == self.scroll_region.1 && self.cursor_row >= self.scroll_region.0 {
            self.scroll_up_region(1);
        } else if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        }
        // At screen bottom outside region: stay (no scroll).
    }

    fn wrap_to_next_line(&mut self) {
        let abs = self.cursor_abs().0;
        self.line_mut(abs).wrapped = true;
        self.pending_wrap = false;
        if self.cursor_row == self.scroll_region.1 && self.cursor_row >= self.scroll_region.0 {
            // Scroll region bottom: scroll, cursor stays on bottom row.
            // (history() changed if full-region scroll evicted; row unchanged)
            self.scroll_up_region(1);
            self.cursor_row = self.scroll_region.1;
        } else if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        } else {
            self.scroll_up_region(1);
        }
        self.cursor_col = 0;
    }

    fn blank_range(&mut self, abs: usize, range: std::ops::Range<usize>) {
        self.erase_graphics(abs, range.start, range.end);
        // Expand to wide/spacer partners so no half-wide cell survives.
        let mut start = range.start.min(self.cols);
        let mut end = range.end.min(self.cols);
        if start < end {
            if start > 0 && self.cell_at(abs, start).spacer {
                start -= 1;
            }
            if end < self.cols && self.cell_at(abs, end).spacer {
                end += 1;
            }
            if start < self.cols && self.cell_at(abs, start).wide && end == start + 1 {
                end += 1;
            }
            if end > 0 && end <= self.cols && self.cell_at(abs, end - 1).wide {
                // range ending right after a wide base is fine; ending on
                // its spacer is handled above.
            }
        }
        let pen = self.pen.clone();
        let cols = self.cols;
        let line = self.line_mut(abs);
        for col in start..end.min(cols) {
            line.cells[col] = Cell::blank(&pen);
        }
        // Downgrade orphaned wide cells whose spacer was erased.
        let line = self.line_mut(abs);
        for col in 0..cols {
            if line.cells[col].wide && (col + 1 >= cols || !line.cells[col + 1].spacer) {
                line.cells[col].wide = false;
            }
        }
    }

    fn erase_graphics(&mut self, row: usize, start: usize, end: usize) {
        if start >= end {
            return;
        }
        for (anchor, line) in self.buf_mut().lines.iter_mut().enumerate() {
            line.images.retain(|graphic| {
                let rows =
                    (graphic.image.height as usize).div_ceil(usize::from(graphic.cell_height));
                let cols = (graphic.image.width as usize).div_ceil(usize::from(graphic.cell_width));
                !(anchor <= row
                    && row < anchor + rows
                    && graphic.col < end
                    && start < graphic.col + cols)
            });
        }
    }

    fn fix_spacers(line: &mut LineBuf) {
        let mut prev_wide = false;
        for idx in 0..line.cells.len() {
            if line.cells[idx].spacer && !prev_wide {
                let blank = Cell::blank(&Pen::default());
                line.cells[idx] = blank;
            }
            prev_wide = line.cells[idx].wide && !line.cells[idx].spacer;
        }
        for idx in 0..line.cells.len() {
            if line.cells[idx].wide && (idx + 1 >= line.cells.len() || !line.cells[idx + 1].spacer)
            {
                line.cells[idx].wide = false;
            }
        }
    }

    fn print_char(&mut self, c: char) {
        let mapped = self.active_charset().map(c);
        match UnicodeWidthChar::width(mapped) {
            None => {}
            Some(0) => {
                // Combining/zero-width: attach to last printed cell.
                let target = self
                    .last_printed
                    .filter(|(abs, col)| *abs < self.total_lines() && *col < self.cols)
                    .or_else(|| {
                        if self.pending_wrap {
                            Some((self.cursor_abs().0, self.cols - 1))
                        } else if self.cursor_col > 0 {
                            Some((self.cursor_abs().0, self.cursor_col - 1))
                        } else {
                            None
                        }
                    });
                if let Some((abs, col)) = target {
                    let cell = self.cell_mut(abs, col);
                    if !cell.spacer {
                        cell.zerowidth.push(mapped);
                    }
                }
            }
            Some(w) => self.place_char(mapped, w),
        }
    }

    fn active_charset(&self) -> StandardCharset {
        self.charsets[mapping_index(self.active_charset)]
    }

    fn place_char(&mut self, c: char, width: usize) {
        // Degenerate widths: a wide char in a 1-column terminal occupies
        // the single cell as a normal-width glyph (avoid OOB spacer).
        let width = if width > self.cols { 1 } else { width };
        if self.pending_wrap && self.autowrap {
            self.wrap_to_next_line();
        }
        if width == 2 && self.cursor_col + 2 > self.cols {
            if !self.autowrap {
                return;
            }
            // Doesn't fit: blank the last cell and wrap (oracle behaviour).
            let abs = self.cursor_abs().0;
            let pen = self.pen.clone();
            let last_col = self.cols - 1;
            let mut spacer = Cell::blank(&pen);
            spacer.spacer = true;
            self.line_mut(abs).cells[last_col] = spacer;
            self.wrap_to_next_line();
        }
        let abs = self.cursor_abs().0;
        let col = self.cursor_col;
        if self.insert_mode {
            let pen = self.pen.clone();
            let cols = self.cols;
            let line = self.line_mut(abs);
            for _ in 0..width {
                line.cells.insert(col, Cell::blank(&pen));
            }
            line.cells.truncate(cols);
            Self::fix_spacers(line);
        }
        let mut cell = Cell::blank(&self.pen.clone());
        cell.c = c;
        cell.pen_from(&self.pen);
        cell.wide = width == 2;
        cell.hyperlink = self.pen.hyperlink.clone();
        self.line_mut(abs).cells[col] = cell;
        if width == 2 {
            let mut spacer = Cell::blank(&self.pen.clone());
            spacer.c = ' ';
            spacer.spacer = true;
            spacer.pen_from(&self.pen);
            self.line_mut(abs).cells[col + 1] = spacer;
        }
        self.last_printed = Some((abs, col));
        self.cursor_col += width;
        if self.cursor_col >= self.cols {
            self.cursor_col = self.cols - 1;
            if self.autowrap {
                self.pending_wrap = true;
            }
        }
    }

    fn save_cursor(&mut self) {
        let saved = SavedCursor {
            row: self.cursor_row,
            col: self.cursor_col,
            pen_fg: self.pen.fg,
            pen_bg: self.pen.bg,
            bold: self.pen.bold,
            dim: self.pen.dim,
            italic: self.pen.italic,
            underline: self.pen.underline,
            blink: self.pen.blink,
            inverse: self.pen.inverse,
            hidden: self.pen.hidden,
            strike: self.pen.strike,
            origin: self.origin,
            autowrap: self.autowrap,
            active_charset: self.active_charset,
        };
        self.buf_mut().saved_cursor = Some(saved);
    }

    fn restore_cursor(&mut self) {
        if let Some(s) = self.buf().saved_cursor {
            self.cursor_row = self.clamp_row_screen(s.row as i32);
            self.cursor_col = s.col.min(self.cols - 1);
            self.pen.fg = s.pen_fg;
            self.pen.bg = s.pen_bg;
            self.pen.bold = s.bold;
            self.pen.dim = s.dim;
            self.pen.italic = s.italic;
            self.pen.underline = s.underline;
            self.pen.blink = s.blink;
            self.pen.inverse = s.inverse;
            self.pen.hidden = s.hidden;
            self.pen.strike = s.strike;
            self.origin = s.origin;
            self.autowrap = s.autowrap;
            self.active_charset = s.active_charset;
            self.pending_wrap = false;
            self.last_printed = None;
        }
    }

    fn switch_alt(&mut self, clear_alt: bool) {
        self.on_alt = true;
        // Inactive (alt) buffer may hold >rows lines from a previous visit
        // only if it scrolled; its cap keeps it at rows, but trim defensively.
        while self.alt.lines.len() > self.rows {
            self.alt.lines.pop_front();
        }
        while self.alt.lines.len() < self.rows {
            self.alt
                .lines
                .push_back(LineBuf::blank(self.cols, &self.pen.clone()));
        }
        if clear_alt {
            let pen = self.pen.clone();
            for line in self.alt.lines.iter_mut() {
                *line = LineBuf::blank(self.cols, &pen);
            }
        }
        self.scroll_region = (0, self.rows - 1);
        self.pending_wrap = false;
        self.last_printed = None;
    }

    fn switch_main(&mut self) {
        self.on_alt = false;
        self.scroll_region = (0, self.rows - 1);
        self.pending_wrap = false;
        self.last_printed = None;
    }

    fn set_private(&mut self, mode: PrivateMode, on: bool) {
        match mode {
            PrivateMode::Named(named) => {
                let raw = named as u16;
                if on {
                    self.private_modes.insert(raw);
                } else {
                    self.private_modes.remove(&raw);
                }
                match named {
                    NamedPrivateMode::CursorKeys => self.app_cursor = on,
                    NamedPrivateMode::LineWrap => {
                        self.autowrap = on;
                        if !on {
                            self.pending_wrap = false;
                        }
                    }
                    NamedPrivateMode::ShowCursor => self.show_cursor = on,
                    NamedPrivateMode::Origin => {
                        self.origin = on;
                        self.home_cursor();
                    }
                    NamedPrivateMode::BracketedPaste => self.bracketed_paste = on,
                    NamedPrivateMode::SwapScreenAndSetRestoreCursor => {
                        if on {
                            self.save_cursor();
                            self.switch_alt(true);
                        } else {
                            self.switch_main();
                            self.restore_cursor_not_paint();
                        }
                    }
                    _ => {}
                }
            }
            PrivateMode::Unknown(raw) => {
                if on {
                    self.private_modes.insert(raw);
                } else {
                    self.private_modes.remove(&raw);
                }
                match raw {
                    47 | 1047 => {
                        if on {
                            self.switch_alt(raw == 1047);
                        } else {
                            self.switch_main();
                            if raw == 1047 {
                                // alt buffer cleared on next entry anyway;
                                // drop its content now for tidiness.
                                let pen = self.pen.clone();
                                for line in self.alt.lines.iter_mut() {
                                    *line = LineBuf::blank(self.cols, &pen);
                                }
                            }
                        }
                    }
                    1048 => {
                        if on {
                            self.save_cursor();
                        } else {
                            self.restore_cursor_not_paint();
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn restore_cursor_not_paint(&mut self) {
        self.restore_cursor();
    }

    fn private_mode_state(&self, raw: u16) -> u16 {
        match raw {
            47 | 1047 | 1049 => {
                if self.on_alt {
                    1
                } else {
                    2
                }
            }
            _ => {
                if self.private_modes.contains(&raw) {
                    1
                } else if known_private_mode(raw) {
                    2
                } else {
                    0
                }
            }
        }
    }

    fn public_mode_state(&self, raw: u16) -> u16 {
        match raw {
            4 | 20 => {
                if self.public_modes.contains(&raw) {
                    1
                } else {
                    2
                }
            }
            _ => 0,
        }
    }

    fn reply(&mut self, bytes: Vec<u8>) {
        self.events.push(EngineEvent::PtyWrite(bytes));
    }

    // ---- projections (text/offset algorithms on our grid) ----

    fn cell_text(cell: &Cell) -> String {
        let mut s = String::with_capacity(4);
        s.push(cell.c);
        for ch in &cell.zerowidth {
            s.push(*ch);
        }
        s
    }

    fn line_char_len(&self, abs: usize) -> usize {
        if abs >= self.total_lines() {
            return 0;
        }
        let mut last_non_space: Option<usize> = None;
        let mut count = 0usize;
        for cell in &self.buf().lines[abs].cells {
            if cell.spacer {
                continue;
            }
            count += Self::cell_text(cell).chars().count();
            if cell.c != ' ' {
                last_non_space = Some(count);
            }
        }
        last_non_space.unwrap_or(0)
    }

    fn line_text(&self, abs: usize) -> String {
        if abs >= self.total_lines() {
            return String::new();
        }
        let mut s = String::new();
        let mut chars = 0usize;
        let limit = self.line_char_len(abs);
        for cell in &self.buf().lines[abs].cells {
            if chars >= limit {
                break;
            }
            if cell.spacer {
                continue;
            }
            let text = Self::cell_text(cell);
            chars += text.chars().count();
            s.push_str(&text);
        }
        s
    }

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
            .map(|l| self.line_char_len(l))
            .collect();
        *self.line_len_cache.borrow_mut() = Some((self.generation, lengths.clone()));
        lengths
    }

    fn resize_impl(&mut self, cols: u16, rows: u16) {
        if cols == 0 || rows == 0 {
            return;
        }
        let (new_cols, new_rows) = (cols as usize, rows as usize);
        if new_cols == self.cols && new_rows == self.rows {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        let (cursor_abs, cursor_col) = self.cursor_abs();
        // Take the active buffer out, reflow it, put it back.
        let active = if self.on_alt {
            std::mem::replace(&mut self.alt, Buffer::new(new_rows, new_cols, 0))
        } else {
            std::mem::replace(
                &mut self.main,
                Buffer::new(new_rows, new_cols, self.scrollback),
            )
        };
        let cap_extra = active.cap_extra;
        let (lines, new_cursor) = reflow(
            active.lines.into_iter().collect(),
            new_cols,
            new_rows,
            cap_extra,
            cursor_abs,
            cursor_col,
            &self.pen,
        );
        let buf = if self.on_alt {
            &mut self.alt
        } else {
            &mut self.main
        };
        buf.lines = lines;
        // Inactive buffer: simple truncate/pad (its content is parked;
        // (The previous engine trimmed/padded both grids; approximate here.)
        {
            let inactive = if self.on_alt {
                &mut self.main
            } else {
                &mut self.alt
            };
            let pen = Pen::default();
            for line in inactive.lines.iter_mut() {
                line.cells.resize(new_cols, Cell::blank(&pen));
                line.wrapped = false;
            }
            while inactive.lines.len() > new_rows {
                inactive.lines.pop_front();
            }
            while inactive.lines.len() < new_rows {
                inactive.lines.push_back(LineBuf::blank(new_cols, &pen));
            }
        }
        self.cols = new_cols;
        self.rows = new_rows;
        self.cursor_row = new_cursor.0;
        self.cursor_col = new_cursor.1;
        self.pending_wrap = false;
        self.last_printed = None;
        self.scroll_region = (0, new_rows - 1);
        // Tabs: preserve existing stops within range, default-fill rest.
        let mut tabs = vec![false; new_cols];
        let keep = new_cols.min(self.tabs.len());
        tabs[..keep].copy_from_slice(&self.tabs[..keep]);
        for (i, stop) in tabs.iter_mut().enumerate().skip(self.tabs.len()) {
            *stop = i > 0 && i % 8 == 0;
        }
        self.tabs = tabs;
        *self.line_len_cache.borrow_mut() = None;
    }
}

fn mapping_index(idx: CharsetIndex) -> usize {
    match idx {
        CharsetIndex::G0 => 0,
        CharsetIndex::G1 => 1,
        CharsetIndex::G2 => 2,
        CharsetIndex::G3 => 3,
    }
}

fn known_private_mode(raw: u16) -> bool {
    matches!(
        raw,
        1 | 3
            | 80
            | 6
            | 7
            | 12
            | 25
            | 1000
            | 1002
            | 1003
            | 1004
            | 1005
            | 1006
            | 1007
            | 1042
            | 1048
            | 1049
            | 2004
            | 2026
            | 47
            | 1047
    )
}

fn default_tabs(cols: usize) -> Vec<bool> {
    (0..cols).map(|i| i > 0 && i % 8 == 0).collect()
}

impl Cell {
    fn pen_from(&mut self, pen: &Pen) {
        self.fg = pen.fg;
        self.bg = pen.bg;
        self.bold = pen.bold;
        self.dim = pen.dim;
        self.italic = pen.italic;
        self.underline = pen.underline;
        self.blink = pen.blink;
        self.inverse = pen.inverse;
        self.hidden = pen.hidden;
        self.strike = pen.strike;
    }
}

fn cell_width(cell: &Cell) -> usize {
    if cell.spacer {
        0
    } else if cell.wide {
        2
    } else {
        1
    }
}

/// Reflow `lines` (history+screen) from old width to `new_cols`, keeping
/// the last `new_rows + cap_extra` physical lines. Returns the new buffer
/// lines and the remapped cursor (row, col) within the screen.
fn reflow(
    lines: Vec<LineBuf>,
    new_cols: usize,
    new_rows: usize,
    cap_extra: usize,
    cursor_abs: usize,
    cursor_col: usize,
    pen: &Pen,
) -> (VecDeque<LineBuf>, (usize, usize)) {
    // Group physical lines into logical lines by the wrapped flag.
    let mut logicals: Vec<Vec<Cell>> = Vec::new();
    let mut logical_graphics: std::collections::HashMap<
        usize,
        Vec<(usize, super::sixel::Graphic)>,
    > = Default::default();
    let mut phys_logical: Vec<usize> = Vec::with_capacity(lines.len());
    let mut cur: Vec<Cell> = Vec::new();
    for line in &lines {
        phys_logical.push(logicals.len());
        for image in &line.images {
            logical_graphics
                .entry(logicals.len())
                .or_default()
                .push((cur.len() + image.col, image.clone()));
        }
        cur.extend(line.cells.iter().cloned());
        if !line.wrapped {
            logicals.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        logicals.push(cur);
    }
    if logicals.is_empty() {
        logicals.push(Vec::new());
    }
    // Trim trailing blank-default cells per logical line.
    for logical in logicals.iter_mut() {
        while logical
            .last()
            .map(|c| c.c == ' ' && c.zerowidth.is_empty() && !c.wide && !c.spacer)
            .unwrap_or(false)
        {
            logical.pop();
        }
    }
    // Cursor position in width units within its logical line.
    let cursor_logical = phys_logical
        .get(cursor_abs)
        .copied()
        .unwrap_or(logicals.len() - 1);
    let cursor_width_offset: usize = {
        let mut off = 0usize;
        for (idx, line) in lines.iter().enumerate() {
            if idx >= cursor_abs {
                break;
            }
            if phys_logical[idx] == cursor_logical {
                off += line.cells.iter().map(cell_width).sum::<usize>();
            }
        }
        if cursor_abs < lines.len() {
            off += lines[cursor_abs]
                .cells
                .iter()
                .take(cursor_col)
                .map(cell_width)
                .sum::<usize>();
        }
        off
    };

    // Rewrap each logical line to the new width.
    let mut out: Vec<LineBuf> = Vec::new();
    let mut new_cursor_abs = 0usize;
    let mut new_cursor_col = 0usize;
    for (lidx, logical) in logicals.iter().enumerate() {
        let logical_start = out.len();
        // Split into segments.
        let mut segments: Vec<Vec<Cell>> = Vec::new();
        let mut seg_widths: Vec<usize> = Vec::new();
        let mut current: Vec<Cell> = Vec::new();
        let mut cur_w = 0usize;
        let mut cells_iter = logical.iter().peekable();
        while let Some(cell) = cells_iter.next() {
            let w = cell_width(cell);
            if w > 0 && cur_w + w > new_cols {
                // Doesn't fit: pad and break before this cell.
                while current.len() < new_cols {
                    current.push(Cell::blank(pen));
                }
                segments.push(std::mem::take(&mut current));
                seg_widths.push(cur_w);
                cur_w = 0;
            }
            current.push(cell.clone());
            cur_w += w;
            if cur_w >= new_cols {
                // A wide char exactly filling the segment travels with
                // its spacer cell — never strand the spacer at col 0 of
                // the next segment.
                if let Some(next) = cells_iter.peek() {
                    if next.spacer {
                        current.push(cells_iter.next().unwrap().clone());
                    }
                }
                segments.push(std::mem::take(&mut current));
                seg_widths.push(cur_w);
                cur_w = 0;
            }
        }
        if !current.is_empty() || segments.is_empty() {
            seg_widths.push(cur_w);
            segments.push(current);
        }
        let last = segments.len() - 1;
        // Cursor placement within this logical line.
        if lidx == cursor_logical {
            let mut remaining = cursor_width_offset;
            let mut placed = false;
            for (sidx, seg_w) in seg_widths.iter().enumerate() {
                if remaining < *seg_w || (sidx == last && remaining == *seg_w) {
                    new_cursor_abs = logical_start + sidx;
                    new_cursor_col = remaining.min(new_cols.saturating_sub(1));
                    placed = true;
                    break;
                }
                remaining -= seg_w;
            }
            if !placed {
                // Cursor sits beyond the trimmed content (in blank tail
                // space, possibly a fully blank line): preserve its width
                // offset into the tail of the last segment instead of
                // clamping to the content end.
                new_cursor_abs = logical_start + last;
                let total_content_w: usize = seg_widths.iter().sum();
                let excess = cursor_width_offset.saturating_sub(total_content_w);
                new_cursor_col = (seg_widths[last] + excess).min(new_cols.saturating_sub(1));
            }
        }
        for (sidx, mut seg) in segments.into_iter().enumerate() {
            while seg.len() < new_cols {
                seg.push(Cell::blank(pen));
            }
            seg.truncate(new_cols);
            out.push(LineBuf {
                wrapped: sidx != last,
                cells: seg,
                images: Vec::new(),
            });
        }
        if let Some(images) = logical_graphics.remove(&lidx) {
            for (offset, mut image) in images {
                let row = (offset / new_cols).min(out.len() - logical_start - 1);
                image.col = offset % new_cols;
                out[logical_start + row].images.push(image);
            }
        }
    }

    // When a split shortens the viewport, discard unused rows below the
    // cursor before moving its line into scrollback.
    while out.len() > new_rows
        && out.len() - 1 > new_cursor_abs
        && out.last().is_some_and(|line| {
            line.images.is_empty()
                && !line.wrapped
                && line
                    .cells
                    .iter()
                    .all(|cell| cell.c == ' ' && cell.zerowidth.is_empty() && !cell.spacer)
        })
    {
        out.pop();
    }
    let cap = new_rows + cap_extra;
    let dropped = out.len().saturating_sub(cap);
    if dropped > 0 {
        out.drain(0..dropped);
    }
    // Growing the screen beyond available content: pad blank lines at
    // the back (content stays top-anchored; oracle behaviour). When
    // history exists, growing rows instead pulls history lines into the
    // screen automatically via the unified buffer.
    while out.len() < new_rows {
        out.push(LineBuf::blank(new_cols, pen));
    }
    let new_cursor_abs = new_cursor_abs.saturating_sub(dropped);
    let total = out.len();
    let cursor_row = new_cursor_abs
        .saturating_sub(total.saturating_sub(new_rows))
        .min(new_rows.saturating_sub(1));
    (out.into_iter().collect(), (cursor_row, new_cursor_col))
}

impl Handler for PibbleEngine {
    fn input(&mut self, c: char) {
        self.print_char(c);
    }

    fn goto(&mut self, line: i32, col: usize) {
        let row = if self.origin {
            (self.scroll_region.0 as i32 + line)
                .clamp(self.scroll_region.0 as i32, self.scroll_region.1 as i32)
        } else {
            (line).clamp(0, self.rows as i32 - 1)
        };
        self.cursor_row = row as usize;
        self.cursor_col = col.min(self.cols - 1);
        self.pending_wrap = false;
        self.last_printed = None;
    }

    fn goto_line(&mut self, line: i32) {
        let col = self.cursor_col;
        self.goto(line, col);
    }

    fn goto_col(&mut self, col: usize) {
        self.cursor_col = col.min(self.cols - 1);
        self.pending_wrap = false;
        self.last_printed = None;
    }

    fn insert_blank(&mut self, n: usize) {
        let abs = self.cursor_abs().0;
        let col = self.cursor_col;
        let pen = self.pen.clone();
        let cols = self.cols;
        let line = self.line_mut(abs);
        for _ in 0..n.min(cols) {
            line.cells.insert(col, Cell::blank(&pen));
        }
        line.cells.truncate(cols);
        Self::fix_spacers(line);
    }

    fn move_up(&mut self, n: usize) {
        self.move_row(-(n as i32));
    }
    fn move_down(&mut self, n: usize) {
        self.move_row(n as i32);
    }
    fn move_forward(&mut self, n: usize) {
        self.cursor_col = (self.cursor_col + n).min(self.cols - 1);
        self.pending_wrap = false;
        self.last_printed = None;
    }
    fn move_backward(&mut self, n: usize) {
        self.cursor_col = self.cursor_col.saturating_sub(n);
        self.pending_wrap = false;
        self.last_printed = None;
    }
    fn move_down_and_cr(&mut self, n: usize) {
        self.move_row(n as i32);
        self.cursor_col = 0;
    }
    fn move_up_and_cr(&mut self, n: usize) {
        self.move_row(-(n as i32));
        self.cursor_col = 0;
    }

    fn put_tab(&mut self, count: u16) {
        if self.pending_wrap && self.autowrap {
            self.wrap_to_next_line();
            return;
        }
        for _ in 0..count {
            let abs = self.cursor_abs().0;
            let col = self.cursor_col;
            let cell = self.cell_mut(abs, col);
            if cell.c == ' ' {
                cell.c = '\t';
            }
            self.last_printed = Some((abs, col));
            loop {
                if self.cursor_col + 1 >= self.cols {
                    break;
                }
                self.cursor_col += 1;
                if self.tabs.get(self.cursor_col).copied().unwrap_or(false) {
                    break;
                }
            }
            self.pending_wrap = false;
        }
    }

    fn move_forward_tabs(&mut self, count: u16) {
        self.put_tab(count);
    }

    fn move_backward_tabs(&mut self, count: u16) {
        for _ in 0..count {
            let prev = (0..self.cursor_col)
                .rev()
                .find(|&i| self.tabs.get(i).copied().unwrap_or(false));
            self.cursor_col = prev.unwrap_or(0);
            self.pending_wrap = false;
            self.last_printed = None;
        }
    }

    fn backspace(&mut self) {
        if self.pending_wrap {
            self.pending_wrap = false;
        } else {
            self.cursor_col = self.cursor_col.saturating_sub(1);
        }
        self.last_printed = None;
    }

    fn carriage_return(&mut self) {
        self.cursor_col = 0;
        self.pending_wrap = false;
        self.last_printed = None;
    }

    fn linefeed(&mut self) {
        self.linefeed_inner();
        if self.lnm {
            self.cursor_col = 0;
        }
        self.last_printed = None;
    }

    fn newline(&mut self) {
        self.linefeed_inner();
        self.cursor_col = 0;
        self.last_printed = None;
    }

    fn bell(&mut self) {
        self.events.push(EngineEvent::Bell);
    }

    fn substitute(&mut self) {
        self.print_char('\u{fffd}');
    }

    fn set_horizontal_tabstop(&mut self) {
        if self.cursor_col < self.tabs.len() {
            self.tabs[self.cursor_col] = true;
        }
    }

    fn scroll_up(&mut self, n: usize) {
        self.scroll_up_region(n);
    }
    fn scroll_down(&mut self, n: usize) {
        self.scroll_down_region(n);
    }

    fn insert_blank_lines(&mut self, n: usize) {
        if self.cursor_row < self.scroll_region.0 || self.cursor_row > self.scroll_region.1 {
            return;
        }
        let hist = self.history();
        let top_abs = hist + self.cursor_row;
        let bottom_abs = hist + self.scroll_region.1;
        let cols = self.cols;
        for _ in 0..n {
            let pen = self.pen.clone();
            let buf = self.buf_mut();
            buf.lines.insert(top_abs, LineBuf::blank(cols, &pen));
            buf.lines.remove(bottom_abs + 1);
        }
        self.last_printed = None;
    }

    fn delete_lines(&mut self, n: usize) {
        if self.cursor_row < self.scroll_region.0 || self.cursor_row > self.scroll_region.1 {
            return;
        }
        let hist = self.history();
        let top_abs = hist + self.cursor_row;
        let bottom_abs = hist + self.scroll_region.1;
        let cols = self.cols;
        for _ in 0..n {
            let pen = self.pen.clone();
            let buf = self.buf_mut();
            buf.lines.remove(top_abs);
            buf.lines.insert(bottom_abs, LineBuf::blank(cols, &pen));
        }
        self.last_printed = None;
    }

    fn erase_chars(&mut self, n: usize) {
        let abs = self.cursor_abs().0;
        let start = self.cursor_col;
        self.blank_range(abs, start..(start + n).min(self.cols));
        self.last_printed = None;
    }

    fn delete_chars(&mut self, n: usize) {
        let abs = self.cursor_abs().0;
        let col = self.cursor_col;
        let pen = self.pen.clone();
        let cols = self.cols;
        let line = self.line_mut(abs);
        for _ in 0..n.min(cols) {
            if col < line.cells.len() {
                line.cells.remove(col);
            }
        }
        while line.cells.len() < cols {
            line.cells.push(Cell::blank(&pen));
        }
        Self::fix_spacers(line);
        self.last_printed = None;
    }

    fn save_cursor_position(&mut self) {
        self.save_cursor();
    }
    fn restore_cursor_position(&mut self) {
        self.restore_cursor();
    }

    fn clear_line(&mut self, mode: LineClearMode) {
        let abs = self.cursor_abs().0;
        match mode {
            LineClearMode::Right => self.blank_range(abs, self.cursor_col..self.cols),
            LineClearMode::Left => self.blank_range(abs, 0..self.cursor_col + 1),
            LineClearMode::All => self.blank_range(abs, 0..self.cols),
        }
        self.last_printed = None;
    }

    fn clear_screen(&mut self, mode: ClearMode) {
        let hist = self.history();
        let pen = self.pen.clone();
        match mode {
            ClearMode::Below => {
                let abs = hist + self.cursor_row;
                self.blank_range(abs, self.cursor_col..self.cols);
                for r in (abs + 1)..(hist + self.rows) {
                    self.blank_range(r, 0..self.cols);
                }
            }
            ClearMode::Above => {
                let abs = hist + self.cursor_row;
                for r in hist..abs {
                    self.blank_range(r, 0..self.cols);
                }
                self.blank_range(abs, 0..self.cursor_col + 1);
            }
            ClearMode::All => {
                let cols = self.cols;
                let rows = self.rows;
                for r in hist..(hist + rows) {
                    self.erase_graphics(r, 0, cols);
                }
                for r in hist..(hist + rows) {
                    let line = self.line_mut(r);
                    *line = LineBuf::blank(cols, &pen);
                }
            }
            ClearMode::Saved => {
                let cols = self.cols;
                for r in 0..hist {
                    let line = self.line_mut(r);
                    *line = LineBuf::blank(cols, &pen);
                }
            }
        }
        self.last_printed = None;
    }

    fn clear_tabs(&mut self, mode: TabulationClearMode) {
        match mode {
            TabulationClearMode::Current => {
                if self.cursor_col < self.tabs.len() {
                    self.tabs[self.cursor_col] = false;
                }
            }
            TabulationClearMode::All => {
                self.tabs = vec![false; self.cols];
            }
        }
    }

    fn set_tabs(&mut self, interval: u16) {
        if interval == 0 {
            return;
        }
        self.tabs = (0..self.cols)
            .map(|i| i > 0 && i % interval as usize == 0)
            .collect();
    }

    fn reset_state(&mut self) {
        let cols = self.cols as u16;
        let rows = self.rows as u16;
        let scrollback = self.scrollback;
        let cell_size = self.cell_size;
        *self = PibbleEngine::new(cols, rows, scrollback);
        self.cell_size = cell_size;
    }

    fn reverse_index(&mut self) {
        if self.cursor_row == self.scroll_region.0 && self.cursor_row >= self.scroll_region.0 {
            self.scroll_down_region(1);
        } else if self.cursor_row > 0 {
            self.cursor_row -= 1;
        }
        self.pending_wrap = false;
        self.last_printed = None;
    }

    fn terminal_attribute(&mut self, attr: Attr) {
        match attr {
            Attr::Reset => self.pen = Pen::default(),
            Attr::Bold => self.pen.bold = true,
            Attr::Dim => self.pen.dim = true,
            Attr::Italic => self.pen.italic = true,
            Attr::Underline
            | Attr::DoubleUnderline
            | Attr::Undercurl
            | Attr::DottedUnderline
            | Attr::DashedUnderline => self.pen.underline = true,
            Attr::BlinkSlow | Attr::BlinkFast => self.pen.blink = true,
            Attr::Reverse => self.pen.inverse = true,
            Attr::Hidden => self.pen.hidden = true,
            Attr::Strike => self.pen.strike = true,
            Attr::CancelBold => self.pen.bold = false,
            Attr::CancelBoldDim => {
                self.pen.bold = false;
                self.pen.dim = false;
            }
            Attr::CancelItalic => self.pen.italic = false,
            Attr::CancelUnderline => {
                self.pen.underline = false;
                self.pen.underline_color = None;
            }
            Attr::CancelBlink => self.pen.blink = false,
            Attr::CancelReverse => self.pen.inverse = false,
            Attr::CancelHidden => self.pen.hidden = false,
            Attr::CancelStrike => self.pen.strike = false,
            Attr::Foreground(c) => self.pen.fg = c,
            Attr::Background(c) => self.pen.bg = c,
            Attr::UnderlineColor(c) => self.pen.underline_color = c,
        }
    }

    fn set_mode(&mut self, mode: Mode) {
        match mode {
            Mode::Named(NamedMode::Insert) => {
                self.insert_mode = true;
                self.public_modes.insert(4);
            }
            Mode::Named(NamedMode::LineFeedNewLine) => {
                self.lnm = true;
                self.public_modes.insert(20);
            }
            Mode::Unknown(raw) => {
                self.public_modes.insert(raw);
            }
        }
    }

    fn unset_mode(&mut self, mode: Mode) {
        match mode {
            Mode::Named(NamedMode::Insert) => {
                self.insert_mode = false;
                self.public_modes.remove(&4);
            }
            Mode::Named(NamedMode::LineFeedNewLine) => {
                self.lnm = false;
                self.public_modes.remove(&20);
            }
            Mode::Unknown(raw) => {
                self.public_modes.remove(&raw);
            }
        }
    }

    fn report_mode(&mut self, mode: Mode) {
        let raw = mode.raw();
        let state = self.public_mode_state(raw);
        self.reply(format!("\x1b[{raw};{state}$y").into_bytes());
    }

    fn set_private_mode(&mut self, mode: PrivateMode) {
        self.set_private(mode, true);
    }

    fn unset_private_mode(&mut self, mode: PrivateMode) {
        self.set_private(mode, false);
    }

    fn report_private_mode(&mut self, mode: PrivateMode) {
        let raw = mode.raw();
        let state = self.private_mode_state(raw);
        self.reply(format!("\x1b[?{raw};{state}$y").into_bytes());
    }

    fn set_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        // vte passes the raw 1-based CSI params; bottom=None means last line.
        // (Matches the previous engine: start=top-1, end=bottom exclusive.)
        let bottom_raw = bottom.unwrap_or(self.rows);
        if top >= bottom_raw || top == 0 {
            return;
        }
        let top0 = (top - 1).min(self.rows - 1);
        let bottom0 = (bottom_raw - 1).min(self.rows - 1);
        if top0 > bottom0 {
            return;
        }
        self.scroll_region = (top0, bottom0);
        self.home_cursor();
    }

    fn set_keypad_application_mode(&mut self) {
        self.app_keypad = true;
    }
    fn unset_keypad_application_mode(&mut self) {
        self.app_keypad = false;
    }

    fn set_active_charset(&mut self, idx: CharsetIndex) {
        self.active_charset = idx;
    }

    fn configure_charset(&mut self, idx: CharsetIndex, charset: StandardCharset) {
        self.charsets[mapping_index(idx)] = charset;
    }

    fn set_color(&mut self, index: usize, rgb: vte::ansi::Rgb) {
        self.palette.insert(index, rgb);
    }

    fn reset_color(&mut self, index: usize) {
        self.palette.remove(&index);
    }

    fn dynamic_color_sequence(&mut self, prefix: String, index: usize, terminator: &str) {
        let term = terminator.to_owned();
        let pfx = prefix.clone();
        self.events.push(EngineEvent::ColorRequest {
            index,
            format: super::ColorFormatter(std::sync::Arc::new(move |rgb: crate::terminal::Rgb| {
                format!(
                    "\x1b]{pfx};rgb:{:02x}{:02x}/{:02x}{:02x}/{:02x}{:02x}{term}",
                    rgb.0, rgb.0, rgb.1, rgb.1, rgb.2, rgb.2
                )
            })),
        });
    }

    fn clipboard_store(&mut self, sel: u8, data: &[u8]) {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        if let Ok(decoded) = STANDARD.decode(data) {
            let text = String::from_utf8_lossy(&decoded).into_owned();
            self.events.push(EngineEvent::ClipboardStore {
                kind: if sel == b'c' {
                    ClipboardKind::Clipboard
                } else {
                    ClipboardKind::Selection
                },
                text,
            });
        }
    }

    fn clipboard_load(&mut self, sel: u8, terminator: &str) {
        let term = terminator.to_owned();
        let sel_char = sel as char;
        self.events.push(EngineEvent::ClipboardLoad {
            kind: if sel == b'c' {
                ClipboardKind::Clipboard
            } else {
                ClipboardKind::Selection
            },
            format: ClipboardFormatter(std::sync::Arc::new(move |text: &str| {
                use base64::{engine::general_purpose::STANDARD, Engine as _};
                format!("\x1b]52;{sel_char};{}{term}", STANDARD.encode(text))
            })),
        });
    }

    fn identify_terminal(&mut self, intermediate: Option<char>) {
        match intermediate {
            None => self.reply(b"\x1b[?62;4c".to_vec()),
            // Intentional divergence from the previous engine (which
            // reported its own version): Pibble identifies as itself.
            Some('>') => self.reply(b"\x1b[>0;100;1c".to_vec()),
            _ => {}
        }
    }

    fn device_status(&mut self, status: usize) {
        match status {
            6 => {
                let (row, col) = (self.cursor_row + 1, self.cursor_col + 1);
                self.reply(format!("\x1b[{row};{col}R").into_bytes());
            }
            5 => self.reply(b"\x1b[0n".to_vec()),
            _ => {}
        }
    }

    fn set_title(&mut self, title: Option<String>) {
        match title {
            Some(t) => {
                self.title = Some(t.clone());
                self.events.push(EngineEvent::Title(t));
            }
            None => {
                self.title = None;
                self.events.push(EngineEvent::ResetTitle);
            }
        }
    }

    fn push_title(&mut self) {
        self.title_stack.push(self.title.clone());
    }

    fn pop_title(&mut self) {
        self.title = self.title_stack.pop().unwrap_or(None);
        match &self.title {
            Some(t) => {
                let t = t.clone();
                self.events.push(EngineEvent::Title(t));
            }
            None => self.events.push(EngineEvent::ResetTitle),
        }
    }

    fn text_area_size_pixels(&mut self) {
        self.events.push(EngineEvent::TextAreaSizeRequest {
            format: TextAreaSizeFormatter(std::sync::Arc::new(|size: TextAreaSize| {
                format!(
                    "\x1b[4;{};{}t",
                    size.rows * size.cell_height_px,
                    size.cols * size.cell_width_px
                )
            })),
        });
    }

    fn text_area_size_chars(&mut self) {
        self.events.push(EngineEvent::TextAreaSizeRequest {
            format: TextAreaSizeFormatter(std::sync::Arc::new(|size: TextAreaSize| {
                format!("\x1b[8;{};{}t", size.rows, size.cols)
            })),
        });
    }

    fn set_hyperlink(&mut self, link: Option<vte::ansi::Hyperlink>) {
        self.pen.hyperlink = link.map(|h| h.uri);
    }

    fn decaln(&mut self) {
        let pen = self.pen.clone();
        let hist = self.history();
        for r in hist..(hist + self.rows) {
            let line = self.line_mut(r);
            for cell in line.cells.iter_mut() {
                *cell = Cell::blank(&pen);
                cell.c = 'E';
                cell.pen_from(&pen);
            }
            line.wrapped = false;
        }
        self.home_cursor();
    }

    fn set_modify_other_keys(&mut self, mode: vte::ansi::ModifyOtherKeys) {
        self.modify_other_keys = mode as u8;
    }

    fn report_modify_other_keys(&mut self) {
        self.reply(format!("\x1b[>4;{}m", self.modify_other_keys).into_bytes());
    }

    fn set_keyboard_mode(
        &mut self,
        mode: vte::ansi::KeyboardModes,
        behavior: vte::ansi::KeyboardModesApplyBehavior,
    ) {
        use vte::ansi::KeyboardModesApplyBehavior as B;
        let bits = mode.bits() as u32;
        match behavior {
            B::Replace => self.keyboard_modes = bits,
            B::Union => self.keyboard_modes |= bits,
            B::Difference => self.keyboard_modes &= !bits,
        }
    }

    fn push_keyboard_mode(&mut self, mode: vte::ansi::KeyboardModes) {
        self.keyboard_stack.push(self.keyboard_modes);
        self.keyboard_modes = mode.bits() as u32;
    }

    fn pop_keyboard_modes(&mut self, to_pop: u16) {
        for _ in 0..to_pop {
            if let Some(prev) = self.keyboard_stack.pop() {
                self.keyboard_modes = prev;
            }
        }
    }

    fn report_keyboard_mode(&mut self) {
        self.reply(format!("\x1b[?{}u", self.keyboard_modes).into_bytes());
    }
}

impl TerminalEngine for PibbleEngine {
    fn set_cell_size(&mut self, width: u16, height: u16) {
        self.cell_size = (width.max(1), height.max(1));
    }
    fn cell_size(&self) -> (u16, u16) {
        self.cell_size
    }

    fn graphics(&self, scroll_offset: usize) -> Vec<super::sixel::Graphic> {
        let top = self
            .history()
            .saturating_sub(scroll_offset.min(self.history()));
        self.buf()
            .lines
            .iter()
            .enumerate()
            .flat_map(|(row, line)| {
                line.images.iter().filter_map(move |graphic| {
                    let mut result = graphic.clone();
                    result.row = row as isize - top as isize;
                    let height =
                        (result.image.height as usize).div_ceil(usize::from(result.cell_height));
                    (result.row < self.rows as isize && result.row + height as isize > 0)
                        .then_some(result)
                })
            })
            .collect()
    }
    fn feed(&mut self, bytes: &[u8]) -> Vec<EngineEvent> {
        self.generation = self.generation.wrapping_add(1);
        // OSC 133 interception: the vte Handler interface never sees OSC
        // 133, so scan for it here at chunk boundaries. Segments between
        // markers go through the parser normally; bytes after an
        // unterminated `ESC ] 133` are held in `osc_pending` for the next
        // feed. (A marker byte pattern inside another sequence's payload
        // could false-positive; accepted for Phase 3, documented.)
        let mut data = std::mem::take(&mut self.osc_pending);
        data.extend_from_slice(bytes);
        let mut pos = 0usize;
        loop {
            match find_osc133(&data[pos..]) {
                Some(rel_start) => {
                    let start = pos + rel_start;
                    if start > pos {
                        self.advance_parser(&data[pos..start]);
                    }
                    match find_osc_terminator(&data[start..]) {
                        Some((term_at, after)) => {
                            self.record_semantic_marker(
                                &data[start + OSC133_PREFIX.len()..start + term_at],
                            );
                            pos = start + after;
                            if pos >= data.len() {
                                break;
                            }
                        }
                        None => {
                            // Unterminated (split across feeds): hold it,
                            // unless it grew absurdly large.
                            if data.len() - start > 8192 {
                                self.advance_parser(&data[start..]);
                            } else {
                                self.osc_pending = data[start..].to_vec();
                            }
                            break;
                        }
                    }
                }
                None => {
                    let remaining = &data[pos..];
                    let prefix_len = (1..OSC133_PREFIX.len())
                        .rev()
                        .find(|&len| remaining.ends_with(&OSC133_PREFIX[..len]))
                        .unwrap_or(0);
                    let split = remaining.len() - prefix_len;
                    self.advance_parser(&remaining[..split]);
                    self.osc_pending.extend_from_slice(&remaining[split..]);
                    break;
                }
            }
        }
        std::mem::take(&mut self.events)
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        self.resize_impl(cols, rows);
    }
    fn columns(&self) -> usize {
        self.cols
    }
    fn rows(&self) -> usize {
        self.rows
    }
    fn history_size(&self) -> usize {
        self.history()
    }
    fn total_lines(&self) -> usize {
        PibbleEngine::total_lines(self)
    }
    fn total_chars(&self) -> usize {
        self.line_lengths()
            .iter()
            .map(|l| l + 1)
            .sum::<usize>()
            .saturating_sub(1)
    }
    fn snapshot(&self, scroll_offset: usize) -> Snapshot {
        let rows = self.rows;
        let cols = self.cols;
        let history = self.history();
        let total = history + rows;
        let scroll = scroll_offset.min(history);
        let top = total - rows - scroll;
        let lengths = self.line_lengths();
        let mut line_offset: usize = lengths[..top].iter().map(|l| l + 1).sum();
        let mut lines = Vec::with_capacity(rows);
        let mut row_ids = Vec::with_capacity(rows);
        let mut row_gens = Vec::with_capacity(rows);
        for r in 0..rows {
            let abs = top + r;
            let limit = lengths[abs];
            let mut chars = 0usize;
            let mut row_cells = Vec::with_capacity(cols);
            for col in 0..cols {
                let cell = &self.buf().lines[abs].cells[col];
                let text = if cell.spacer {
                    String::new()
                } else {
                    Self::cell_text(cell)
                };
                let cell_chars = text.chars().count();
                let mut fg = super::resolve_color(cell.fg);
                let mut bg = super::resolve_color(cell.bg);
                if cell.inverse {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if cell.hidden {
                    fg = bg;
                }
                row_cells.push(CellSnap {
                    offset: line_offset + chars.min(limit),
                    text,
                    fg,
                    bg,
                    bold: cell.bold,
                    italic: cell.italic,
                    underline: cell.underline,
                    wide_spacer: cell.spacer,
                    hyperlink: cell.hyperlink.clone(),
                });
                chars += cell_chars;
            }
            line_offset += limit + 1;
            // Deterministic FNV-1a over the resolved cells — exactly the
            // data the renderer paints, so a generation change means the
            // painted row would change, and vice versa.
            let mut gen: u64 = 0xcbf2_9ce4_8422_2325;
            let mut mix = |bytes: &[u8]| {
                for &b in bytes {
                    gen ^= b as u64;
                    gen = gen.wrapping_mul(0x0000_0100_0000_01b3);
                }
            };
            mix(&[self.buf().lines[abs].wrapped as u8]);
            for cell in &row_cells {
                mix(cell.text.as_bytes());
                mix(&[cell.fg.0, cell.fg.1, cell.fg.2]);
                mix(&[cell.bg.0, cell.bg.1, cell.bg.2]);
                mix(&[cell.bold as u8, cell.italic as u8, cell.underline as u8]);
                if let Some(uri) = &cell.hyperlink {
                    mix(uri.as_bytes());
                }
            }
            row_ids.push(abs);
            row_gens.push(gen);
            lines.push(row_cells);
        }
        let cursor = if scroll == 0 {
            Some(CursorPos {
                col: self.cursor_col,
                row: self.cursor_row,
            })
        } else {
            None
        };
        Snapshot {
            lines,
            row_ids,
            row_gens,
            cursor,
            cols,
            rows,
            history_size: history,
            scroll_offset: scroll,
        }
    }
    fn all_text(&self) -> String {
        let mut out = String::new();
        for line in 0..self.total_lines() {
            if line > 0 {
                out.push('\n');
            }
            out.push_str(&self.line_text(line));
        }
        out
    }
    fn line_text(&self, abs_line: usize) -> String {
        PibbleEngine::line_text(self, abs_line)
    }
    fn line_char_len(&self, abs_line: usize) -> usize {
        PibbleEngine::line_char_len(self, abs_line)
    }
    fn char_offset(&self, abs_line: usize, col: usize) -> usize {
        let mut offset = 0usize;
        let total = self.total_lines();
        for line in 0..abs_line.min(total) {
            offset += self.line_char_len(line) + 1;
        }
        if abs_line >= total {
            return offset.saturating_sub(1);
        }
        let limit = self.line_char_len(abs_line);
        let mut chars = 0usize;
        for c in 0..col.min(self.cols) {
            let cell = self.cell_at(abs_line, c);
            if cell.spacer {
                continue;
            }
            chars += Self::cell_text(cell).chars().count();
            if chars >= limit {
                return offset + limit;
            }
        }
        offset + chars.min(limit)
    }
    fn position_of_offset(&self, offset: usize) -> (usize, usize) {
        let mut remaining = offset;
        for abs_line in 0..self.total_lines() {
            let len = self.line_char_len(abs_line);
            if remaining <= len {
                let mut chars = 0usize;
                for col in 0..self.cols {
                    if chars >= remaining {
                        return (abs_line, col);
                    }
                    let cell = self.cell_at(abs_line, col);
                    if cell.spacer {
                        continue;
                    }
                    chars += Self::cell_text(cell).chars().count();
                }
                return (abs_line, self.cols);
            }
            remaining -= len + 1;
        }
        let last = self.total_lines().saturating_sub(1);
        (last, self.cols)
    }
    fn caret_offset(&self) -> u32 {
        let (line, col) = self.cursor_abs();
        self.char_offset(line, col) as u32
    }
    fn bracketed_paste(&self) -> bool {
        self.bracketed_paste
    }
    fn cursor_abs(&self) -> (usize, usize) {
        PibbleEngine::cursor_abs(self)
    }
    fn keyboard_modes(&self) -> u32 {
        self.keyboard_modes
    }
    fn modify_other_keys(&self) -> u8 {
        self.modify_other_keys
    }
    fn application_cursor_keys(&self) -> bool {
        self.app_cursor
    }

    fn mouse_reporting(&self) -> bool {
        self.private_modes.contains(&1000)
            || self.private_modes.contains(&1002)
            || self.private_modes.contains(&1003)
    }
    fn sgr_mouse(&self) -> bool {
        self.private_modes.contains(&1006)
    }
    fn mouse_motion_reporting(&self) -> bool {
        self.private_modes.contains(&1002) || self.private_modes.contains(&1003)
    }
    fn on_alternate_screen(&self) -> bool {
        self.on_alt
    }
    fn focus_reporting(&self) -> bool {
        self.private_mode_state(1004) == 1
    }
}

const OSC133_PREFIX: &[u8] = b"\x1b]133;";

/// Find the start of an `ESC ] 133 ;` sequence in `hay`.
fn find_osc133(hay: &[u8]) -> Option<usize> {
    hay.windows(OSC133_PREFIX.len())
        .position(|window| window == OSC133_PREFIX)
}

/// Find OSC terminator (BEL or ST) in `osc` (starting at ESC); returns
/// (terminator index, index just past the terminator).
fn find_osc_terminator(osc: &[u8]) -> Option<(usize, usize)> {
    for i in 0..osc.len() {
        if osc[i] == 0x07 {
            return Some((i, i + 1));
        }
        if osc[i] == 0x1b && i + 1 < osc.len() && osc[i + 1] == b'\\' {
            return Some((i, i + 2));
        }
    }
    None
}
