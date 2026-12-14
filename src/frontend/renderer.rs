use std::{collections::HashMap, error::Error, sync::Arc};

use bytemuck::{Pod, Zeroable};
use fontdue::Font;
use pibble::terminal::{Rgb, Snapshot, CURSOR_COLOR, DEFAULT_BG};
use wgpu::util::DeviceExt;
use winit::window::Window;

const ATLAS_SIZE: u32 = 1024;

pub fn font_px(scale: f64) -> f32 {
    18.0 * scale as f32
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
}

struct PositionedGlyph {
    id: u16,
    x: f32,
    y: f32,
}

struct Atlas<'a> {
    glyphs: HashMap<u16, Glyph>,
    clusters: HashMap<&'a str, Vec<PositionedGlyph>>,
    pixels: Vec<u8>,
}

impl<'a> Atlas<'a> {
    fn new(font: &Font, face: &rustybuzz::Face<'_>, size: f32, snapshots: &[&'a Snapshot]) -> Self {
        let edge = ATLAS_SIZE as usize;
        let mut pixels = vec![0; edge * edge];
        pixels[0] = 255;
        let mut glyphs = HashMap::new();
        let mut clusters = HashMap::new();
        let (mut x, mut y, mut row_height) = (1, 0, 1);
        let scale = size / face.units_per_em() as f32;

        for text in snapshots
            .iter()
            .flat_map(|s| s.lines.iter().flatten().map(|cell| cell.text.as_str()))
        {
            if text.trim().is_empty() || clusters.contains_key(text) {
                continue;
            }
            let mut buffer = rustybuzz::UnicodeBuffer::new();
            buffer.push_str(text);
            buffer.guess_segment_properties();
            let shaped = rustybuzz::shape(face, &[], buffer);
            let mut positions = Vec::new();
            let (mut pen_x, mut pen_y) = (0, 0);
            for (info, pos) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
                let id = info.glyph_id as u16;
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
                let (metrics, bitmap) = font.rasterize_indexed(id, size);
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
                for (row, values) in bitmap.chunks(w.max(1)).enumerate() {
                    let start = (y + row) * edge + x;
                    pixels[start..start + w].copy_from_slice(values);
                }
                let uv = [x, y, x + w, y + h].map(|v| v as f32 / ATLAS_SIZE as f32);
                glyphs.insert(id, Glyph { uv, metrics });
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
            for (col, cell) in cells.iter().enumerate().filter(|(_, c)| c.bg != DEFAULT_BG) {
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
                        glyph.uv,
                        cell.fg,
                    );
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
                CURSOR_COLOR,
            );
        }
        if focused {
            let w = snapshot.cols as f32 * cell_w;
            let h = snapshot.rows as f32 * cell_h;
            let accent = CURSOR_COLOR;
            push(origin_x, origin_y, w, 2.0, solid, accent);
            push(origin_x, origin_y + h - 2.0, w, 2.0, solid, accent);
            push(origin_x, origin_y, 2.0, h, solid, accent);
            push(origin_x + w - 2.0, origin_y, 2.0, h, solid, accent);
        }
        quads
    }
}

fn solid_quad(x: f32, y: f32, w: f32, h: f32, width: u32, height: u32) -> Quad {
    let Rgb(r, g, b) = Rgb(90, 100, 120);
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

fn srgb_to_linear(channel: u8) -> f32 {
    let value = channel as f32 / 255.0;
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

pub struct Renderer {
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
}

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
        panes: &[(Snapshot, f32, f32, bool)],
        dividers: &[(f32, f32, f32, f32)],
        scale: f64,
        size: winit::dpi::PhysicalSize<u32>,
    ) -> Result<Frame, Box<dyn Error>> {
        let font_px = font_px(scale);
        let snapshots: Vec<&Snapshot> = panes.iter().map(|(s, _, _, _)| s).collect();
        let atlas = Atlas::new(font, face, font_px, &snapshots);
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
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        self.queue.write_texture(
            texture.as_image_copy(),
            &atlas.pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(ATLAS_SIZE),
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
        for (snapshot, ox, oy, focused) in panes {
            quads.extend(atlas.quads(
                snapshot,
                font,
                font_px,
                size.width,
                size.height,
                *ox,
                *oy,
                *focused,
            ));
        }
        for &(dx, dy, dw, dh) in dividers {
            quads.push(solid_quad(dx, dy, dw, dh, size.width, size.height));
        }
        let (cw, ch) = cell_size(font, scale);
        let slot = super::BRAND_CELLS as f32 * cw;
        let side = ch.min(slot);
        let mut logo = solid_quad(
            font_px + (slot - side) / 2.0,
            font_px + (ch - side) / 2.0,
            side,
            side,
            size.width,
            size.height,
        );
        // Negative U coordinates select the full-color logo in the shader.
        logo.uv = [-2.0, 0.0, -1.0, 1.0];
        quads.push(logo);
        let vertices = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Pibble glyph and cell quads"),
                contents: bytemuck::cast_slice(&quads),
                usage: wgpu::BufferUsages::VERTEX,
            });
        Ok(Frame {
            scale,
            size,
            bindings,
            vertices,
            count: quads.len() as u32,
        })
    }

    pub fn draw(
        &mut self,
        font: &Font,
        face: &rustybuzz::Face<'_>,
        panes: &[(Snapshot, f32, f32, bool)],
        dividers: &[(f32, f32, f32, f32)],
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
            self.frame = Some(self.make_frame(font, face, panes, dividers, scale, size)?);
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
        let Rgb(r, g, b) = DEFAULT_BG;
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
            pass.draw(0..6, 0..frame.count);
        }
        self.queue.submit([commands.finish()]);
        self.window.pre_present_notify();
        output.present();
        Ok(true)
    }
}
