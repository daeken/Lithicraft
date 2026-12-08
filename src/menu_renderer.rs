//! Presents the painted menu image into any colour target.
//!
//! [`lithicraft::ui::paint`] turns the display list into RGBA8 pixels on the
//! CPU; this module uploads that image as an sRGB texture and draws it as a
//! single fullscreen triangle with nearest sampling. The window passes its
//! swapchain view, the offscreen review path passes a texture view, and both
//! get the same pixels.
//!
//! Nothing here knows about the menu's state, input or layout, and nothing here
//! is Bedrock JSON UI: it is a texture blit for original artwork.

use anyhow::{Context, Result};
use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt as _;

use lithicraft::ui::paint::Image;

use crate::render::{self, Gpu, OffscreenImage};

/// Format the menu texture is stored in.
///
/// sRGB so sampling decodes to linear and an sRGB target encodes back to the
/// same bytes. Every Metal surface offers an sRGB format, and the offscreen
/// review path uses [`render::COLOR_FORMAT`], which is sRGB too.
pub const TEXTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

const SHADER: &str = include_str!("shaders/menu.wgsl");

/// One corner of the fullscreen triangle: clip-space position plus the texture
/// coordinate to sample there.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct Vertex {
    position: [f32; 2],
    uv: [f32; 2],
}

/// A triangle that covers the whole target.
///
/// The third vertex sits outside the clip volume on purpose: the single
/// triangle has no diagonal seam, and its UVs still map the visible square
/// exactly onto the image, top row first (clip-space y is up, texture v is
/// down).
const QUAD: [Vertex; 3] = [
    Vertex {
        position: [-1.0, -1.0],
        uv: [0.0, 1.0],
    },
    Vertex {
        position: [3.0, -1.0],
        uv: [2.0, 1.0],
    },
    Vertex {
        position: [-1.0, 3.0],
        uv: [0.0, -1.0],
    },
];

/// Draws a painted menu image.
pub struct MenuRenderer {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    vertices: wgpu::Buffer,
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    size: (u32, u32),
}

impl MenuRenderer {
    /// Builds the pipeline and uploads `image`.
    pub fn new(gpu: &Gpu, target_format: wgpu::TextureFormat, image: &Image) -> Self {
        let device = &gpu.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("menu-shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("menu-texture-layout"),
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
            label: Some("menu-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("menu-vertices"),
            contents: bytemuck::cast_slice(&QUAD),
            usage: wgpu::BufferUsages::VERTEX,
        });

        let (texture, bind_group) = create_image(gpu, &bind_group_layout, &sampler, image);

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("menu-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("menu-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x2,
                            offset: 0,
                            shader_location: 0,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x2,
                            offset: 8,
                            shader_location: 1,
                        },
                    ],
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: None,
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

        Self {
            pipeline,
            bind_group_layout,
            sampler,
            vertices,
            texture,
            bind_group,
            size: (image.width, image.height),
        }
    }

    /// Size of the image currently uploaded.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Replaces the uploaded image.
    ///
    /// The texture is recreated when the size changes, which happens on window
    /// resize and on a high-DPI scale change.
    pub fn upload(&mut self, gpu: &Gpu, image: &Image) {
        if self.size == (image.width, image.height) {
            gpu.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &image.pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(image.width * 4),
                    rows_per_image: Some(image.height),
                },
                wgpu::Extent3d {
                    width: image.width,
                    height: image.height,
                    depth_or_array_layers: 1,
                },
            );
            return;
        }
        let (texture, bind_group) =
            create_image(gpu, &self.bind_group_layout, &self.sampler, image);
        self.texture = texture;
        self.bind_group = bind_group;
        self.size = (image.width, image.height);
    }

    /// Records one clear-and-blit pass into `view`.
    pub fn draw(&self, encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("menu-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.draw(0..QUAD.len() as u32, 0..1);
    }
}

/// Creates the texture, view and bind group for `image`.
fn create_image(
    gpu: &Gpu,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    image: &Image,
) -> (wgpu::Texture, wgpu::BindGroup) {
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("menu-image"),
        size: wgpu::Extent3d {
            width: image.width.max(1),
            height: image.height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: TEXTURE_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let bind_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("menu-texture-bind-group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &image.pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(image.width * 4),
            rows_per_image: Some(image.height),
        },
        wgpu::Extent3d {
            width: image.width,
            height: image.height,
            depth_or_array_layers: 1,
        },
    );
    (texture, bind_group)
}

/// How far a rendered pixel may be from the nearest painted colour before the
/// blit is considered lossy.
///
/// The round trip is sRGB decode in the sampler and sRGB encode on write, so a
/// channel may land one or two steps away from the byte it started as.
pub const PALETTE_TOLERANCE: u8 = 2;

/// Result of comparing a rendered menu frame with the paint palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaletteReport {
    /// Pixels compared.
    pub pixels: usize,
    /// Largest per-channel distance to the nearest palette colour.
    pub max_distance: u8,
    /// Pixels that are not within [`PALETTE_TOLERANCE`] of any palette colour.
    pub outside: usize,
}

impl PaletteReport {
    pub fn is_lossless(&self) -> bool {
        self.outside == 0
    }
}

/// Compares every pixel of `image` with the paint palette.
///
/// This is the check that the GPU blit really shows the painted menu: a
/// swapped channel, a wrong colour space or a stale texture all show up here.
pub fn palette_report(image: &OffscreenImage) -> PaletteReport {
    let palette = lithicraft::ui::paint::PALETTE;
    let mut max_distance = 0;
    let mut outside = 0;
    let mut pixels = 0;
    for pixel in image.rgba.as_chunks::<4>().0 {
        pixels += 1;
        let nearest = palette
            .iter()
            .map(|colour| {
                [colour.0, colour.1, colour.2]
                    .iter()
                    .zip(pixel)
                    .map(|(known, seen)| known.abs_diff(*seen))
                    .max()
                    .unwrap_or(0)
            })
            .min()
            .unwrap_or(u8::MAX);
        max_distance = max_distance.max(nearest);
        if nearest > PALETTE_TOLERANCE {
            outside += 1;
        }
    }
    PaletteReport {
        pixels,
        max_distance,
        outside,
    }
}

/// Blits `image` into an offscreen texture and reads the pixels back.
///
/// No window or surface is involved, so an offscreen run proves the same
/// pipeline the window uses.
pub fn render_offscreen(gpu: &Gpu, image: &Image) -> Result<OffscreenImage> {
    let renderer = MenuRenderer::new(gpu, render::COLOR_FORMAT, image);
    render::render_to_image(
        gpu,
        image.width,
        image.height,
        render::COLOR_FORMAT,
        |encoder, view| renderer.draw(encoder, view),
    )
    .context("blitting the painted menu offscreen")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vertex(index: usize) -> Vertex {
        QUAD[index]
    }

    /// The triangle must reach past every corner and map the visible square
    /// exactly onto the image, with v pointing down as textures expect.
    #[test]
    fn the_quad_covers_the_target_and_flips_v() {
        let xs: Vec<f32> = QUAD.iter().map(|v| v.position[0]).collect();
        let ys: Vec<f32> = QUAD.iter().map(|v| v.position[1]).collect();
        assert!(xs.iter().cloned().fold(f32::INFINITY, f32::min) <= -1.0);
        assert!(xs.iter().cloned().fold(f32::NEG_INFINITY, f32::max) >= 1.0);
        assert!(ys.iter().cloned().fold(f32::INFINITY, f32::min) <= -1.0);
        assert!(ys.iter().cloned().fold(f32::NEG_INFINITY, f32::max) >= 1.0);

        // Clip-space bottom-left samples the image's bottom-left texel.
        assert_eq!(vertex(0).position, [-1.0, -1.0]);
        assert_eq!(vertex(0).uv, [0.0, 1.0]);
        assert_eq!(vertex(2).position, [-1.0, 3.0]);
        assert_eq!(vertex(2).uv, [0.0, -1.0]);
    }

    #[test]
    fn palette_report_flags_foreign_colours() {
        let palette = lithicraft::ui::paint::PALETTE;
        let mut rgba = Vec::new();
        for colour in &palette[..4] {
            rgba.extend_from_slice(&colour.components());
            rgba.push(0xff);
        }
        let clean = OffscreenImage {
            width: 2,
            height: 2,
            rgba,
        };
        let report = palette_report(&clean);
        assert_eq!(
            report,
            PaletteReport {
                pixels: 4,
                max_distance: 0,
                outside: 0,
            }
        );
        assert!(report.is_lossless());

        // Magenta is nowhere near this palette: the nearest entry is at least
        // 128 steps away on some channel, so the report has to say so.
        let mut foreign = clean.clone();
        foreign.rgba[..3].copy_from_slice(&[0xff, 0x00, 0xff]);
        let report = palette_report(&foreign);
        assert!(!report.is_lossless());
        assert_eq!(report.outside, 1);
        assert!(
            report.max_distance >= 128,
            "foreign colour was not flagged: {report:?}"
        );
    }

    /// Renders the painted title screen through the real blit pipeline and
    /// checks the pixels come back as the paint wrote them. Skipped (not
    /// failed) where no wgpu adapter exists.
    #[test]
    fn offscreen_blit_reproduces_the_painted_image() {
        use lithicraft::ui::{Menu, Size};

        let instance = render::create_instance();
        let Ok(gpu) = pollster::block_on(Gpu::init(&instance, None)) else {
            eprintln!("skipping: no wgpu adapter available");
            return;
        };

        let menu = Menu::new(Size {
            width: 320.0,
            height: 180.0,
        });
        let image = lithicraft::ui::paint::render_scene(&menu.scene(), 320, 180);
        let rendered = render_offscreen(&gpu, &image).expect("offscreen blit");
        assert_eq!((rendered.width, rendered.height), (320, 180));
        assert_eq!(rendered.rgba.len(), image.pixels.len());

        let report = palette_report(&rendered);
        assert!(report.is_lossless(), "palette drifted: {report:?}");
        let mut worst = 0;
        for (index, (painted, seen)) in image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(rendered.rgba.as_chunks::<4>().0)
            .enumerate()
        {
            for channel in 0..3 {
                let delta = painted[channel].abs_diff(seen[channel]);
                worst = worst.max(delta);
                assert!(
                    delta <= PALETTE_TOLERANCE,
                    "pixel {index} channel {channel}: painted {} rendered {}",
                    painted[channel],
                    seen[channel]
                );
            }
        }
        assert_eq!(worst, 0, "the sRGB round trip should be exact here");
    }
}
