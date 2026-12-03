//! GPU video tiles: planar YUV frames uploaded as three R8 textures and
//! converted to RGB (BT.709, video range) in a fragment shader. The shader
//! also rounds the picture's corners to match the tile's frame.

use std::collections::HashMap;
use std::sync::Arc;

use codec::YuvImage;
use eframe::egui;
use egui_wgpu::wgpu;

const SHADER: &str = r#"
struct Params {
    linearize: u32,
    dim: f32,
    // Tile size and corner radius in physical pixels.
    size: vec2<f32>,
    radius: f32,
};

@group(0) @binding(0) var tex_y: texture_2d<f32>;
@group(0) @binding(1) var tex_u: texture_2d<f32>;
@group(0) @binding(2) var tex_v: texture_2d<f32>;
@group(0) @binding(3) var samp: sampler;
@group(0) @binding(4) var<uniform> params: Params;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    let p = vec2<f32>(f32(i & 1u), f32(i >> 1u));
    var o: VOut;
    o.pos = vec4<f32>(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
    o.uv = p;
    return o;
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let y = (textureSample(tex_y, samp, in.uv).r - 16.0 / 255.0) * (255.0 / 219.0);
    let cb = (textureSample(tex_u, samp, in.uv).r - 128.0 / 255.0) * (255.0 / 224.0);
    let cr = (textureSample(tex_v, samp, in.uv).r - 128.0 / 255.0) * (255.0 / 224.0);
    var rgb = clamp(vec3<f32>(
        y + 1.5748 * cr,
        y - 0.1873 * cb - 0.4681 * cr,
        y + 1.8556 * cb,
    ), vec3<f32>(0.0), vec3<f32>(1.0)) * params.dim;
    if (params.linearize != 0u) {
        rgb = to_linear(rgb);
    }
    // Rounded corners: signed distance to a rounded rectangle, with a
    // one-pixel soft edge. Premultiplied alpha, like egui.
    let half = params.size * 0.5;
    let q = abs(in.uv * params.size - half) - (half - vec2<f32>(params.radius));
    let d = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - params.radius;
    let a = clamp(0.5 - d, 0.0, 1.0);
    return vec4<f32>(rgb * a, a);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    linearize: u32,
    dim: f32,
    size: [f32; 2],
    radius: f32,
    _pad: [u32; 3],
}

struct TileTextures {
    size: (usize, usize, usize, usize),
    /// Id of the picture the textures hold.
    picture: u64,
    y: wgpu::Texture,
    u: wgpu::Texture,
    v: wgpu::Texture,
    params: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

/// Shared GPU state, stored in egui-wgpu's callback resources.
pub struct VideoRenderer {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    linearize: bool,
    tiles: HashMap<usize, TileTextures>,
}

impl VideoRenderer {
    /// Create the renderer and register it with eframe's wgpu renderer.
    pub fn install(rs: &egui_wgpu::RenderState) {
        let device = &rs.device;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("yuv"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("yuv"),
            entries: &[
                tex_entry(0),
                tex_entry(1),
                tex_entry(2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("yuv"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("yuv"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: rs.target_format,
                    // The rounded corners are transparent.
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("yuv"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let r = VideoRenderer {
            pipeline,
            layout,
            sampler,
            linearize: rs.target_format.is_srgb(),
            tiles: HashMap::new(),
        };
        rs.renderer.write().callback_resources.insert(r);
    }

    /// Put the picture in the tile's textures, unless they hold it already.
    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, tile: usize, picture: &playback::Picture) {
        if self.tiles.get(&tile).is_some_and(|t| t.picture == picture.id) {
            return;
        }
        let img: &YuvImage = &picture.image;
        let size = (img.width, img.height, img.chroma_width, img.chroma_height);
        if self.tiles.get(&tile).map(|t| t.size) != Some(size) {
            let mk = |w: usize, h: usize| {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("yuv plane"),
                    size: wgpu::Extent3d { width: w as u32, height: h as u32, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::R8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                })
            };
            let (y, u, v) = (mk(size.0, size.1), mk(size.2, size.3), mk(size.2, size.3));
            let params = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("yuv params"),
                size: std::mem::size_of::<Params>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let view = |t: &wgpu::Texture| t.create_view(&Default::default());
            let (vy, vu, vv) = (view(&y), view(&u), view(&v));
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("yuv"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&vy) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&vu) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&vv) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    wgpu::BindGroupEntry { binding: 4, resource: params.as_entire_binding() },
                ],
            });
            self.tiles.insert(tile, TileTextures { size, picture: 0, y, u, v, params, bind_group });
        }
        let Some(t) = self.tiles.get_mut(&tile) else { return };
        t.picture = picture.id;
        let write = |tex: &wgpu::Texture, data: &[u8], w: usize, h: usize| {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w as u32), rows_per_image: Some(h as u32) },
                wgpu::Extent3d { width: w as u32, height: h as u32, depth_or_array_layers: 1 },
            );
        };
        write(&t.y, &img.y, size.0, size.1);
        write(&t.u, &img.u, size.2, size.3);
        write(&t.v, &img.v, size.2, size.3);
    }

    /// Per-frame settings: the tile's size changes while it zooms.
    fn set_params(&self, queue: &wgpu::Queue, tile: usize, dim: f32, size: [f32; 2], radius: f32) {
        if let Some(t) = self.tiles.get(&tile) {
            let p = Params { linearize: self.linearize as u32, dim, size, radius, _pad: [0; 3] };
            queue.write_buffer(&t.params, 0, bytemuck::bytes_of(&p));
        }
    }
}

/// Paint callback for one tile, given the picture to show every frame: it is
/// uploaded only when the tile's textures hold a different one. (Tracking
/// that here, not in the UI code, matters: a frame can be drawn without
/// reaching the GPU, when egui discards a pass or the GPU skips a frame, and
/// then this callback doesn't run.) `size` is the tile's size and `radius`
/// its corner radius, both in points.
pub struct TileCallback {
    pub tile: usize,
    pub picture: Arc<playback::Picture>,
    pub dim: f32,
    pub size: egui::Vec2,
    pub radius: f32,
}

impl egui_wgpu::CallbackTrait for TileCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        sd: &egui_wgpu::ScreenDescriptor,
        _enc: &mut wgpu::CommandEncoder,
        res: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(r) = res.get_mut::<VideoRenderer>() else { return Vec::new() };
        r.upload(device, queue, self.tile, &self.picture);
        let ppp = sd.pixels_per_point;
        r.set_params(queue, self.tile, self.dim, [self.size.x * ppp, self.size.y * ppp], self.radius * ppp);
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        res: &egui_wgpu::CallbackResources,
    ) {
        let Some(r) = res.get::<VideoRenderer>() else { return };
        let Some(t) = r.tiles.get(&self.tile) else { return };
        pass.set_pipeline(&r.pipeline);
        pass.set_bind_group(0, &t.bind_group, &[]);
        pass.draw(0..4, 0..1);
    }
}

/// Largest 16:9 rect centred in `outer`.
pub fn fit_16_9(outer: egui::Rect) -> egui::Rect {
    let aspect = 16.0 / 9.0;
    let (w, h) = (outer.width(), outer.height());
    let size = if w / h > aspect { egui::vec2(h * aspect, h) } else { egui::vec2(w, w / aspect) };
    egui::Rect::from_center_size(outer.center(), size)
}
