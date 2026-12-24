//! # shellscape-render
//!
//! GPU renderer for [`shellscape_core::ScreenSnapshot`]s.
//!
//! * `wgpu` for the device/surface (Vulkan, Metal, DX12, GL fallback)
//! * `glyphon` → `cosmic-text` (shaping, font fallback) + `swash` (rasterizing)
//! * a tiny instanced-quad pipeline for cell backgrounds and the cursor
//! * textured quads for inline images (kitty, iTerm2, sixel)
//!
//! It is handed any window handle; it does not depend on `winit`, and it does
//! not know where the snapshot came from.

mod images;
mod rects;

use std::rc::Rc;
use std::sync::Arc;

use anyhow::{Context, Result};
use glyphon::{
    Attrs, Buffer, Cache, Color as GColor, Family, FontSystem, Metrics, Resolution, Shaping, Style,
    SwashCache, TextArea, TextAtlas, TextBounds, TextRenderer, Viewport, Weight, Wrap,
};
use std::collections::HashMap;

use shellscape_core::{CellWidth, tail};
use shellscape_core::{Rect as Area, Rgb, ScreenSnapshot};
use unicode_width::UnicodeWidthChar;

use images::{ImagePipeline, ImageQuad};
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

/// One pane to draw: a snapshot inside a rectangle of the window.
pub struct PaneView<'a> {
    /// Stable id (the session id); keys the per-pane text cache.
    pub id: u64,
    pub snap: &'a ScreenSnapshot,
    pub decorations: &'a [Decoration],
    /// Physical pixels, including the padding around the grid.
    pub rect: Area,
    /// Has keyboard focus (solid cursor; others get an outline).
    pub focused: bool,
    /// The snapshot is one of the app's own pages (settings, market), not
    /// terminal output: set its text naturally instead of one character per
    /// cell, which leaves gaps between Chinese characters.
    pub ui_text: bool,
}

/// The strip of tabs along the top of the window.
pub struct TabBar<'a> {
    pub titles: &'a [String],
    pub active: usize,
    /// Where it starts (physical pixels): right of the sidebar.
    pub left: f32,
}

/// The server list down the left edge of the window.
pub struct SidebarView<'a> {
    /// Physical pixels.
    pub width: f32,
    pub title: &'a str,
    pub rows: &'a [SidebarRow],
}

/// One line of the sidebar below its title.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SidebarRow {
    pub label: String,
    /// Dimmed text at the right edge.
    pub hint: Option<String>,
    /// Status dot before the label (hosts only).
    pub dot: Option<Rgb>,
    /// A group header (dimmed, not indented).
    pub header: bool,
    /// Indented under a group header.
    pub indent: bool,
    pub selected: bool,
}

/// A floating list with a search field (the command palette), drawn above
/// everything else.
pub struct PaletteView<'a> {
    pub query: &'a str,
    /// Byte offset of the text caret in `query`; the IME candidate window
    /// goes there (see [`Renderer::palette_caret`]).
    pub caret: usize,
    /// Shown while the query is empty.
    pub placeholder: &'a str,
    /// Label and right-aligned hint (shortcut) of each visible row.
    pub rows: &'a [(String, Option<String>)],
    pub selected: usize,
}

/// What happened to a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frame {
    Drawn,
    /// The surface wasn't ready (resized, lost, timed out): draw again.
    Retry,
    /// The window is hidden; draw again once it is visible.
    Occluded,
}

/// Accent for the active tab.
const ACCENT: Rgb = Rgb::new(0x7a, 0xa6, 0xda);

#[derive(Debug, Clone, PartialEq)]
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
    /// For text without a color of its own (see [`GlyphKey`]).
    color: GColor,
    buffer: Rc<Buffer>,
}

struct RowCache {
    key: u64,
    segments: Rc<Vec<Segment>>,
}

/// A character drawn on its own (CJK, emoji, symbols). The same ones come
/// up again and again and shaping one takes about 30 µs, so a screen full
/// of Chinese took 70 ms and more per frame. The color is left out: it is
/// set where the glyph is drawn.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct GlyphKey {
    /// With its combining characters.
    text: String,
    bold: bool,
    italic: bool,
    cells: u16,
    room: u16,
    emoji: bool,
}

/// Most glyphs kept shaped; more than any screen shows at once.
const MAX_GLYPHS: usize = 8192;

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
    /// Second layer, above the terminal text (command palette).
    overlay_rects: RectPipeline,
    overlay_text: TextRenderer,
    /// Shaped palette text for the current frame.
    palette_text: Vec<(Buffer, f32, f32)>,
    /// Top-left pixel of the caret in the palette's search field.
    palette_caret: Option<(f32, f32)>,
    /// Shaped rows per pane id.
    rows: HashMap<u64, Vec<RowCache>>,
    /// Shaped single characters and their x offset, shared by all rows.
    glyphs: HashMap<GlyphKey, (Rc<Buffer>, f32)>,
    /// Shaped tab titles for the current frame: (buffer, left, top).
    tab_text: Vec<(Buffer, f32, f32)>,
    rects: RectPipeline,
    images: ImagePipeline,

    /// Fonts in use (`family` resolved to an installed family name).
    font: FontOptions,
    /// Fonts as asked for (to tell whether a new request changes anything).
    requested: FontOptions,
    cjk_family: Option<String>,
    emoji_family: Option<String>,
    scale: f32,
    cell_w: f32,
    cell_h: f32,
    /// Font size multiplier that makes the glyph advance a whole number of
    /// pixels, so text stays on the cell grid (see [`Self::measure_cell`]).
    size_fix: f32,
    padding: f32,
    /// Cursor color; `None` = each pane's foreground.
    cursor_color: Option<Rgb>,
    selection_color: Rgb,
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
        let info = adapter.get_info();
        log::info!(
            "GPU: {} ({:?}, {:?})",
            info.name,
            info.backend,
            info.device_type
        );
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

        let mut font_system = FontSystem::new();
        pick_default_monospace(&mut font_system);
        let requested = font.clone();
        let font = FontOptions {
            family: resolve_family(&font_system, font.family.as_deref()),
            ..font
        };
        let cjk_family = pick_cjk_family(&font_system, font.cjk_family.as_deref());
        log::info!(
            "CJK font: {}",
            cjk_family.as_deref().unwrap_or("(system fallback)")
        );
        let emoji_family = first_installed(&font_system, EMOJI_FAMILIES);
        let cache = Cache::new(&device);
        let viewport = Viewport::new(&device, &cache);
        let mut atlas = TextAtlas::new(&device, &queue, &cache, format);
        let text = TextRenderer::new(&mut atlas, &device, wgpu::MultisampleState::default(), None);
        let rects = RectPipeline::new(&device, format);
        let images = ImagePipeline::new(&device, format);
        let overlay_rects = RectPipeline::new(&device, format);
        let overlay_text =
            TextRenderer::new(&mut atlas, &device, wgpu::MultisampleState::default(), None);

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
            overlay_rects,
            overlay_text,
            palette_text: Vec::new(),
            palette_caret: None,
            rows: HashMap::new(),
            glyphs: HashMap::new(),
            tab_text: Vec::new(),
            rects,
            images,
            font,
            requested,
            cjk_family,
            emoji_family,
            scale,
            cell_w: 1.0,
            cell_h: 1.0,
            size_fix: 1.0,
            padding,
            cursor_color: None,
            selection_color: SELECTION,
        };
        r.measure_cell();
        Ok(r)
    }

    fn metrics(&self) -> Metrics {
        let size = self.font.size * self.scale;
        Metrics::new(size * self.size_fix, (size * self.font.line_height).round())
    }

    /// Cell size from the font's advance. Cells are whole pixels, so the
    /// font is scaled a hair (under 4% for any size above 12px) until its
    /// advance is exactly one cell; otherwise a 14px font with an 8.4px
    /// advance drifts a cell every few words away from the cursor and
    /// backgrounds.
    fn measure_cell(&mut self) {
        self.size_fix = 1.0;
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
        if w > 0.0 && w.is_finite() {
            self.size_fix = self.cell_w / w;
        }
        self.cell_h = metrics.line_height.round().max(1.0);
        self.rows.clear();
        self.glyphs.clear();
    }

    /// Switch fonts (config reload). Returns whether anything changed.
    pub fn set_font(&mut self, font: FontOptions) -> bool {
        if font == self.requested {
            return false;
        }
        if font.cjk_family != self.requested.cjk_family {
            self.cjk_family = pick_cjk_family(&self.font_system, font.cjk_family.as_deref());
        }
        self.requested = font.clone();
        self.font = FontOptions {
            family: resolve_family(&self.font_system, font.family.as_deref()),
            ..font
        };
        self.measure_cell();
        true
    }

    /// Logical pixels around the grid. Returns whether it changed.
    pub fn set_padding(&mut self, padding: f32) -> bool {
        let changed = padding != self.padding;
        self.padding = padding;
        changed
    }

    /// Cursor and selection colors from the theme (`None` = built-in).
    pub fn set_colors(&mut self, cursor: Option<Rgb>, selection: Option<Rgb>) {
        self.cursor_color = cursor;
        self.selection_color = selection.unwrap_or(SELECTION);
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

    /// Surface size in physical pixels.
    /// Installed monospaced families, for the settings page.
    pub fn font_families(&self) -> Vec<String> {
        monospace_families(&self.font_system)
    }

    pub fn surface_size(&self) -> (f32, f32) {
        (self.config.width as f32, self.config.height as f32)
    }

    fn pad(&self) -> f32 {
        (self.padding * self.scale).round()
    }

    /// Height of the tab bar (physical pixels).
    pub fn tab_bar_height(&self) -> f32 {
        (self.cell_h + 10.0 * self.scale).round()
    }

    /// Width between panes (physical pixels).
    pub fn divider(&self) -> f32 {
        self.scale.round().max(1.0)
    }

    /// Rectangles of `n` tabs across the top of the window, starting at
    /// `left`.
    pub fn tab_rects(&self, n: usize, left: f32) -> Vec<Area> {
        let (w, _) = self.surface_size();
        let h = self.tab_bar_height();
        let tab_w = ((w - left).max(1.0) / n.max(1) as f32)
            .min(self.cell_w * 28.0)
            .floor();
        (0..n)
            .map(|i| Area::new(left + i as f32 * tab_w, 0.0, tab_w, h))
            .collect()
    }

    /// Height of a sidebar line (its title too), physical pixels.
    pub fn sidebar_row_height(&self) -> f32 {
        (self.cell_h * 1.5).round()
    }

    /// Width of the sidebar for `cells` columns of text, physical pixels.
    pub fn sidebar_width(&self, cells: u16) -> f32 {
        (self.cell_w * cells as f32 + 2.0 * self.pad()).round()
    }

    /// Top-left pixel (physical) of a cell in a pane; used e.g. to place
    /// the IME candidate window.
    pub fn cell_origin(&self, rect: Area, col: u16, row: u16) -> (f32, f32) {
        let pad = self.pad();
        (
            rect.x + pad + col as f32 * self.cell_w,
            rect.y + pad + row as f32 * self.cell_h,
        )
    }

    /// Top-left pixel (physical) of the caret in the open palette's search
    /// field, as last drawn. `None` while no palette is open.
    pub fn palette_caret(&self) -> Option<(f32, f32)> {
        self.palette_caret
    }

    /// Whether a pixel (physical) is in a pane's left padding, where block
    /// gutters are drawn.
    pub fn in_gutter(&self, rect: Area, x: f32) -> bool {
        x < rect.x + self.pad()
    }

    /// The cell of a pane under a pixel (physical), clamped to its grid,
    /// and whether the pixel is in the cell's right half.
    pub fn cell_at(&self, rect: Area, x: f32, y: f32) -> (u16, u16, bool) {
        let pad = self.pad();
        let (cols, rows) = self.grid_size(rect);
        let fx = ((x - rect.x - pad) / self.cell_w).max(0.0);
        let fy = ((y - rect.y - pad) / self.cell_h).max(0.0);
        let col = (fx as u16).min(cols.saturating_sub(1));
        let row = (fy as u16).min(rows.saturating_sub(1));
        (col, row, fx.fract() >= 0.5)
    }

    /// How many cells fit a pane.
    pub fn grid_size(&self, rect: Area) -> (u16, u16) {
        let pad = self.pad() * 2.0;
        let cols = ((rect.w - pad) / self.cell_w).floor().max(1.0);
        let rows = ((rect.h - pad) / self.cell_h).floor().max(1.0);
        (cols as u16, rows as u16)
    }

    fn pane_rects(&self, pane: &PaneView, rects: &mut Vec<Rect>) {
        let snap = pane.snap;
        let pad = self.pad();
        let (ox, oy) = (pane.rect.x + pad, pane.rect.y + pad);
        let (cw, ch) = (self.cell_w, self.cell_h);
        let thickness = self.scale.round().max(1.0);

        // Pane background (the window clear color belongs to the first pane).
        rects.push(Rect {
            x: pane.rect.x,
            y: pane.rect.y,
            w: pane.rect.w,
            h: pane.rect.h,
            color: snap.default_bg,
            alpha: 1.0,
        });
        for row in 0..snap.rows {
            for (col, cell) in snap.row(row).iter().enumerate() {
                if cell.bg != snap.default_bg {
                    rects.push(Rect {
                        x: ox + col as f32 * cw,
                        y: oy + row as f32 * ch,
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
                let x = ox + col as f32 * cw;
                let y = oy + row as f32 * ch;
                if cell.flags.selected {
                    rects.push(Rect {
                        x,
                        y,
                        w: cw,
                        h: ch,
                        color: self.selection_color,
                        alpha: 0.45,
                    });
                }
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
        let gutter_x = pane.rect.x + ((pad - gutter_w) / 2.0).round().max(0.0);
        for d in pane.decorations {
            let (start, end) = (d.row_start.max(0), d.row_end.min(rows));
            if let Some(color) = d.bar
                && start < end
            {
                rects.push(Rect {
                    x: gutter_x,
                    y: oy + start as f32 * ch,
                    w: gutter_w,
                    h: (end - start) as f32 * ch,
                    color,
                    alpha: 1.0,
                });
            }
            if d.separator && d.row_start > 0 && d.row_start < rows {
                rects.push(Rect {
                    x: pane.rect.x,
                    y: oy + d.row_start as f32 * ch - thickness,
                    w: pane.rect.w,
                    h: thickness,
                    color: snap.default_fg,
                    alpha: 0.12,
                });
            }
        }
        if snap.cursor.visible {
            let cursor = self.cursor_color.unwrap_or(snap.default_fg);
            let (x, y) = (
                ox + snap.cursor.col as f32 * cw,
                oy + snap.cursor.row as f32 * ch,
            );
            // Over a wide character it covers both cells.
            let cw = cw * cursor_cells(snap) as f32;
            if pane.focused {
                rects.push(Rect {
                    x,
                    y,
                    w: cw,
                    h: ch,
                    color: cursor,
                    alpha: 0.6,
                });
            } else {
                // Hollow box: this pane doesn't get the keys.
                for (rx, ry, rw, rh) in [
                    (x, y, cw, thickness),
                    (x, y + ch - thickness, cw, thickness),
                    (x, y, thickness, ch),
                    (x + cw - thickness, y, thickness, ch),
                ] {
                    rects.push(Rect {
                        x: rx,
                        y: ry,
                        w: rw,
                        h: rh,
                        color: cursor,
                        alpha: 0.6,
                    });
                }
            }
        }
    }

    /// Lay out the tab bar: background rects now, titles into `tab_text`.
    fn tab_bar(&mut self, bar: &TabBar, fg: Rgb, bg: Rgb, rects: &mut Vec<Rect>) {
        let (w, _) = self.surface_size();
        let h = self.tab_bar_height();
        let thickness = self.scale.round().max(1.0);
        rects.push(Rect {
            x: bar.left,
            y: 0.0,
            w: w - bar.left,
            h,
            color: mix(fg, bg, 0.08),
            alpha: 1.0,
        });
        let metrics = self.metrics();
        let family = match &self.font.family {
            Some(f) => Family::Name(f),
            None => Family::Monospace,
        };
        let tabs = self.tab_rects(bar.titles.len(), bar.left);
        for (i, (title, r)) in bar.titles.iter().zip(tabs).enumerate() {
            let active = i == bar.active;
            if active {
                rects.push(Rect {
                    x: r.x,
                    y: r.y,
                    w: r.w,
                    h: r.h,
                    color: bg,
                    alpha: 1.0,
                });
                rects.push(Rect {
                    x: r.x,
                    y: r.y + r.h - 2.0 * thickness,
                    w: r.w,
                    h: 2.0 * thickness,
                    color: ACCENT,
                    alpha: 1.0,
                });
            }
            // Divider to the right of each tab.
            rects.push(Rect {
                x: r.x + r.w - thickness,
                y: r.y + 4.0 * thickness,
                w: thickness,
                h: r.h - 8.0 * thickness,
                color: fg,
                alpha: 0.15,
            });
            let max_cells = ((r.w / self.cell_w) as usize).saturating_sub(2);
            let label = truncate(&format!("{} {title}", i + 1), max_cells);
            let color = if active { fg } else { mix(fg, bg, 0.55) };
            let mut buffer = Buffer::new(&mut self.font_system, metrics);
            buffer.set_wrap(Wrap::None);
            buffer.set_size(Some(r.w), Some(metrics.line_height));
            let mut attrs = Attrs::new().family(family).color(to_gcolor(color));
            if let Some(cjk) = &self.cjk_family
                && label.chars().any(is_cjk)
            {
                attrs = attrs.family(Family::Name(cjk));
            }
            buffer.set_text(&label, &attrs, Shaping::Advanced, None);
            buffer.shape_until_scroll(&mut self.font_system, false);
            let left = r.x + self.cell_w;
            let top = r.y + ((r.h - self.cell_h) / 2.0).round();
            self.tab_text.push((buffer, left, top));
        }
    }

    fn shape_line(&mut self, text: &str, color: Rgb, width: f32) -> Buffer {
        let metrics = self.metrics();
        let family = match &self.font.family {
            Some(f) => Family::Name(f),
            None => Family::Monospace,
        };
        let mut attrs = Attrs::new().family(family).color(to_gcolor(color));
        if let Some(cjk) = &self.cjk_family
            && text.chars().any(is_cjk)
        {
            attrs = attrs.family(Family::Name(cjk));
        }
        let mut buffer = Buffer::new(&mut self.font_system, metrics);
        buffer.set_wrap(Wrap::None);
        buffer.set_size(Some(width), Some(metrics.line_height));
        buffer.set_text(text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.font_system, false);
        buffer
    }

    /// Lay out the sidebar: rects into `rects`, text into `tab_text`.
    fn sidebar(&mut self, side: &SidebarView, fg: Rgb, bg: Rgb, rects: &mut Vec<Rect>) {
        let (_, h) = self.surface_size();
        let (cw, ch) = (self.cell_w, self.cell_h);
        let row_h = self.sidebar_row_height();
        let thickness = self.scale.round().max(1.0);
        let w = side.width;
        rects.push(Rect {
            x: 0.0,
            y: 0.0,
            w,
            h,
            color: mix(fg, bg, 0.06),
            alpha: 1.0,
        });
        // Edge between the sidebar and the panes.
        rects.push(Rect {
            x: w - thickness,
            y: 0.0,
            w: thickness,
            h,
            color: mix(fg, bg, 0.2),
            alpha: 1.0,
        });
        let pad = self.pad().max(cw * 0.5);
        let text_y = |line: f32| line * row_h + ((row_h - ch) / 2.0).round();
        let dim = mix(fg, bg, 0.5);
        let cells = ((w - 2.0 * pad) / cw).max(1.0) as usize;
        // Title, with "+" (add a host) at the right.
        let title = truncate(side.title, cells.saturating_sub(2));
        let buf = self.shape_line(&title, dim, w);
        self.tab_text.push((buf, pad, text_y(0.0)));
        let buf = self.shape_line("+", fg, cw * 2.0);
        self.tab_text.push((buf, w - pad - cw, text_y(0.0)));
        for (i, row) in side.rows.iter().enumerate() {
            let line = i as f32 + 1.0;
            let top = line * row_h;
            if top + row_h > h {
                break;
            }
            if row.selected {
                rects.push(Rect {
                    x: thickness * 2.0,
                    y: top,
                    w: w - thickness * 5.0,
                    h: row_h,
                    color: ACCENT,
                    alpha: 0.3,
                });
            }
            let mut x = pad + if row.indent { cw } else { 0.0 };
            if let Some(dot) = row.dot {
                let buf = self.shape_line("●", dot, cw * 2.0);
                self.tab_text.push((buf, x, text_y(line)));
                x += cw * 2.0;
            }
            let hint_cells = row.hint.as_deref().map_or(0, |t| t.width() + 1);
            let room = ((w - x - pad) / cw).max(0.0) as usize;
            let label = truncate(&row.label, room.saturating_sub(hint_cells));
            let color = if row.header { dim } else { fg };
            let buf = self.shape_line(&label, color, w - x);
            self.tab_text.push((buf, x, text_y(line)));
            if let Some(hint) = &row.hint {
                let hw = hint.width() as f32 * cw;
                let buf = self.shape_line(hint, mix(fg, bg, 0.6), hw + cw);
                self.tab_text.push((buf, w - pad - hw, text_y(line)));
            }
        }
    }

    /// Lay out the palette: rects into `rects`, text into `palette_text`.
    fn palette(&mut self, p: &PaletteView, fg: Rgb, bg: Rgb, rects: &mut Vec<Rect>) {
        self.palette_text.clear();
        let (w, h) = self.surface_size();
        let (cw, ch) = (self.cell_w, self.cell_h);
        let pw = (cw * 70.0).min(w - 4.0 * cw).max(cw * 10.0).round();
        let row_h = (ch * 1.5).round();
        let x = ((w - pw) / 2.0).round();
        let y = (h * 0.12).round().min(ch * 6.0);
        // Rows that don't fit in the window are left off (a long guided
        // form's explanation in a small window).
        let fit = ((h - y - ch) / row_h).max(1.0) as usize - 1;
        let rows = &p.rows[..p.rows.len().min(fit)];
        let ph = row_h * (rows.len() as f32 + 1.0) + ch * 0.5;
        let border = self.scale.round().max(1.0);
        let panel = mix(fg, bg, 0.1);
        // Shadow, border, panel, search field.
        rects.push(Rect {
            x: x - 6.0 * border,
            y: y - 2.0 * border,
            w: pw + 12.0 * border,
            h: ph + 12.0 * border,
            color: Rgb::new(0, 0, 0),
            alpha: 0.35,
        });
        rects.push(Rect {
            x: x - border,
            y: y - border,
            w: pw + 2.0 * border,
            h: ph + 2.0 * border,
            color: mix(fg, bg, 0.3),
            alpha: 1.0,
        });
        rects.push(Rect {
            x,
            y,
            w: pw,
            h: ph,
            color: panel,
            alpha: 1.0,
        });
        rects.push(Rect {
            x,
            y: y + row_h,
            w: pw,
            h: border,
            color: mix(fg, bg, 0.3),
            alpha: 1.0,
        });
        let pad_x = cw;
        let text_y = |row: f32| y + row * row_h + ((row_h - ch) / 2.0).round();
        // A long query shows its end, where the typing happens.
        let shown = tail(
            p.query,
            (((pw - 2.0 * pad_x) / cw) as usize).saturating_sub(1),
        );
        let (query, qcolor) = if p.query.is_empty() {
            (p.placeholder.to_owned(), mix(fg, bg, 0.45))
        } else {
            (format!("{shown}▏"), fg)
        };
        let buf = self.shape_line(&query, qcolor, pw - 2.0 * pad_x);
        let caret = if p.query.is_empty() {
            0
        } else {
            (p.caret + shown.len()).saturating_sub(p.query.len())
        };
        let caret_x = width_before(&buf, caret).min(pw - 2.0 * pad_x);
        self.palette_caret = Some((x + pad_x + caret_x, text_y(0.0)));
        self.palette_text.push((buf, x + pad_x, text_y(0.0)));
        for (i, (label, hint)) in rows.iter().enumerate() {
            let row = i as f32 + 1.0;
            if i == p.selected {
                rects.push(Rect {
                    x: x + border * 2.0,
                    y: y + row * row_h + ch * 0.25,
                    w: pw - border * 4.0,
                    h: row_h,
                    color: ACCENT,
                    alpha: 0.35,
                });
            }
            let hint_cells = hint.as_deref().map_or(0, |h| h.width() + 2);
            let max = ((pw - 2.0 * pad_x) / cw) as usize;
            let label = truncate(label, max.saturating_sub(hint_cells));
            let buf = self.shape_line(&label, fg, pw - 2.0 * pad_x);
            self.palette_text
                .push((buf, x + pad_x, text_y(row) + ch * 0.25));
            if let Some(hint) = hint {
                // Display width: CJK hints (history's directories) take two cells.
                let hw = hint.width() as f32 * cw;
                // Dimmed, but less so on the highlighted row so it stays
                // readable against the accent.
                let dim = if i == p.selected { 0.85 } else { 0.55 };
                let buf = self.shape_line(hint, mix(fg, bg, dim), hw + cw);
                self.palette_text
                    .push((buf, x + pw - pad_x - hw, text_y(row) + ch * 0.25));
            }
        }
    }

    /// Draw a frame: optional sidebar and tab bar, then each pane in its
    /// rectangle, then the palette on top.
    pub fn render(
        &mut self,
        panes: &[PaneView],
        tab_bar: Option<&TabBar>,
        sidebar: Option<&SidebarView>,
        palette: Option<&PaletteView>,
    ) -> Result<Frame> {
        let Some(first) = panes.first() else {
            return Ok(Frame::Drawn);
        };
        let (fg, bg) = (first.snap.default_fg, first.snap.default_bg);

        // --- rectangles
        let mut rects = Vec::new();
        // Dividers between panes: the window shows through the gaps.
        let (w, h) = self.surface_size();
        rects.push(Rect {
            x: 0.0,
            y: 0.0,
            w,
            h,
            color: mix(fg, bg, 0.2),
            alpha: 1.0,
        });
        for pane in panes {
            self.pane_rects(pane, &mut rects);
        }
        self.tab_text.clear();
        if let Some(side) = sidebar {
            self.sidebar(side, fg, bg, &mut rects);
        }
        if let Some(bar) = tab_bar {
            self.tab_bar(bar, fg, bg, &mut rects);
        }
        let mut overlay = Vec::new();
        match palette {
            Some(p) => self.palette(p, fg, bg, &mut overlay),
            None => {
                self.palette_text.clear();
                self.palette_caret = None;
            }
        }

        // --- text: per-row segments, re-shaped only when the row changes
        self.rows.retain(|id, _| panes.iter().any(|p| p.id == *id));
        for pane in panes {
            self.update_rows(pane.id, pane.snap, pane.ui_text);
        }
        let width = self.config.width;
        let height = self.config.height;
        let pad = self.pad();
        let (cw, ch) = (self.cell_w, self.cell_h);
        let rows = &self.rows;
        let pane_areas = panes.iter().flat_map(|pane| {
            let r = pane.rect;
            let bounds = TextBounds {
                left: r.x as i32,
                top: r.y as i32,
                right: (r.x + r.w) as i32,
                bottom: (r.y + r.h) as i32,
            };
            rows[&pane.id]
                .iter()
                .take(pane.snap.rows as usize)
                .enumerate()
                .flat_map(|(i, row)| row.segments.iter().map(move |seg| (i, seg)))
                .map(move |(i, seg)| TextArea {
                    buffer: &seg.buffer,
                    left: r.x + pad + seg.col as f32 * cw + seg.offset_x,
                    top: r.y + pad + i as f32 * ch,
                    scale: 1.0,
                    bounds,
                    default_color: seg.color,
                    custom_glyphs: &[],
                })
        });
        let tab_areas = self.tab_text.iter().map(|(buffer, left, top)| TextArea {
            buffer,
            left: *left,
            top: *top,
            scale: 1.0,
            bounds: TextBounds {
                left: 0,
                top: 0,
                right: width as i32,
                bottom: height as i32,
            },
            default_color: to_gcolor(fg),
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
                pane_areas.chain(tab_areas),
                &mut self.swash_cache,
            )
            .context("prepare text")?;
        self.rects
            .prepare(&self.device, &self.queue, width, height, &rects);
        let quads: Vec<ImageQuad> = panes
            .iter()
            .flat_map(|pane| image_quads(pane, pad, cw, ch))
            .collect();
        self.images
            .prepare(&self.device, &self.queue, width, height, &quads);
        let full = TextBounds {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        let palette_areas = self
            .palette_text
            .iter()
            .map(|(buffer, left, top)| TextArea {
                buffer,
                left: *left,
                top: *top,
                scale: 1.0,
                bounds: full,
                default_color: to_gcolor(fg),
                custom_glyphs: &[],
            });
        self.overlay_text
            .prepare(
                &self.device,
                &self.queue,
                &mut self.font_system,
                &mut self.atlas,
                &self.viewport,
                palette_areas,
                &mut self.swash_cache,
            )
            .context("prepare overlay text")?;
        self.overlay_rects
            .prepare(&self.device, &self.queue, width, height, &overlay);

        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) => f,
            wgpu::CurrentSurfaceTexture::Suboptimal(f) => {
                self.surface.configure(&self.device, &self.config);
                f
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return Ok(Frame::Retry);
            }
            wgpu::CurrentSurfaceTexture::Timeout => return Ok(Frame::Retry),
            wgpu::CurrentSurfaceTexture::Occluded => return Ok(Frame::Occluded),
            wgpu::CurrentSurfaceTexture::Validation => anyhow::bail!("surface validation error"),
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let bg = srgb_to_linear(bg);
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
            self.images.render(&mut pass, (width, height));
            self.text
                .render(&self.atlas, &self.viewport, &mut pass)
                .context("render text")?;
            self.overlay_rects.render(&mut pass);
            self.overlay_text
                .render(&self.atlas, &self.viewport, &mut pass)
                .context("render overlay text")?;
        }
        self.queue.submit(Some(encoder.finish()));
        self.queue.present(frame);
        self.atlas.trim();
        Ok(Frame::Drawn)
    }

    fn update_rows(&mut self, id: u64, snap: &ScreenSnapshot, ui_text: bool) {
        let metrics = self.metrics();
        let cell_w = self.cell_w;
        let mut cache = self.rows.remove(&id).unwrap_or_default();
        cache.resize_with(snap.rows as usize, || RowCache {
            key: u64::MAX,
            segments: Rc::default(),
        });
        // Rows that changed, by content: scrolled text only moved, and
        // equal rows share their segments.
        let mut shaped: HashMap<u64, Rc<Vec<Segment>>> = HashMap::new();
        let mut changed = Vec::new();
        for (row, entry) in cache.iter_mut().enumerate() {
            let key = hash_row(snap.row(row as u16), &snap.marks, ui_text);
            if entry.key != key {
                let old = std::mem::take(&mut entry.segments);
                shaped.insert(std::mem::replace(&mut entry.key, key), old);
                changed.push(row);
            }
        }
        shaped.remove(&u64::MAX);
        for row in changed {
            let entry = &mut cache[row];
            if let Some(segments) = shaped.get(&entry.key) {
                entry.segments = segments.clone();
                continue;
            }
            let cells = snap.row(row as u16);
            let mut segments = Vec::new();
            let plans = if ui_text {
                plan_ui_row(cells, &snap.marks)
            } else {
                plan_row(cells, &snap.marks)
            };
            for plan in plans {
                let color = to_gcolor(plan.spans[0].fg);
                let glyph = plan.glyph().filter(|_| !ui_text);
                if let Some((buffer, offset_x)) = glyph.as_ref().and_then(|g| self.glyphs.get(g)) {
                    segments.push(Segment {
                        col: plan.col,
                        offset_x: *offset_x,
                        color,
                        buffer: buffer.clone(),
                    });
                    continue;
                }
                let family = match (&self.font.family, &self.cjk_family, &self.emoji_family) {
                    (_, Some(cjk), _)
                        if plan.centered && plan.spans[0].text.chars().all(is_cjk) =>
                    {
                        Family::Name(cjk)
                    }
                    (_, _, Some(emoji)) if plan.emoji => Family::Name(emoji),
                    (Some(f), ..) => Family::Name(f),
                    (None, ..) => Family::Monospace,
                };
                let base = Attrs::new().family(family);
                let mut buffer = Buffer::new(&mut self.font_system, metrics);
                buffer.set_wrap(Wrap::None);
                if !ui_text {
                    buffer.set_monospace_width(Some(cell_w));
                }
                buffer.set_size(
                    Some(cell_w * (plan.cells as f32 + 2.0)),
                    Some(metrics.line_height),
                );
                let rich = plan.spans.iter().map(|sp| {
                    let mut a = base.clone();
                    if glyph.is_none() {
                        a = a.color(to_gcolor(sp.fg));
                    }
                    if let Some(cjk) = &self.cjk_family
                        && ui_text
                        && sp.text.chars().all(is_cjk)
                    {
                        a = a.family(Family::Name(cjk));
                    }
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

                let offset_x = if plan.centered {
                    let mut advance = line_advance(&buffer);
                    // A fallback glyph wider than its cells (①, ℃ from a
                    // Chinese font) would cover the next character.
                    let room = plan.room as f32 * cell_w;
                    if !ui_text && advance > room * 1.1 {
                        let k = (room / advance).max(0.4);
                        buffer
                            .set_metrics(Metrics::new(metrics.font_size * k, metrics.line_height));
                        buffer.shape_until_scroll(&mut self.font_system, false);
                        advance = line_advance(&buffer);
                    }
                    ((plan.cells as f32 * cell_w - advance) / 2.0)
                        .max(0.0)
                        .round()
                } else {
                    0.0
                };
                let buffer = Rc::new(buffer);
                if let Some(g) = glyph {
                    if self.glyphs.len() >= MAX_GLYPHS {
                        self.glyphs.clear();
                    }
                    self.glyphs.insert(g, (buffer.clone(), offset_x));
                }
                segments.push(Segment {
                    col: plan.col,
                    offset_x,
                    color,
                    buffer,
                });
            }
            let segments = Rc::new(segments);
            shaped.insert(entry.key, segments.clone());
            entry.segments = segments;
        }
        self.rows.insert(id, cache);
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
    // Systems without a full Simplified Chinese font still have one of
    // these, which beats whatever fallback finds first.
    "WenQuanYi Zen Hei",
    "Sarasa Mono SC",
    "DengXian",
    "SimHei",
    "SimSun",
    "STHeiti",
    "PingFang TC",
    "Microsoft JhengHei",
    "Noto Sans CJK TC",
    "Noto Sans CJK JP",
    "Droid Sans Fallback",
];

/// Color emoji fonts; fallback alone often finds a black-and-white symbol
/// font (DejaVu Sans) first.
const EMOJI_FAMILIES: &[&str] = &["Apple Color Emoji", "Segoe UI Emoji", "Noto Color Emoji"];

fn first_installed(fs: &FontSystem, names: &[&str]) -> Option<String> {
    let installed = |name: &str| {
        fs.db()
            .faces()
            .any(|f| f.families.iter().any(|(n, _)| n == name))
    };
    names.iter().find(|n| installed(n)).map(|n| n.to_string())
}

/// The CJK font the renderer will use: `configured` if installed, else the
/// first installed entry of the built-in list.
pub fn pick_cjk_family(fs: &FontSystem, configured: Option<&str>) -> Option<String> {
    configured
        .and_then(|n| first_installed(fs, &[n]))
        .or_else(|| first_installed(fs, CJK_FAMILIES))
}

/// Installed monospaced font families, sorted and without duplicates
/// (for the settings page).
pub fn monospace_families(fs: &FontSystem) -> Vec<String> {
    let mut out: Vec<String> = fs
        .db()
        .faces()
        .filter(|f| f.monospaced)
        .filter_map(|f| f.families.first().map(|(n, _)| n.clone()))
        .filter(|n| !n.starts_with('.'))
        .collect();
    out.sort_by_key(|n| n.to_lowercase());
    out.dedup();
    out
}

/// An installed family for a configured name: the family itself, or the
/// family of a face with that PostScript name (iTerm2 stores fonts as
/// "JetBrainsMono-Regular"). `None` (system monospace) if nothing matches.
pub fn resolve_family(fs: &FontSystem, name: Option<&str>) -> Option<String> {
    let name = name?.trim();
    if name.is_empty() {
        return None;
    }
    let db = fs.db();
    if let Some(f) = db
        .faces()
        .flat_map(|f| f.families.iter())
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
    {
        return Some(f.0.clone());
    }
    let squash = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase()
    };
    let wanted = squash(name);
    let base = squash(name.split('-').next().unwrap_or(name));
    let by_postscript = db
        .faces()
        .find(|f| squash(&f.post_script_name) == wanted)
        .or_else(|| {
            db.faces()
                .find(|f| f.families.iter().any(|(n, _)| squash(n) == base))
        });
    match by_postscript.and_then(|f| f.families.first()) {
        Some((family, _)) => {
            log::info!("font {name:?} -> family {family:?}");
            Some(family.clone())
        }
        None => {
            log::warn!("font {name:?} is not installed; using the system monospace font");
            None
        }
    }
}

/// Monospace families tried, in order, when the config names no font.
const DEFAULT_MONOSPACE: &[&str] = if cfg!(target_os = "macos") {
    &["Menlo", "SF Mono", "Monaco"]
} else if cfg!(windows) {
    &["Cascadia Mono", "Consolas", "Lucida Console", "Courier New"]
} else {
    &[
        "DejaVu Sans Mono",
        "Noto Sans Mono",
        "Liberation Mono",
        "Ubuntu Mono",
        "Cantarell Mono",
    ]
};

/// cosmic-text maps the generic monospace family to "Noto Sans Mono",
/// which Windows and macOS do not ship. Point it at the platform's usual
/// terminal font instead.
fn pick_default_monospace(fs: &mut FontSystem) {
    let installed = |name: &str| {
        fs.db()
            .faces()
            .any(|f| f.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)))
    };
    if let Some(name) = DEFAULT_MONOSPACE.iter().find(|n| installed(n)) {
        let name = name.to_string();
        log::info!("default monospace font: {name}");
        fs.db_mut().set_monospace_family(name);
    }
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
    /// Center the text in its cells (one non-ASCII character, or a button
    /// on one of the app's pages).
    centered: bool,
    /// Cells the text may cover: its own and a blank one after them.
    room: u16,
    /// Draw with the color emoji font.
    emoji: bool,
    spans: Vec<SpanPlan>,
}

/// Cells the cursor covers: two over a wide character.
fn cursor_cells(snap: &ScreenSnapshot) -> u16 {
    if snap.cursor.row >= snap.rows {
        return 1;
    }
    let next = snap.row(snap.cursor.row).get(snap.cursor.col as usize + 1);
    1 + u16::from(next.is_some_and(|c| c.flags.wide_spacer))
}

/// Width of a shaped line.
fn line_advance(buffer: &Buffer) -> f32 {
    buffer
        .layout_runs()
        .next()
        .and_then(|r| r.glyphs.last().map(|g| g.x + g.w))
        .filter(|a| a.is_finite())
        .unwrap_or(0.0)
}

/// A cell's character with its combining characters.
fn cell_text(c: &shellscape_core::ScreenCell, marks: &[String]) -> String {
    let mut s = String::from(c.ch);
    if let Some(m) = (c.flags.marks as usize)
        .checked_sub(1)
        .and_then(|i| marks.get(i))
    {
        // A joiner links to the next cell, which is drawn on its own.
        s.push_str(m.trim_end_matches('\u{200d}'));
    }
    s
}

/// Half of a flag emoji.
fn is_regional_indicator(c: char) -> bool {
    ('\u{1f1e6}'..='\u{1f1ff}').contains(&c)
}

impl SegmentPlan {
    /// The cache key, if this is a character drawn on its own.
    fn glyph(&self) -> Option<GlyphKey> {
        let [span] = self.spans.as_slice() else {
            return None;
        };
        self.centered.then(|| GlyphKey {
            text: span.text.clone(),
            bold: span.bold,
            italic: span.italic,
            cells: self.cells,
            room: self.room,
            emoji: self.emoji,
        })
    }
}

/// Split a row into grid-anchored segments (see [`Segment`]).
fn plan_row(cells: &[shellscape_core::ScreenCell], marks: &[String]) -> Vec<SegmentPlan> {
    let mut out: Vec<SegmentPlan> = Vec::new();
    let mut run: Option<SegmentPlan> = None;
    let flush = |run: &mut Option<SegmentPlan>, out: &mut Vec<SegmentPlan>| {
        if let Some(r) = run.take()
            && r.spans.iter().any(|s| s.text.chars().any(|c| c != ' '))
        {
            out.push(r);
        }
    };
    // Second half of a flag, drawn with the first.
    let mut skip = None;
    for (col, c) in cells.iter().enumerate() {
        if c.flags.wide_spacer || skip == Some(col) {
            continue;
        }
        let col = col as u16;
        if c.ch.is_ascii() && c.flags.marks == 0 {
            let r = run.get_or_insert_with(|| SegmentPlan {
                col,
                cells: 0,
                room: 0,
                emoji: false,
                centered: false,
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
            let next = cells.get(col as usize + 1);
            let mut wide = next.is_some_and(|n| n.flags.wide_spacer);
            let mut text = cell_text(c, marks);
            let mut emoji = (wide && !is_cjk(c.ch)) || text.contains('\u{fe0f}');
            if is_regional_indicator(c.ch)
                && let Some(n) = next.filter(|n| is_regional_indicator(n.ch))
            {
                text.push(n.ch);
                skip = Some(col as usize + 1);
                (wide, emoji) = (true, true);
            }
            let width = if wide { 2 } else { 1 };
            let blank = cells
                .get(col as usize + width as usize)
                .is_none_or(|n| n.ch == ' ' && n.bg == c.bg);
            out.push(SegmentPlan {
                col,
                cells: width,
                room: width + u16::from(blank),
                emoji,
                centered: true,
                spans: vec![SpanPlan {
                    text,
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

/// Split a row of one of the app's own pages into runs of naturally spaced
/// text. A run ends where the background changes or at two or more blanks,
/// so columns and buttons stay on the grid that mouse hits are tested
/// against. Text with one blank on either side is a button label: centered.
fn plan_ui_row(cells: &[shellscape_core::ScreenCell], marks: &[String]) -> Vec<SegmentPlan> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < cells.len() {
        let bg = cells[start].bg;
        let len = cells[start..].iter().take_while(|c| c.bg == bg).count();
        let area = &cells[start..start + len];
        let blank = |i: usize| {
            area.get(i)
                .is_none_or(|c| c.ch == ' ' && !c.flags.wide_spacer)
        };
        let mut i = 0;
        while i < len {
            if blank(i) {
                i += 1;
                continue;
            }
            let mut end = i;
            while end < len && !(blank(end) && blank(end + 1)) {
                end += 1;
            }
            // Only the area's last cell can be a lone trailing blank.
            let text_end = if blank(end - 1) { end - 1 } else { end };
            let centered = i == 1 && text_end + 1 == len;
            out.push(SegmentPlan {
                col: (start + i) as u16,
                cells: (text_end - i) as u16,
                room: (text_end - i) as u16,
                emoji: false,
                centered,
                spans: ui_spans(&area[i..text_end], marks),
            });
            i = end;
        }
        start += len;
    }
    out
}

/// Spans of equal style, with Chinese and other text apart (they use
/// different fonts).
fn ui_spans(cells: &[shellscape_core::ScreenCell], marks: &[String]) -> Vec<SpanPlan> {
    let mut spans: Vec<SpanPlan> = Vec::new();
    let mut last_cjk = false;
    for c in cells.iter().filter(|c| !c.flags.wide_spacer) {
        let cjk = is_cjk(c.ch);
        match spans.last_mut() {
            Some(sp)
                if cjk == last_cjk
                    && (sp.fg, sp.bold, sp.italic) == (c.fg, c.flags.bold, c.flags.italic) =>
            {
                sp.text.push_str(&cell_text(c, marks))
            }
            _ => spans.push(SpanPlan {
                text: cell_text(c, marks),
                fg: c.fg,
                bold: c.flags.bold,
                italic: c.flags.italic,
            }),
        }
        last_cjk = cjk;
    }
    spans
}

/// Width of the shaped text before byte `at` of a one-line buffer.
fn width_before(buffer: &Buffer, at: usize) -> f32 {
    buffer.layout_runs().next().map_or(0.0, |run| {
        run.glyphs
            .iter()
            .filter(|g| g.start < at)
            .fold(0.0, |w: f32, g| w.max(g.x + g.w))
    })
}

fn hash_row(cells: &[shellscape_core::ScreenCell], marks: &[String], ui_text: bool) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ui_text.hash(&mut h);
    for c in cells {
        c.ch.hash(&mut h);
        if c.flags.marks > 0 {
            marks.get(c.flags.marks as usize - 1).hash(&mut h);
        }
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

/// `a` blended over `b` with weight `t`.
/// Where a pane's images go, in physical pixels, clipped to its grid.
fn image_quads(pane: &PaneView, pad: f32, cw: f32, ch: f32) -> Vec<ImageQuad> {
    let snap = pane.snap;
    let (gx, gy) = (pane.rect.x + pad, pane.rect.y + pad);
    let clip = [
        gx.max(0.0) as u32,
        gy.max(0.0) as u32,
        (snap.cols as f32 * cw) as u32,
        (snap.rows as f32 * ch) as u32,
    ];
    snap.images
        .iter()
        .map(|p| {
            let (mut w, mut h) = (p.cols as f32 * cw, p.rows as f32 * ch);
            if p.keep_aspect && p.image.width > 0 && p.image.height > 0 {
                let s = (w / p.image.width as f32).min(h / p.image.height as f32);
                w = p.image.width as f32 * s;
                h = p.image.height as f32 * s;
            }
            ImageQuad {
                image: p.image.clone(),
                x: gx + p.col as f32 * cw,
                y: gy + p.row as f32 * ch,
                w,
                h,
                clip,
            }
        })
        .collect()
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let m = |x: u8, y: u8| (x as f32 * t + y as f32 * (1.0 - t)).round() as u8;
    Rgb::new(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b))
}

/// Cut `s` to `max` terminal cells, ending in "…" when shortened.
fn truncate(s: &str, max: usize) -> String {
    if s.width() <= max {
        return s.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if used + w + 1 > max {
            break;
        }
        used += w;
        out.push(c);
    }
    if max > 0 {
        out.push('…');
    }
    out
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
        let plan = plan_row(&row, &[]);
        let got: Vec<_> = plan
            .iter()
            .map(|p| {
                (
                    p.col,
                    p.cells,
                    p.centered,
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

    #[test]
    fn combining_characters_and_flags_are_shaped_together() {
        let mut e = cell('e', false);
        e.flags.marks = 1;
        let row = [
            cell('a', false),
            e,
            cell('🇨', false),
            cell('🇳', false),
            cell('①', false),
            cell('x', false),
            cell('①', false),
            cell(' ', false),
        ];
        let got: Vec<_> = plan_row(&row, &["\u{301}".to_owned()])
            .iter()
            .map(|p| (p.col, p.cells, p.room, p.emoji, p.spans[0].text.clone()))
            .collect();
        assert_eq!(
            got,
            vec![
                (0, 1, 0, false, "a".into()),
                (1, 1, 1, false, "e\u{301}".into()),
                (2, 2, 2, true, "🇨🇳".into()),
                // Next to a character it has one cell; before a blank, two.
                (4, 1, 1, false, "①".into()),
                (5, 1, 0, false, "x".into()),
                (6, 1, 2, false, "①".into()),
            ]
        );
    }

    #[test]
    fn truncated_text_never_exceeds_its_cells() {
        assert_eq!(truncate("中文标题", 8), "中文标题");
        assert_eq!(truncate("中文标题", 6), "中文…");
        assert_eq!(truncate("ab文e\u{301}x", 5), "ab文…");
        assert_eq!(truncate("中文", 0), "");
        for s in ["中文标题很长", "e\u{301}中e\u{301}中e\u{301}"] {
            for max in 0..9 {
                assert!(truncate(s, max).width() <= max);
            }
        }
    }

    #[test]
    fn cursor_covers_a_wide_character() {
        let mut snap = ScreenSnapshot {
            cols: 3,
            rows: 1,
            cells: vec![cell('中', false), cell(' ', true), cell('a', false)],
            ..Default::default()
        };
        assert_eq!(cursor_cells(&snap), 2);
        snap.cursor.col = 2;
        assert_eq!(cursor_cells(&snap), 1);
    }

    #[test]
    fn page_text_runs_keep_columns_and_center_buttons() {
        let mut row = Vec::new();
        let mut put = |text: &str, bg: u8| {
            for ch in text.chars() {
                let wide = is_cjk(ch);
                for spacer in [false, true].into_iter().take(1 + wide as usize) {
                    let mut c = cell(if spacer { ' ' } else { ch }, spacer);
                    c.bg = Rgb::new(bg, 0, 0);
                    row.push(c);
                }
            }
        };
        put("  设置 Esc  说明", 0);
        put(" 安装 ", 1);
        put("   ", 0);
        let got: Vec<_> = plan_ui_row(&row, &[])
            .iter()
            .map(|p| {
                let text: Vec<_> = p.spans.iter().map(|s| s.text.clone()).collect();
                (p.col, p.cells, p.centered, text.join("|"))
            })
            .collect();
        assert_eq!(
            got,
            vec![
                (2, 8, false, "设置| Esc".into()),
                (12, 4, false, "说明".into()),
                (17, 4, true, "安装".into()),
            ]
        );
    }
}
