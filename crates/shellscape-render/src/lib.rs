//! # shellscape-render
//!
//! GPU renderer for [`shellscape_core::ScreenSnapshot`]s.
//!
//! * `wgpu` for the device/surface (Vulkan, Metal, DX12, GL fallback)
//! * `glyphon` → `cosmic-text` (shaping, font fallback) + `swash` (rasterizing)
//! * a tiny instanced-quad pipeline for cell backgrounds and the cursor
//!
//! It is handed any window handle; it does not depend on `winit`, and it does
//! not know where the snapshot came from.

mod rects;

use std::sync::Arc;

use anyhow::{Context, Result};
use glyphon::{
    Attrs, Buffer, Cache, Color as GColor, Family, FontSystem, Metrics, Resolution, Shaping, Style,
    SwashCache, TextArea, TextAtlas, TextBounds, TextRenderer, Viewport, Weight, Wrap,
};
use shellscape_core::{Rgb, ScreenSnapshot};

use rects::{Rect, RectPipeline};

#[derive(Debug, Clone)]
pub struct FontOptions {
    pub family: Option<String>,
    /// Size in logical pixels.
    pub size: f32,
    pub line_height: f32,
}

impl Default for FontOptions {
    fn default() -> Self {
        Self {
            family: None,
            size: 15.0,
            line_height: 1.25,
        }
    }
}

struct RowCache {
    key: u64,
    buffer: Buffer,
}

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,

    font_system: FontSystem,
    swash_cache: SwashCache,
    viewport: Viewport,
    atlas: TextAtlas,
    text: TextRenderer,
    rows: Vec<RowCache>,
    rects: RectPipeline,

    font: FontOptions,
    scale: f32,
    cell_w: f32,
    cell_h: f32,
    padding: f32,
}

impl Renderer {
    /// `width`/`height` are physical pixels; `scale` is the DPI scale factor.
    pub async fn new<W>(
        window: Arc<W>,
        width: u32,
        height: u32,
        scale: f32,
        font: FontOptions,
        padding: f32,
    ) -> Result<Self>
    where
        W: wgpu::WindowHandle + wgpu::rwh::HasDisplayHandle + std::fmt::Debug + 'static,
    {
        let instance = wgpu::Instance::new(
            wgpu::InstanceDescriptor::new_with_display_handle_from_env(Box::new(window.clone())),
        );
        let surface = instance.create_surface(window).context("create surface")?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface: Some(&surface),
                ..Default::default()
            })
            .await
            .context("no suitable GPU adapter")?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor::default())
            .await
            .context("request device")?;

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .unwrap_or(caps.formats[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: width.max(1),
            height: height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&device, &config);

        let font_system = FontSystem::new();
        let cache = Cache::new(&device);
        let viewport = Viewport::new(&device, &cache);
        let mut atlas = TextAtlas::new(&device, &queue, &cache, format);
        let text = TextRenderer::new(&mut atlas, &device, wgpu::MultisampleState::default(), None);
        let rects = RectPipeline::new(&device, format);

        let mut r = Self {
            surface,
            device,
            queue,
            config,
            font_system,
            swash_cache: SwashCache::new(),
            viewport,
            atlas,
            text,
            rows: Vec::new(),
            rects,
            font,
            scale,
            cell_w: 1.0,
            cell_h: 1.0,
            padding,
        };
        r.measure_cell();
        Ok(r)
    }

    fn metrics(&self) -> Metrics {
        let size = self.font.size * self.scale;
        Metrics::new(size, (size * self.font.line_height).round())
    }

    fn measure_cell(&mut self) {
        let metrics = self.metrics();
        let family = match &self.font.family {
            Some(f) => Family::Name(f),
            None => Family::Monospace,
        };
        let mut buf = Buffer::new(&mut self.font_system, metrics);
        buf.set_text(
            "MMMMMMMMMM",
            &Attrs::new().family(family),
            Shaping::Advanced,
            None,
        );
        buf.shape_until_scroll(&mut self.font_system, false);
        let w = buf
            .layout_runs()
            .next()
            .and_then(|run| run.glyphs.last().map(|g| g.x + g.w))
            .unwrap_or(metrics.font_size * 6.0)
            / 10.0;
        self.cell_w = w.max(1.0);
        self.cell_h = metrics.line_height;
        self.rows.clear();
    }

    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale;
        self.measure_cell();
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.config.width = width.max(1);
        self.config.height = height.max(1);
        self.surface.configure(&self.device, &self.config);
    }

    /// Cell size in physical pixels.
    pub fn cell_size(&self) -> (f32, f32) {
        (self.cell_w, self.cell_h)
    }

    /// How many cells fit the current surface.
    pub fn grid_size(&self) -> (u16, u16) {
        let pad = self.padding * self.scale * 2.0;
        let cols = ((self.config.width as f32 - pad) / self.cell_w)
            .floor()
            .max(1.0);
        let rows = ((self.config.height as f32 - pad) / self.cell_h)
            .floor()
            .max(1.0);
        (cols as u16, rows as u16)
    }

    pub fn render(&mut self, snap: &ScreenSnapshot) -> Result<()> {
        let pad = self.padding * self.scale;
        let (cw, ch) = (self.cell_w, self.cell_h);

        // --- backgrounds + cursor
        let mut rects = Vec::new();
        for row in 0..snap.rows {
            for (col, cell) in snap.row(row).iter().enumerate() {
                if cell.bg != snap.default_bg {
                    rects.push(Rect {
                        x: pad + col as f32 * cw,
                        y: pad + row as f32 * ch,
                        w: cw,
                        h: ch,
                        color: cell.bg,
                        alpha: 1.0,
                    });
                }
            }
        }
        if snap.cursor.visible {
            rects.push(Rect {
                x: pad + snap.cursor.col as f32 * cw,
                y: pad + snap.cursor.row as f32 * ch,
                w: cw,
                h: ch,
                color: snap.default_fg,
                alpha: 0.6,
            });
        }

        // --- text, one shaped buffer per row, re-shaped only when it changes
        self.update_rows(snap);
        let width = self.config.width;
        let height = self.config.height;
        let areas = self
            .rows
            .iter()
            .take(snap.rows as usize)
            .enumerate()
            .map(|(i, r)| TextArea {
                buffer: &r.buffer,
                left: pad,
                top: pad + i as f32 * ch,
                scale: 1.0,
                bounds: TextBounds {
                    left: 0,
                    top: 0,
                    right: width as i32,
                    bottom: height as i32,
                },
                default_color: to_gcolor(snap.default_fg),
                custom_glyphs: &[],
            });
        self.viewport
            .update(&self.queue, Resolution { width, height });
        self.text
            .prepare(
                &self.device,
                &self.queue,
                &mut self.font_system,
                &mut self.atlas,
                &self.viewport,
                areas,
                &mut self.swash_cache,
            )
            .context("prepare text")?;
        self.rects
            .prepare(&self.device, &self.queue, width, height, &rects);

        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) => f,
            wgpu::CurrentSurfaceTexture::Suboptimal(f) => {
                self.surface.configure(&self.device, &self.config);
                f
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Validation => anyhow::bail!("surface validation error"),
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let bg = srgb_to_linear(snap.default_bg);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("terminal"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: bg[0] as f64,
                            g: bg[1] as f64,
                            b: bg[2] as f64,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.rects.render(&mut pass);
            self.text
                .render(&self.atlas, &self.viewport, &mut pass)
                .context("render text")?;
        }
        self.queue.submit(Some(encoder.finish()));
        self.queue.present(frame);
        self.atlas.trim();
        Ok(())
    }

    fn update_rows(&mut self, snap: &ScreenSnapshot) {
        let metrics = self.metrics();
        let width = snap.cols as f32 * self.cell_w + self.cell_w;
        let cell_w = self.cell_w;
        let family_name = self.font.family.clone();
        while self.rows.len() < snap.rows as usize {
            let mut buffer = Buffer::new(&mut self.font_system, metrics);
            buffer.set_wrap(Wrap::None);
            buffer.set_monospace_width(Some(cell_w));
            self.rows.push(RowCache {
                key: u64::MAX,
                buffer,
            });
        }
        for row in 0..snap.rows {
            let cells = snap.row(row);
            let key = hash_row(cells);
            let cache = &mut self.rows[row as usize];
            if cache.key == key {
                continue;
            }
            cache.key = key;

            // Group consecutive cells with identical style into spans.
            let mut spans: Vec<(String, Rgb, bool, bool)> = Vec::new();
            for c in cells.iter().filter(|c| !c.flags.wide_spacer) {
                let style = (c.fg, c.flags.bold, c.flags.italic);
                match spans.last_mut() {
                    Some(s) if (s.1, s.2, s.3) == style => s.0.push(c.ch),
                    _ => spans.push((c.ch.to_string(), style.0, style.1, style.2)),
                }
            }
            let family = match &family_name {
                Some(f) => Family::Name(f),
                None => Family::Monospace,
            };
            let base = Attrs::new().family(family);
            let rich = spans.iter().map(|(text, fg, bold, italic)| {
                let mut a = base.clone().color(to_gcolor(*fg));
                if *bold {
                    a = a.weight(Weight::BOLD);
                }
                if *italic {
                    a = a.style(Style::Italic);
                }
                (text.as_str(), a)
            });
            cache
                .buffer
                .set_size(Some(width), Some(metrics.line_height));
            cache
                .buffer
                .set_rich_text(rich, &base, Shaping::Advanced, None);
            cache
                .buffer
                .shape_until_scroll(&mut self.font_system, false);
        }
    }
}

fn hash_row(cells: &[shellscape_core::ScreenCell]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for c in cells {
        c.ch.hash(&mut h);
        (
            c.fg.r,
            c.fg.g,
            c.fg.b,
            c.flags.bold,
            c.flags.italic,
            c.flags.wide_spacer,
        )
            .hash(&mut h);
    }
    h.finish()
}

fn to_gcolor(c: Rgb) -> GColor {
    GColor::rgb(c.r, c.g, c.b)
}

pub(crate) fn srgb_to_linear(c: Rgb) -> [f32; 3] {
    let f = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    [f(c.r), f(c.g), f(c.b)]
}
