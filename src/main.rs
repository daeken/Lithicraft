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
//! `--menu` swaps the smoke window for the offline client screen: the painted
//! title/settings display list from `lithicraft::ui`, with Play entering the
//! local synthetic scene and Escape backing out. `--menu --out PATH` renders
//! that same menu offscreen through the same wgpu blit and checks its pixels.
//!
//! `--pack-ui DIR` is a separate, opt-in window: it shows the one static screen
//! a user-local, directory-backed resource pack defines, painted by
//! [`lithicraft::pack_ui`] and presented through the same blit the menu uses. It
//! builds no scene and no menu, has no input beyond Escape, and never falls back
//! to a stock asset.
//!
//! Nothing here talks to a Minecraft server: this slice exists to prove the
//! render stack works on macOS arm64 before any protocol work depends on it,
//! and the menu and pack preview are deliberately offline-only.

mod menu_renderer;
mod menu_window;
mod mesh;
mod offline_hill;
mod pack_ui_window;
mod pixels;
mod render;
mod scene;
mod voxel_fixture;
#[cfg(test)]
mod voxel_neighbors;
mod voxel_pick;
mod window;
mod window_limits;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

use lithicraft::pack_ui::PackUi;
use lithicraft::ui::{Menu, Size, paint};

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
    if let Some(pack_dir) = &args.pack_ui {
        return run_pack_ui_window(pack_dir, &args);
    }
    if args.voxel_fixture {
        return run_voxel_fixture(&args);
    }
    // The menu review render needs no scene geometry at all.
    if args.mode == Mode::MenuOffscreen {
        return run_menu_offscreen(&args);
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
        Mode::Menu { max_frames } => {
            let options = menu_window::Options {
                size: args.size,
                max_frames,
                ..menu_window::Options::default()
            };
            menu_window::run(&scene, &mesh, options)
        }
        Mode::MenuOffscreen | Mode::PackUi { .. } => {
            unreachable!("handled before the scene is built")
        }
    }
}

/// Opens one directory-backed pack's static screen in a window.
///
/// This path builds no scene and no menu. A missing or rejected pack, or a
/// requested size the preview cannot paint, fails before a window is created.
fn run_pack_ui_window(pack_dir: &Path, args: &Args) -> Result<()> {
    let Mode::PackUi { max_frames } = args.mode else {
        bail!("--pack-ui did not select the pack UI mode");
    };
    pack_ui_window::check_canvas(args.size.0, args.size.1)?;
    let pack = PackUi::open_dir(pack_dir)
        .with_context(|| format!("opening the pack UI in {}", pack_dir.display()))?;
    let options = pack_ui_window::Options {
        size: args.size,
        max_frames,
        ..pack_ui_window::Options::default()
    };
    pack_ui_window::run(pack, options)
}

/// Renders the offline title screen through the window's own blit path and
/// writes it to `--out`.
///
/// This is the headless review of the menu. The pixels come from the texture and
/// colour-space path the window uses, not from the CPU paint alone, and the
/// palette check fails the run if the blit drifted from the paint.
fn run_menu_offscreen(args: &Args) -> Result<()> {
    let (width, height) = args.size;
    let instance = render::create_instance();
    let gpu =
        pollster::block_on(render::Gpu::init(&instance, None)).context("initializing wgpu")?;
    println!(
        "adapter: {} ({:?}, {:?})",
        gpu.adapter_info.name, gpu.adapter_info.backend, gpu.adapter_info.device_type
    );

    let menu = Menu::new(Size {
        width: width as f32,
        height: height as f32,
    });
    let painted = paint::render_scene(&menu.scene(), width, height);
    let rendered = menu_renderer::render_offscreen(&gpu, &painted)?;
    pixels::write_png(&args.out, &rendered)?;

    let report = menu_renderer::palette_report(&rendered);
    println!(
        "menu: painted and blitted the title screen at {width}x{height} -> {}",
        args.out.display()
    );
    println!(
        "menu: palette check: {} pixels, {} outside tolerance {} (max channel distance {})",
        report.pixels,
        report.outside,
        menu_renderer::PALETTE_TOLERANCE,
        report.max_distance
    );
    ensure!(
        report.is_lossless(),
        "the menu blit does not match the paint palette: {report:?}"
    );
    println!("menu OK (offline only: no server, no session, no game assets)");
    Ok(())
}

fn run_offscreen(args: &Args, scene: &Scene, mesh: &mesh::Mesh) -> Result<()> {
    let (width, height) = args.size;
    let instance = render::create_instance();
    let gpu =
        pollster::block_on(render::Gpu::init(&instance, None)).context("initializing wgpu")?;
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
    if matches!(
        args.mode,
        Mode::Window { .. } | Mode::Menu { .. } | Mode::MenuOffscreen | Mode::PackUi { .. }
    ) {
        bail!(
            "--voxel-fixture is an offline check; it cannot be combined with --window, --frames, --menu or --pack-ui"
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
    Window {
        max_frames: u32,
    },
    /// The offline menu in a window.
    Menu {
        max_frames: u32,
    },
    /// The offline menu blitted offscreen into `--out`.
    MenuOffscreen,
    /// One static pack-defined screen in a window, from `--pack-ui DIR`.
    PackUi {
        max_frames: u32,
    },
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
    /// The pack directory given to `--pack-ui`, if any.
    pack_ui: Option<PathBuf>,
    size: (u32, u32),
    out: PathBuf,
    out_given: bool,
}

impl Args {
    fn parse() -> Result<Self> {
        Self::parse_from(std::env::args().skip(1))
    }

    /// Parses command-line arguments, without reading the process environment,
    /// so tests can drive the same code path.
    fn parse_from(argv: impl Iterator<Item = String>) -> Result<Self> {
        let mut args = Self {
            mode: Mode::Offscreen,
            scene: SceneChoice::Default,
            scene_given: false,
            voxel_fixture: false,
            pack_ui: None,
            size: DEFAULT_SIZE,
            out: PathBuf::from(DEFAULT_OUT),
            out_given: false,
        };
        let mut menu = false;
        let mut window = false;
        let mut window_flag = false;
        let mut max_frames = 0;
        let mut argv = argv;
        while let Some(arg) = argv.next() {
            match arg.as_str() {
                "--menu" => menu = true,
                "--window" => {
                    window = true;
                    window_flag = true;
                }
                "--frames" => {
                    let value = argv.next().context("--frames needs a frame count")?;
                    max_frames = value
                        .parse()
                        .with_context(|| format!("invalid --frames value {value:?}"))?;
                    window = true;
                }
                "--scene" => {
                    let value = argv.next().context("--scene needs a name")?;
                    args.scene = SceneChoice::parse(&value)?;
                    args.scene_given = true;
                }
                "--voxel-fixture" => args.voxel_fixture = true,
                "--pack-ui" => {
                    let value = argv.next().context("--pack-ui needs a pack directory")?;
                    ensure!(!value.is_empty(), "--pack-ui needs a pack directory");
                    args.pack_ui = Some(PathBuf::from(value));
                }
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

        // `--menu --out` means "review the menu headlessly"; plain `--menu`
        // opens the window. Without either flag the smoke render is unchanged.
        // `--pack-ui` is its own window and shares nothing with the other modes
        // but `--frames` and `--size`, so a mix is an error instead of a mode.
        args.mode = if args.pack_ui.is_some() {
            ensure!(
                !menu,
                "--pack-ui opens its own window; it cannot be combined with --menu"
            );
            ensure!(
                !window_flag,
                "--pack-ui opens its own window; it cannot be combined with --window"
            );
            ensure!(
                !args.voxel_fixture,
                "--pack-ui cannot be combined with --voxel-fixture"
            );
            ensure!(
                !args.scene_given,
                "--pack-ui shows a pack-defined screen; it cannot be combined with --scene"
            );
            ensure!(
                !args.out_given,
                "--pack-ui is a window preview; examples/pack_ui_preview writes the CPU image to a PNG instead of --out"
            );
            Mode::PackUi { max_frames }
        } else if menu {
            if args.out_given {
                Mode::MenuOffscreen
            } else {
                Mode::Menu { max_frames }
            }
        } else if window {
            Mode::Window { max_frames }
        } else {
            Mode::Offscreen
        };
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
           --menu           Show the offline menu in a window (no server)\n\
           --pack-ui <dir>  Show one static screen from a directory-backed\n\
                            resource pack in a window (no server, no input\n\
                            beyond Escape)\n\
           --frames <n>     With --window, --menu or --pack-ui, exit after n\n\
                            redraws (0 = until closed); a capped run that\n\
                            presented no frame exits nonzero\n\
           -h, --help       Show this help\n\n\
         With --menu, adding --out <path> renders the same menu offscreen\n\
         through the window's blit path and checks its pixels instead of\n\
         opening a window.\n\n\
         --pack-ui needs an existing pack directory and opens its own window;\n\
         it cannot be combined with --menu, --window, --scene, --out or\n\
         --voxel-fixture. A window past the preview's canvas budget is\n\
         reported and not painted; examples/pack_ui_preview writes the same\n\
         CPU image to a PNG instead.\n",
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

    fn parse(argv: &[&str]) -> Result<Args> {
        Args::parse_from(argv.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn the_menu_flag_is_opt_in() {
        // Existing smoke invocations keep their modes.
        assert_eq!(parse(&[]).unwrap().mode, Mode::Offscreen);
        assert_eq!(
            parse(&["--window"]).unwrap().mode,
            Mode::Window { max_frames: 0 }
        );
        assert_eq!(
            parse(&["--frames", "12"]).unwrap().mode,
            Mode::Window { max_frames: 12 }
        );
        assert_eq!(parse(&["--out", "a.png"]).unwrap().mode, Mode::Offscreen);

        // The menu is a window unless an output path asks for a review render.
        assert_eq!(
            parse(&["--menu"]).unwrap().mode,
            Mode::Menu { max_frames: 0 }
        );
        assert_eq!(
            parse(&["--menu", "--frames", "3"]).unwrap().mode,
            Mode::Menu { max_frames: 3 }
        );
        assert_eq!(
            parse(&["--menu", "--out", "menu.png"]).unwrap().mode,
            Mode::MenuOffscreen
        );
        assert_eq!(
            parse(&["--out", "menu.png", "--menu", "--size", "640x360"])
                .unwrap()
                .size,
            (640, 360)
        );
    }

    #[test]
    fn the_pack_ui_flag_is_opt_in_and_takes_a_directory() {
        // No default pack: the directory is always named on the command line.
        assert_eq!(
            parse(&["--pack-ui", "fixtures/pack-ui"]).unwrap().mode,
            Mode::PackUi { max_frames: 0 }
        );
        let args = parse(&["--pack-ui", "fixtures/pack-ui", "--frames", "4"]).unwrap();
        assert_eq!(args.mode, Mode::PackUi { max_frames: 4 });
        assert_eq!(args.pack_ui.as_deref(), Some(Path::new("fixtures/pack-ui")));
        assert_eq!(
            parse(&["--pack-ui", "p", "--size", "320x200"])
                .unwrap()
                .size,
            (320, 200)
        );

        assert!(parse(&["--pack-ui"]).is_err());
        assert!(parse(&["--pack-ui", ""]).is_err());

        // The existing modes keep their shapes.
        assert_eq!(parse(&[]).unwrap().mode, Mode::Offscreen);
        assert_eq!(
            parse(&["--menu"]).unwrap().mode,
            Mode::Menu { max_frames: 0 }
        );
    }

    #[test]
    fn the_pack_ui_flag_conflicts_with_the_other_modes() {
        for argv in [
            &["--pack-ui", "p", "--menu"][..],
            &["--pack-ui", "p", "--window"][..],
            &["--pack-ui", "p", "--out", "x.png"][..],
            &["--pack-ui", "p", "--scene", "marker-moved"][..],
            &["--pack-ui", "p", "--voxel-fixture"][..],
        ] {
            assert!(parse(argv).is_err(), "{argv:?} was accepted");
        }
    }

    #[test]
    fn a_missing_pack_fails_before_a_window_opens() {
        let args = parse(&["--pack-ui", "no-such-pack-ui"]).unwrap();
        let error = run_pack_ui_window(Path::new("no-such-pack-ui"), &args)
            .expect_err("a missing pack must fail");
        assert!(
            format!("{error:#}").contains("no-such-pack-ui"),
            "{error:#}"
        );
    }

    #[test]
    fn an_oversized_pack_preview_fails_before_a_window_opens() {
        let args = parse(&["--pack-ui", "fixtures/pack-ui", "--size", "5120x2880"]).unwrap();
        let error = run_pack_ui_window(Path::new("fixtures/pack-ui"), &args)
            .expect_err("the preview cannot paint a 5K window");
        assert!(format!("{error:#}").contains("5120x2880"), "{error:#}");
    }

    #[test]
    fn the_voxel_fixture_stays_out_of_the_menu_modes() {
        let args = parse(&["--voxel-fixture", "--menu"]).unwrap();
        assert!(run_voxel_fixture(&args).is_err());
        let args = parse(&["--voxel-fixture", "--menu", "--out", "m.png"]).unwrap();
        assert!(run_voxel_fixture(&args).is_err());
    }

    #[test]
    fn the_menu_keeps_the_scene_choice_for_play() {
        let args = parse(&["--menu", "--scene", "marker-moved"]).unwrap();
        assert_eq!(args.mode, Mode::Menu { max_frames: 0 });
        assert_eq!(args.scene.name(), "marker-moved");
        assert!(args.scene_given);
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
