//! The 3D preview's renderer: solids lit by a show's lights, on the same wgpu device setup, layer handling and
//! latest-frame mailbox as the 2D preview. A child of `renderer` so it can share those without widening vanilla's API.
//!
//! [`Renderer3d`] draws; [`Live3d`] runs one on a thread of its own, parked while nothing changes. A frame is at most
//! five draw calls (sky, surfaces, room models, props' dots, bulbs) however many lights there are. See `studio/PREVIEW-3D-DESIGN.md`.

use super::*;
use crate::mailbox::{Mailbox, MailboxReader};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle, Thread};

#[path = "studio_scene3d_build.rs"]
mod build;
pub use build::{add, cross, dot, face, length, normalize, scale, sub, Beam, Dot, Layout, Light, Mesh, Model, Placed, Shape, Solid, Vec3, MAX_LIGHTS, MAX_LIGHTS_PER_CORNER, MAX_LIGHTS_PER_SURFACE};
use build::{GpuLight, Link, Occluder, Share, Surface, Vertex};

const SAMPLES: u32 = 4;
const NEAR: f32 = 0.05;
const FAR: f32 = 2000.0;
const EXPOSURE: f32 = 1.1;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Where the picture is taken from. `target` is what's in the middle.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Camera {
    pub eye: Vec3,
    pub target: Vec3,
    /// Top to bottom, in degrees.
    pub field_of_view: f32,
}

impl Default for Camera {
    fn default() -> Camera {
        Camera { eye: [0.0, 1.6, 5.0], target: [0.0, 1.2, 0.0], field_of_view: 50.0 }
    }
}

impl Camera {
    /// Forward, right and up. Looking straight up or down keeps a right that points somewhere.
    pub fn basis(&self) -> (Vec3, Vec3, Vec3) {
        let forward = normalize(sub(self.target, self.eye));
        let side = cross(forward, [0.0, 1.0, 0.0]);
        let right = if length(side) < 1e-4 { [1.0, 0.0, 0.0] } else { normalize(side) };
        (forward, right, cross(right, forward))
    }

    fn half_tan(&self) -> f32 {
        (self.field_of_view.clamp(5.0, 150.0).to_radians() / 2.0).tan()
    }

    /// Where a world point lands, in pixels from the top left, or None behind the camera.
    pub fn project(&self, p: Vec3, width: f32, height: f32) -> Option<[f32; 2]> {
        let (forward, right, up) = self.basis();
        let d = sub(p, self.eye);
        let depth = dot(d, forward);
        if depth < NEAR {
            return None;
        }
        let unit = height / 2.0 / (depth * self.half_tan());
        Some([width / 2.0 + dot(d, right) * unit, height / 2.0 - dot(d, up) * unit])
    }
}

/// Must match `Scene` in studio_scene3d.wgsl.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct SceneUniform {
    view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
    right: [f32; 4],
    up: [f32; 4],
    forward: [f32; 4],
    ambient: f32,
    exposure: f32,
    pad: [f32; 2],
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct LightColor {
    linear: [f32; 4],
    encoded: [f32; 4],
}

fn to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

/// An sRGB colour as light or paint, for [`Solid::color`].
pub fn linear_rgb(rgb: [u8; 3]) -> Vec3 {
    rgb.map(|c| to_linear(f32::from(c) / 255.0))
}

/// Light as an sRGB colour, the other way round from [`linear_rgb`].
pub fn encoded_rgb(light: Vec3) -> [u8; 3] {
    light.map(|v| ((if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }) * 255.0).round().clamp(0.0, 255.0) as u8)
}

/// The same colour the 2D preview draws: straight alpha over black.
fn light_color(color: u32) -> LightColor {
    let [r, g, b, a] = color.to_le_bytes().map(|c| f32::from(c) / 255.0);
    let encoded = [r * a, g * a, b * a];
    let linear = encoded.map(to_linear);
    LightColor { linear: [linear[0], linear[1], linear[2], a], encoded: [encoded[0], encoded[1], encoded[2], a] }
}

struct Attachments {
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
}

/// The GPU's copy of a [`Model`].
struct Loaded {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
    /// Room models'.
    mesh_vertices: wgpu::Buffer,
    mesh_indices: wgpu::Buffer,
    mesh_index_count: u32,
    colors: wgpu::Buffer,
    light_count: u32,
    /// After the lights, in the same buffers.
    dot_count: u32,
    bindings: wgpu::BindGroup,
}

pub struct Renderer3d {
    adapter_name: String,
    device: wgpu::Device,
    queue: wgpu::Queue,
    target: Target,
    width: u32,
    height: u32,
    max_texture_size: u32,
    attachments: Option<Attachments>,
    layout: wgpu::BindGroupLayout,
    surface_pipeline: wgpu::RenderPipeline,
    mesh_pipeline: wgpu::RenderPipeline,
    bulb_pipeline: wgpu::RenderPipeline,
    dot_pipeline: wgpu::RenderPipeline,
    sky_pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    loaded: Loaded,
    ambient: f32,
    night_sky: bool,
    camera: Camera,
    colors: Vec<u32>,
    colors_dirty: bool,
    dirty: bool,
    errors: Arc<Mutex<Option<RenderError>>>,
}

fn storage_buffer<T: Pod>(device: &wgpu::Device, queue: &wgpu::Queue, label: &str, items: &[T], usage: wgpu::BufferUsages) -> wgpu::Buffer {
    // A binding can't be empty, so an empty scene still gets room for one.
    let size = (size_of_val(items).max(size_of::<T>()).max(16) as u64).next_multiple_of(16);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage: usage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    if !items.is_empty() {
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(items));
    }
    buffer
}

impl Loaded {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue, layout: &wgpu::BindGroupLayout, uniform: &wgpu::Buffer, model: &Model) -> Loaded {
        const STORAGE: wgpu::BufferUsages = wgpu::BufferUsages::STORAGE;
        let dark = vec![LightColor::zeroed(); model.lights.len() + model.dots.len()];
        let colors = storage_buffer(device, queue, "3d light colors", &dark, STORAGE);
        let lights = storage_buffer::<GpuLight>(device, queue, "3d lights", &[&model.lights[..], &model.dots].concat(), STORAGE);
        let surfaces = storage_buffer::<Surface>(device, queue, "3d surfaces", &model.surfaces, STORAGE);
        let links = storage_buffer::<Link>(device, queue, "3d links", &model.links, STORAGE);
        let blockers = storage_buffer::<u32>(device, queue, "3d blockers", &model.blockers, STORAGE);
        let occluders = storage_buffer::<Occluder>(device, queue, "3d occluders", &model.occluders, STORAGE);
        let shares = storage_buffer::<Share>(device, queue, "3d mesh light", &model.shares, STORAGE);
        let buffers = [uniform, &lights, &colors, &surfaces, &links, &blockers, &occluders, &shares];
        let entries: Vec<wgpu::BindGroupEntry> =
            buffers.iter().enumerate().map(|(i, b)| wgpu::BindGroupEntry { binding: i as u32, resource: b.as_entire_binding() }).collect();
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("3d scene"), layout, entries: &entries });
        Loaded {
            vertices: storage_buffer::<Vertex>(device, queue, "3d vertices", &model.vertices, wgpu::BufferUsages::VERTEX),
            indices: storage_buffer::<u32>(device, queue, "3d indices", &model.indices, wgpu::BufferUsages::INDEX),
            index_count: model.indices.len() as u32,
            mesh_vertices: storage_buffer::<Vertex>(device, queue, "3d mesh vertices", &model.mesh_vertices, wgpu::BufferUsages::VERTEX),
            mesh_indices: storage_buffer::<u32>(device, queue, "3d mesh indices", &model.mesh_indices, wgpu::BufferUsages::INDEX),
            mesh_index_count: model.mesh_indices.len() as u32,
            light_count: model.lights.len() as u32,
            dot_count: model.dots.len() as u32,
            colors,
            bindings,
        }
    }
}

impl Renderer3d {
    /// Draws into a `CAMetalLayer`. Sizes are physical pixels.
    ///
    /// # Safety
    /// As for [`Renderer::for_layer`]. `readable` copies each drawable for [`read_pixels`](Self::read_pixels), for tests.
    pub unsafe fn for_layer(metal_layer: *mut c_void, width_px: u32, height_px: u32, readable: bool) -> Result<Renderer3d, RenderError> {
        if metal_layer.is_null() {
            return Err(RenderError::NullLayer);
        }
        // SAFETY: the caller promises a live object.
        if !unsafe { objc::is_metal_layer(metal_layer) } {
            return Err(RenderError::NotAMetalLayer);
        }
        let instance = new_instance();
        // SAFETY: checked above to be a CAMetalLayer, and the surface retains it.
        let surface = unsafe { instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(metal_layer)) }
            .map_err(|error| RenderError::Surface(error.to_string()))?;
        let gpu = request_gpu(&instance, Some(&surface))?;
        let extra = if readable { wgpu::TextureUsages::COPY_SRC } else { wgpu::TextureUsages::empty() };
        let target = Target::Layer(Box::new(LayerTarget {
            surface,
            layer: LayerPtr(metal_layer),
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | extra,
            needs_configure: true,
            transparent: false,
            capture: None,
        }));
        Ok(Self::assemble_3d(gpu, target, width_px, height_px))
    }

    /// Draws offscreen, for inspection pictures and tests.
    pub fn headless(width: u32, height: u32) -> Result<Renderer3d, RenderError> {
        let gpu = request_gpu(&new_instance(), None)?;
        Ok(Self::assemble_3d(gpu, Target::Offscreen(None), width, height))
    }

    fn assemble_3d((adapter, device, queue): (wgpu::Adapter, wgpu::Device, wgpu::Queue), target: Target, width: u32, height: u32) -> Renderer3d {
        let errors = Arc::new(Mutex::new(None));
        let sink = errors.clone();
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            sink.lock().get_or_insert_with(|| RenderError::Gpu(error.to_string()));
        }));
        let sink = errors.clone();
        device.set_device_lost_callback(move |reason, message| {
            if reason != wgpu::DeviceLostReason::Destroyed {
                sink.lock().get_or_insert_with(|| RenderError::Gpu(format!("device lost: {message}")));
            }
        });

        let entries: Vec<wgpu::BindGroupLayoutEntry> = (0..8)
            .map(|binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: if binding == 0 { wgpu::BufferBindingType::Uniform } else { wgpu::BufferBindingType::Storage { read_only: true } },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            })
            .collect();
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("3d scene"), entries: &entries });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("3d scene"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::include_wgsl!("studio_scene3d.wgsl"));
        let pipeline = |label, vertex, fragment, buffers: &[Option<wgpu::VertexBufferLayout>], topology, writes_depth, compare, blend, cull_mode| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState { module: &shader, entry_point: Some(vertex), compilation_options: Default::default(), buffers },
                primitive: wgpu::PrimitiveState { topology, cull_mode, ..Default::default() },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(writes_depth),
                    depth_compare: Some(compare),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState { count: SAMPLES, ..Default::default() },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format: TARGET_FORMAT, blend, write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        use wgpu::{CompareFunction, PrimitiveTopology};
        let vertex_layout = Some(wgpu::VertexBufferLayout {
            array_stride: size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x3, 3 => Uint32, 4 => Float32x2],
        });
        // Back faces aren't drawn, which is what lets the camera see into a room from outside: a room only has inside faces.
        let surface_pipeline =
            pipeline("3d surfaces", "surface_vs", "surface_fs", &[vertex_layout.clone()], PrimitiveTopology::TriangleList, true, CompareFunction::Less, None, Some(wgpu::Face::Back));
        // A scan of a room is a shell facing in, so the same goes for it.
        let mesh_pipeline =
            pipeline("3d meshes", "mesh_vs", "mesh_fs", &[vertex_layout], PrimitiveTopology::TriangleList, true, CompareFunction::Less, None, Some(wgpu::Face::Back));
        let bulbs = |label, writes_depth| {
            let blend = Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
            pipeline(label, "bulb_vs", "bulb_fs", &[], PrimitiveTopology::TriangleStrip, writes_depth, CompareFunction::LessEqual, blend, None)
        };
        let bulb_pipeline = bulbs("3d bulbs", false);
        // So a prop in front of another covers it, whichever is drawn first.
        let dot_pipeline = bulbs("3d dots", true);
        let sky_pipeline = pipeline("3d sky", "sky_vs", "sky_fs", &[], PrimitiveTopology::TriangleList, false, CompareFunction::Always, None, None);
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("3d view"),
            size: size_of::<SceneUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let loaded = Loaded::new(&device, &queue, &layout, &uniform, &Model::default());
        let mut renderer = Renderer3d {
            adapter_name: adapter.get_info().name,
            max_texture_size: device.limits().max_texture_dimension_2d,
            device,
            queue,
            target,
            width: 0,
            height: 0,
            attachments: None,
            layout,
            surface_pipeline,
            mesh_pipeline,
            bulb_pipeline,
            dot_pipeline,
            sky_pipeline,
            uniform,
            loaded,
            ambient: 0.0,
            night_sky: false,
            camera: Camera::default(),
            colors: Vec::new(),
            colors_dirty: false,
            dirty: true,
            errors,
        };
        renderer.resize(width, height);
        renderer
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    pub fn resize(&mut self, width_px: u32, height_px: u32) {
        let (width, height) = (width_px.min(self.max_texture_size), height_px.min(self.max_texture_size));
        if (width, height) == (self.width, self.height) {
            return;
        }
        (self.width, self.height) = (width, height);
        self.dirty = true;
        let area = width > 0 && height > 0;
        let texture = |label, format, sample_count, usage| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        const DRAWN: wgpu::TextureUsages = wgpu::TextureUsages::RENDER_ATTACHMENT;
        self.attachments = area.then(|| Attachments {
            color: texture("3d samples", TARGET_FORMAT, SAMPLES, DRAWN).create_view(&Default::default()),
            depth: texture("3d depth", DEPTH_FORMAT, SAMPLES, DRAWN).create_view(&Default::default()),
        });
        match &mut self.target {
            Target::Offscreen(offscreen) => {
                *offscreen = area.then(|| {
                    let texture = texture("3d offscreen", TARGET_FORMAT, 1, DRAWN | wgpu::TextureUsages::COPY_SRC);
                    Offscreen { view: texture.create_view(&Default::default()), texture }
                });
            }
            Target::Layer(layer) => layer.needs_configure = true,
        }
    }

    /// Replaces the scene. Its lights keep the colours given by position in the list, so an edit during playback doesn't blink.
    pub fn set_model(&mut self, model: &Model) {
        self.loaded = Loaded::new(&self.device, &self.queue, &self.layout, &self.uniform, model);
        (self.ambient, self.night_sky) = (model.ambient, model.night_sky);
        self.colors.resize(model.lights.len() + model.dots.len(), 0);
        self.colors_dirty = true;
        self.dirty = true;
    }

    /// The room's own light, 0 to 1, until the next model says otherwise.
    pub fn set_ambient(&mut self, ambient: f32) {
        if ambient.is_finite() && ambient != self.ambient {
            self.ambient = ambient.clamp(0.0, 1.0);
            self.dirty = true;
        }
    }

    pub fn set_camera(&mut self, camera: Camera) {
        if camera != self.camera && camera.eye.iter().chain(&camera.target).all(|v| v.is_finite()) && camera.field_of_view.is_finite() {
            self.camera = camera;
            self.dirty = true;
        }
    }

    /// Every light's colour and then every dot's, in the 2D preview's format: [`rgba`](crate::rgba), straight alpha. Missing ones are off.
    pub fn set_light_colors(&mut self, colors: &[u32]) {
        for (i, held) in self.colors.iter_mut().enumerate() {
            let new = colors.get(i).copied().unwrap_or(0);
            if *held != new {
                *held = new;
                self.colors_dirty = true;
            }
        }
    }

    fn needs_render(&self) -> bool {
        self.dirty || self.colors_dirty
    }

    pub fn render(&mut self) -> Result<FrameStats, RenderError> {
        let _pool = AutoreleasePool::new();
        let (cpu, wall) = (thread_cpu_time(), Instant::now());
        let mut stats = match self.acquire()? {
            Acquired::Frame(frame) => self.draw(frame),
            Acquired::Skipped(reason) => FrameStats { skipped: Some(reason), ..Default::default() },
        };
        stats.cpu_time = thread_cpu_time().saturating_sub(cpu);
        stats.wall_time = wall.elapsed();
        self.errors.lock().take().map_or(Ok(stats), Err)
    }

    fn acquire(&mut self) -> Result<Acquired, RenderError> {
        if self.width == 0 || self.height == 0 {
            return Ok(Acquired::Skipped(FrameSkip::ZeroSize));
        }
        let layer = match &mut self.target {
            Target::Offscreen(None) => return Ok(Acquired::Skipped(FrameSkip::ZeroSize)),
            Target::Offscreen(Some(offscreen)) => {
                return Ok(Acquired::Frame(Frame { view: offscreen.view.clone(), texture: offscreen.texture.clone(), drawable: None }));
            }
            Target::Layer(layer) => layer,
        };
        if layer.needs_configure {
            layer.configure(&self.device, self.width, self.height);
        }
        let mut status = layer.surface.get_current_texture();
        if matches!(status, wgpu::CurrentSurfaceTexture::Outdated) {
            layer.configure(&self.device, self.width, self.height);
            status = layer.surface.get_current_texture();
        }
        match status {
            wgpu::CurrentSurfaceTexture::Success(drawable) | wgpu::CurrentSurfaceTexture::Suboptimal(drawable) => {
                let texture = drawable.texture.clone();
                Ok(Acquired::Frame(Frame { view: texture.create_view(&Default::default()), texture, drawable: Some(drawable) }))
            }
            wgpu::CurrentSurfaceTexture::Occluded => Ok(Acquired::Skipped(FrameSkip::Occluded)),
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Outdated => Ok(Acquired::Skipped(FrameSkip::Timeout)),
            wgpu::CurrentSurfaceTexture::Lost => Err(RenderError::Surface("the surface was lost".to_string())),
            wgpu::CurrentSurfaceTexture::Validation => {
                Err(self.errors.lock().take().unwrap_or_else(|| RenderError::Surface("the surface reported a validation error".to_string())))
            }
        }
    }

    fn uniform(&self) -> SceneUniform {
        let (f, r, u) = self.camera.basis();
        let tan = self.camera.half_tan();
        let aspect = self.width as f32 / self.height.max(1) as f32;
        let e = self.camera.eye;
        let (sx, sy) = (1.0 / (tan * aspect), 1.0 / tan);
        let (a, b) = (FAR / (FAR - NEAR), -FAR * NEAR / (FAR - NEAR));
        // Rows of projection times view; w is the distance along `forward`.
        let rows = [
            [r[0] * sx, r[1] * sx, r[2] * sx, -dot(r, e) * sx],
            [u[0] * sy, u[1] * sy, u[2] * sy, -dot(u, e) * sy],
            [f[0] * a, f[1] * a, f[2] * a, -dot(f, e) * a + b],
            [f[0], f[1], f[2], -dot(f, e)],
        ];
        SceneUniform {
            view_proj: std::array::from_fn(|column| std::array::from_fn(|row| rows[row][column])),
            eye: [e[0], e[1], e[2], 2.0 * tan / self.height.max(1) as f32],
            right: [r[0], r[1], r[2], tan * aspect],
            up: [u[0], u[1], u[2], tan],
            forward: [f[0], f[1], f[2], if self.night_sky { 1.0 } else { 0.0 }],
            // Eased, so the low end of the control is where the detail is.
            ambient: self.ambient * self.ambient,
            exposure: EXPOSURE,
            pad: [0.0; 2],
        }
    }

    fn draw(&mut self, frame: Frame) -> FrameStats {
        let mut uploaded = 0;
        if self.colors_dirty {
            let colors: Vec<LightColor> = self.colors.iter().map(|c| light_color(*c)).collect();
            if !colors.is_empty() {
                self.queue.write_buffer(&self.loaded.colors, 0, bytemuck::cast_slice(&colors));
            }
            uploaded = colors.len() as u32;
        }
        self.queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&self.uniform()));
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut draw_calls = 1;
        if let Some(attachments) = &self.attachments {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("3d preview"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &attachments.color,
                    depth_slice: None,
                    resolve_target: Some(&frame.view),
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Discard },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &attachments.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.loaded.bindings, &[]);
            pass.set_pipeline(&self.sky_pipeline);
            pass.draw(0..3, 0..1);
            if self.loaded.index_count > 0 {
                pass.set_pipeline(&self.surface_pipeline);
                pass.set_vertex_buffer(0, self.loaded.vertices.slice(..));
                pass.set_index_buffer(self.loaded.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..self.loaded.index_count, 0, 0..1);
                draw_calls += 1;
            }
            if self.loaded.mesh_index_count > 0 {
                pass.set_pipeline(&self.mesh_pipeline);
                pass.set_vertex_buffer(0, self.loaded.mesh_vertices.slice(..));
                pass.set_index_buffer(self.loaded.mesh_indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..self.loaded.mesh_index_count, 0, 0..1);
                draw_calls += 1;
            }
            if self.loaded.dot_count > 0 {
                pass.set_pipeline(&self.dot_pipeline);
                pass.draw(0..4, self.loaded.light_count..self.loaded.light_count + self.loaded.dot_count);
                draw_calls += 1;
            }
            if self.loaded.light_count > 0 {
                pass.set_pipeline(&self.bulb_pipeline);
                pass.draw(0..4, 0..self.loaded.light_count);
                draw_calls += 1;
            }
        }
        if let Target::Layer(layer) = &mut self.target {
            if layer.usage.contains(wgpu::TextureUsages::COPY_SRC) {
                layer.capture_frame(&self.device, &mut encoder, &frame.texture, self.width, self.height);
            }
        }
        self.queue.submit([encoder.finish()]);
        if let Some(drawable) = frame.drawable {
            self.queue.present(drawable);
        }
        self.dirty = false;
        self.colors_dirty = false;
        FrameStats { draw_calls, lights_drawn: self.loaded.light_count + self.loaded.dot_count, lights_uploaded: uploaded, ..Default::default() }
    }

    /// The last frame as RGBA, top row first. Waits for the GPU. Empty for a layer that isn't readable.
    pub fn read_pixels(&self) -> Vec<u8> {
        let (buffer, width, height, own) = match &self.target {
            Target::Offscreen(None) => return Vec::new(),
            Target::Offscreen(Some(offscreen)) => {
                let (padded, size) = readback_layout(self.width, self.height);
                let buffer = readback_buffer(&self.device, size);
                let mut encoder = self.device.create_command_encoder(&Default::default());
                copy_to_readback(&mut encoder, &offscreen.texture, &buffer, padded, self.width, self.height);
                self.queue.submit([encoder.finish()]);
                (buffer, self.width, self.height, true)
            }
            Target::Layer(layer) => match &layer.capture {
                Some(capture) if capture.has_frame => (capture.buffer.clone(), capture.width, capture.height, false),
                _ => return Vec::new(),
            },
        };
        let (padded, _) = readback_layout(width, height);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        if !self.wait_for_gpu() {
            return Vec::new();
        }
        let mut pixels = Vec::with_capacity((width * height * BYTES_PER_PIXEL) as usize);
        if let Ok(mapped) = buffer.slice(..).get_mapped_range() {
            for row in mapped.chunks_exact(padded as usize).take(height as usize) {
                pixels.extend_from_slice(&row[..(width * BYTES_PER_PIXEL) as usize]);
            }
        }
        if !own {
            buffer.unmap();
        }
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2); // The target is BGRA.
        }
        pixels
    }

    /// Blocks until the GPU has finished everything submitted. False if it didn't in time.
    pub fn wait_for_gpu(&self) -> bool {
        self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: Some(GPU_WAIT_LIMIT) }).is_ok()
    }
}

enum Command {
    Model(Arc<Model>),
    Camera(Camera),
    Ambient(f32),
    Resize(u32, u32),
    Redraw,
    ReadPixels(Sender<Vec<u8>>),
    Quit,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Live3dStats {
    pub frames_rendered: u64,
    pub last_frame_cpu: Duration,
    pub last_error: Option<String>,
}

#[derive(Default)]
struct LiveShared {
    frames: AtomicU64,
    cpu_nanos: AtomicU64,
    error: Mutex<Option<String>>,
}

/// A [`Renderer3d`] on its own thread. Every method but [`read_pixels`](Self::read_pixels) returns at once, whatever the
/// GPU is doing, so neither playback nor the window ever waits for it.
pub struct Live3d {
    commands: Sender<Command>,
    mailbox: Arc<Mailbox>,
    shared: Arc<LiveShared>,
    waker: Thread,
    thread: Option<JoinHandle<()>>,
}

impl Live3d {
    pub fn new(renderer: Renderer3d) -> Result<Live3d, RenderError> {
        let (commands, receiver) = mpsc::channel();
        let (mailbox, reader) = Mailbox::new();
        let shared = Arc::new(LiveShared::default());
        let thread = {
            let shared = shared.clone();
            thread::Builder::new()
                .name("vixen-render-3d".to_string())
                .spawn(move || run_live(renderer, receiver, reader, shared))
                .map_err(|error| RenderError::Thread(error.to_string()))?
        };
        Ok(Live3d { commands, mailbox, shared, waker: thread.thread().clone(), thread: Some(thread) })
    }

    /// Makes `colors` the newest frame, replacing one the thread hasn't drawn yet. Never blocks.
    pub fn publish_colors(&self, colors: &[u32]) {
        self.mailbox.publish(colors);
        self.waker.unpark();
    }
    pub fn set_model(&self, model: Arc<Model>) {
        self.send(Command::Model(model));
    }
    pub fn set_camera(&self, camera: Camera) {
        self.send(Command::Camera(camera));
    }
    pub fn set_ambient(&self, ambient: f32) {
        self.send(Command::Ambient(ambient));
    }
    pub fn resize(&self, width_px: u32, height_px: u32) {
        self.send(Command::Resize(width_px, height_px));
    }
    pub fn request_redraw(&self) {
        self.send(Command::Redraw);
    }

    /// Everything so far, drawn and read back. Waits, so it's for tests.
    pub fn read_pixels(&self) -> Vec<u8> {
        let (reply, pixels) = mpsc::channel();
        self.send(Command::ReadPixels(reply));
        pixels.recv().unwrap_or_default()
    }

    pub fn stats(&self) -> Live3dStats {
        Live3dStats {
            frames_rendered: self.shared.frames.load(Ordering::Relaxed),
            last_frame_cpu: Duration::from_nanos(self.shared.cpu_nanos.load(Ordering::Relaxed)),
            last_error: self.shared.error.lock().clone(),
        }
    }

    fn send(&self, command: Command) {
        let _ = self.commands.send(command);
        self.waker.unpark();
    }
}

impl Drop for Live3d {
    fn drop(&mut self) {
        self.send(Command::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run_live(mut renderer: Renderer3d, receiver: Receiver<Command>, mut colors: MailboxReader, shared: Arc<LiveShared>) {
    // One class under the 2D preview, the interface and audio, all of which go first when the machine is busy.
    // SAFETY: only affects the calling thread.
    unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INITIATED, 0) };
    let mut retry_at: Option<Instant> = None;
    let mut newest: Vec<u32> = Vec::new();
    loop {
        let pool = AutoreleasePool::new();
        let mut readers = Vec::new();
        loop {
            match receiver.try_recv() {
                Ok(Command::Quit) | Err(TryRecvError::Disconnected) => return,
                Ok(Command::Model(model)) => {
                    renderer.set_model(&model);
                    renderer.set_light_colors(&newest);
                }
                Ok(Command::Camera(camera)) => renderer.set_camera(camera),
                Ok(Command::Ambient(ambient)) => renderer.set_ambient(ambient),
                Ok(Command::Resize(w, h)) => renderer.resize(w, h),
                Ok(Command::Redraw) => renderer.dirty = true,
                Ok(Command::ReadPixels(reply)) => readers.push(reply),
                Err(TryRecvError::Empty) => break,
            }
        }
        if let Some(frame) = colors.take() {
            newest.clear();
            newest.extend_from_slice(frame);
            renderer.set_light_colors(&newest);
        }
        if let Some(at) = retry_at {
            let now = Instant::now();
            if now < at && readers.is_empty() {
                thread::park_timeout(at - now);
                continue;
            }
            retry_at = None;
        }
        if renderer.needs_render() {
            match renderer.render() {
                Ok(FrameStats { skipped: None, cpu_time, .. }) => {
                    shared.cpu_nanos.store(cpu_time.as_nanos() as u64, Ordering::Relaxed);
                    shared.frames.fetch_add(1, Ordering::Relaxed);
                }
                // A resize wakes the thread.
                Ok(FrameStats { skipped: Some(FrameSkip::ZeroSize), .. }) => {}
                Ok(_) => retry_at = Some(Instant::now() + Duration::from_millis(100)),
                Err(error) => {
                    *shared.error.lock() = Some(error.to_string());
                    retry_at = Some(Instant::now() + Duration::from_secs(1));
                }
            }
        }
        for reply in readers {
            let _ = reply.send(renderer.read_pixels());
        }
        drop(pool);
        if retry_at.is_none() {
            thread::park();
        }
    }
}
