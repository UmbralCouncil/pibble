use std::{collections::HashMap, error::Error, sync::Arc};

use bytemuck::{Pod, Zeroable};
use fontdue::Font;
use pibble::config::Theme;
use pibble::terminal::{Rgb, Snapshot};
use wgpu::util::DeviceExt;
use winit::window::Window;

const ATLAS_SIZE: u32 = 1024;

/// Draw common TUI rules to cell edges, independent of font side bearings.
fn cell_shapes(text: &str, width: f32, height: f32) -> Option<Vec<[f32; 4]>> {
    let mut chars = text.chars();
    let ch = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let arms = match ch {
        '─' | '━' => [true, true, false, false],
        '│' | '┃' => [false, false, true, true],
        '┌' | '┏' => [false, true, false, true],
        '┐' | '┓' => [true, false, false, true],
        '└' | '┗' => [false, true, true, false],
        '┘' | '┛' => [true, false, true, false],
        '├' | '┣' => [false, true, true, true],
        '┤' | '┫' => [true, false, true, true],
        '┬' | '┳' => [true, true, false, true],
        '┴' | '┻' => [true, true, true, false],
        '┼' | '╋' => [true, true, true, true],
        '█' => return Some(vec![[0.0, 0.0, width, height]]),
        '▀' => return Some(vec![[0.0, 0.0, width, (height / 2.0).round()]]),
        '▄' => {
            return Some(vec![[
                0.0,
                (height / 2.0).round(),
                width,
                height - (height / 2.0).round(),
            ]])
        }
        '▌' => return Some(vec![[0.0, 0.0, (width / 2.0).round(), height]]),
        '▐' => {
            return Some(vec![[
                (width / 2.0).round(),
                0.0,
                width - (width / 2.0).round(),
                height,
            ]])
        }
        _ => return None,
    };
    let heavy = matches!(
        ch,
        '━' | '┃' | '┏' | '┓' | '┗' | '┛' | '┣' | '┫' | '┳' | '┻' | '╋'
    );
    let thickness = (height / 24.0).round().max(1.0) * if heavy { 2.0 } else { 1.0 };
    let cx = ((width - thickness) / 2.0).floor();
    let cy = ((height - thickness) / 2.0).floor();
    let candidates = [
        [0.0, cy, cx + thickness, thickness],
        [cx, cy, width - cx, thickness],
        [cx, 0.0, thickness, cy + thickness],
        [cx, cy, thickness, height - cy],
    ];
    Some(
        arms.into_iter()
            .zip(candidates)
            .filter_map(|(enabled, rect)| enabled.then_some(rect))
            .collect(),
    )
}

fn emoji_bitmap(
    face: &rustybuzz::Face<'_>,
    id: u16,
    size: f32,
) -> Option<(fontdue::Metrics, Vec<u8>)> {
    let image = face.glyph_raster_image(rustybuzz::ttf_parser::GlyphId(id), size.ceil() as u16)?;
    if image.format != rustybuzz::ttf_parser::RasterImageFormat::PNG {
        return None;
    }
    let mut decoder = png::Decoder::new(std::io::Cursor::new(image.data));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut data = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut data).ok()?;
    if info.color_type != png::ColorType::Rgba {
        return None;
    }
    let factor = size / f32::from(image.pixels_per_em);
    let width = (f32::from(image.width) * factor).round().max(1.0) as usize;
    let height = (f32::from(image.height) * factor).round().max(1.0) as usize;
    let mut scaled = vec![0; width * height * 4];
    for y in 0..height {
        for x in 0..width {
            let source = ((y * info.height as usize / height) * info.width as usize
                + x * info.width as usize / width)
                * 4;
            scaled[(y * width + x) * 4..(y * width + x + 1) * 4]
                .copy_from_slice(&data[source..source + 4]);
        }
    }
    Some((
        fontdue::Metrics {
            width,
            height,
            xmin: (f32::from(image.x) * factor).round() as i32,
            ymin: (f32::from(image.y) * factor).round() as i32,
            ..Default::default()
        },
        scaled,
    ))
}

pub fn font_px(scale: f64) -> f32 {
    FONT_PX.load(std::sync::atomic::Ordering::Relaxed) as f32 * scale as f32
}

static FONT_PX: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(18);

pub fn zoom(delta: i32) -> bool {
    let old = FONT_PX.load(std::sync::atomic::Ordering::Relaxed);
    let new = (old as i32 + delta).clamp(10, 40) as u32;
    if new == old { return false; }
    FONT_PX.store(new, std::sync::atomic::Ordering::Relaxed);
    true
}

pub fn cell_size(font: &Font, scale: f64) -> (f32, f32) {
    let size = font_px(scale);
    let width = font.metrics('M', size).advance_width.ceil().max(1.0);
    let height = font
        .horizontal_line_metrics(size)
        .map_or(size.ceil(), |line| line.new_line_size.ceil().max(1.0));
    (width, height)
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Quad {
    bounds: [f32; 4],
    uv: [f32; 4],
    color: [f32; 3],
}

struct Glyph {
    uv: [f32; 4],
    metrics: fontdue::Metrics,
    colored: bool,
}

struct PositionedGlyph {
    id: u32,
    x: f32,
    y: f32,
}

struct Atlas<'a> {
    glyphs: HashMap<u32, Glyph>,
    clusters: HashMap<&'a str, Vec<PositionedGlyph>>,
    pixels: Vec<u8>,
}

impl<'a> Atlas<'a> {
    fn new(
        font: &Font,
        face: &rustybuzz::Face<'_>,
        size: f32,
        snapshots: &[&'a Snapshot],
        emoji: Option<&[u8]>,
    ) -> Self {
        let edge = ATLAS_SIZE as usize;
        let mut pixels = vec![0; edge * edge * 4];
        pixels[..4].fill(255);
        let mut glyphs = HashMap::new();
        let mut clusters = HashMap::new();
        let (mut x, mut y, mut row_height) = (1, 0, 1);
        let emoji_face = emoji.and_then(|data| rustybuzz::Face::from_slice(data, 0));

        for text in snapshots
            .iter()
            .flat_map(|s| s.lines.iter().flatten().map(|cell| cell.text.as_str()))
        {
            if text.trim().is_empty() || clusters.contains_key(text) {
                continue;
            }
            if cell_shapes(text, 1.0, 1.0).is_some() {
                continue;
            }
            let mut buffer = rustybuzz::UnicodeBuffer::new();
            buffer.push_str(text);
            buffer.guess_segment_properties();
            let face = if text.contains('\u{fe0f}')
                || text.chars().any(|ch| face.glyph_index(ch).is_none())
            {
                emoji_face
                    .as_ref()
                    .filter(|fallback| {
                        text.chars()
                            .filter(|&ch| ch != '\u{fe0f}' && ch != '\u{200d}')
                            .all(|ch| fallback.glyph_index(ch).is_some())
                    })
                    .unwrap_or(face)
            } else {
                face
            };
            let colored = emoji_face.as_ref().is_some_and(|f| std::ptr::eq(f, face));
            let scale = size / face.units_per_em() as f32;
            let shaped = rustybuzz::shape(face, &[], buffer);
            let mut positions = Vec::new();
            let (mut pen_x, mut pen_y) = (0, 0);
            for (info, pos) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
                let id = info.glyph_id + if colored { 65536 } else { 0 };
                positions.push(PositionedGlyph {
                    id,
                    x: (pen_x + pos.x_offset) as f32 * scale,
                    y: (pen_y + pos.y_offset) as f32 * scale,
                });
                pen_x += pos.x_advance;
                pen_y += pos.y_advance;
                if glyphs.contains_key(&id) {
                    continue;
                }
                let (metrics, bitmap) = if colored {
                    let Some(bitmap) = emoji_bitmap(face, info.glyph_id as u16, size) else {
                        continue;
                    };
                    bitmap
                } else {
                    let (metrics, mask) = font.rasterize_indexed(info.glyph_id as u16, size);
                    let bitmap = mask.into_iter().flat_map(|a| [255, 255, 255, a]).collect();
                    (metrics, bitmap)
                };
                let (w, h) = (metrics.width, metrics.height);
                if w > edge || h > edge || y + h > edge {
                    continue;
                }
                if x + w > edge {
                    if y + row_height + h > edge {
                        continue;
                    }
                    x = 0;
                    y += row_height;
                    row_height = 0;
                }
                for (row, values) in bitmap.chunks((w * 4).max(1)).enumerate() {
                    let start = ((y + row) * edge + x) * 4;
                    pixels[start..start + w * 4].copy_from_slice(values);
                }
                let uv = [x, y, x + w, y + h].map(|v| v as f32 / ATLAS_SIZE as f32);
                glyphs.insert(
                    id,
                    Glyph {
                        uv,
                        metrics,
                        colored,
                    },
                );
                x += w;
                row_height = row_height.max(h);
            }
            clusters.insert(text, positions);
        }
        Self {
            glyphs,
            clusters,
            pixels,
        }
    }

    fn quads(
        &self,
        snapshot: &Snapshot,
        font: &Font,
        size: f32,
        width: u32,
        height: u32,
        origin_x: f32,
        origin_y: f32,
        focused: bool,
        scroll_info: Option<(usize, usize)>,
        theme: &Theme,
    ) -> Vec<Quad> {
        let mut quads = Vec::new();
        let (cell_w, cell_h) = cell_size(font, f64::from(size / 18.0));
        let ascent = font
            .horizontal_line_metrics(size)
            .map_or(size, |line| line.ascent);
        let padding = 0.0; // origin replaces the old fixed padding
        let _ = size;
        let solid = [0.5 / ATLAS_SIZE as f32; 4];
        let mut push = |x, y, w, h, uv, Rgb(r, g, b)| {
            quads.push(Quad {
                bounds: [
                    x * 2.0 / width as f32 - 1.0,
                    1.0 - y * 2.0 / height as f32,
                    (x + w) * 2.0 / width as f32 - 1.0,
                    1.0 - (y + h) * 2.0 / height as f32,
                ],
                uv,
                color: [r, g, b].map(srgb_to_linear),
            });
        };
        for (row, cells) in snapshot.lines.iter().enumerate() {
            for (col, cell) in cells.iter().enumerate().filter(|(_, c)| c.bg != theme.bg) {
                push(
                    origin_x + padding + col as f32 * cell_w,
                    origin_y + padding + row as f32 * cell_h,
                    cell_w,
                    cell_h,
                    solid,
                    cell.bg,
                );
            }
        }
        for (row, cells) in snapshot.lines.iter().enumerate() {
            for (col, cell) in cells.iter().enumerate().filter(|(_, c)| !c.wide_spacer) {
                let x = origin_x + padding + col as f32 * cell_w;
                let y = origin_y + padding + row as f32 * cell_h;
                if let Some(shapes) = cell_shapes(&cell.text, cell_w, cell_h) {
                    for [dx, dy, w, h] in shapes {
                        push(x + dx, y + dy, w, h, solid, cell.fg);
                    }
                    continue;
                }
                for pos in self.clusters.get(cell.text.as_str()).into_iter().flatten() {
                    let Some(glyph) = self.glyphs.get(&pos.id) else {
                        continue;
                    };
                    let m = glyph.metrics;
                    push(
                        (x + pos.x).round() + m.xmin as f32,
                        (y + ascent.ceil() - pos.y).round() - m.ymin as f32 - m.height as f32,
                        m.width as f32,
                        m.height as f32,
                        if glyph.colored {
                            [
                                glyph.uv[0] + 2.0,
                                glyph.uv[1],
                                glyph.uv[2] + 2.0,
                                glyph.uv[3],
                            ]
                        } else {
                            glyph.uv
                        },
                        cell.fg,
                    );
                    if cell.bold && !glyph.colored {
                        push(
                            (x + pos.x).round() + m.xmin as f32 + (size / 18.0).round().max(1.0),
                            (y + ascent.ceil() - pos.y).round() - m.ymin as f32 - m.height as f32,
                            m.width as f32,
                            m.height as f32,
                            glyph.uv,
                            cell.fg,
                        );
                    }
                }
                if cell.underline {
                    let columns = if cells.get(col + 1).is_some_and(|c| c.wide_spacer) {
                        2.0
                    } else {
                        1.0
                    };
                    push(x, y + cell_h - 2.0, columns * cell_w, 1.0, solid, cell.fg);
                }
            }
        }
        if let Some(cursor) = snapshot.cursor {
            push(
                origin_x + padding + cursor.col as f32 * cell_w,
                origin_y + padding + (cursor.row + 1) as f32 * cell_h - 2.0,
                cell_w,
                2.0,
                solid,
                theme.cursor,
            );
        }
        if focused {
            let w = snapshot.cols as f32 * cell_w;
            let h = snapshot.rows as f32 * cell_h;
            let accent = theme.cursor;
            push(origin_x, origin_y, w, 2.0, solid, accent);
            push(origin_x, origin_y + h - 2.0, w, 2.0, solid, accent);
            push(origin_x, origin_y, 2.0, h, solid, accent);
            push(origin_x + w - 2.0, origin_y, 2.0, h, solid, accent);
        }
        if let Some((history, scrolled)) = scroll_info.filter(|(h, _)| *h > 0) {
            let (track, thumb) = scrollbar_rects(
                origin_x,
                origin_y,
                snapshot.cols,
                snapshot.rows,
                history,
                scrolled,
                cell_w,
                cell_h,
            );
            push(track.0, track.1, track.2, track.3, solid, theme.palette_bg);
            let thumb_color = if focused {
                theme.tab_active_bg
            } else {
                theme.divider
            };
            push(thumb.0, thumb.1, thumb.2, thumb.3, solid, thumb_color);
        }
        quads
    }
}

fn solid_quad(x: f32, y: f32, w: f32, h: f32, width: u32, height: u32, color: Rgb) -> Quad {
    let Rgb(r, g, b) = color;
    Quad {
        bounds: [
            x * 2.0 / width as f32 - 1.0,
            1.0 - y * 2.0 / height as f32,
            (x + w) * 2.0 / width as f32 - 1.0,
            1.0 - (y + h) * 2.0 / height as f32,
        ],
        uv: [0.5 / ATLAS_SIZE as f32; 4],
        color: [r, g, b].map(srgb_to_linear),
    }
}

/// Scrollbar geometry for a pane: returns (track, thumb) as
/// (x, y, w, h) in window pixels. Shared by painting and hit-testing.
pub fn scrollbar_rects(
    x: f32,
    y: f32,
    cols: usize,
    rows: usize,
    history: usize,
    scroll_offset: usize,
    cell_w: f32,
    cell_h: f32,
) -> ((f32, f32, f32, f32), (f32, f32, f32, f32)) {
    let track_w = (cell_w * 0.7).max(6.0);
    let track_x = x + cols as f32 * cell_w - track_w;
    let track_h = rows as f32 * cell_h;
    let total = (rows + history).max(1) as f32;
    let thumb_h = (track_h * rows as f32 / total).max(12.0).min(track_h);
    let from_bottom = scroll_offset as f32 / total;
    let thumb_y = y + (track_h - thumb_h) * (1.0 - from_bottom);
    (
        (track_x, y, track_w, track_h),
        (track_x, thumb_y, track_w, thumb_h),
    )
}

fn srgb_to_linear(channel: u8) -> f32 {
    let value = channel as f32 / 255.0;
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tui_rules_and_blocks_reach_cell_boundaries() {
        let horizontal = cell_shapes("─", 11.0, 23.0).unwrap();
        assert_eq!(horizontal[0][0], 0.0);
        assert_eq!(horizontal[1][0] + horizontal[1][2], 11.0);
        let vertical = cell_shapes("│", 11.0, 23.0).unwrap();
        assert_eq!(vertical[0][1], 0.0);
        assert_eq!(vertical[1][1] + vertical[1][3], 23.0);
        let upper = cell_shapes("▀", 11.0, 23.0).unwrap()[0];
        let lower = cell_shapes("▄", 11.0, 23.0).unwrap()[0];
        assert_eq!(upper[1] + upper[3], lower[1]);
        assert_eq!(lower[1] + lower[3], 23.0);
        assert!(cell_shapes("a", 11.0, 23.0).is_none());
    }

    #[test]
    #[ignore = "requires an installed color emoji font and Fontconfig"]
    fn color_emoji_has_visible_color_pixels_in_the_atlas() {
        let output = std::process::Command::new("fc-match")
            .args(["-f", "%{file}", "emoji"])
            .output()
            .unwrap();
        let data = std::fs::read(String::from_utf8(output.stdout).unwrap()).unwrap();
        let face = rustybuzz::Face::from_slice(&data, 0).unwrap();
        let glyph = face
            .glyph_index('😀')
            .expect("install a color emoji font for this test");
        let (metrics, pixels) = emoji_bitmap(&face, glyph.0, 18.0).expect("color emoji bitmap");
        assert_eq!(pixels.len(), metrics.width * metrics.height * 4);
        assert!(pixels.chunks_exact(4).any(|p| p[3] > 0 && p[0] != p[2]));
    }
}

pub struct Renderer {
    emoji: Option<Vec<u8>>,
    pub window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    logo: wgpu::TextureView,
    frame: Option<Frame>,
    configured: bool,
}

struct Frame {
    scale: f64,
    size: winit::dpi::PhysicalSize<u32>,
    bindings: wgpu::BindGroup,
    vertices: wgpu::Buffer,
    count: u32,
    overlay_start: u32,
    graphics: Vec<GraphicBatch>,
}

struct GraphicBatch {
    bindings: wgpu::BindGroup,
    vertices: wgpu::Buffer,
}

type GraphicDraw = (pibble::terminal::sixel::Graphic, f32, f32, f32, f32);

impl Renderer {
    pub async fn new(window: Arc<Window>) -> Result<Self, Box<dyn Error>> {
        let preferred = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN);
        let attempts = [
            (preferred, false),
            (wgpu::Backends::GL, false),
            (preferred, true),
            (wgpu::Backends::GL, true),
        ];
        let mut chosen = None;
        let mut tried: Vec<(wgpu::Backends, bool)> = Vec::new();
        for (backends, force_fallback) in attempts {
            if tried.contains(&(backends, force_fallback)) {
                continue;
            }
            tried.push((backends, force_fallback));
            let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
                backends,
                ..Default::default()
            });
            let Ok(surface) = instance.create_surface(window.clone()) else {
                eprintln!("pibble: surface creation failed for backends {backends:?}");
                continue;
            };
            if let Some(adapter) = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    compatible_surface: Some(&surface),
                    force_fallback_adapter: force_fallback,
                    ..Default::default()
                })
                .await
            {
                chosen = Some((surface, adapter));
                break;
            }
            eprintln!(
                "pibble: no compatible adapter for backends {backends:?} (fallback={force_fallback})"
            );
        }
        let (surface, adapter) =
            chosen.ok_or("no Vulkan/GL/software adapter supports this window")?;
        let info = adapter.get_info();
        eprintln!(
            "Pibble adapter: {} ({:?}, {:?})",
            info.name, info.backend, info.device_type
        );

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor::default(), None)
            .await?;
        let mut config = surface
            .get_default_config(&adapter, 1, 1)
            .ok_or("unsupported Vulkan surface")?;
        config.format = surface
            .get_capabilities(&adapter)
            .formats
            .into_iter()
            .find(wgpu::TextureFormat::is_srgb)
            .ok_or("no sRGB surface format")?;
        let shader = device.create_shader_module(wgpu::include_wgsl!("grid.wgsl"));
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Pibble terminal grid"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Quad>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x3],
                }],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview: None,
            cache: None,
        });
        let logo = device
            .create_texture_with_data(
                &queue,
                &wgpu::TextureDescriptor {
                    label: Some("Pibble titlebar logo"),
                    size: wgpu::Extent3d {
                        width: 64,
                        height: 64,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8UnormSrgb,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::default(),
                include_bytes!("../../assets/titlebar-logo.rgba"),
            )
            .create_view(&Default::default());
        Ok(Self {
            emoji: std::process::Command::new("fc-match")
                .args(["-f", "%{file}", "emoji"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .and_then(|path| std::fs::read(path).ok()),
            logo,
            window,
            surface,
            device,
            queue,
            config,
            pipeline,
            frame: None,
            configured: false,
        })
    }

    fn make_frame(
        &self,
        font: &Font,
        face: &rustybuzz::Face<'_>,
        panes: &[(Snapshot, f32, f32, bool, Option<(usize, usize)>)],
        dividers: &[(f32, f32, f32, f32)],
        graphics: &[GraphicDraw],
        theme: &Theme,
        show_logo: bool,
        scale: f64,
        size: winit::dpi::PhysicalSize<u32>,
    ) -> Result<Frame, Box<dyn Error>> {
        let font_px = font_px(scale);
        let snapshots: Vec<&Snapshot> = panes.iter().map(|(s, _, _, _, _)| s).collect();
        let atlas = Atlas::new(font, face, font_px, &snapshots, self.emoji.as_deref());
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Pibble glyph atlas"),
            size: wgpu::Extent3d {
                width: ATLAS_SIZE,
                height: ATLAS_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        self.queue.write_texture(
            texture.as_image_copy(),
            &atlas.pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(ATLAS_SIZE * 4),
                rows_per_image: Some(ATLAS_SIZE),
            },
            texture.size(),
        );
        let bindings = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&self.logo),
                },
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &texture.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(
                        &self.device.create_sampler(&Default::default()),
                    ),
                },
            ],
        });
        let mut quads: Vec<Quad> = Vec::new();
        for (snapshot, ox, oy, focused, scroll_info) in panes {
            quads.extend(atlas.quads(
                snapshot,
                font,
                font_px,
                size.width,
                size.height,
                *ox,
                *oy,
                *focused,
                *scroll_info,
                theme,
            ));
        }
        for &(dx, dy, dw, dh) in dividers {
            quads.push(solid_quad(
                dx,
                dy,
                dw,
                dh,
                size.width,
                size.height,
                theme.bg,
            ));
        }
        let (cw, ch) = cell_size(font, scale);
        if show_logo {
        let slot = super::BRAND_CELLS as f32 * cw;
        let side = ch.min(slot);
        let mut logo = solid_quad(
            font_px + (slot - side) / 2.0,
            font_px + (ch - side) / 2.0,
            side,
            side,
            size.width,
            size.height,
            Rgb(255, 255, 255),
        );
        // Negative U coordinates select the full-color logo in the shader.
        logo.uv = [-2.0, 0.0, -1.0, 1.0];
        quads.push(logo);
        }
        let overlay_start = quads.len() as u32;
        if !graphics.is_empty() {
            // Keep pane focus and scroll controls visible above image pixels.
            for (snapshot, x, y, focused, scroll_info) in panes {
                let w = snapshot.cols as f32 * cw;
                let h = snapshot.rows as f32 * ch;
                let mut rectangles = Vec::new();
                if *focused {
                    rectangles.extend([
                        (*x, *y, w, 2.0, theme.cursor),
                        (*x, *y + h - 2.0, w, 2.0, theme.cursor),
                        (*x, *y, 2.0, h, theme.cursor),
                        (*x + w - 2.0, *y, 2.0, h, theme.cursor),
                    ]);
                }
                if let Some((history, scrolled)) = scroll_info.filter(|(history, _)| *history > 0) {
                    let (track, thumb) = scrollbar_rects(
                        *x,
                        *y,
                        snapshot.cols,
                        snapshot.rows,
                        history,
                        scrolled,
                        cw,
                        ch,
                    );
                    rectangles.push((track.0, track.1, track.2, track.3, theme.palette_bg));
                    rectangles.push((
                        thumb.0,
                        thumb.1,
                        thumb.2,
                        thumb.3,
                        if *focused {
                            theme.tab_active_bg
                        } else {
                            theme.divider
                        },
                    ));
                }
                for (x, y, w, h, color) in rectangles {
                    quads.push(solid_quad(x, y, w, h, size.width, size.height, color));
                }
            }
        }
        let vertices = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Pibble glyph and cell quads"),
                contents: bytemuck::cast_slice(&quads),
                usage: wgpu::BufferUsages::VERTEX,
            });
        let (cell_w, cell_h) = cell_size(font, scale);
        let mut graphic_batches = Vec::new();
        for (graphic, ox, oy, pane_w, pane_h) in graphics {
            let image = &graphic.image;
            let x = ox + graphic.col as f32 * cell_w;
            let y = oy + graphic.row as f32 * cell_h;
            let w = image.width as f32 * cell_w / f32::from(graphic.cell_width);
            let h = image.height as f32 * cell_h / f32::from(graphic.cell_height);
            let left = x.max(*ox);
            let top = y.max(*oy);
            let right = (x + w).min(ox + pane_w);
            let bottom = (y + h).min(oy + pane_h);
            if right <= left || bottom <= top {
                continue;
            }
            let texture = self.device.create_texture_with_data(
                &self.queue,
                &wgpu::TextureDescriptor {
                    label: Some("Sixel image"),
                    size: wgpu::Extent3d {
                        width: image.width,
                        height: image.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8UnormSrgb,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::default(),
                &image.pixels,
            );
            let view = texture.create_view(&Default::default());
            let sampler = self.device.create_sampler(&Default::default());
            let bindings = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Sixel bindings"),
                layout: &self.pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&self.logo),
                    },
                ],
            });
            let quad = Quad {
                bounds: [
                    left * 2.0 / size.width as f32 - 1.0,
                    1.0 - top * 2.0 / size.height as f32,
                    right * 2.0 / size.width as f32 - 1.0,
                    1.0 - bottom * 2.0 / size.height as f32,
                ],
                uv: [
                    2.0 + (left - x) / w,
                    (top - y) / h,
                    2.0 + (right - x) / w,
                    (bottom - y) / h,
                ],
                color: [1.0; 3],
            };
            let vertices = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Sixel quad"),
                    contents: bytemuck::bytes_of(&quad),
                    usage: wgpu::BufferUsages::VERTEX,
                });
            graphic_batches.push(GraphicBatch { bindings, vertices });
        }
        Ok(Frame {
            scale,
            size,
            bindings,
            vertices,
            count: quads.len() as u32,
            overlay_start,
            graphics: graphic_batches,
        })
    }

    pub fn draw(
        &mut self,
        font: &Font,
        face: &rustybuzz::Face<'_>,
        panes: &[(Snapshot, f32, f32, bool, Option<(usize, usize)>)],
        dividers: &[(f32, f32, f32, f32)],
        graphics: &[GraphicDraw],
        theme: &Theme,
        show_logo: bool,
        dirty: bool,
    ) -> Result<bool, Box<dyn Error>> {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return Ok(false);
        }
        let scale = self.window.scale_factor();
        if dirty
            || self
                .frame
                .as_ref()
                .is_none_or(|frame| frame.scale != scale || frame.size != size)
        {
            self.frame =
                Some(self.make_frame(font, face, panes, dividers, graphics, theme, show_logo, scale, size)?);
        }
        if !self.configured || self.config.width != size.width || self.config.height != size.height
        {
            self.config.width = size.width;
            self.config.height = size.height;
            self.surface.configure(&self.device, &self.config);
            self.configured = true;
        }
        let frame = self.frame.as_ref().expect("frame configured");
        let output = match self.surface.get_current_texture() {
            Ok(output) => output,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                self.surface.configure(&self.device, &self.config);
                self.window.request_redraw();
                return Ok(false);
            }
            Err(wgpu::SurfaceError::Timeout) => {
                self.window.request_redraw();
                return Ok(false);
            }
            Err(error) => return Err(error.into()),
        };
        let view = output.texture.create_view(&Default::default());
        let mut commands = self.device.create_command_encoder(&Default::default());
        let Rgb(r, g, b) = theme.bg;
        {
            let mut pass = commands.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: srgb_to_linear(r).into(),
                            g: srgb_to_linear(g).into(),
                            b: srgb_to_linear(b).into(),
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &frame.bindings, &[]);
            pass.set_vertex_buffer(0, frame.vertices.slice(..));
            pass.draw(0..6, 0..frame.overlay_start);
            for graphic in &frame.graphics {
                pass.set_bind_group(0, &graphic.bindings, &[]);
                pass.set_vertex_buffer(0, graphic.vertices.slice(..));
                pass.draw(0..6, 0..1);
            }
            if frame.overlay_start < frame.count {
                pass.set_bind_group(0, &frame.bindings, &[]);
                pass.set_vertex_buffer(0, frame.vertices.slice(..));
                pass.draw(0..6, frame.overlay_start..frame.count);
            }
        }
        self.queue.submit([commands.finish()]);
        self.window.pre_present_notify();
        output.present();
        Ok(true)
    }
}
