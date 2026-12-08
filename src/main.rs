//! Lithicraft rendering smoke slice.
//!
//! Renders a small synthetic scene (flat opaque chunk slabs plus a
//! high-contrast marker) with wgpu on Metal, either offscreen to a PNG that the
//! program checks itself, or into a window with `--window`.
//!
//! Nothing here talks to a Minecraft server: this slice exists to prove the
//! render stack works on macOS arm64 before any protocol work depends on it.

mod mesh;
mod pixels;
mod render;
mod window;

use std::path::PathBuf;

use anyhow::{Context, Result, bail};

/// Default offscreen size; a width divisible by 64 keeps readback rows aligned.
const DEFAULT_SIZE: (u32, u32) = (960, 540);
const DEFAULT_OUT: &str = "target/lithicraft-smoke.png";
/// An offline render must show at least this many marker pixels to pass.
const MIN_MARKER_PIXELS: usize = 400;

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let args = Args::parse()?;
    let mesh = mesh::Mesh::build();
    println!(
        "mesh: {} vertices, {} triangles, marker vertices {}..{}",
        mesh.vertices.len(),
        mesh.triangle_count(),
        mesh.marker_vertices.start,
        mesh.marker_vertices.end
    );
    match args.mode {
        Mode::Offscreen => run_offscreen(&args, &mesh),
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

fn run_offscreen(args: &Args, mesh: &mesh::Mesh) -> Result<()> {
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

    let stats = pixels::marker_stats(&image);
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
            "marker check failed: expected at least {MIN_MARKER_PIXELS} marker pixels in a roughly square patch, found {} with bbox {:?}",
            stats.count,
            stats.bbox
        );
    }
    println!("smoke OK");
    Ok(())
}

fn aspect(width: u32, height: u32) -> f32 {
    width as f32 / height.max(1) as f32
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Offscreen,
    Window { max_frames: u32 },
}

#[derive(Clone, Debug)]
struct Args {
    mode: Mode,
    size: (u32, u32),
    out: PathBuf,
}

impl Args {
    fn parse() -> Result<Self> {
        let mut args = Self {
            mode: Mode::Offscreen,
            size: DEFAULT_SIZE,
            out: PathBuf::from(DEFAULT_OUT),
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
                "--out" | "-o" => {
                    args.out = PathBuf::from(argv.next().context("--out needs a path")?);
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
}
