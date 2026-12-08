//! wgpu rendering: one opaque, textureless pipeline shared by the offline
//! readback smoke test and the optional interactive window.
//!
//! The pipeline draws [`Mesh`] geometry with a single view-projection uniform,
//! back-face culling, and a depth buffer. Nothing here knows about windows,
//! event loops, or file output: [`render_offscreen`] renders into a texture and
//! hands the pixels back, and [`Renderer::draw`] draws into whatever view a
//! caller supplies.

use anyhow::{Context, Result, bail};
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt as _;

use crate::mesh::{Mesh, Vertex};

/// Color format used for offline renders and as the preferred surface format.
pub const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// Depth format; every target must supply a matching depth attachment.
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Clear color: a dark blue that no scene color can be mistaken for.
pub const CLEAR_COLOR: wgpu::Color = wgpu::Color {
    r: 0.035,
    g: 0.05,
    b: 0.09,
    a: 1.0,
};

/// Backends this build restricts its instance to: exactly one, chosen by OS.
///
/// The three desktop backends are all compiled in (see `Cargo.toml`), so the
/// same source builds on macOS, Linux and Windows, but a machine never picks a
/// different API than the one this platform is tested with: Metal on macOS,
/// Direct3D 12 on Windows, Vulkan everywhere else.
pub const BACKENDS: wgpu::Backends = if cfg!(target_os = "macos") {
    wgpu::Backends::METAL
} else if cfg!(windows) {
    wgpu::Backends::DX12
} else {
    wgpu::Backends::VULKAN
};

const SHADER: &str = include_str!("shaders/chunk.wgsl");

/// Name of [`BACKENDS`] exactly as wgpu's `Backend` debug prints it (`Metal`,
/// `Vulkan`, `Dx12`), for diagnostics and tests that must not hard-code one OS.
pub const fn primary_backend_name() -> &'static str {
    if BACKENDS.contains(wgpu::Backends::METAL) {
        "Metal"
    } else if BACKENDS.contains(wgpu::Backends::DX12) {
        "Dx12"
    } else {
        "Vulkan"
    }
}

/// Creates a wgpu instance restricted to [`BACKENDS`].
pub fn create_instance() -> wgpu::Instance {
    wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: BACKENDS,
        flags: wgpu::InstanceFlags::default(),
        memory_budget_thresholds: Default::default(),
        backend_options: Default::default(),
        display: None,
    })
}

/// An adapter plus the device and queue created from it.
pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// Kept so callers can query surface capabilities for presentation.
    pub adapter: wgpu::Adapter,
    pub adapter_info: wgpu::AdapterInfo,
}

impl Gpu {
    /// Picks an adapter (optionally one that can present to `surface`) and opens
    /// a device with default limits and no optional features.
    pub async fn init(
        instance: &wgpu::Instance,
        compatible_surface: Option<&wgpu::Surface<'_>>,
    ) -> Result<Self> {
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter: false,
                compatible_surface,
                apply_limit_buckets: false,
            })
            .await
            .with_context(|| {
                format!(
                    "no wgpu adapter available for the {} backend",
                    primary_backend_name()
                )
            })?;
        let adapter_info = adapter.get_info();
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("lithicraft-smoke"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default(),
                ..Default::default()
            })
            .await
            .context("failed to create a wgpu device")?;
        Ok(Self {
            device,
            queue,
            adapter,
            adapter_info,
        })
    }
}

/// View-projection matrix, uploaded once per frame.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct Uniforms {
    view_proj: [[f32; 4]; 4],
}

/// A perspective camera looking at the smoke scene.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub eye: Vec3,
    pub target: Vec3,
    pub up: Vec3,
    pub fov_y_degrees: f32,
    pub z_near: f32,
    pub z_far: f32,
}

impl Camera {
    /// The default three-quarter view of the 32x32 world with the marker in
    /// front of the slabs.
    pub fn smoke() -> Self {
        Self {
            eye: Vec3::new(37.0, 23.0, 43.5),
            target: Vec3::new(17.0, 3.5, 17.0),
            up: Vec3::Y,
            fov_y_degrees: 42.0,
            z_near: 0.1,
            z_far: 300.0,
        }
    }

    /// Right-handed view-projection with a 0..1 depth range (wgpu convention).
    pub fn view_proj(&self, aspect_ratio: f32) -> [[f32; 4]; 4] {
        let projection = Mat4::perspective_rh(
            self.fov_y_degrees.to_radians(),
            aspect_ratio.max(1e-3),
            self.z_near,
            self.z_far,
        );
        let view = Mat4::look_at_rh(self.eye, self.target, self.up);
        (projection * view).to_cols_array_2d()
    }
}

/// Uploads one mesh into the vertex and index buffers a draw binds.
///
/// Shared by [`Renderer::new`] and [`Renderer::set_mesh`], so replacing geometry
/// is exactly the upload path the first mesh took.
fn mesh_buffers(device: &wgpu::Device, mesh: &Mesh) -> (wgpu::Buffer, wgpu::Buffer, u32) {
    let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("chunk-vertices"),
        contents: bytemuck::cast_slice(&mesh.vertices),
        usage: wgpu::BufferUsages::VERTEX,
    });
    let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("chunk-indices"),
        contents: bytemuck::cast_slice(&mesh.indices),
        usage: wgpu::BufferUsages::INDEX,
    });
    (vertex_buffer, index_buffer, mesh.indices.len() as u32)
}

/// Depth attachment sized to the current target.
struct DepthTarget {
    width: u32,
    height: u32,
    view: wgpu::TextureView,
}

/// Everything needed to draw the mesh into a single color target.
pub struct Renderer {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    uniforms: wgpu::Buffer,
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    index_count: u32,
    depth: Option<DepthTarget>,
}

impl Renderer {
    pub fn new(
        gpu: &Gpu,
        target_format: wgpu::TextureFormat,
        mesh: &Mesh,
        view_proj: [[f32; 4]; 4],
    ) -> Self {
        let device = &gpu.device;

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("chunk-shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("camera-layout"),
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

        let uniforms = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("camera-uniforms"),
            contents: bytemuck::bytes_of(&Uniforms { view_proj }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("camera-bind-group"),
            layout: &bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniforms.as_entire_binding(),
            }],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("chunk-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 0,
                    shader_location: 0,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x3,
                    offset: 12,
                    shader_location: 1,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x4,
                    offset: 24,
                    shader_location: 2,
                },
            ],
        };

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("chunk-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout)],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(wgpu::Face::Back),
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let (vertex_buffer, index_buffer, index_count) = mesh_buffers(device, mesh);

        Self {
            pipeline,
            bind_group,
            uniforms,
            vertex_buffer,
            index_buffer,
            index_count,
            depth: None,
        }
    }

    /// Replaces the geometry [`Self::draw`] draws.
    ///
    /// This is the same upload [`Self::new`] performs and nothing else: the
    /// pipeline, bind group and depth target stay as they are, so a caller that
    /// only changes geometry pays no pipeline creation. Call it when the mesh
    /// really changed, not once per frame, and follow it with
    /// [`Self::set_view_proj`] when the camera moved too.
    pub fn set_mesh(&mut self, gpu: &Gpu, mesh: &Mesh) {
        let (vertex_buffer, index_buffer, index_count) = mesh_buffers(&gpu.device, mesh);
        self.vertex_buffer = vertex_buffer;
        self.index_buffer = index_buffer;
        self.index_count = index_count;
    }

    /// Replaces the camera matrix; call once per frame, before [`Self::draw`].
    pub fn set_view_proj(&self, queue: &wgpu::Queue, view_proj: [[f32; 4]; 4]) {
        queue.write_buffer(
            &self.uniforms,
            0,
            bytemuck::bytes_of(&Uniforms { view_proj }),
        );
    }

    fn ensure_depth(
        &mut self,
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> &wgpu::TextureView {
        let stale = match &self.depth {
            Some(depth) => depth.width != width || depth.height != height,
            None => true,
        };
        if stale {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("depth"),
                size: wgpu::Extent3d {
                    width: width.max(1),
                    height: height.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            self.depth = Some(DepthTarget {
                width,
                height,
                view,
            });
        }
        &self
            .depth
            .as_ref()
            .expect("depth target was just created")
            .view
    }

    /// Records one full clear-and-draw pass into `view`.
    pub fn draw(
        &mut self,
        gpu: &Gpu,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) {
        let depth_view = self.ensure_depth(&gpu.device, width, height);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("chunk-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(CLEAR_COLOR),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
        pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..self.index_count, 0, 0..1);
    }
}

/// A rendered frame in memory, tightly packed RGBA8 (sRGB encoded).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OffscreenImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl OffscreenImage {
    /// RGB triple of one pixel, row-major from the top-left corner.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let offset = ((y * self.width + x) * 4) as usize;
        [
            self.rgba[offset],
            self.rgba[offset + 1],
            self.rgba[offset + 2],
            self.rgba[offset + 3],
        ]
    }
}

/// Rounds `value` up to the next multiple of `alignment`.
pub fn align_to(value: u32, alignment: u32) -> u32 {
    debug_assert!(alignment.is_power_of_two());
    value.div_ceil(alignment) * alignment
}

/// Renders the mesh into an offscreen texture and reads the pixels back.
///
/// This needs no window, surface, or event loop, so it works over SSH and in
/// tests as long as an adapter for the platform's primary backend is present.
pub fn render_offscreen(
    gpu: &Gpu,
    renderer: &mut Renderer,
    width: u32,
    height: u32,
) -> Result<OffscreenImage> {
    render_to_image(gpu, width, height, COLOR_FORMAT, |encoder, view| {
        renderer.draw(gpu, encoder, view, width, height);
    })
}

/// Renders into a fresh offscreen texture of `format`, runs `draw` against it,
/// and reads the pixels back as tightly packed RGBA8.
///
/// `draw` may submit additional work to the encoder, but must target `view`.
/// This is the shared readback path for the scene renderer and the menu
/// presenter, so neither needs a window, surface or event loop of its own.
pub fn render_to_image(
    gpu: &Gpu,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    draw: impl FnOnce(&mut wgpu::CommandEncoder, &wgpu::TextureView),
) -> Result<OffscreenImage> {
    if width == 0 || height == 0 {
        bail!("offscreen size must be non-zero, got {width}x{height}");
    }
    let block = format
        .block_copy_size(None)
        .context("target format cannot be copied out of a texture")?;
    if block != 4 {
        bail!("expected a four-byte pixel format, got {format:?}");
    }

    let device = &gpu.device;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("offscreen-color"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

    let padded_bytes_per_row = align_to(width * block, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("offscreen-readback"),
        size: padded_bytes_per_row as u64 * height as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("offscreen-encoder"),
    });
    draw(&mut encoder, &view);
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bytes_per_row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit(Some(encoder.finish()));

    let slice = readback.slice(..);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result);
    });
    gpu.device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        })
        .context("waiting for the readback buffer")?;
    receiver
        .recv()
        .context("readback callback was dropped")?
        .context("mapping the readback buffer")?;

    let mapped = slice
        .get_mapped_range()
        .context("reading the mapped range")?;
    let row_bytes = (width * block) as usize;
    let mut rgba = Vec::with_capacity(row_bytes * height as usize);
    for row in 0..height as usize {
        let start = row * padded_bytes_per_row as usize;
        rgba.extend_from_slice(&mapped[start..start + row_bytes]);
    }
    drop(mapped);
    readback.unmap();

    Ok(OffscreenImage {
        width,
        height,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{FaceDir, Mesh, VoxelFace};
    use crate::pixels::{MarkerSignature, marker_stats};
    use crate::scene::Scene;

    fn project(view_proj: &[[f32; 4]; 4], point: Vec3) -> [f32; 4] {
        let matrix = Mat4::from_cols_array_2d(view_proj);
        let clip = matrix * point.extend(1.0);
        clip.to_array()
    }

    fn assert_on_screen(view_proj: &[[f32; 4]; 4], point: Vec3, what: &str) {
        let [x, y, z, w] = project(view_proj, point);
        assert!(w > 0.0, "{what} behind the camera (w = {w})");
        let ndc = [x / w, y / w, z / w];
        for (axis, value) in ndc.iter().enumerate() {
            assert!(
                (-1.0..=1.0).contains(value),
                "{what} outside the view frustum on axis {axis}: {value}"
            );
        }
        assert!(
            (0.0..=1.0).contains(&ndc[2]),
            "{what} outside the depth range: {}",
            ndc[2]
        );
    }

    fn scenes() -> [(&'static str, Scene); 2] {
        [
            ("default", Scene::default_smoke()),
            ("marker-moved", Scene::moved_marker_fixture()),
        ]
    }

    #[test]
    fn camera_frames_every_slab_and_the_marker() {
        let view_proj = Camera::smoke().view_proj(16.0 / 9.0);
        for (name, scene) in scenes() {
            for slab in &scene.slabs {
                let [x, z] = slab.center_xz();
                assert_on_screen(
                    &view_proj,
                    Vec3::new(x, slab.top_y, z),
                    &format!("{name}: slab center"),
                );
            }
            let marker = scene.marker;
            let cube_center = Vec3::new(
                marker.x,
                marker.cube_bottom_y() + marker.cube_size * 0.5,
                marker.z,
            );
            assert_on_screen(&view_proj, cube_center, &format!("{name}: marker cube"));
        }
    }

    #[test]
    fn camera_projects_nearer_geometry_in_front() {
        let view_proj = Camera::smoke().view_proj(16.0 / 9.0);
        let scene = Scene::default_smoke();
        let near = Vec3::new(scene.marker.x, scene.marker.cube_bottom_y(), scene.marker.z);
        let far = Vec3::new(0.0, 0.0, 0.0);
        let near_depth = project(&view_proj, near)[2] / project(&view_proj, near)[3];
        let far_depth = project(&view_proj, far)[2] / project(&view_proj, far)[3];
        assert!(near_depth < far_depth, "depth ordering is inverted");
    }

    #[test]
    fn row_alignment_matches_the_webgpu_copy_rule() {
        assert_eq!(align_to(4, 256), 256);
        assert_eq!(align_to(256, 256), 256);
        assert_eq!(align_to(257, 256), 512);
        assert_eq!(align_to(960 * 4, 256), 3840);
    }

    /// The instance is restricted to exactly one backend, and it is the one the
    /// current OS is supposed to use. Runs without a GPU, so a lane on another
    /// OS fails here if the per-OS choice or the manifest feature set drifts.
    #[test]
    fn primary_backend_is_one_platform_specific_api() {
        assert_eq!(
            BACKENDS.bits().count_ones(),
            1,
            "expected exactly one backend, got {BACKENDS:?}"
        );
        let expected = if cfg!(target_os = "macos") {
            wgpu::Backends::METAL
        } else if cfg!(windows) {
            wgpu::Backends::DX12
        } else {
            wgpu::Backends::VULKAN
        };
        assert_eq!(BACKENDS, expected, "wrong primary backend for this OS");

        // Diagnostics and tests compare [`primary_backend_name`] against what
        // wgpu prints for a real adapter, so those two must agree.
        let backend = if BACKENDS.contains(wgpu::Backends::METAL) {
            wgpu::Backend::Metal
        } else if BACKENDS.contains(wgpu::Backends::DX12) {
            wgpu::Backend::Dx12
        } else {
            wgpu::Backend::Vulkan
        };
        assert_eq!(primary_backend_name(), format!("{backend:?}"));
    }

    /// Whether the caller said a GPU is mandatory for this run. Unset (the CI
    /// default) keeps the GPU tests self-skipping; `1` turns a missing adapter
    /// or a fallback onto another backend into a hard failure.
    fn gpu_required() -> bool {
        matches!(std::env::var("LITHICRAFT_REQUIRE_GPU").as_deref(), Ok("1"))
    }

    /// Renders both scenes on the GPU and checks that the offline oracle finds
    /// the marker where the scene data puts it, in the color the scene data
    /// gives it, through an adapter on this platform's primary backend.
    /// Skipped (not failed) on machines without a wgpu adapter, so it stays a
    /// real check here and a no-op in GPU-less CI; `LITHICRAFT_REQUIRE_GPU=1`
    /// makes that skip a failure instead.
    #[test]
    fn offscreen_marker_check_follows_scene_data() {
        let instance = create_instance();
        let Ok(gpu) = pollster::block_on(Gpu::init(&instance, None)) else {
            assert!(
                !gpu_required(),
                "LITHICRAFT_REQUIRE_GPU=1 but no wgpu adapter for the {} backend",
                primary_backend_name()
            );
            eprintln!(
                "skipping: no wgpu adapter available for the {} backend",
                primary_backend_name()
            );
            return;
        };
        assert_eq!(
            format!("{:?}", gpu.adapter_info.backend),
            primary_backend_name(),
            "adapter {:?} is not on this platform's primary backend",
            gpu.adapter_info.name
        );

        let (width, height) = (480, 270);
        let view_proj = Camera::smoke().view_proj(width as f32 / height as f32);
        let render = |scene: &Scene| -> OffscreenImage {
            let mesh = Mesh::from_scene(scene);
            let mut renderer = Renderer::new(&gpu, COLOR_FORMAT, &mesh, view_proj);
            render_offscreen(&gpu, &mut renderer, width, height).expect("offscreen render")
        };

        let default_scene = Scene::default_smoke();
        let default_image = render(&default_scene);
        let default_stats = marker_stats(
            &default_image,
            &MarkerSignature::new(default_scene.marker.color),
        );
        assert!(
            default_stats.looks_like_marker(100),
            "default scene marker not found: {default_stats:?}"
        );

        let fixture = Scene::moved_marker_fixture();
        let fixture_image = render(&fixture);
        let fixture_signature = MarkerSignature::new(fixture.marker.color);
        let moved_stats = marker_stats(&fixture_image, &fixture_signature);
        assert!(
            moved_stats.looks_like_marker(100),
            "moved marker not found in its new color: {moved_stats:?}"
        );

        // No stale magenta anywhere: the old color looked for by the old
        // hardcoded oracle is simply not in the picture any more.
        let stale = marker_stats(
            &fixture_image,
            &MarkerSignature::new(default_scene.marker.color),
        );
        assert_eq!(
            stale.count, 0,
            "the default marker color is still on screen: {stale:?}"
        );

        // And the marker really did move on screen, by a lot.
        let (default_center, moved_center) = (
            default_stats.bbox.expect("default bbox").center(),
            moved_stats.bbox.expect("moved bbox").center(),
        );
        let dx = default_center.0 - moved_center.0;
        let dy = default_center.1 - moved_center.1;
        assert!(
            (dx * dx + dy * dy).sqrt() > (width as f32) * 0.1,
            "marker did not move on screen: {default_center:?} vs {moved_center:?}"
        );
    }

    /// Whether the caller said a GPU is mandatory. Shared with the selection
    /// test in `menu_window`: unset keeps the test self-skipping, `1` fails it.
    fn require_gpu_or_skip() -> Option<Gpu> {
        let instance = create_instance();
        let gpu = match pollster::block_on(Gpu::init(&instance, None)) {
            Ok(gpu) => gpu,
            Err(_) => {
                assert!(
                    !gpu_required(),
                    "LITHICRAFT_REQUIRE_GPU=1 but no wgpu adapter for the {} backend",
                    primary_backend_name()
                );
                eprintln!(
                    "skipping: no wgpu adapter available for the {} backend",
                    primary_backend_name()
                );
                return None;
            }
        };
        assert_eq!(
            format!("{:?}", gpu.adapter_info.backend),
            primary_backend_name(),
            "adapter {:?} is not on this platform's primary backend",
            gpu.adapter_info.name
        );
        Some(gpu)
    }

    /// One unit face of cell `(0, 0, 0)` facing the camera, in `color`.
    fn facing_quad(color: [f32; 4]) -> Mesh {
        Mesh::from_voxel_faces(&[VoxelFace {
            cell: [0, 0, 0],
            dir: FaceDir::PosZ,
            color,
        }])
    }

    /// `set_mesh` replaces what one draw covers without a new pipeline: the
    /// same renderer draws the old quad, then the new one, in the new colour
    /// and at a new size.
    #[test]
    fn set_mesh_swaps_the_drawn_geometry_on_the_primary_backend() {
        let Some(gpu) = require_gpu_or_skip() else {
            return;
        };
        let camera = Camera {
            eye: Vec3::new(0.5, 0.5, 4.0),
            target: Vec3::new(0.5, 0.5, 0.0),
            up: Vec3::Y,
            ..Camera::smoke()
        };
        let (width, height) = (320, 180);
        let view_proj = camera.view_proj(width as f32 / height as f32);
        let first = [0.1, 0.9, 0.2, 1.0];
        let second = [0.9, 0.1, 0.1, 1.0];

        let mut renderer = Renderer::new(&gpu, COLOR_FORMAT, &facing_quad(first), view_proj);
        let before = render_offscreen(&gpu, &mut renderer, width, height).expect("first render");
        assert!(
            marker_stats(&before, &MarkerSignature::new(first)).count > 500,
            "the first quad was not drawn"
        );

        renderer.set_mesh(&gpu, &facing_quad(second));
        let after = render_offscreen(&gpu, &mut renderer, width, height).expect("second render");
        assert!(
            marker_stats(&after, &MarkerSignature::new(second)).count > 500,
            "set_mesh did not draw the replacement quad"
        );
        assert_eq!(
            marker_stats(&after, &MarkerSignature::new(first)).count,
            0,
            "the replaced quad is still on screen"
        );

        // The depth target and pipeline survive a mesh swap and a new size.
        let (wide, shallow) = (400, 100);
        let view_proj = camera.view_proj(wide as f32 / shallow as f32);
        renderer.set_view_proj(&gpu.queue, view_proj);
        let resized = render_offscreen(&gpu, &mut renderer, wide, shallow).expect("third render");
        assert!(
            marker_stats(&resized, &MarkerSignature::new(second)).count > 200,
            "the swapped mesh did not survive a resize of the depth target"
        );
    }
}
