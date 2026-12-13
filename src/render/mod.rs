//! Rendering: pure run-grouping plus the GTK snapshot painter.
//!
//! The painter consumes an immutable [`crate::terminal::Snapshot`] and emits
//! GSK render nodes (background rects + Pango layouts). It owns no terminal
//! state. Phase 1 re-shapes text every frame; shaped-run caching is a later
//! optimization gated on real presentation measurements (Phase 0 found
//! snapshot construction ~0.65 ms for 40 simple rows, ~4 ms for
//! Unicode-heavy rows, so caching will matter before it is premature here).

pub mod atlas;
pub mod gpu;

use crate::terminal::{CellSnap, Rgb, Snapshot, DEFAULT_BG};
use gtk4::prelude::*;
use gtk4::{gdk, graphene, pango};
use std::collections::HashMap;

/// A maximal run of consecutive cells sharing a style.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub col: usize,
    /// Columns occupied (wide chars count 2, spacers 0).
    pub cell_count: usize,
    pub text: String,
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub hyperlink: Option<String>,
    /// Global char offsets covered by this run (selection highlight).
    pub start_offset: usize,
    pub end_offset: usize,
}

/// Group one snapshot row into styled runs. `selection` is a char-offset
/// range; selected cells are forced to the selection style by the painter,
/// so grouping keeps them distinct via `start_offset`/`end_offset`.
/// Trailing blank cells with the default background are dropped.
pub fn group_runs(row: &[CellSnap]) -> Vec<Run> {
    // Find last cell worth drawing.
    let mut last = 0usize;
    for (i, cell) in row.iter().enumerate() {
        if cell.wide_spacer {
            continue;
        }
        if cell.text != " " || cell.bg != DEFAULT_BG || cell.hyperlink.is_some() {
            last = i + 1;
        }
    }

    let mut runs: Vec<Run> = Vec::new();
    for (col, cell) in row.iter().enumerate().take(last) {
        if cell.wide_spacer {
            continue;
        }
        // Cell width in columns: wide chars are followed by a spacer cell
        // stored by the engine, so count it via lookahead.
        let cell_cols = 1 + row
            .iter()
            .skip(col + 1)
            .take_while(|c| c.wide_spacer)
            .count();
        match runs.last_mut() {
            Some(run)
                if run.fg == cell.fg
                    && run.bg == cell.bg
                    && run.bold == cell.bold
                    && run.italic == cell.italic
                    && run.underline == cell.underline
                    && run.hyperlink == cell.hyperlink
                    && run.end_offset == cell.offset =>
            {
                run.text.push_str(&cell.text);
                run.cell_count += cell_cols;
                run.end_offset = cell.offset + cell.text.chars().count();
            }
            _ => runs.push(Run {
                col,
                cell_count: cell_cols,
                text: cell.text.clone(),
                fg: cell.fg,
                bg: cell.bg,
                bold: cell.bold,
                italic: cell.italic,
                underline: cell.underline,
                hyperlink: cell.hyperlink.clone(),
                start_offset: cell.offset,
                end_offset: cell.offset + cell.text.chars().count(),
            }),
        }
    }
    runs
}

/// Measure the cell grid: advance of `M` and single-line height for `font`.
pub fn measure_cell(widget: &gtk4::Widget, font: &pango::FontDescription) -> (f64, f64) {
    let layout = widget.create_pango_layout(Some("M"));
    layout.set_font_description(Some(font));
    let (w, h) = layout.pixel_size();
    let line_h = layout
        .line_readonly(0)
        .map(|l| l.pixel_extents().1.height().max(h))
        .unwrap_or(h);
    (w.max(1) as f64, line_h.max(1) as f64)
}

/// Cache of Pango layouts keyed by (font description, text).
///
/// `paint` is called every frame; re-shaping every run every frame was the
/// dominant cost in Phase 0's Unicode-heavy workload (~4 ms snapshot for
/// 40 rows). Layouts are immutable after creation (underline is drawn as a
/// rect, not a layout attribute), so they can be reused across frames.
/// The cache is cleared wholesale when it exceeds `cap` entries — simple
/// and bounded; an LRU is future work if profiling warrants it.
pub struct LayoutCache {
    map: HashMap<String, pango::Layout>,
    cap: usize,
}

impl Default for LayoutCache {
    fn default() -> Self {
        Self::new(2048)
    }
}

impl LayoutCache {
    pub fn new(cap: usize) -> Self {
        Self {
            map: HashMap::new(),
            cap,
        }
    }
    pub fn len(&self) -> usize {
        self.map.len()
    }
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
    pub fn clear(&mut self) {
        self.map.clear();
    }
    fn get_or_create(
        &mut self,
        widget: &gtk4::Widget,
        desc: &pango::FontDescription,
        text: &str,
    ) -> pango::Layout {
        let key = format!("{desc}|{text}");
        if let Some(layout) = self.map.get(&key) {
            return layout.clone();
        }
        if self.map.len() >= self.cap {
            self.map.clear();
        }
        let layout = widget.create_pango_layout(Some(text));
        layout.set_font_description(Some(desc));
        self.map.insert(key, layout.clone());
        layout
    }
}

fn rgba(c: Rgb) -> gdk::RGBA {
    let (r, g, b) = c.to_f32();
    gdk::RGBA::new(r, g, b, 1.0)
}

const SELECTION_BG: Rgb = Rgb(0x52, 0x41, 0x78);
const SELECTION_FG: Rgb = crate::terminal::DEFAULT_FG;

/// Paint a snapshot into `snapshot`. `selection` is a char-offset range
/// `(start, end)`; `exited` draws a one-line notice in the last row.
#[allow(clippy::too_many_arguments)]
pub fn paint(
    gtk_snapshot: &gtk4::Snapshot,
    widget: &gtk4::Widget,
    snap: &Snapshot,
    font: &pango::FontDescription,
    cell_w: f64,
    cell_h: f64,
    selection: Option<(usize, usize)>,
    exited: bool,
    cursor_on: bool,
    mut cache: Option<&mut LayoutCache>,
) {
    let width = snap.cols as f64 * cell_w;
    let height = snap.rows as f64 * cell_h;

    // Window background.
    let bg_rect = graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
    gtk_snapshot.append_color(&rgba(DEFAULT_BG), &bg_rect);

    for (row_idx, row) in snap.lines.iter().enumerate() {
        let y = row_idx as f64 * cell_h;
        for run in group_runs(row) {
            let run_w = run.cell_count as f64 * cell_w;
            let x = run.col as f64 * cell_w;
            let selected = selection
                .map(|(s, e)| run.start_offset < e && run.end_offset > s)
                .unwrap_or(false);
            let bg = if selected { SELECTION_BG } else { run.bg };
            if bg != DEFAULT_BG {
                let rect = graphene::Rect::new(x as f32, y as f32, run_w as f32, cell_h as f32);
                gtk_snapshot.append_color(&rgba(bg), &rect);
            }
            if run.text.trim().is_empty() {
                continue;
            }
            let mut desc = font.clone();
            if run.bold {
                desc.set_weight(pango::Weight::Bold);
            }
            if run.italic {
                desc.set_style(pango::Style::Italic);
            }
            let layout = match cache.as_deref_mut() {
                Some(cache) => cache.get_or_create(widget, &desc, &run.text),
                None => {
                    let layout = widget.create_pango_layout(Some(&run.text));
                    layout.set_font_description(Some(&desc));
                    layout
                }
            };
            if run.underline || run.hyperlink.is_some() {
                let rect =
                    graphene::Rect::new(x as f32, (y + cell_h - 2.0) as f32, run_w as f32, 1.0);
                gtk_snapshot.append_color(&rgba(run.fg), &rect);
            }
            let fg = if selected { SELECTION_FG } else { run.fg };
            gtk_snapshot.save();
            gtk_snapshot.translate(&graphene::Point::new(x as f32, y as f32));
            gtk_snapshot.append_layout(&layout, &rgba(fg));
            gtk_snapshot.restore();
        }
    }

    // Cursor block (live bottom only; blink is future work).
    if let Some(cursor) = snap.cursor {
        if !exited {
            let x = cursor.col as f64 * cell_w;
            let y = cursor.row as f64 * cell_h;
            let rect = graphene::Rect::new(x as f32, y as f32, cell_w as f32, cell_h as f32);
            let (r, g, b) = crate::terminal::CURSOR_COLOR.to_f32();
            let alpha = if cursor_on { 0.35 } else { 0.06 };
            gtk_snapshot.append_color(&gdk::RGBA::new(r, g, b, alpha), &rect);
        }
    }

    if exited {
        let y = (snap.rows.saturating_sub(1)) as f64 * cell_h;
        let rect = graphene::Rect::new(0.0, y as f32, width as f32, cell_h as f32);
        gtk_snapshot.append_color(&rgba(Rgb(0xbf, 0x61, 0x6a)), &rect);
        let layout =
            widget.create_pango_layout(Some("[process exited — close the window to quit]"));
        layout.set_font_description(Some(font));
        gtk_snapshot.save();
        gtk_snapshot.translate(&graphene::Point::new(4.0, y as f32));
        gtk_snapshot.append_layout(&layout, &rgba(DEFAULT_BG));
        gtk_snapshot.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::DEFAULT_FG;

    fn cell(text: &str, offset: usize) -> CellSnap {
        CellSnap {
            text: text.to_string(),
            fg: DEFAULT_FG,
            bg: DEFAULT_BG,
            bold: false,
            italic: false,
            underline: false,
            hyperlink: None,
            wide_spacer: false,
            offset,
        }
    }

    #[test]
    fn groups_consecutive_same_style_and_trims() {
        let row = vec![cell("a", 0), cell("b", 1), cell(" ", 2), cell(" ", 3)];
        let runs = group_runs(&row);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].text, "ab");
        assert_eq!(runs[0].cell_count, 2);
    }

    #[test]
    fn hyperlink_trailing_space_is_kept() {
        let mut sp = cell(" ", 1);
        sp.hyperlink = Some("https://example.com".to_string());
        let row = vec![cell("a", 0), sp];
        let runs = group_runs(&row);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[1].hyperlink.as_deref(), Some("https://example.com"));
    }

    #[test]
    fn style_change_splits_run() {
        let mut b = cell("b", 1);
        b.bold = true;
        let row = vec![cell("a", 0), b];
        let runs = group_runs(&row);
        assert_eq!(runs.len(), 2);
        assert!(runs[1].bold);
    }

    #[test]
    fn wide_char_counts_spacer_as_second_column() {
        let mut spacer = cell("", 1);
        spacer.wide_spacer = true;
        let row = vec![cell("世", 0), spacer, cell("x", 1)];
        let runs = group_runs(&row);
        assert_eq!(runs[0].text, "世x");
        assert_eq!(runs[0].cell_count, 3);
        assert_eq!(runs[0].col, 0);
    }
}
