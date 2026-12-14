//! Glyph/cluster atlas for the GPU renderer (Phase 2 of
//! `~/Projects/PibbleRenderer/SPEC.md`).
//!
//! Principle: Pango still shapes; Cairo rasterizes. Callers hand us a
//! shaped `pango::Layout` for one cluster (the text occupying one or two
//! cells); we rasterize it once into a shelf-packed RGBA atlas page and
//! cache the slot by (font description, cluster text, scale). Color fonts
//! (emoji) rasterize through the same path and land as straight RGBA;
//! monochrome glyphs land as white-with-alpha so the shader can tint.
//!
//! The Rust Pango bindings expose no Cairo integration, so cluster
//! rasterization calls `pango_cairo_show_layout` through a tiny FFI shim
//! against libpangocairo (already linked transitively via GTK, and in the
//! Nix package's buildInputs through `pango`).

use gtk4::cairo;
use gtk4::glib::translate::ToGlibPtr;
use gtk4::pango;
use std::collections::HashMap;

#[link(name = "pangocairo-1.0")]
extern "C" {
    fn pango_cairo_show_layout(cr: *mut cairo::ffi::cairo_t, layout: *mut pango::ffi::PangoLayout);
}

const PAGE_SIZE: i32 = 2048;
const MAX_PAGES: usize = 8;
const GUTTER: i32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GlyphKey {
    pub font_desc: String,
    pub text: String,
    /// Font size in Pango units multiplied by the device scale, bucketed
    /// by the caller (see `key_for`).
    pub scale_milli: u32,
}

/// Where one cached cluster lives in the atlas.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub page: usize,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// Ink extents origin relative to the layout position, in device px.
    pub bearing_x: i32,
    pub bearing_y: i32,
    /// True if the rasterized glyph carries color (emoji/color fonts):
    /// the shader must sample it straight instead of tinting by fg.
    pub color: bool,
}

struct Page {
    surface: cairo::ImageSurface,
    cursor_x: i32,
    cursor_y: i32,
    row_h: i32,
}

impl Page {
    fn new() -> Self {
        Self {
            surface: cairo::ImageSurface::create(cairo::Format::ARgb32, PAGE_SIZE, PAGE_SIZE)
                .expect("atlas page surface"),
            cursor_x: GUTTER,
            cursor_y: GUTTER,
            row_h: 0,
        }
    }

    /// Shelf-pack a `w`×`h` slot. Returns the slot origin, or `None` if it
    /// does not fit on this page.
    fn alloc(&mut self, w: i32, h: i32) -> Option<(i32, i32)> {
        if w > PAGE_SIZE - 2 * GUTTER || h > PAGE_SIZE - 2 * GUTTER {
            return None;
        }
        if self.cursor_x + w > PAGE_SIZE - GUTTER {
            self.cursor_x = GUTTER;
            self.cursor_y += self.row_h + GUTTER;
            self.row_h = 0;
        }
        if self.cursor_y + h > PAGE_SIZE - GUTTER {
            return None;
        }
        let origin = (self.cursor_x, self.cursor_y);
        self.cursor_x += w + GUTTER;
        self.row_h = self.row_h.max(h);
        Some(origin)
    }
}

pub struct GlyphAtlas {
    pages: Vec<Page>,
    slots: HashMap<GlyphKey, Slot>,
}

impl Default for GlyphAtlas {
    fn default() -> Self {
        Self {
            pages: Vec::new(),
            slots: HashMap::new(),
        }
    }
}

impl GlyphAtlas {
    pub fn slot_for(&mut self, key: &GlyphKey, layout: &pango::Layout) -> Option<Slot> {
        if let Some(slot) = self.slots.get(key) {
            return Some(*slot);
        }
        let (mut img, bearing_x, bearing_y) = rasterize_layout(layout);
        let color = surface_is_colorful(&mut img);
        let w = img.width();
        let h = img.height();
        if w <= 0 || h <= 0 {
            return None;
        }
        // Whole-generation eviction: when full, drop everything and
        // regenerate on demand. Simple, bounded, and re-rasterization is
        // per-glyph cheap.
        let slot = loop {
            if self.pages.is_empty() || self.pages.len() >= MAX_PAGES {
                if self.pages.len() >= MAX_PAGES {
                    self.pages.clear();
                    self.slots.clear();
                }
                self.pages.push(Page::new());
            }
            let last = self.pages.len() - 1;
            match self.pages[last].alloc(w, h) {
                Some((x, y)) => {
                    break Slot {
                        page: last,
                        x,
                        y,
                        w,
                        h,
                        bearing_x,
                        bearing_y,
                        color,
                    }
                }
                None => {
                    if self.pages.len() >= MAX_PAGES {
                        self.pages.clear();
                        self.slots.clear();
                        self.pages.push(Page::new());
                        let (x, y) = self.pages[0].alloc(w, h)?;
                        break Slot {
                            page: 0,
                            x,
                            y,
                            w,
                            h,
                            bearing_x,
                            bearing_y,
                            color,
                        };
                    }
                    self.pages.push(Page::new());
                }
            }
        };
        {
            let page = &mut self.pages[slot.page];
            let ctx = cairo::Context::new(&page.surface).expect("atlas page context");
            ctx.set_source_surface(&img, f64::from(slot.x), f64::from(slot.y))
                .expect("atlas blit");
            ctx.paint().expect("atlas paint");
            page.surface.flush();
        }
        self.slots.insert(key.clone(), slot);
        Some(slot)
    }

    pub fn page_surface(&self, page: usize) -> Option<&cairo::ImageSurface> {
        self.pages.get(page).map(|p| &p.surface)
    }

    pub fn clear(&mut self) {
        self.pages.clear();
        self.slots.clear();
    }
}

/// True if any mostly-opaque pixel has unequal color channels (i.e. the
/// glyph came from a color font rather than the white we drew with).
/// Cairo ARGB32 memory order on little-endian targets is B,G,R,A.
fn surface_is_colorful(surface: &mut cairo::ImageSurface) -> bool {
    match surface.data() {
        Ok(data) => data
            .chunks_exact(4)
            .any(|px| px[3] > 10 && (px[0] != px[1] || px[1] != px[2])),
        Err(_) => false,
    }
}

/// Rasterize one shaped layout into a standalone ARGB image sized to its
/// ink extents. Monochrome glyphs are drawn white-on-transparent (alpha
/// carries the glyph shape; the shader tints). Returns the image and the
/// ink bearing relative to the layout origin, in device pixels.
fn rasterize_layout(layout: &pango::Layout) -> (cairo::ImageSurface, i32, i32) {
    let (ink, _logical) = layout.extents();
    let scale = f64::from(pango::SCALE);
    let w = ((f64::from(ink.width()) / scale).ceil() as i32).max(1);
    let h = ((f64::from(ink.height()) / scale).ceil() as i32).max(1);
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, w, h).expect("glyph surface");
    let ctx = cairo::Context::new(&surface).expect("glyph context");
    ctx.translate(-f64::from(ink.x()) / scale, -f64::from(ink.y()) / scale);
    ctx.set_source_rgba(1.0, 1.0, 1.0, 1.0);
    unsafe {
        pango_cairo_show_layout(ctx.to_raw_none(), layout.to_glib_none().0);
    }
    surface.flush();
    (
        surface,
        (f64::from(ink.x()) / scale).round() as i32,
        (f64::from(ink.y()) / scale).round() as i32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout_for(text: &str) -> pango::Layout {
        // The bindings expose no default-context constructor; borrow one
        // via FFI (test-only shorthand). `pango_context_new` creates a
        // context carrying the default fontmap.
        extern "C" {
            fn pango_context_new() -> *mut pango::ffi::PangoContext;
        }
        use gtk4::glib::translate::FromGlibPtrFull;
        let context = unsafe {
            <pango::Context as FromGlibPtrFull<*mut pango::ffi::PangoContext>>::from_glib_full(
                pango_context_new(),
            )
        };
        let layout = pango::Layout::new(&context);
        layout.set_font_description(Some(&pango::FontDescription::from_string("Monospace 11")));
        layout.set_text(text);
        layout
    }

    #[test]
    fn rasterizes_and_caches_a_cluster() {
        let layout = layout_for("A");
        let (img, bx, by) = rasterize_layout(&layout);
        assert!(img.width() > 0 && img.height() > 0, "glyph has ink box");
        let _ = (bx, by);

        let mut atlas = GlyphAtlas::default();
        let key = GlyphKey {
            font_desc: "Monospace 11".to_string(),
            text: "A".to_string(),
            scale_milli: 11_000,
        };
        let slot = atlas.slot_for(&key, &layout).expect("slot");
        assert!(slot.w > 0 && slot.h > 0);
        assert_eq!(
            atlas.slot_for(&key, &layout),
            Some(slot),
            "second lookup hits cache"
        );
        assert!(atlas.page_surface(slot.page).is_some());
    }
}
