//! Inline images: one texture per decoded image (cached across frames by
//! image id), drawn as textured quads between the cell backgrounds and the
//! text, clipped to their pane.

use std::collections::HashMap;
use std::sync::Arc;

use shellscape_core::Image;
use wgpu::util::DeviceExt;

/// One image to draw this frame, in physical pixels.
pub struct ImageQuad {
    pub image: Arc<Image>,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Scissor: the pane's grid area (x, y, w, h).
    pub clip: [u32; 4],
}

const SHADER: &str = r#"
struct Screen { size: vec2<f32>, _pad: vec2<f32> };
@group(0) @binding(0) var<uniform> screen: Screen;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32, @location(0) rect: vec4<f32>) -> VOut {
    let corner = vec2<f32>(f32(vi & 1u), f32((vi >> 1u) & 1u));
    let px = rect.xy + corner * rect.zw;
    var o: VOut;
    o.pos = vec4<f32>(px.x / screen.size.x * 2.0 - 1.0, 1.0 - px.y / screen.size.y * 2.0, 0.0, 1.0);
    o.uv = corner;
    return o;
}

@fragment
fn fs(i: VOut) -> @location(0) vec4<f32> {
    return textureSample(tex, samp, i.uv);
}
"#;

struct Cached {
    bind_group: wgpu::BindGroup,
    /// Texture size in bytes.
    bytes: usize,
    /// Frame it was last drawn in.
    used: u64,
}

/// Unused textures are dropped after this many frames.
const KEEP_FRAMES: u64 = 600;
/// GPU memory kept for unused textures; the least recently drawn go first.
const KEEP_BYTES: usize = 256 * 1024 * 1024;

pub struct ImagePipeline {
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    screen_group: wgpu::BindGroup,
    tex_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    cache: HashMap<u64, Cached>,
    frame: u64,
    /// This frame: (image id, clip) per instance in `instances`.
    draws: Vec<(u64, [u32; 4])>,
    instances: Option<wgpu::Buffer>,
}

impl ImagePipeline {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("images"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("images-screen"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let screen_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let screen_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &screen_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("images"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&screen_layout), Some(&tex_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("images"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 16,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x4],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            uniform,
            screen_group,
            tex_layout,
            sampler,
            cache: HashMap::new(),
            frame: 0,
            draws: Vec::new(),
            instances: None,
        }
    }

    fn upload(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        img: &Image,
    ) -> (wgpu::BindGroup, usize) {
        let max = device.limits().max_texture_dimension_2d;
        let (w, h, rgba) = fit(img, max);
        let size = wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("image"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &rgba,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.tex_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        (group, rgba.len())
    }

    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        quads: &[ImageQuad],
    ) {
        self.frame += 1;
        self.draws.clear();
        let screen = [width as f32, height as f32, 0.0, 0.0];
        let bytes: Vec<u8> = screen.iter().flat_map(|f| f.to_ne_bytes()).collect();
        queue.write_buffer(&self.uniform, 0, &bytes);
        let mut data: Vec<f32> = Vec::with_capacity(quads.len() * 4);
        for q in quads {
            let img = &q.image;
            if img.width == 0 || img.height == 0 || q.clip[2] == 0 || q.clip[3] == 0 {
                continue;
            }
            if !self.cache.contains_key(&img.id) {
                let (bind_group, bytes) = self.upload(device, queue, img);
                self.cache.insert(
                    img.id,
                    Cached {
                        bind_group,
                        bytes,
                        used: 0,
                    },
                );
            }
            self.cache.get_mut(&img.id).unwrap().used = self.frame;
            data.extend([q.x, q.y, q.w, q.h]);
            self.draws.push((img.id, q.clip));
        }
        let frame = self.frame;
        self.cache
            .retain(|_, c| frame.saturating_sub(c.used) < KEEP_FRAMES);
        let mut idle: Vec<(u64, u64, usize)> = self
            .cache
            .iter()
            .filter(|(_, c)| c.used != frame)
            .map(|(id, c)| (c.used, *id, c.bytes))
            .collect();
        let mut over = idle
            .iter()
            .map(|e| e.2)
            .sum::<usize>()
            .saturating_sub(KEEP_BYTES);
        idle.sort_unstable();
        for (_, id, bytes) in idle {
            if over == 0 {
                break;
            }
            self.cache.remove(&id);
            over = over.saturating_sub(bytes);
        }
        self.instances = (!data.is_empty()).then(|| {
            let bytes: Vec<u8> = data.iter().flat_map(|f| f.to_ne_bytes()).collect();
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("images-instances"),
                contents: &bytes,
                usage: wgpu::BufferUsages::VERTEX,
            })
        });
    }

    /// Draw this frame's images. `size` is the render target's size, to
    /// restore the scissor afterwards.
    pub fn render(&self, pass: &mut wgpu::RenderPass<'_>, size: (u32, u32)) {
        let Some(buf) = &self.instances else { return };
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.screen_group, &[]);
        pass.set_vertex_buffer(0, buf.slice(..));
        for (i, (id, clip)) in self.draws.iter().enumerate() {
            let Some(c) = self.cache.get(id) else {
                continue;
            };
            let x = clip[0].min(size.0);
            let y = clip[1].min(size.1);
            let w = clip[2].min(size.0 - x);
            let h = clip[3].min(size.1 - y);
            if w == 0 || h == 0 {
                continue;
            }
            pass.set_scissor_rect(x, y, w, h);
            pass.set_bind_group(1, &c.bind_group, &[]);
            pass.draw(0..4, i as u32..i as u32 + 1);
        }
        pass.set_scissor_rect(0, 0, size.0, size.1);
    }
}

/// The image's pixels, shrunk (nearest neighbour) if a side is over the
/// GPU's texture limit.
fn fit(img: &Image, max: u32) -> (u32, u32, std::borrow::Cow<'_, [u8]>) {
    let (w, h) = (img.width, img.height);
    if w <= max && h <= max {
        return (w, h, std::borrow::Cow::Borrowed(&img.rgba));
    }
    let s = (max as f64 / w as f64).min(max as f64 / h as f64);
    let (nw, nh) = (
        ((w as f64 * s) as u32).max(1),
        ((h as f64 * s) as u32).max(1),
    );
    let mut out = Vec::with_capacity((nw * nh * 4) as usize);
    for y in 0..nh {
        let sy = (y as u64 * h as u64 / nh as u64) as usize;
        for x in 0..nw {
            let sx = (x as u64 * w as u64 / nw as u64) as usize;
            let i = (sy * w as usize + sx) * 4;
            out.extend_from_slice(&img.rgba[i..i + 4]);
        }
    }
    (nw, nh, std::borrow::Cow::Owned(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_images_are_shrunk_to_the_limit() {
        let img = Image {
            id: 1,
            width: 10,
            height: 4,
            rgba: (0..40u32).flat_map(|i| [i as u8, 0, 0, 255]).collect(),
        };
        let (w, h, px) = fit(&img, 5);
        assert_eq!((w, h, px.len()), (5, 2, 40));
        assert_eq!(px[4], 2, "every other source pixel");
        let (w, _, px) = fit(&img, 10);
        assert!(matches!(px, std::borrow::Cow::Borrowed(_)) && w == 10);
    }
}
