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

/// Extra marks drawn around the grid, e.g. command-block gutters.
#[derive(Debug, Clone, Copy)]
pub struct Decoration {
    /// First viewport row (may be negative = starts above the view).
    pub row_start: i32,
    /// One past the last row.
    pub row_end: i32,
    /// Gutter bar color; `None` draws only the separator.
    pub bar: Option<Rgb>,
    /// Thin line above `row_start`, separating it from what came before.
    pub separator: bool,
}

#[derive(Debug, Clone)]
pub struct FontOptions {
    pub family: Option<String>,
    /// Font for CJK text; `None` = first installed of a built-in list.
    pub cjk_family: Option<String>,
    /// Size in logical pixels.
    pub size: f32,
    pub line_height: f32,
}

impl Default for FontOptions {
    fn default() -> Self {
        Self {
            family: None,
            cjk_family: None,
            size: 15.0,
            line_height: 1.25,
        }
    }
}

/// A shaped piece of one row, pinned to a grid column.
///
/// Runs of ASCII are shaped together (fast, and the primary monospace font
/// already matches the grid). Every other character gets its own segment so
/// that fallback fonts (CJK, emoji, symbols) whose advances do not match the
/// cell width can never push later text off the grid.
struct Segment {
    col: u16,
    /// Extra x offset to center a glyph inside its cells.
    offset_x: f32,
    buffer: Buffer,
}

struct RowCache {
    key: u64,
    segments: Vec<Segment>,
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
    cjk_family: Option<String>,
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
        let cjk_family = pick_cjk_family(&font_system, font.cjk_family.as_deref());
        log::info!(
            "CJK font: {}",
            cjk_family.as_deref().unwrap_or("(system fallback)")
        );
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
            cjk_family,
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
        // Whole pixels: fractional cells blur backgrounds and accumulate
        // rounding drift across a row.
        self.cell_w = w.round().max(1.0);
        self.cell_h = metrics.line_height.round().max(1.0);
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

    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Top-left pixel (physical) of a cell; used e.g. to place the IME
    /// candidate window.
    pub fn cell_origin(&self, col: u16, row: u16) -> (f32, f32) {
        let pad = (self.padding * self.scale).round();
        (
            pad + col as f32 * self.cell_w,
            pad + row as f32 * self.cell_h,
        )
    }

    /// Whether a pixel (physical) is in the left padding, where block
    /// gutters are drawn.
    pub fn in_gutter(&self, x: f32) -> bool {
        x < (self.padding * self.scale).round()
    }

    /// The cell under a pixel (physical), clamped to the grid, and whether
    /// the pixel is in the cell's right half.
    pub fn cell_at(&self, x: f32, y: f32) -> (u16, u16, bool) {
        let pad = (self.padding * self.scale).round();
        let (cols, rows) = self.grid_size();
        let fx = ((x - pad) / self.cell_w).max(0.0);
        let fy = ((y - pad) / self.cell_h).max(0.0);
        let col = (fx as u16).min(cols.saturating_sub(1));
        let row = (fy as u16).min(rows.saturating_sub(1));
        (col, row, fx.fract() >= 0.5)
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

    pub fn render(&mut self, snap: &ScreenSnapshot, decorations: &[Decoration]) -> Result<()> {
        let pad = (self.padding * self.scale).round();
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
        for row in 0..snap.rows {
            for (col, cell) in snap.row(row).iter().enumerate() {
                if cell.flags.selected {
                    rects.push(Rect {
                        x: pad + col as f32 * cw,
                        y: pad + row as f32 * ch,
                        w: cw,
                        h: ch,
                        color: SELECTION,
                        alpha: 0.45,
                    });
                }
            }
        }
        let thickness = self.scale.round().max(1.0);
        for row in 0..snap.rows {
            for (col, cell) in snap.row(row).iter().enumerate() {
                let x = pad + col as f32 * cw;
                let y = pad + row as f32 * ch;
                if cell.flags.underline {
                    rects.push(Rect {
                        x,
                        y: y + ch - thickness * 2.0,
                        w: cw,
                        h: thickness,
                        color: cell.fg,
                        alpha: 1.0,
                    });
                }
                if cell.flags.strikeout {
                    rects.push(Rect {
                        x,
                        y: y + (ch / 2.0).round(),
                        w: cw,
                        h: thickness,
                        color: cell.fg,
                        alpha: 1.0,
                    });
                }
            }
        }
        let rows = snap.rows as i32;
        let gutter_w = (2.0 * self.scale).round().max(2.0);
        let gutter_x = ((pad - gutter_w) / 2.0).round().max(0.0);
        for d in decorations {
            let (start, end) = (d.row_start.max(0), d.row_end.min(rows));
            if let Some(color) = d.bar
                && start < end
            {
                rects.push(Rect {
                    x: gutter_x,
                    y: pad + start as f32 * ch,
                    w: gutter_w,
                    h: (end - start) as f32 * ch,
                    color,
                    alpha: 1.0,
                });
            }
            if d.separator && d.row_start > 0 && d.row_start < rows {
                rects.push(Rect {
                    x: 0.0,
                    y: pad + d.row_start as f32 * ch - self.scale.round().max(1.0),
                    w: self.config.width as f32,
                    h: self.scale.round().max(1.0),
                    color: snap.default_fg,
                    alpha: 0.12,
                });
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

        // --- text: per-row segments, re-shaped only when the row changes
        self.update_rows(snap);
        let width = self.config.width;
        let height = self.config.height;
        let areas = self
            .rows
            .iter()
            .take(snap.rows as usize)
            .enumerate()
            .flat_map(|(i, r)| r.segments.iter().map(move |seg| (i, seg)))
            .map(|(i, seg)| TextArea {
                buffer: &seg.buffer,
                left: pad + seg.col as f32 * cw + seg.offset_x,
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
        let cell_w = self.cell_w;
        while self.rows.len() < snap.rows as usize {
            self.rows.push(RowCache {
                key: u64::MAX,
                segments: Vec::new(),
            });
        }
        for row in 0..snap.rows {
            let cells = snap.row(row);
            let key = hash_row(cells);
            if self.rows[row as usize].key == key {
                continue;
            }
            let mut segments = Vec::new();
            for plan in plan_row(cells) {
                let family = match (&self.font.family, &self.cjk_family) {
                    (_, Some(cjk)) if plan.single && plan.spans[0].text.chars().all(is_cjk) => {
                        Family::Name(cjk)
                    }
                    (Some(f), _) => Family::Name(f),
                    (None, _) => Family::Monospace,
                };
                let base = Attrs::new().family(family);
                let mut buffer = Buffer::new(&mut self.font_system, metrics);
                buffer.set_wrap(Wrap::None);
                buffer.set_monospace_width(Some(cell_w));
                buffer.set_size(
                    Some(cell_w * (plan.cells as f32 + 2.0)),
                    Some(metrics.line_height),
                );
                let rich = plan.spans.iter().map(|sp| {
                    let mut a = base.clone().color(to_gcolor(sp.fg));
                    if sp.bold {
                        a = a.weight(Weight::BOLD);
                    }
                    if sp.italic {
                        a = a.style(Style::Italic);
                    }
                    (sp.text.as_str(), a)
                });
                buffer.set_rich_text(rich, &base, Shaping::Advanced, None);
                buffer.shape_until_scroll(&mut self.font_system, false);

                let offset_x = if plan.single {
                    let advance = buffer
                        .layout_runs()
                        .next()
                        .and_then(|r| r.glyphs.last().map(|g| g.x + g.w))
                        .filter(|a| a.is_finite())
                        .unwrap_or(0.0);
                    ((plan.cells as f32 * cell_w - advance) / 2.0)
                        .max(0.0)
                        .round()
                } else {
                    0.0
                };
                segments.push(Segment {
                    col: plan.col,
                    offset_x,
                    buffer,
                });
            }
            let cache = &mut self.rows[row as usize];
            cache.key = key;
            cache.segments = segments;
        }
    }
}

/// Preferred CJK fonts, best first. Picking one explicitly matters: left to
/// itself, font fallback can land on unusable faces (e.g. macOS's
/// "GB18030 Bitmap", which has no outlines and renders nothing).
const CJK_FAMILIES: &[&str] = &[
    "PingFang SC",
    "Hiragino Sans GB",
    "Heiti SC",
    "Microsoft YaHei",
    "Noto Sans Mono CJK SC",
    "Noto Sans CJK SC",
    "Source Han Sans SC",
    "WenQuanYi Micro Hei",
];

/// The CJK font the renderer will use: `configured` if installed, else the
/// first installed entry of the built-in list.
pub fn pick_cjk_family(fs: &FontSystem, configured: Option<&str>) -> Option<String> {
    let installed = |name: &str| {
        fs.db()
            .faces()
            .any(|f| f.families.iter().any(|(n, _)| n == name))
    };
    configured
        .into_iter()
        .chain(CJK_FAMILIES.iter().copied())
        .find(|n| installed(n))
        .map(str::to_owned)
}

/// Han, kana, hangul, CJK punctuation and full-width forms.
fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x11FF
        | 0x2E80..=0x303F
        | 0x3040..=0x30FF
        | 0x3100..=0x31FF
        | 0x3200..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA960..=0xA97F
        | 0xAC00..=0xD7AF
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFFEF
        | 0x20000..=0x3FFFF)
}

/// Selection highlight (drawn semi-transparent over the cell background).
const SELECTION: Rgb = Rgb::new(0x4a, 0x7a, 0xc0);

struct SpanPlan {
    text: String,
    fg: Rgb,
    bold: bool,
    italic: bool,
}

struct SegmentPlan {
    col: u16,
    /// Grid cells this segment covers.
    cells: u16,
    /// One non-ASCII character, to be centered in its cells.
    single: bool,
    spans: Vec<SpanPlan>,
}

/// Split a row into grid-anchored segments (see [`Segment`]).
fn plan_row(cells: &[shellscape_core::ScreenCell]) -> Vec<SegmentPlan> {
    let mut out: Vec<SegmentPlan> = Vec::new();
    let mut run: Option<SegmentPlan> = None;
    let flush = |run: &mut Option<SegmentPlan>, out: &mut Vec<SegmentPlan>| {
        if let Some(r) = run.take()
            && r.spans.iter().any(|s| s.text.chars().any(|c| c != ' '))
        {
            out.push(r);
        }
    };
    for (col, c) in cells.iter().enumerate() {
        if c.flags.wide_spacer {
            continue;
        }
        let col = col as u16;
        if c.ch.is_ascii() {
            let r = run.get_or_insert_with(|| SegmentPlan {
                col,
                cells: 0,
                single: false,
                spans: Vec::new(),
            });
            r.cells += 1;
            match r.spans.last_mut() {
                Some(sp) if (sp.fg, sp.bold, sp.italic) == (c.fg, c.flags.bold, c.flags.italic) => {
                    sp.text.push(c.ch)
                }
                _ => r.spans.push(SpanPlan {
                    text: c.ch.to_string(),
                    fg: c.fg,
                    bold: c.flags.bold,
                    italic: c.flags.italic,
                }),
            }
        } else {
            flush(&mut run, &mut out);
            let wide = cells
                .get(col as usize + 1)
                .is_some_and(|n| n.flags.wide_spacer);
            out.push(SegmentPlan {
                col,
                cells: if wide { 2 } else { 1 },
                single: true,
                spans: vec![SpanPlan {
                    text: c.ch.to_string(),
                    fg: c.fg,
                    bold: c.flags.bold,
                    italic: c.flags.italic,
                }],
            });
        }
    }
    flush(&mut run, &mut out);
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cjk_detection() {
        assert!(is_cjk('中') && is_cjk('，') && is_cjk('あ') && is_cjk('한'));
        assert!(!is_cjk('a') && !is_cjk('😀') && !is_cjk('─'));
    }
    use shellscape_core::{CellFlags, ScreenCell};

    fn cell(ch: char, spacer: bool) -> ScreenCell {
        ScreenCell {
            ch,
            fg: Rgb::new(1, 2, 3),
            bg: Rgb::default(),
            flags: CellFlags {
                wide_spacer: spacer,
                ..Default::default()
            },
        }
    }

    #[test]
    fn wide_chars_are_pinned_to_their_columns() {
        // "ab中c  " -> [ab] @0, [中] @2 (2 cells), [c] @4; trailing blanks dropped
        let row = [
            cell('a', false),
            cell('b', false),
            cell('中', false),
            cell(' ', true),
            cell('c', false),
            cell(' ', false),
            cell(' ', false),
        ];
        let plan = plan_row(&row);
        let got: Vec<_> = plan
            .iter()
            .map(|p| {
                (
                    p.col,
                    p.cells,
                    p.single,
                    p.spans[0].text.trim_end().to_string(),
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                (0, 2, false, "ab".into()),
                (2, 2, true, "中".into()),
                (4, 3, false, "c".into()),
            ]
        );
    }
}
