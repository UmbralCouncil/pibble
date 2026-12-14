//! GPU renderer spike (Phase 3 of `~/Projects/PibbleRenderer/SPEC.md`).
//!
//! Design A from the Phase 0 decision record: a fragment shader over the
//! grid rectangle. Per-cell data lives in two RGBA16 textures (fg+slot,
//! bg+flags), a slot-indexed UV table in a third, and glyphs in the atlas
//! page texture. The shader works out which cell each output pixel belongs
//! to and composites background + glyph (+underline) per pixel. GSK still
//! owns windowing, HiDPI, and presentation; GTK's GL renderer runs the
//! shader. Enabled only via `PIBBLE_RENDERER=gpu`; any failure falls back
//! to the GSK painter in the widget.
//!
//! Known spike limitations (by design, see SPEC §9): single atlas page
//! (flush-and-retry on overflow, then fallback), ink bearings ignored
//! (monospace fonts have ~0 bearing; italic overhang may clip), no
//! damage-based partial uploads yet (textures rebuilt per frame — still
//! far cheaper than per-run GSK nodes at high damage rates).

use super::atlas::{GlyphAtlas, GlyphKey};
use super::{group_runs, LayoutCache};
use crate::terminal::{Rgb, Snapshot, CURSOR_COLOR, DEFAULT_BG, DEFAULT_FG};
use gtk4::gdk;
use gtk4::prelude::*;
use gtk4::{gsk, pango};
use std::collections::HashMap;

const PAGE_PX: f32 = 2048.0;

const SHADER_SRC: &str = r#"
uniform sampler2D u_cells;
uniform sampler2D u_flags;
uniform sampler2D u_uvs;
uniform sampler2D u_atlas;
uniform vec2 u_grid;
uniform vec2 u_cell_px;
uniform float u_slots;

void main() {
    vec2 uv = gsk_uv;
    vec2 cellf = floor(uv * u_grid);
    vec2 cell_uv = (cellf + 0.5) / u_grid;
    vec4 c0 = texture(u_cells, cell_uv);
    vec4 c1 = texture(u_flags, cell_uv);
    vec3 fg = c0.rgb;
    vec3 bg = c1.rgb;
    float flags = c1.a * 255.0;
    bool is_color = flags > 127.5;
    bool underline = flags > 63.75 && flags <= 127.5 || flags > 191.25;
    float slot = c0.a * 65535.0;
    vec2 in_cell = fract(uv * u_grid);
    vec2 local_px = in_cell * u_cell_px;
    vec4 r = texture(u_uvs, vec2((slot - 0.5) / u_slots, 0.5));
    vec2 slot_px = (r.zw - r.xy) * 2048.0;
    vec3 col = bg;
    if (slot > 0.5 && all(lessThan(local_px, slot_px))) {
        vec2 guv = r.xy + local_px / 2048.0;
        vec4 g = texture(u_atlas, guv);
        col = is_color ? mix(col, g.rgb, g.a) : mix(col, fg, g.a);
    }
    if (underline && local_px.y > u_cell_px.y - 2.0) {
        col = fg;
    }
    gsk_out_color = vec4(col, 1.0);
}
"#;

#[allow(deprecated)] // GLShader types deprecated since GTK 4.16; still the only shader-node path in bindings
pub struct GpuRenderer {
    atlas: GlyphAtlas,
    slot_ids: HashMap<GlyphKey, u32>,
    slot_uvs: Vec<[f32; 4]>,
    slot_color: Vec<bool>,
    shader: Option<gsk::GLShader>,
}

impl Default for GpuRenderer {
    fn default() -> Self {
        Self {
            atlas: GlyphAtlas::default(),
            slot_ids: HashMap::new(),
            slot_uvs: Vec::new(),
            slot_color: Vec::new(),
            shader: None,
        }
    }
}

impl GpuRenderer {
    fn slot_index(
        &mut self,
        widget: &gtk4::Widget,
        desc: &pango::FontDescription,
        cell_text: &str,
        cache: Option<&mut LayoutCache>,
    ) -> Option<u32> {
        let key = GlyphKey {
            font_desc: desc.to_string(),
            text: cell_text.to_string(),
            scale_milli: 1000,
        };
        if let Some(id) = self.slot_ids.get(&key) {
            return Some(*id);
        }
        let layout = match cache {
            Some(cache) => cache.get_or_create(widget, desc, cell_text),
            None => {
                let layout = widget.create_pango_layout(Some(cell_text));
                layout.set_font_description(Some(desc));
                layout
            }
        };
        let slot = self.atlas.slot_for(&key, &layout)?;
        if slot.page != 0 {
            // Single-page spike constraint: flush everything and retry once.
            self.atlas.clear();
            self.slot_ids.clear();
            self.slot_uvs.clear();
            self.slot_color.clear();
            let slot = self.atlas.slot_for(&key, &layout)?;
            if slot.page != 0 {
                return None;
            }
            return self.register(key, slot);
        }
        self.register(key, slot)
    }

    fn register(&mut self, key: GlyphKey, slot: super::atlas::Slot) -> Option<u32> {
        let id = (self.slot_uvs.len() + 1) as u32; // 0 = blank cell
        self.slot_uvs.push([
            slot.x as f32 / PAGE_PX,
            slot.y as f32 / PAGE_PX,
            (slot.x + slot.w) as f32 / PAGE_PX,
            (slot.y + slot.h) as f32 / PAGE_PX,
        ]);
        self.slot_color.push(slot.color);
        self.slot_ids.insert(key, id);
        Some(id)
    }

    /// Paint `snap` through the GPU shader into `snapshot`. Returns false
    /// when the GPU path cannot serve this frame (caller falls back).
    #[allow(clippy::too_many_arguments)]
    #[allow(deprecated)]
    pub fn paint(
        &mut self,
        snapshot: &gtk4::Snapshot,
        widget: &gtk4::Widget,
        snap: &Snapshot,
        font: &pango::FontDescription,
        cell_w: f64,
        cell_h: f64,
        selection: Option<(usize, usize)>,
        cursor_on: bool,
        mut cache: Option<&mut LayoutCache>,
    ) -> bool {
        let cols = snap.cols;
        let rows = snap.rows;
        if cols == 0 || rows == 0 || cell_w <= 0.0 || cell_h <= 0.0 {
            return false;
        }
        let n = cols * rows;
        let mut cells_fg = vec![0u16; n * 4];
        let mut cells_bg = vec![0u16; n * 4];

        for (row_idx, row) in snap.lines.iter().enumerate() {
            for run in group_runs(row) {
                let mut desc = font.clone();
                if run.bold {
                    desc.set_weight(pango::Weight::Bold);
                }
                if run.italic {
                    desc.set_style(pango::Style::Italic);
                }
                let selected_bg = Rgb(0x52, 0x41, 0x78);
                for c in 0..run.cell_count {
                    let col = run.col + c;
                    let cell = &row[col];
                    if cell.wide_spacer {
                        continue;
                    }
                    let idx = row_idx * cols + col;
                    let selected =
                        selection.is_some_and(|(s, e)| cell.offset >= s && cell.offset < e);
                    let mut bg = if selected { selected_bg } else { run.bg };
                    let fg = if selected { DEFAULT_FG } else { run.fg };
                    if cursor_on
                        && snap
                            .cursor
                            .is_some_and(|cur| cur.col == col && cur.row == row_idx)
                    {
                        bg = CURSOR_COLOR;
                    }
                    let mut slot_id = 0u32;
                    let mut flags = 0u16;
                    if !run.text.trim().is_empty() && !cell.text.trim().is_empty() {
                        match self.slot_index(widget, &desc, &cell.text, cache.as_deref_mut()) {
                            Some(id) => {
                                slot_id = id;
                                if self
                                    .slot_color
                                    .get((id - 1) as usize)
                                    .copied()
                                    .unwrap_or(false)
                                {
                                    flags |= 128;
                                }
                            }
                            None => return false,
                        }
                    }
                    if run.underline || run.hyperlink.is_some() {
                        flags |= 64;
                    }
                    let w = |v: u8| -> u16 { (v as u16) << 8 };
                    cells_fg[idx * 4] = w(fg.0);
                    cells_fg[idx * 4 + 1] = w(fg.1);
                    cells_fg[idx * 4 + 2] = w(fg.2);
                    cells_fg[idx * 4 + 3] = slot_id.min(65535) as u16;
                    cells_bg[idx * 4] = w(bg.0);
                    cells_bg[idx * 4 + 1] = w(bg.1);
                    cells_bg[idx * 4 + 2] = w(bg.2);
                    cells_bg[idx * 4 + 3] = flags * 257; // sampled normalized: .*255 in shader
                }
            }
        }

        let Some(mut atlas_surface) = self.atlas.page_surface(0).cloned() else {
            return false;
        };
        let atlas_w = atlas_surface.width();
        let atlas_bytes = match atlas_surface.data() {
            Ok(data) => glib_bytes(&data, atlas_w as usize),
            Err(_) => return false,
        };
        let atlas_tex = gdk::MemoryTexture::new(
            atlas_surface.width(),
            atlas_surface.height(),
            gdk::MemoryFormat::B8g8r8a8Premultiplied,
            &atlas_bytes,
            atlas_surface.width() as usize * 4,
        );

        let cells_fg_tex = rgba16_texture(cols as u32, rows as u32, &cells_fg);
        let cells_bg_tex = rgba16_texture(cols as u32, rows as u32, &cells_bg);

        // UV table: slot 0 (blank) maps to a zero rect at the page corner.
        let nslots = self.slot_uvs.len().max(1);
        let mut uv_data = vec![0u16; nslots * 4];
        for (i, uv) in self.slot_uvs.iter().enumerate() {
            for (j, v) in uv.iter().enumerate() {
                uv_data[i * 4 + j] = (v.clamp(0.0, 1.0) * 65535.0) as u16;
            }
        }
        let uv_tex = rgba16_texture(nslots as u32, 1, &uv_data);

        if self.shader.is_none() {
            self.shader = Some(gsk::GLShader::from_bytes(&gtk4::glib::Bytes::from(
                SHADER_SRC.as_bytes(),
            )));
        }
        let shader = self.shader.as_ref().unwrap();

        let builder = gsk::ShaderArgsBuilder::new(shader, None);
        let i_grid = shader.find_uniform_by_name("u_grid");
        let i_cell = shader.find_uniform_by_name("u_cell_px");
        let i_slots = shader.find_uniform_by_name("u_slots");
        if i_grid < 0 || i_cell < 0 || i_slots < 0 {
            return false;
        }
        builder.set_vec2(i_grid, &graphene2(cols as f32, rows as f32));
        builder.set_vec2(i_cell, &graphene2(cell_w as f32, cell_h as f32));
        builder.set_float(i_slots, nslots as f32);
        let args = builder.to_args();

        let bounds = graphene_rect(
            0.0,
            0.0,
            cols as f32 * cell_w as f32,
            rows as f32 * cell_h as f32,
        );
        let node = gsk::GLShaderNode::new(
            shader,
            &bounds,
            &args,
            &[
                texture_node(&cells_fg_tex, &(cols as f32, rows as f32)),
                texture_node(&cells_bg_tex, &(cols as f32, rows as f32)),
                texture_node(&uv_tex, &(nslots as f32, 1.0)),
                texture_node(&atlas_tex, &(PAGE_PX, PAGE_PX)),
            ],
        );
        #[allow(deprecated)]
        snapshot.append_node(&node);
        true
    }
}

fn graphene2(x: f32, y: f32) -> gtk4::graphene::Vec2 {
    gtk4::graphene::Vec2::new(x, y)
}

fn graphene_rect(x: f32, y: f32, w: f32, h: f32) -> gtk4::graphene::Rect {
    gtk4::graphene::Rect::new(x, y, w, h)
}

fn glib_bytes(data: &[u8], width_px: usize) -> gtk4::glib::Bytes {
    let stride = data.len() / width_px.max(1);
    let mut owned = Vec::with_capacity(width_px * 4 * (data.len() / stride.max(1)));
    for row in data.chunks_exact(stride) {
        owned.extend_from_slice(&row[..width_px * 4]);
    }
    gtk4::glib::Bytes::from(&owned[..])
}

fn rgba16_texture(w: u32, h: u32, data: &[u16]) -> gdk::MemoryTexture {
    let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
    gdk::MemoryTexture::new(
        w as i32,
        h as i32,
        gdk::MemoryFormat::R16g16b16a16,
        &gtk4::glib::Bytes::from(&bytes[..]),
        w as usize * 8,
    )
}

fn texture_node(tex: &impl IsA<gdk::Texture>, size_wh: &(f32, f32)) -> gsk::RenderNode {
    // Child bounds must match the texture's texel size: GSK renders the
    // child into a texture at that size for the shader to sample.
    let snap = gtk4::Snapshot::new();
    snap.append_texture(tex, &graphene_rect(0.0, 0.0, size_wh.0, size_wh.1));
    snap.to_node().expect("texture node")
}

const _: Rgb = DEFAULT_BG;
