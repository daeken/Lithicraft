//! Lithicraft rendering smoke slice.
//!
//! Renders a small synthetic scene (flat opaque slabs plus a high-contrast
//! marker) with wgpu on Metal, either offscreen to a PNG that the program checks
//! itself, or into a window with `--window`. The geometry comes from
//! [`scene::Scene`] data, so `--scene marker-moved` draws a different picture
//! through exactly the same code path and the same self-check.
//!
//! `--voxel-fixture` is a separate, opt-in path: it decodes two owned voxel
//! fixture files, meshes their exposed faces and checks that the one block that
//! differs between them changes exactly its own pixels. It never falls back to
//! the synthetic scene above.
//!
//! Nothing here talks to a Minecraft server: this slice exists to prove the
//! render stack works on macOS arm64 before any protocol work depends on it.

mod mesh;
mod pixels;
mod render;
mod scene;
mod voxel_fixture;
#[cfg(test)]
mod voxel_neighbors;
mod window;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

use crate::scene::Scene;

/// Default offscreen size; a width divisible by 64 keeps readback rows aligned.
const DEFAULT_SIZE: (u32, u32) = (960, 540);
const DEFAULT_OUT: &str = "target/lithicraft-smoke.png";
/// Base output path for the opt-in voxel fixture run.
const DEFAULT_FIXTURE_OUT: &str = "target/lithicraft-voxel-fixture.png";
/// An offline render must show at least this many marker pixels to pass.
const MIN_MARKER_PIXELS: usize = 400;

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let args = Args::parse()?;
    if args.voxel_fixture {
        return run_voxel_fixture(&args);
    }

    let scene = args.scene.build();
    let mesh = mesh::Mesh::from_scene(&scene);
    println!(
        "scene {}: {} slabs (tallest top y={}), marker at ({}, {}) from y={} in {:?}",
        args.scene.name(),
        scene.slabs.len(),
        scene.tallest_slab().map_or(f32::NAN, |slab| slab.top_y),
        scene.marker.x,
        scene.marker.z,
        scene.marker.base_y,
        scene.marker.color
    );
    println!(
        "mesh: {} vertices, {} triangles, marker vertices {}..{}",
        mesh.vertices.len(),
        mesh.triangle_count(),
        mesh.marker_vertices.start,
        mesh.marker_vertices.end
    );

    // The geometry has to cover exactly what the scene data describes. If a
    // future edit reintroduces a hardcoded layout, this run fails before it
    // renders anything.
    let (mesh_min, mesh_max) = mesh.bounds().context("the scene produced no geometry")?;
    let (scene_min, scene_max) = (scene.min(), scene.max());
    let matches = |a: [f32; 3], b: [f32; 3]| (0..3).all(|axis| (a[axis] - b[axis]).abs() < 1e-4);
    ensure!(
        matches(mesh_min, scene_min) && matches(mesh_max, scene_max),
        "mesh bounds {mesh_min:?}..{mesh_max:?} do not match scene bounds {scene_min:?}..{scene_max:?}"
    );

    match args.mode {
        Mode::Offscreen => run_offscreen(&args, &scene, &mesh),
        Mode::Window { max_frames } => {
            let options = window::Options {
                size: args.size,
                max_frames,
                ..window::Options::default()
            };
            window::run(&mesh, options)
        }
    }
}

fn run_offscreen(args: &Args, scene: &Scene, mesh: &mesh::Mesh) -> Result<()> {
    let (width, height) = args.size;
    let instance = render::create_instance();
    let gpu = pollster::block_on(render::Gpu::init(&instance, None))
        .context("initializing wgpu (is a Metal device available?)")?;
    println!(
        "adapter: {} ({:?}, {:?})",
        gpu.adapter_info.name, gpu.adapter_info.backend, gpu.adapter_info.device_type
    );

    let camera = render::Camera::smoke();
    let mut renderer = render::Renderer::new(
        &gpu,
        render::COLOR_FORMAT,
        mesh,
        camera.view_proj(aspect(width, height)),
    );
    let image = render::render_offscreen(&gpu, &mut renderer, width, height)?;
    pixels::write_png(&args.out, &image)?;

    // The check is derived from the same scene the picture came from, so a
    // recolored or moved marker is verified against its new color and place.
    let signature = pixels::MarkerSignature::new(scene.marker.color);
    let stats = pixels::marker_stats(&image, &signature);
    println!("rendered {width}x{height} -> {}", args.out.display());
    match stats.bbox {
        Some(bbox) => println!(
            "marker: {} px in a {}x{} patch at x {}..{} y {}..{}",
            stats.count,
            bbox.width(),
            bbox.height(),
            bbox.min_x,
            bbox.max_x,
            bbox.min_y,
            bbox.max_y
        ),
        None => println!("marker: no marker pixels found"),
    }
    if !stats.looks_like_marker(MIN_MARKER_PIXELS) {
        bail!(
            "marker check failed for the {} scene: expected at least {MIN_MARKER_PIXELS} pixels of {:?} in a compact patch, found {} with bbox {:?}",
            args.scene.name(),
            scene.marker.color,
            stats.count,
            stats.bbox
        );
    }
    println!("smoke OK");
    Ok(())
}

/// Runs the opt-in voxel fixture pair instead of the synthetic scene.
///
/// This mode exists on its own: it builds no [`Scene`] and has no fallback, so a
/// failure to decode or render the fixture cannot quietly turn into the smoke
/// image.
fn run_voxel_fixture(args: &Args) -> Result<()> {
    if matches!(args.mode, Mode::Window { .. }) {
        bail!(
            "--voxel-fixture is an offline check; it cannot be combined with --window or --frames"
        );
    }
    if args.scene_given {
        bail!("--voxel-fixture renders the fixture pair, so it cannot be combined with --scene");
    }
    let base = if args.out_given {
        args.out.as_path()
    } else {
        Path::new(DEFAULT_FIXTURE_OUT)
    };
    let (marker_out, plain_out, diff_out) = fixture_paths(base)?;
    voxel_fixture::run(&voxel_fixture::RunOptions {
        size: args.size,
        marker_out,
        plain_out,
        diff_out,
    })?;
    Ok(())
}

/// The three output paths for one fixture run.
///
/// `base` names the frame that has the marker block; the frame without it and
/// the difference mask sit beside it with `-plain` and `-diff` suffixes.
fn fixture_paths(base: &Path) -> Result<(PathBuf, PathBuf, PathBuf)> {
    let stem = base
        .file_stem()
        .and_then(|stem| stem.to_str())
        .context("the fixture output path needs a file name")?;
    let extension = base
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("png");
    ensure!(
        !extension.is_empty(),
        "the fixture output path needs an extension after the dot"
    );
    let directory = base.parent().unwrap_or_else(|| Path::new(""));
    let sibling = |suffix: &str| directory.join(format!("{stem}{suffix}.{extension}"));
    Ok((sibling(""), sibling("-plain"), sibling("-diff")))
}

fn aspect(width: u32, height: u32) -> f32 {
    width as f32 / height.max(1) as f32
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Offscreen,
    Window { max_frames: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SceneChoice {
    Default,
    MarkerMoved,
}

impl SceneChoice {
    fn parse(value: &str) -> Result<Self> {
        match value {
            "default" => Ok(Self::Default),
            "marker-moved" => Ok(Self::MarkerMoved),
            other => bail!("unknown --scene {other:?} (expected `default` or `marker-moved`)"),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::MarkerMoved => "marker-moved",
        }
    }

    fn build(self) -> Scene {
        match self {
            Self::Default => Scene::default_smoke(),
            Self::MarkerMoved => Scene::moved_marker_fixture(),
        }
    }
}

#[derive(Clone, Debug)]
struct Args {
    mode: Mode,
    scene: SceneChoice,
    scene_given: bool,
    voxel_fixture: bool,
    size: (u32, u32),
    out: PathBuf,
    out_given: bool,
}

impl Args {
    fn parse() -> Result<Self> {
        let mut args = Self {
            mode: Mode::Offscreen,
            scene: SceneChoice::Default,
            scene_given: false,
            voxel_fixture: false,
            size: DEFAULT_SIZE,
            out: PathBuf::from(DEFAULT_OUT),
            out_given: false,
        };
        let mut argv = std::env::args().skip(1);
        while let Some(arg) = argv.next() {
            match arg.as_str() {
                "--window" => args.mode = Mode::Window { max_frames: 0 },
                "--frames" => {
                    let value = argv.next().context("--frames needs a frame count")?;
                    let frames: u32 = value
                        .parse()
                        .with_context(|| format!("invalid --frames value {value:?}"))?;
                    args.mode = Mode::Window { max_frames: frames };
                }
                "--scene" => {
                    let value = argv.next().context("--scene needs a name")?;
                    args.scene = SceneChoice::parse(&value)?;
                    args.scene_given = true;
                }
                "--voxel-fixture" => args.voxel_fixture = true,
                "--out" | "-o" => {
                    args.out = PathBuf::from(argv.next().context("--out needs a path")?);
                    args.out_given = true;
                }
                "--size" => {
                    let value = argv.next().context("--size needs WxH")?;
                    args.size = parse_size(&value)?;
                }
                "--help" | "-h" => {
                    print_usage();
                    std::process::exit(0);
                }
                other => bail!("unknown argument {other:?} (try --help)"),
            }
        }
        Ok(args)
    }
}

fn parse_size(value: &str) -> Result<(u32, u32)> {
    let (width, height) = value
        .split_once(['x', 'X'])
        .with_context(|| format!("--size expects WxH, got {value:?}"))?;
    let width: u32 = width.parse().context("invalid --size width")?;
    let height: u32 = height.parse().context("invalid --size height")?;
    if width == 0 || height == 0 {
        bail!("--size must be non-zero, got {value:?}");
    }
    Ok((width, height))
}

fn print_usage() {
    println!(
        "Lithicraft render smoke slice\n\n\
         Usage: lithicraft [options]\n\n\
         Options:\n\
           --out <path>     PNG output path (default {DEFAULT_OUT})\n\
           --size <WxH>     Render size (default {}x{})\n\
           --scene <name>   `default` or `marker-moved` (default `default`)\n\
           --voxel-fixture  Offline only: render the owned voxel fixture pair and\n\
                            check that its single marker block changes exactly\n\
                            its own pixels (writes the marker, plain and diff\n\
                            PNGs; --out names the marker frame)\n\
           --window         Render into a window instead of a PNG\n\
           --frames <n>     With --window, exit after n frames (0 = until closed)\n\
           -h, --help       Show this help\n",
        DEFAULT_SIZE.0, DEFAULT_SIZE.1
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aspect_ratio_guards_against_zero_height() {
        assert_eq!(aspect(960, 540), 960.0 / 540.0);
        assert!(aspect(100, 0).is_finite());
    }

    #[test]
    fn parse_size_accepts_common_spellings() {
        assert_eq!(parse_size("320x200").unwrap(), (320, 200));
        assert_eq!(parse_size("320X200").unwrap(), (320, 200));
        assert!(parse_size("320").is_err());
        assert!(parse_size("320x0").is_err());
        assert!(parse_size("axb").is_err());
    }

    #[test]
    fn fixture_paths_sit_next_to_the_named_frame() {
        let (marker, plain, diff) =
            fixture_paths(Path::new("target/lithicraft-voxel-fixture.png")).unwrap();
        assert_eq!(marker, PathBuf::from("target/lithicraft-voxel-fixture.png"));
        assert_eq!(
            plain,
            PathBuf::from("target/lithicraft-voxel-fixture-plain.png")
        );
        assert_eq!(
            diff,
            PathBuf::from("target/lithicraft-voxel-fixture-diff.png")
        );

        let (marker, plain, _) = fixture_paths(Path::new("out")).unwrap();
        assert_eq!(marker, PathBuf::from("out.png"));
        assert_eq!(plain, PathBuf::from("out-plain.png"));

        assert!(fixture_paths(Path::new("..")).is_err());
    }

    #[test]
    fn scene_names_select_different_data() {
        assert_eq!(SceneChoice::parse("default").unwrap(), SceneChoice::Default);
        assert_eq!(
            SceneChoice::parse("marker-moved").unwrap(),
            SceneChoice::MarkerMoved
        );
        assert!(SceneChoice::parse("marker_moved").is_err());
        assert!(SceneChoice::parse("").is_err());

        let default = SceneChoice::Default.build();
        let moved = SceneChoice::MarkerMoved.build();
        assert_eq!(default, Scene::default_smoke());
        assert_eq!(moved, Scene::moved_marker_fixture());
        assert_ne!(default.marker.color, moved.marker.color);
        assert_eq!(default.slabs, moved.slabs);
    }
}
