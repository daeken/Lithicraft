//! Thin adapter over the client's own synthetic render smoke slice.
//!
//! The heavy lifting lives in the root package: [`crate::scene`], [`crate::mesh`],
//! [`crate::pixels`] and [`crate::render`] are included by path, so this module
//! only builds the scene, drives the renderer, keeps the root's marker self-check
//! and reports the result as plain data for JSON. Nothing here talks to a server,
//! opens a socket, or reads a file.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};

use crate::mesh::Mesh;
use crate::pixels::{self, MarkerStats};
use crate::render;
use crate::scene::Scene;

/// Default render size, matching the `lithicraft` binary's offscreen smoke.
pub const DEFAULT_WIDTH: u32 = 960;
pub const DEFAULT_HEIGHT: u32 = 540;
/// Lower bounds keep the fixed camera framing enough marker pixels for the
/// root's self-check; sizes below these fail that check honestly.
pub const MIN_WIDTH: u32 = 256;
pub const MIN_HEIGHT: u32 = 240;
/// Upper bounds cap GPU work and the size of the base64 image in one response.
pub const MAX_WIDTH: u32 = 1920;
pub const MAX_HEIGHT: u32 = 1080;
/// The root's own threshold: an offline render must show at least this many
/// marker pixels to count as a passing smoke.
pub const MIN_MARKER_PIXELS: usize = 400;

/// The two synthetic scenes the client can render today.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneKind {
    Default,
    MarkerMoved,
}

impl SceneKind {
    pub const ALL: [Self; 2] = [Self::Default, Self::MarkerMoved];

    /// Stable name used in tool arguments and results.
    pub fn name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::MarkerMoved => "marker-moved",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "default" => Some(Self::Default),
            "marker-moved" => Some(Self::MarkerMoved),
            _ => None,
        }
    }

    pub fn build(self) -> Scene {
        match self {
            Self::Default => Scene::default_smoke(),
            Self::MarkerMoved => Scene::moved_marker_fixture(),
        }
    }
}

/// Everything one successful smoke render produced, minus the output path.
pub struct RenderOutcome {
    pub width: u32,
    pub height: u32,
    pub adapter: String,
    pub backend: String,
    /// The PNG bytes exactly as they would be written to disk.
    pub png: Vec<u8>,
    pub stats: MarkerStats,
    pub vertices: usize,
    pub triangles: usize,
    pub elapsed: Duration,
}

/// Renders one of the two named smoke scenes and runs the root's marker check.
pub fn render(kind: SceneKind, width: u32, height: u32) -> Result<RenderOutcome> {
    render_scene(&kind.build(), kind.name(), width, height)
}

/// Renders `scene` at `width`x`height` and runs the root's marker check.
///
/// `label` names the scene in diagnostics only; it never selects geometry.
/// Callers are expected to have already bounded the size; this still rejects
/// zero-sized targets because the renderer cannot make an image from them.
pub fn render_scene(scene: &Scene, label: &str, width: u32, height: u32) -> Result<RenderOutcome> {
    ensure!(width > 0 && height > 0, "render size must be non-zero");
    let started = Instant::now();

    let mesh = Mesh::from_scene(scene);

    // Same contract as the binary: geometry must cover exactly the scene data.
    let (mesh_min, mesh_max) = mesh.bounds().context("the scene produced no geometry")?;
    let (scene_min, scene_max) = (scene.min(), scene.max());
    let matches = |a: [f32; 3], b: [f32; 3]| (0..3).all(|axis| (a[axis] - b[axis]).abs() < 1e-4);
    ensure!(
        matches(mesh_min, scene_min) && matches(mesh_max, scene_max),
        "mesh bounds {mesh_min:?}..{mesh_max:?} do not match scene bounds {scene_min:?}..{scene_max:?}"
    );

    let instance = render::create_instance();
    let gpu = pollster::block_on(render::Gpu::init(&instance, None)).with_context(|| {
        format!(
            "initializing wgpu (is a {} device available?)",
            render::primary_backend_name()
        )
    })?;
    let camera = render::Camera::smoke();
    let mut renderer = render::Renderer::new(
        &gpu,
        render::COLOR_FORMAT,
        &mesh,
        camera.view_proj(width as f32 / height.max(1) as f32),
    );
    let image = render::render_offscreen(&gpu, &mut renderer, width, height)?;

    let signature = pixels::MarkerSignature::new(scene.marker.color);
    let stats = pixels::marker_stats(&image, &signature);
    ensure!(
        stats.looks_like_marker(MIN_MARKER_PIXELS),
        "marker check failed for the {label} scene: expected at least {MIN_MARKER_PIXELS} pixels of {:?} in a compact patch, found {} with bbox {:?}",
        scene.marker.color,
        stats.count,
        stats.bbox
    );

    let png = encode_png(&image)?;
    Ok(RenderOutcome {
        width,
        height,
        adapter: gpu.adapter_info.name.clone(),
        backend: format!("{:?}", gpu.adapter_info.backend),
        png,
        stats,
        vertices: mesh.vertices.len(),
        triangles: mesh.triangle_count(),
        elapsed: started.elapsed(),
    })
}

fn encode_png(image: &render::OffscreenImage) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, image.width, image.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().context("writing PNG header")?;
        writer
            .write_image_data(&image.rgba)
            .context("writing PNG pixels")?;
        writer.finish().context("finishing PNG")?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_names_round_trip_and_reject_anything_else() {
        for kind in SceneKind::ALL {
            assert_eq!(SceneKind::parse(kind.name()), Some(kind));
        }
        for name in ["", "Default", "marker_moved", "default ", "../default"] {
            assert_eq!(SceneKind::parse(name), None, "{name:?} should be rejected");
        }
    }

    #[test]
    fn bounded_sizes_match_the_advertised_schema() {
        const { assert!(MIN_WIDTH < DEFAULT_WIDTH && DEFAULT_WIDTH < MAX_WIDTH) };
        const { assert!(MIN_HEIGHT < DEFAULT_HEIGHT && DEFAULT_HEIGHT < MAX_HEIGHT) };
    }

    /// A real GPU render of both allowed scenes through this platform's primary
    /// backend (Metal on macOS, DX12 on Windows, Vulkan elsewhere). This is the
    /// same smoke the `lithicraft` binary runs; it is slower than the protocol
    /// tests, so it is the only unit test that touches the GPU. The test name is
    /// kept because `.github/workflows/ci.yml` filters GPU tests by exact name.
    #[test]
    fn renders_both_scenes_on_metal() {
        for kind in SceneKind::ALL {
            let outcome = render(kind, DEFAULT_WIDTH, DEFAULT_HEIGHT)
                .unwrap_or_else(|error| panic!("rendering {}: {error:#}", kind.name()));
            assert_eq!(
                (outcome.width, outcome.height),
                (DEFAULT_WIDTH, DEFAULT_HEIGHT)
            );
            assert!(outcome.stats.looks_like_marker(MIN_MARKER_PIXELS));
            assert!(outcome.png.starts_with(b"\x89PNG\r\n\x1a\n"), "not a PNG");
            assert_eq!(
                outcome.backend,
                render::primary_backend_name(),
                "adapter {} did not render on this platform's primary backend",
                outcome.adapter
            );
        }
    }
}
