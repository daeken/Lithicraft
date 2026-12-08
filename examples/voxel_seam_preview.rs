//! Offscreen pixel proof that two adjacent owned voxel chunks render as one
//! scene.
//!
//! **What this is.** The renderer lane's multi-chunk slice. The two committed
//! `LXVB` fixtures -- `hill-with-marker.lxsub` and
//! `hill-without-marker.lxsub` -- are placed face to face along +X and meshed
//! through the tested [`voxel_neighbors::Neighborhood`] culling, so a block
//! that continues across the seam loses the face between the two chunks. The
//! example renders that neighbourhood, plus three reference frames through the
//! same camera: each chunk meshed in isolation at the origin it occupies, and
//! both chunks meshed in isolation at once (the "uncut" composite, which keeps
//! the faces cross-chunk culling removes). It fails unless:
//!
//! * the neighbourhood mesh is exactly the faces an independent walk over every
//!   solid world cell finds, and the isolated sum minus those faces is twice the
//!   number of solid cell pairs that touch across the seam;
//! * the neighbourhood frame matches the uncut composite except for at most a
//!   handful of pixels on the seam plane itself (where the far chunk's face
//!   and the near chunk's top face are coplanar and share a pixel row), so
//!   cross-chunk culling removed only faces no camera ray could see;
//! * each chunk owns pixels that the other chunk's solo frame does not
//!   reproduce, so both chunks are really in the one picture.
//!
//! It writes the neighbourhood frame, the uncut composite and their difference
//! mask. The mask is black wherever culling changed nothing, which is every
//! pixel except that seam-plane edge row.
//!
//! **What this is not.** Not Bedrock subchunk storage, not a world format, not a
//! chunk manager and not a stock Minecraft screenshot: the fixtures are
//! original `LXVB` data with file-local palettes (see `fixtures/voxel/README.md`),
//! and the only seam is the one `Neighborhood` stitches from two files. There is
//! no network, no server, no login, no stock asset and no claim that a real
//! client stitches subchunks this way. The scene is bounded at two 16x16x16
//! chunks with no lighting, ambient occlusion, block models or textures.
//!
//! The mesh, render, pixel and fixture modules are the client's own sources,
//! path-included so this example stays standalone: `main.rs`, `render.rs`, the
//! manifests and the original `--voxel-fixture` run are untouched.
//!
//! ```text
//! cargo run --example voxel_seam_preview
//! cargo run --example voxel_seam_preview -- --out target/seam.png --size 640x360
//! ```

// The client modules below are shared with the binary, which uses all of them;
// this example needs only part, so dead code there is not a defect here.
#[allow(dead_code)]
#[path = "../src/mesh.rs"]
mod mesh;
#[allow(dead_code)]
#[path = "../src/pixels.rs"]
mod pixels;
#[allow(dead_code)]
#[path = "../src/render.rs"]
mod render;
#[allow(dead_code)]
#[path = "../src/scene.rs"]
mod scene;
#[allow(dead_code)]
#[path = "../src/voxel_fixture.rs"]
mod voxel_fixture;
#[allow(dead_code)]
#[path = "../src/voxel_neighbors.rs"]
mod voxel_neighbors;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use crate::mesh::{FaceDir, Mesh, VoxelFace};
use crate::pixels::{MarkerSignature, MarkerStats, marker_stats};
use crate::render::OffscreenImage;
use crate::voxel_fixture::{
    FixturePair, PixelDiff, Subchunk, framing_camera, pixel_diff, project_to_pixels,
};
use crate::voxel_neighbors::Neighborhood;

/// The seam axis: the second chunk starts where the first one ends along +X.
const SEAM: FaceDir = FaceDir::PosX;
/// File written when `--out` is not given.
const DEFAULT_OUT: &str = "target/lithicraft-voxel-seam.png";
/// Render size used when `--size` is not given.
const DEFAULT_SIZE: (u32, u32) = (960, 540);
/// Share of the frame's pixels each chunk must own alone.
///
/// The committed pair shows about 5.5% (with marker) and 12% (without) at
/// 960x540, so one percent is a real presence check that still scales with
/// `--size`.
const MIN_CHUNK_SHARE: f64 = 0.01;
/// Share of the frame's pixels the marker block must still own.
const MIN_MARKER_SHARE: f64 = 0.0004;
/// Pixels a culled seam face may still change at the seam silhouette.
///
/// A culled face is interior to the merged solid, so removing it normally
/// changes no visible pixel. The exception is the seam plane's top edge, where
/// the far chunk's face and the near chunk's top face are coplanar and share a
/// pixel row: Metal changes one such edge pixel at 960x540. A wrongly culled
/// visible face is hundreds of pixels, far above this bound.
const MAX_CULLED_PIXELS: usize = 8;
/// Slack, in pixels, when checking that changed pixels sit on the seam plane.
const SEAM_PLANE_SLACK: f32 = 2.0;

/// What the command line asked for.
struct Request {
    out: PathBuf,
    size: (u32, u32),
}

fn main() {
    let request = match parse_args(std::env::args().skip(1)) {
        Ok(Some(request)) => request,
        Ok(None) => {
            usage();
            return;
        }
        Err(error) => {
            eprintln!("{error}");
            usage();
            std::process::exit(2);
        }
    };
    if let Err(error) = run(&request) {
        eprintln!("{error:#}");
        std::process::exit(1);
    }
}

fn usage() {
    println!(
        "usage: voxel_seam_preview [--out FILE] [--size WxH]\n\n\
         Renders two adjacent owned LXVB fixture chunks through the cross-chunk\n\
         mesher and verifies the seam face counts and pixels.\n\n\
         Defaults: --out {DEFAULT_OUT}, --size {}x{}.",
        DEFAULT_SIZE.0, DEFAULT_SIZE.1
    );
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Option<Request>, String> {
    let mut request = Request {
        out: PathBuf::from(DEFAULT_OUT),
        size: DEFAULT_SIZE,
    };
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--help" | "-h" => return Ok(None),
            "--out" | "-o" => request.out = PathBuf::from(value(&flag, &mut args)?),
            "--size" => request.size = size(&value(&flag, &mut args)?)?,
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    Ok(Some(request))
}

fn value(flag: &str, args: &mut impl Iterator<Item = String>) -> Result<String, String> {
    args.next().ok_or_else(|| format!("{flag} needs a value"))
}

fn size(value: &str) -> Result<(u32, u32), String> {
    let (width, height) = value
        .split_once(['x', 'X'])
        .ok_or_else(|| format!("--size expects WxH, got {value:?}"))?;
    let width: u32 = width
        .parse()
        .map_err(|_| format!("invalid --size width in {value:?}"))?;
    let height: u32 = height
        .parse()
        .map_err(|_| format!("invalid --size height in {value:?}"))?;
    if width == 0 || height == 0 {
        return Err(format!("--size must be non-zero, got {value:?}"));
    }
    Ok((width, height))
}

/// Loads the pair, renders the four frames, writes the PNGs and verifies them.
fn run(request: &Request) -> Result<()> {
    let pair = FixturePair::load().context("loading the committed LXVB fixture pair")?;
    let neighborhood = Neighborhood::adjoining(&pair.with_marker, &pair.without_marker, SEAM)
        .context("placing the two fixture chunks across the seam")?;
    let geometry = analyze(&pair.with_marker, &pair.without_marker, &neighborhood)?;
    let dims = pair.with_marker.dims();
    println!(
        "fixtures: LXVB {dims:?} cells, {} + {} solid cells, same file-local palette",
        pair.with_marker.solid_count(),
        pair.without_marker.solid_count()
    );
    println!(
        "seam: 2 chunks, origins [0, 0, 0] and [{}, 0, 0], {} solid cell pairs touch across it",
        dims[0], geometry.contacts
    );
    println!(
        "faces: {} + {} meshed in isolation, {} culled across the seam, {} seam faces kept, {} in the neighbourhood",
        geometry.isolated[0],
        geometry.isolated[1],
        geometry.culled,
        geometry.retained,
        geometry.seam
    );

    let instance = render::create_instance();
    let gpu = pollster::block_on(render::Gpu::init(&instance, None))
        .context("initializing wgpu (is a Metal device available?)")?;
    println!(
        "adapter: {} ({:?}, {:?})",
        gpu.adapter_info.name, gpu.adapter_info.backend, gpu.adapter_info.device_type
    );

    let frames = render_frames(&gpu, &pair, &neighborhood, request.size)?;
    let report = measure(&pair, &frames)?;

    let (seam_out, uncut_out, diff_out) = output_paths(&request.out)?;
    pixels::write_png(&seam_out, &frames.seam)?;
    pixels::write_png(&uncut_out, &frames.uncut)?;
    pixels::write_png(&diff_out, &report.diff.image)?;

    println!(
        "rendered {}x{} -> {}, {} and {}",
        request.size.0,
        request.size.1,
        seam_out.display(),
        uncut_out.display(),
        diff_out.display()
    );
    println!(
        "pixels: {} px changed by culling (seam-plane edge only); {} and {} px come only from the two chunks (floors {})",
        report.diff.count, report.visible[0], report.visible[1], report.visible_floor
    );
    match report.marker.bbox {
        Some(bbox) => println!(
            "marker: {} px in a {}x{} patch at x {}..{} y {}..{}",
            report.marker.count,
            bbox.width(),
            bbox.height(),
            bbox.min_x,
            bbox.max_x,
            bbox.min_y,
            bbox.max_y
        ),
        None => println!("marker: no marker pixels"),
    }

    report.verify()?;
    println!("voxel seam OK");
    Ok(())
}

/// The three output paths for one run, derived from the `--out` base.
fn output_paths(base: &Path) -> Result<(PathBuf, PathBuf, PathBuf)> {
    let stem = base
        .file_stem()
        .and_then(|stem| stem.to_str())
        .context("the output path needs a file name")?;
    let extension = base
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("png");
    ensure!(
        !extension.is_empty(),
        "the output path needs an extension after the dot"
    );
    let directory = base.parent().unwrap_or_else(|| Path::new(""));
    let sibling = |suffix: &str| directory.join(format!("{stem}{suffix}.{extension}"));
    Ok((sibling(""), sibling("-uncut"), sibling("-diff")))
}

/// Face counts for one two-chunk neighbourhood, before anything renders.
struct Geometry {
    /// Faces each chunk emits when meshed alone.
    isolated: [usize; 2],
    /// Faces the neighbourhood emits for both chunks together.
    seam: usize,
    /// Faces the seam removes from the isolated sum (both sides of every
    /// solid cell pair that touches across it).
    culled: usize,
    /// Seam-plane faces that remain because the cell across is empty.
    retained: usize,
    /// Solid cell pairs that touch across the seam.
    contacts: usize,
}

/// Counts the seam geometry and checks it against an independent reference.
///
/// `neighborhood` must be `Neighborhood::adjoining(first, second, +X)`: the
/// seam-plane counts below use that placement (`second` starts at `dims[0]`),
/// and the brute-force walk would reject any other layout.
fn analyze(
    first: &Subchunk,
    second: &Subchunk,
    neighborhood: &Neighborhood<'_>,
) -> Result<Geometry> {
    ensure!(
        neighborhood.chunk_count() == 2,
        "expected two chunks in the neighbourhood, found {}",
        neighborhood.chunk_count()
    );
    let dims = first.dims();
    ensure!(
        second.dims() == dims,
        "the pair's chunks are {:?} and {:?} cells",
        dims,
        second.dims()
    );
    ensure!(
        dims.iter().all(|&axis| axis > 0),
        "the fixture has an empty axis: {dims:?}"
    );

    let isolated = [first.exposed_faces().len(), second.exposed_faces().len()];
    let faces = neighborhood.exposed_faces();

    // Walk the two facing boundary layers only: every solid pair there hides
    // one face per chunk, every lone solid cell keeps its face.
    let mut contacts = 0usize;
    let mut boundary = [0usize; 2];
    for y in 0..dims[1] {
        for z in 0..dims[2] {
            let a = first.is_solid([dims[0] - 1, y, z]);
            let b = second.is_solid([0, y, z]);
            boundary[0] += usize::from(a);
            boundary[1] += usize::from(b);
            contacts += usize::from(a && b);
        }
    }
    let culled = 2 * contacts;
    ensure!(
        culled > 0,
        "the chunks share no solid cell across the seam, so this run would not exercise cross-chunk culling"
    );
    ensure!(
        isolated[0] + isolated[1] == faces.len() + culled,
        "{} + {} isolated faces minus {} culled should be {}, but the neighbourhood has {}",
        isolated[0],
        isolated[1],
        culled,
        isolated[0] + isolated[1] - culled,
        faces.len()
    );

    // Faces on the two seam planes: the first chunk's last layer facing +X and
    // the second chunk's first layer facing -X (its origin sits at `dims[0]`).
    let last = dims[0] as i32 - 1;
    let next = dims[0] as i32;
    let retained = faces
        .iter()
        .filter(|face| {
            (face.cell[0] == last && face.dir == FaceDir::PosX)
                || (face.cell[0] == next && face.dir == FaceDir::NegX)
        })
        .count();
    let retained_expected = boundary[0] + boundary[1] - culled;
    ensure!(
        retained == retained_expected,
        "{retained} seam-plane faces survive but {retained_expected} boundary cells face empty space"
    );

    ensure!(
        face_keys(&faces) == brute_force_keys(neighborhood),
        "the neighbourhood mesh disagrees with an independent walk over its solid cells"
    );

    Ok(Geometry {
        isolated,
        seam: faces.len(),
        culled,
        retained,
        contacts,
    })
}

/// Copies faces to another world position, keeping direction and color.
fn translate(faces: Vec<VoxelFace>, offset: [i32; 3]) -> Vec<VoxelFace> {
    faces
        .into_iter()
        .map(|face| VoxelFace {
            cell: [
                face.cell[0] + offset[0],
                face.cell[1] + offset[1],
                face.cell[2] + offset[2],
            ],
            ..face
        })
        .collect()
}

fn dir_index(dir: FaceDir) -> usize {
    FaceDir::ALL
        .iter()
        .position(|candidate| *candidate == dir)
        .expect("FaceDir::ALL lists every direction")
}

fn face_keys(faces: &[VoxelFace]) -> Vec<([i32; 3], usize)> {
    let mut keys: Vec<([i32; 3], usize)> = faces
        .iter()
        .map(|face| (face.cell, dir_index(face.dir)))
        .collect();
    keys.sort_unstable();
    keys
}

fn step_cell(cell: [i32; 3], dir: FaceDir) -> [i32; 3] {
    let step = dir.step();
    [cell[0] + step[0], cell[1] + step[1], cell[2] + step[2]]
}

/// Independent reference: every solid world cell emits one key per empty
/// neighbour. It never looks at the mesher's chunk traversal, so a traversal,
/// count or duplicate mistake shows up as a mismatch.
fn brute_force_keys(neighborhood: &Neighborhood<'_>) -> Vec<([i32; 3], usize)> {
    let (min, max) = neighborhood.bounds();
    let min = [min[0] as i32, min[1] as i32, min[2] as i32];
    let max = [max[0] as i32, max[1] as i32, max[2] as i32];
    let mut keys = Vec::new();
    for y in min[1]..max[1] {
        for z in min[2]..max[2] {
            for x in min[0]..max[0] {
                let cell = [x, y, z];
                if !neighborhood.is_solid(cell) {
                    continue;
                }
                for (index, dir) in FaceDir::ALL.iter().enumerate() {
                    if !neighborhood.is_solid(step_cell(cell, *dir)) {
                        keys.push((cell, index));
                    }
                }
            }
        }
    }
    keys.sort_unstable();
    keys
}

/// Four frames of the same scene through one camera.
struct Frames {
    /// Both chunks meshed as a neighbourhood; cross-chunk faces culled.
    seam: OffscreenImage,
    /// Both chunks meshed alone at the same origins; nothing culled.
    uncut: OffscreenImage,
    /// Each chunk alone at the origin it occupies.
    only: [OffscreenImage; 2],
    /// The view-projection all four frames share.
    view_proj: [[f32; 4]; 4],
}

/// Renders the neighbourhood and its three references with one fitted camera.
fn render_frames(
    gpu: &render::Gpu,
    pair: &FixturePair,
    neighborhood: &Neighborhood<'_>,
    size: (u32, u32),
) -> Result<Frames> {
    let (width, height) = size;
    ensure!(
        width > 0 && height > 0,
        "render size {width}x{height} must be non-zero"
    );
    let aspect = width as f32 / height as f32;
    let view_proj = framing_camera(neighborhood.bounds(), aspect).view_proj(aspect);

    let seam_faces = neighborhood.exposed_faces();
    let second_origin = [pair.with_marker.dims()[0] as i32, 0, 0];
    let only = [
        pair.with_marker.exposed_faces(),
        translate(pair.without_marker.exposed_faces(), second_origin),
    ];
    let mut uncut = only[0].clone();
    uncut.extend_from_slice(&only[1]);

    let render = |faces: &[VoxelFace]| -> Result<OffscreenImage> {
        let mesh = Mesh::from_voxel_faces(faces);
        let mut renderer = render::Renderer::new(gpu, render::COLOR_FORMAT, &mesh, view_proj);
        render::render_offscreen(gpu, &mut renderer, width, height)
    };

    Ok(Frames {
        seam: render(&seam_faces)?,
        uncut: render(&uncut)?,
        only: [render(&only[0])?, render(&only[1])?],
        view_proj,
    })
}

/// Everything the four frames say about the seam, before it is asserted.
struct PixelReport {
    /// Pixels the culled seam faces would have owned in the uncut composite.
    diff: PixelDiff,
    /// Per chunk: pixels the two-chunk frame reproduces from that chunk's solo
    /// frame, where the other solo frame differs and the clear color is not it.
    visible: [usize; 2],
    marker: MarkerStats,
    /// Screen bounds (min x, min y, max x, max y) of the seam surface.
    seam_plane: (f32, f32, f32, f32),
    /// Least pixels a chunk may own, scaled from the frame size.
    visible_floor: usize,
    /// Least marker pixels, scaled from the frame size.
    marker_floor: usize,
}

/// Measures the four frames without asserting, so a failure can still write
/// its images and print what it saw.
fn measure(pair: &FixturePair, frames: &Frames) -> Result<PixelReport> {
    let (width, height) = (frames.seam.width, frames.seam.height);
    for image in [
        &frames.seam,
        &frames.uncut,
        &frames.only[0],
        &frames.only[1],
    ] {
        ensure!(
            image.width == width && image.height == height,
            "frames have different sizes: {width}x{height} vs {}x{}",
            image.width,
            image.height
        );
    }

    // The fitted camera keeps the geometry away from the frame border, so all
    // four corners are the clear color; using one of them as "background"
    // needs no knowledge of the texture format's encoding.
    let background = frames.seam.pixel(0, 0);
    for (x, y) in [
        (0, 0),
        (width - 1, 0),
        (0, height - 1),
        (width - 1, height - 1),
    ] {
        ensure!(
            frames.seam.pixel(x, y) == background,
            "corner ({x}, {y}) is {:?}, not the clear color {:?}; the framing margin did not hold",
            frames.seam.pixel(x, y),
            background
        );
    }

    let diff = pixel_diff(&frames.seam, &frames.uncut)?;

    // With the neighbourhood geometry, a pixel shows either the clear color,
    // the first chunk's surface (exactly its solo frame there) or the second
    // chunk's surface (exactly its solo frame there). Requiring the *other*
    // solo frame to differ rules out a shared color and leaves pixels that only
    // this chunk can have drawn.
    let mut visible = [0usize; 2];
    for y in 0..height {
        for x in 0..width {
            let seam = frames.seam.pixel(x, y);
            let only = [frames.only[0].pixel(x, y), frames.only[1].pixel(x, y)];
            for chunk in 0..2 {
                if only[chunk] == seam
                    && only[chunk] != background
                    && only[chunk] != only[1 - chunk]
                {
                    visible[chunk] += 1;
                }
            }
        }
    }

    let marker = marker_stats(&frames.seam, &MarkerSignature::new(pair.marker_color()));
    let pixels = (width as usize) * (height as usize);
    Ok(PixelReport {
        diff,
        visible,
        marker,
        seam_plane: seam_plane_bounds(pair, &frames.view_proj, (width, height))?,
        visible_floor: ((pixels as f64 * MIN_CHUNK_SHARE) as usize).max(1),
        marker_floor: ((pixels as f64 * MIN_MARKER_SHARE) as usize).max(1),
    })
}

/// Screen bounds of the seam surface: the plane between the chunks, over the
/// solid cells of the two facing layers. A pixel outside this box cannot show a
/// seam face, so it cannot be changed by culling one.
fn seam_plane_bounds(
    pair: &FixturePair,
    view_proj: &[[f32; 4]; 4],
    size: (u32, u32),
) -> Result<(f32, f32, f32, f32)> {
    let dims = pair.with_marker.dims();
    let (mut min_y, mut max_y) = (usize::MAX, 0usize);
    let (mut min_z, mut max_z) = (usize::MAX, 0usize);
    for y in 0..dims[1] {
        for z in 0..dims[2] {
            if pair.with_marker.is_solid([dims[0] - 1, y, z])
                || pair.without_marker.is_solid([0, y, z])
            {
                min_y = min_y.min(y);
                max_y = max_y.max(y + 1);
                min_z = min_z.min(z);
                max_z = max_z.max(z + 1);
            }
        }
    }
    ensure!(
        min_y != usize::MAX,
        "neither chunk has a solid cell on the seam plane"
    );
    let x = dims[0] as f32;
    let mut bounds = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for y in [min_y as f32, max_y as f32] {
        for z in [min_z as f32, max_z as f32] {
            let (px, py) = project_to_pixels(view_proj, [x, y, z], size);
            bounds = (
                bounds.0.min(px),
                bounds.1.min(py),
                bounds.2.max(px),
                bounds.3.max(py),
            );
        }
    }
    Ok(bounds)
}

impl PixelReport {
    /// Fails unless culling changed no face the camera can see and both chunks
    /// own pixels in the one frame.
    fn verify(&self) -> Result<()> {
        ensure!(
            self.diff.count <= MAX_CULLED_PIXELS,
            "cross-chunk culling changed {} pixels (mask bbox {:?}); expected at most {MAX_CULLED_PIXELS} edge pixels",
            self.diff.count,
            self.diff.bbox
        );
        if let Some(bbox) = self.diff.bbox {
            let plane = self.seam_plane;
            ensure!(
                bbox.min_x as f32 >= plane.0 - SEAM_PLANE_SLACK
                    && bbox.min_y as f32 >= plane.1 - SEAM_PLANE_SLACK
                    && bbox.max_x as f32 <= plane.2 + SEAM_PLANE_SLACK
                    && bbox.max_y as f32 <= plane.3 + SEAM_PLANE_SLACK,
                "changed pixels at {bbox:?} are outside the projected seam surface {plane:?}"
            );
        }
        for (index, name) in ["hill-with-marker", "hill-without-marker"]
            .into_iter()
            .enumerate()
        {
            ensure!(
                self.visible[index] >= self.visible_floor,
                "only {} pixels of the two-chunk frame come from {name}; expected at least {}",
                self.visible[index],
                self.visible_floor
            );
        }
        ensure!(
            self.marker.looks_like_marker(self.marker_floor),
            "the marker block did not survive the seam: {:?} (bbox must be a {}+ px patch)",
            self.marker,
            self.marker_floor
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voxel_fixture::{FORMAT_VERSION, MAGIC};

    fn pair() -> FixturePair {
        FixturePair::load().expect("the committed fixture pair decodes")
    }

    fn adjoining(pair: &FixturePair) -> Neighborhood<'_> {
        Neighborhood::adjoining(&pair.with_marker, &pair.without_marker, SEAM)
            .expect("the committed pair adjoins along +X")
    }

    /// Encodes a chunk in the documented `LXVB` v1 layout. The format belongs
    /// to `voxel_fixture`; this local copy only builds the in-memory chunks the
    /// synthetic seam test needs.
    fn encode(dims: [usize; 3], palette: &[[u8; 4]], cells: &[u8]) -> Vec<u8> {
        assert_eq!(cells.len(), dims[0] * dims[1] * dims[2]);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&MAGIC);
        bytes.push(FORMAT_VERSION);
        bytes.push(0);
        bytes.extend_from_slice(&[
            dims[0] as u8,
            dims[1] as u8,
            dims[2] as u8,
            palette.len() as u8,
        ]);
        bytes.extend_from_slice(&[0, 0]);
        for entry in palette {
            bytes.extend_from_slice(entry);
        }
        bytes.extend_from_slice(cells);
        bytes
    }

    fn decode(dims: [usize; 3], cells: &[u8]) -> Subchunk {
        let palette = [[0, 0, 0, 0], [200, 160, 80, 255]];
        Subchunk::decode(&encode(dims, &palette, cells)).expect("valid synthetic chunk")
    }

    #[test]
    fn the_committed_pair_touches_across_the_whole_seam() {
        let pair = pair();
        let neighborhood = adjoining(&pair);
        let geometry = analyze(&pair.with_marker, &pair.without_marker, &neighborhood)
            .expect("the committed pair's seam geometry agrees");

        // Both 16x16x16 fixtures are solid for all x and z below y = 3, so the
        // facing layers touch in 16 x 3 cells and no seam face survives.
        assert_eq!(geometry.contacts, 48);
        assert_eq!(geometry.culled, 96);
        assert_eq!(geometry.retained, 0);
        assert_eq!(
            geometry.isolated[0] + geometry.isolated[1],
            geometry.seam + 96
        );
        assert!(geometry.seam > 0);
    }

    #[test]
    fn the_neighbourhood_mesh_matches_an_independent_walk() {
        let pair = pair();
        let neighborhood = adjoining(&pair);
        assert_eq!(
            face_keys(&neighborhood.exposed_faces()),
            brute_force_keys(&neighborhood)
        );
    }

    #[test]
    fn a_partial_seam_keeps_the_faces_that_face_air() {
        // Two 2x2x2 chunks whose facing layers overlap in one cell only, so two
        // faces are culled and two boundary cells keep their exposed face.
        // Cells are X fastest, then Z, then Y.
        let first = decode([2, 2, 2], &[1, 1, 1, 1, 1, 0, 0, 0]);
        let second = decode([2, 2, 2], &[1, 1, 0, 0, 1, 1, 0, 0]);
        let neighborhood =
            Neighborhood::adjoining(&first, &second, SEAM).expect("the chunks adjoin");
        let geometry =
            analyze(&first, &second, &neighborhood).expect("the partial seam geometry agrees");

        assert_eq!(geometry.contacts, 1);
        assert_eq!(geometry.culled, 2);
        assert_eq!(geometry.retained, 2);
    }

    #[test]
    fn translate_moves_cells_and_keeps_the_rest() {
        let pair = pair();
        let faces = pair.with_marker.exposed_faces();
        let moved = translate(faces.clone(), [16, 0, 0]);
        assert_eq!(moved.len(), faces.len());
        for (before, after) in faces.iter().zip(&moved) {
            assert_eq!(
                after.cell,
                [before.cell[0] + 16, before.cell[1], before.cell[2]]
            );
            assert_eq!((after.dir, after.color), (before.dir, before.color));
        }
    }

    #[test]
    fn output_paths_sit_next_to_the_named_frame() {
        let (seam, uncut, diff) = output_paths(Path::new("target/seam.png")).unwrap();
        assert_eq!(seam, PathBuf::from("target/seam.png"));
        assert_eq!(uncut, PathBuf::from("target/seam-uncut.png"));
        assert_eq!(diff, PathBuf::from("target/seam-diff.png"));

        let (seam, _, _) = output_paths(Path::new("out")).unwrap();
        assert_eq!(seam, PathBuf::from("out.png"));
        assert!(output_paths(Path::new("..")).is_err());
    }

    #[test]
    fn arguments_are_optional_and_bounded() {
        let empty = parse_args(std::iter::empty()).unwrap().expect("a request");
        assert_eq!(empty.out, PathBuf::from(DEFAULT_OUT));
        assert_eq!(empty.size, DEFAULT_SIZE);

        let request = parse_args(
            ["--out", "a.png", "--size", "320x200"]
                .into_iter()
                .map(String::from),
        )
        .unwrap()
        .expect("a request");
        assert_eq!(request.out, PathBuf::from("a.png"));
        assert_eq!(request.size, (320, 200));

        assert!(
            parse_args(["--help"].into_iter().map(String::from))
                .unwrap()
                .is_none()
        );
        assert!(parse_args(["--size", "0x10"].into_iter().map(String::from)).is_err());
        assert!(parse_args(["--size", "320"].into_iter().map(String::from)).is_err());
        assert!(parse_args(["--out"].into_iter().map(String::from)).is_err());
        assert!(parse_args(["--nope"].into_iter().map(String::from)).is_err());
    }

    /// Whether the caller said a GPU is mandatory. Unset keeps this test
    /// self-skipping, so GPU-less CI passes; `1` makes a missing adapter fail.
    fn gpu_required() -> bool {
        matches!(std::env::var("LITHICRAFT_REQUIRE_GPU").as_deref(), Ok("1"))
    }

    #[test]
    fn the_seam_frame_matches_the_uncut_composite_and_shows_both_chunks() {
        let pair = pair();
        let neighborhood = adjoining(&pair);
        analyze(&pair.with_marker, &pair.without_marker, &neighborhood)
            .expect("the seam geometry agrees");

        let instance = render::create_instance();
        let Ok(gpu) = pollster::block_on(render::Gpu::init(&instance, None)) else {
            assert!(
                !gpu_required(),
                "LITHICRAFT_REQUIRE_GPU=1 but no wgpu adapter for the {} backend",
                render::primary_backend_name()
            );
            eprintln!(
                "skipping: no wgpu adapter available for the {} backend",
                render::primary_backend_name()
            );
            return;
        };
        assert_eq!(
            format!("{:?}", gpu.adapter_info.backend),
            render::primary_backend_name(),
            "adapter {:?} is not on this platform's primary backend",
            gpu.adapter_info.name
        );

        let frames = render_frames(&gpu, &pair, &neighborhood, DEFAULT_SIZE)
            .expect("rendering the four seam frames");
        let report = measure(&pair, &frames).expect("measuring the seam frames");
        report
            .verify()
            .expect("the seam frame shows both chunks with no visible culling");
    }
}
