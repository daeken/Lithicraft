//! Opt-in offscreen proof that a camera ray selects an `LXVB` fixture cell.
//!
//! **What this is.** A visual counterpart to `src/voxel_pick.rs`. It loads the
//! committed marker fixture, builds the same `framing_camera` the fixture render
//! uses, and turns two screen pixels into bounded rays from that camera eye. The
//! first ray is aimed at the marker cell's projected centre, the second at the
//! next visible solid cell in fixed cell order. Each ray's `pick` hit is
//! highlighted by adding that one entering face to the normal fixture mesh,
//! offset [`HIGHLIGHT_OFFSET`] outward so the existing depth test draws it in
//! front. A third ray through the screen corner must miss and renders the plain
//! fixture unchanged.
//!
//! The proof writes four PNGs: the unhighlighted fixture as the control frame at
//! `--out`, the two highlighted frames at `-a` and `-b`, and a non-hit frame at
//! `-miss`. It checks, in the same process:
//!
//! * the two hit rays select two different solid cells, and one of them is the
//!   fixture's marker cell at its recorded coordinates;
//! * each frame contains its own highlight colour, the other frame's colour is
//!   absent, and the highlight's pixel box contains the projected centre of the
//!   selected face;
//! * the miss frame is byte-identical to the control frame, so no highlight is
//!   drawn without a hit.
//!
//! **The opt-in removal proof.** `--removal` adds one reversible edit to the
//! same run. It takes the cell the marker ray picked, writes `AIR` over that
//! cell's palette index in a copy of the committed file's bytes held in memory,
//! and decodes the copy, so exactly one occupied cell of the fixture becomes
//! empty and no fixture file is touched. It then checks that the same ray
//! reaches the occupied cell behind the removed one, that the frame loses every
//! marker-coloured pixel, and, after the recorded index is written back, that
//! the bytes equal the committed file again and the restored frame is
//! byte-identical to the control. That frame is written at `-removed` and the
//! restored one at `-restored`; a default run writes neither.
//!
//! **What this is not.** It is not gameplay. The edit exists only in this
//! process: nothing is saved or persisted, and no input, window,
//! `--voxel-fixture` change or menu overlay is involved. It uses the existing
//! `framing_camera`, `Mesh`, `Renderer` and offscreen readback paths; no
//! renderer code is replaced. There is no network, server, stock asset or
//! Bedrock selection or block-breaking claim, and the highlight is a Lithicraft
//! prototype convention, not a Minecraft outline.
//!
//! ```text
//! cargo run --example voxel_pick_preview
//! cargo run --example voxel_pick_preview -- --out target/pick.png --size 640x360
//! cargo run --example voxel_pick_preview -- --removal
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
// `voxel_pick` already allows dead code for its unwired binary callers, so it
// needs no outer allow here.
#[path = "../src/voxel_pick.rs"]
mod voxel_pick;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use glam::{Mat4, Vec3, Vec4};

use crate::mesh::{Mesh, VoxelFace};
use crate::pixels::{BBox, MarkerSignature, marker_stats};
use crate::render::{Camera, OffscreenImage};
use crate::voxel_fixture::{
    AIR, Cell, FixturePair, HEADER_LEN, HILL_WITH_MARKER, PALETTE_ENTRY_LEN, PixelDiff, Subchunk,
    framing_camera, pixel_diff, project_to_pixels,
};
use crate::voxel_pick::{Hit, Ray, pick};

/// Control output path when `--out` is not given; `-a`, `-b` and `-miss` are
/// siblings.
const DEFAULT_OUT: &str = "target/lithicraft-voxel-pick.png";
/// Render size used when `--size` is not given.
const DEFAULT_SIZE: (u32, u32) = (960, 540);
/// How far the selected face is pushed out of its cell, in world units.
///
/// This only has to exceed depth-buffer resolution at the fixture's camera
/// distance; it is far below one cell, so the highlight still sits on the face.
const HIGHLIGHT_OFFSET: f32 = 0.02;
/// A visible face at 960x540 covers hundreds of pixels; this floor rejects a
/// stray anti-aliasing edge or a highlight that the fixture fully occluded.
const MIN_HIGHLIGHT_PIXELS: usize = 20;
/// Slack, in pixels, when matching a highlight's box to its face centre.
const FACE_CENTRE_SLACK: f32 = 6.0;
/// First selected face colour. The fixture palette has no dominant-red block.
const HIGHLIGHT_A: [f32; 4] = [1.0, 0.02, 0.02, 1.0];
/// Second selected face colour. The fixture palette has no dominant-blue block.
const HIGHLIGHT_B: [f32; 4] = [0.02, 0.02, 1.0, 1.0];
/// The cell the marker ray reaches once the marker cell is empty.
///
/// The framing camera looks at the summit from the +X/+Y/+Z side, so the ray
/// leaves the emptied marker cell downwards and towards -X/-Z, crosses the air
/// cell `(7, 6, 7)` where the hill slopes away from the summit, and enters the
/// grass top at `(7, 5, 7)` through its +Y face. This is checked against the
/// fixture rather than assumed: the proof and its test both require this exact
/// cell, so a fixture or camera change that moves the ray fails instead of
/// silently documenting something else.
const NEXT_AFTER_REMOVAL: Cell = [7, 5, 7];

/// What the command line asked for.
struct Request {
    out: PathBuf,
    size: (u32, u32),
    /// Run the opt-in removal proof as well as the selection proof.
    removal: bool,
}

/// One camera ray, the pixel it came from, and the cell it selects.
struct Shot {
    label: &'static str,
    cell: Cell,
    pixel: (f32, f32),
    ray: Ray,
    hit: Hit,
    color: [f32; 4],
}

impl Shot {
    /// The pixel signature that identifies this shot's highlight colour.
    fn signature(&self) -> MarkerSignature {
        MarkerSignature::new(self.color)
    }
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
        "usage: voxel_pick_preview [--out FILE] [--size WxH] [--removal]\n\n\
         Casts two framing-camera rays into the owned LXVB marker fixture,\n\
         highlights each selected face in its own PNG, and proves a corner ray\n\
         misses without drawing anything. FILE is the unhighlighted control\n\
         frame; FILE-a, FILE-b and FILE-miss sit next to it.\n\n\
         --removal also removes the ray-picked marker cell in memory, checks the\n\
         ray reaches the cell behind it, writes the recorded palette index back\n\
         and requires the restored frame to match the control; it writes\n\
         FILE-removed and FILE-restored. Fixture files are never rewritten.\n\n\
         Defaults: --out {DEFAULT_OUT}, --size {}x{}.",
        DEFAULT_SIZE.0, DEFAULT_SIZE.1
    );
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Option<Request>, String> {
    let mut request = Request {
        out: PathBuf::from(DEFAULT_OUT),
        size: DEFAULT_SIZE,
        removal: false,
    };
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--help" | "-h" => return Ok(None),
            "--out" | "-o" => request.out = PathBuf::from(value(&flag, &mut args)?),
            "--size" => request.size = size(&value(&flag, &mut args)?)?,
            "--removal" => request.removal = true,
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

/// Builds the camera and two hit shots, renders four frames, writes and checks.
fn run(request: &Request) -> Result<()> {
    let pair = FixturePair::load().context("loading the committed LXVB fixture pair")?;
    let chunk = &pair.with_marker;
    let dims = chunk.dims();
    let bounds = chunk.bounds();
    let aspect = request.size.0 as f32 / request.size.1 as f32;
    let camera = framing_camera(bounds, aspect);
    let view_proj = camera.view_proj(aspect);

    println!(
        "fixture: LXVB {dims:?} cells, {} solid cells, file-local palette of {}",
        chunk.solid_count(),
        chunk.palette().len()
    );
    println!(
        "camera: eye {:?}, target {:?}, {:.1} deg vertical FOV, near {}, far {}",
        camera.eye.to_array(),
        camera.target.to_array(),
        camera.fov_y_degrees,
        camera.z_near,
        camera.z_far
    );

    let shots = choose_shots(chunk, pair.marker_cell, &camera, &view_proj, request.size)
        .context("selecting two fixture cells through the framing camera")?;
    ensure!(
        shots[0].hit.cell != shots[1].hit.cell,
        "the two camera rays selected the same cell {:?}",
        shots[0].hit.cell
    );
    let marker_shot = shots
        .iter()
        .find(|shot| shot.label == "marker")
        .with_context(|| {
            format!(
                "no camera ray selected the marker cell {:?}; this preview exists to \
                 prove that one does",
                pair.marker_cell
            )
        })?;
    ensure!(
        marker_shot.cell == pair.marker_cell && marker_shot.hit.cell == cell_i32(pair.marker_cell),
        "the marker shot entered cell {:?} through cell {:?}, not the marker cell {:?}",
        marker_shot.hit.cell,
        marker_shot.cell,
        pair.marker_cell
    );

    let miss_pixel = (0.5, 0.5);
    let miss_ray = screen_ray(&camera, &view_proj, request.size, miss_pixel)
        .context("building the screen-corner ray")?;
    let miss = pick(chunk, &miss_ray);
    ensure!(
        miss.is_none(),
        "the screen corner at {miss_pixel:?} unexpectedly selected {miss:?}; \
         the framing margin no longer leaves a background pixel"
    );

    for shot in &shots {
        println!(
            "shot {}: cell {:?} via {:?}, pixel ({:.1}, {:.1}), face {:?}, distance {:.3}",
            shot.label,
            shot.cell,
            shot.ray.direction().to_array(),
            shot.pixel.0,
            shot.pixel.1,
            shot.hit.face,
            shot.hit.distance
        );
    }
    println!("shot miss: pixel {miss_pixel:?} selects no solid cell");

    let instance = render::create_instance();
    let gpu = pollster::block_on(render::Gpu::init(&instance, None))
        .context("initializing wgpu (is a Metal device available?)")?;
    println!(
        "adapter: {} ({:?}, {:?})",
        gpu.adapter_info.name, gpu.adapter_info.backend, gpu.adapter_info.device_type
    );

    let proof = render_proof(&gpu, chunk, &shots, view_proj, request.size)?;
    // The opt-in edit runs before anything is written, so a failed proof leaves
    // no half-written sequence of frames on disk.
    let removal = if request.removal {
        Some(render_removal(
            &gpu,
            chunk,
            marker_shot,
            &proof.control,
            view_proj,
            request.size,
        )?)
    } else {
        None
    };

    let outputs = output_paths(&request.out)?;
    pixels::write_png(&outputs.control, &proof.control)?;
    pixels::write_png(&outputs.a, &proof.images[0])?;
    pixels::write_png(&outputs.b, &proof.images[1])?;
    pixels::write_png(&outputs.miss, &proof.miss)?;
    if let Some(removal) = &removal {
        pixels::write_png(&outputs.removed, &removal.removed_frame)?;
        pixels::write_png(&outputs.restored, &removal.restored_frame)?;
    }

    println!(
        "rendered {}x{} -> {}, {}, {} and {}",
        request.size.0,
        request.size.1,
        outputs.control.display(),
        outputs.a.display(),
        outputs.b.display(),
        outputs.miss.display()
    );
    for (index, shot) in shots.iter().enumerate() {
        let stats = marker_stats(&proof.images[index], &shot.signature());
        let bbox = stats.bbox.expect("a verified highlight has a pixel box");
        println!(
            "highlight {}: {} px in a {}x{} patch at x {}..{} y {}..{}",
            shot.label,
            stats.count,
            bbox.width(),
            bbox.height(),
            bbox.min_x,
            bbox.max_x,
            bbox.min_y,
            bbox.max_y
        );
    }
    println!(
        "miss: frame is byte-identical to the control frame ({} bytes)",
        proof.miss.rgba.len()
    );
    if let Some(removal) = &removal {
        println!(
            "removal: the ray picked cell {:?} through {:?} at {:.3}; it held palette index {}",
            marker_shot.cell, marker_shot.hit.face, marker_shot.hit.distance, removal.marker_index
        );
        println!(
            "removal: set to air in memory, {} -> {} solid cells; {} px differ from the \
             control and {} marker px become 0",
            chunk.solid_count(),
            removal.removed.solid_count(),
            removal.diff.count,
            removal.marker_before
        );
        println!(
            "removal: the same ray now enters {:?} through {:?} at {:.3}",
            removal.next_hit.cell, removal.next_hit.face, removal.next_hit.distance
        );
        println!(
            "restore: index {} written back, {} solid cells again; bytes equal the committed \
             file and the frame is byte-identical to the control ({} bytes)",
            removal.marker_index,
            removal.restored.solid_count(),
            removal.restored_frame.rgba.len()
        );
        println!(
            "removal: wrote {} and {}",
            outputs.removed.display(),
            outputs.restored.display()
        );
    }
    println!("voxel pick preview OK (offscreen, offline, no stock claim)");
    Ok(())
}

/// The four frames one proof run produces, all from one camera and viewport.
struct Proof {
    /// The fixture with no highlight: the control frame, written at `--out`.
    control: OffscreenImage,
    /// One highlighted frame per hit shot, in shot order.
    images: Vec<OffscreenImage>,
    /// A second render of the same unhighlighted fixture: the miss frame.
    miss: OffscreenImage,
}

/// Renders the control, both highlights and the miss frame, then checks them.
///
/// The miss frame is a separate draw of the same unhighlighted mesh, so
/// `miss == control` shows that a frame without a hit carries no highlight. That
/// equality is asserted here, before anything is written to disk.
fn render_proof(
    gpu: &render::Gpu,
    chunk: &Subchunk,
    shots: &[Shot],
    view_proj: [[f32; 4]; 4],
    size: (u32, u32),
) -> Result<Proof> {
    let faces = chunk.exposed_faces();
    let base_mesh = Mesh::from_voxel_faces(&faces);
    let control = render_mesh(gpu, &base_mesh, view_proj, size)?;
    let signatures = [
        MarkerSignature::new(HIGHLIGHT_A),
        MarkerSignature::new(HIGHLIGHT_B),
    ];
    for (index, signature) in signatures.iter().enumerate() {
        let stray = marker_stats(&control, signature).count;
        ensure!(
            stray == 0,
            "the unhighlighted fixture already contains {stray} pixels of highlight colour {index}"
        );
    }

    let mut images = Vec::with_capacity(shots.len());
    for (index, shot) in shots.iter().enumerate() {
        let mesh = highlighted_mesh(&faces, &shot.hit, shot.color)?;
        let image = render_mesh(gpu, &mesh, view_proj, size)?;
        let other = (index + 1) % signatures.len();
        verify_highlight(
            &image,
            shot,
            &signatures[index],
            &signatures[other],
            &view_proj,
            size,
        )?;
        images.push(image);
    }

    let miss = render_mesh(gpu, &base_mesh, view_proj, size)?;
    ensure!(
        miss == control,
        "the unhighlighted fixture rendered differently on a second draw, so the \
         miss frame cannot stand as a clean control"
    );
    Ok(Proof {
        control,
        images,
        miss,
    })
}

/// Finds two visible solid cells whose projected centres select themselves.
///
/// The marker cell is tried first, because the proof is about the block the
/// fixture is named for; `run` asserts it really was selected. The rest follow
/// fixed cell order. A ray that another cell occludes is skipped, so both
/// returned shots are genuinely visible.
fn choose_shots(
    chunk: &Subchunk,
    marker: Cell,
    camera: &Camera,
    view_proj: &[[f32; 4]; 4],
    size: (u32, u32),
) -> Result<Vec<Shot>> {
    let mut candidates = vec![marker];
    candidates.extend(
        solid_cells(chunk)
            .into_iter()
            .filter(|cell| *cell != marker),
    );

    let colors = [HIGHLIGHT_A, HIGHLIGHT_B];
    let mut shots = Vec::with_capacity(2);
    for cell in candidates {
        let pixel = project_to_pixels(view_proj, cell_centre(cell), size);
        if pixel.0 < 0.0 || pixel.1 < 0.0 || pixel.0 >= size.0 as f32 || pixel.1 >= size.1 as f32 {
            continue;
        }
        let ray = screen_ray(camera, view_proj, size, pixel)?;
        let Some(hit) = pick(chunk, &ray) else {
            continue;
        };
        if hit.cell != cell_i32(cell) || hit.face.is_none() {
            continue;
        }
        let label = if cell == marker { "marker" } else { "other" };
        let color = colors[shots.len()];
        shots.push(Shot {
            label,
            cell,
            pixel,
            ray,
            hit,
            color,
        });
        if shots.len() == 2 {
            break;
        }
    }
    ensure!(
        shots.len() == 2,
        "only {} of the fixture's solid cells could be selected through the framing camera",
        shots.len()
    );
    Ok(shots)
}

/// Every solid cell in fixed X-fastest, then Z, then Y order.
fn solid_cells(chunk: &Subchunk) -> Vec<Cell> {
    let [width, height, depth] = chunk.dims();
    let mut cells = Vec::new();
    for y in 0..height {
        for z in 0..depth {
            for x in 0..width {
                let cell = [x, y, z];
                if chunk.is_solid(cell) {
                    cells.push(cell);
                }
            }
        }
    }
    cells
}

fn cell_centre(cell: Cell) -> [f32; 3] {
    [
        cell[0] as f32 + 0.5,
        cell[1] as f32 + 0.5,
        cell[2] as f32 + 0.5,
    ]
}

fn cell_i32(cell: Cell) -> [i32; 3] {
    [cell[0] as i32, cell[1] as i32, cell[2] as i32]
}

/// A bounded camera ray through one pixel, using the fixture's own camera.
fn screen_ray(
    camera: &Camera,
    view_proj: &[[f32; 4]; 4],
    size: (u32, u32),
    pixel: (f32, f32),
) -> Result<Ray> {
    ensure!(
        pixel.0 >= 0.0 && pixel.1 >= 0.0 && pixel.0 < size.0 as f32 && pixel.1 < size.1 as f32,
        "pixel {pixel:?} is outside the {}x{} frame",
        size.0,
        size.1
    );
    let inverse = Mat4::from_cols_array_2d(view_proj).inverse();
    ensure!(
        inverse.is_finite(),
        "the framing camera's view-projection is not invertible"
    );
    let ndc_x = pixel.0 / size.0 as f32 * 2.0 - 1.0;
    let ndc_y = 1.0 - pixel.1 / size.1 as f32 * 2.0;
    let far = inverse * Vec4::new(ndc_x, ndc_y, 1.0, 1.0);
    ensure!(
        far.w.is_finite() && far.w > 0.0,
        "the screen pixel {pixel:?} did not unproject to a point in front of the camera"
    );
    let far = far.truncate() / far.w;
    let direction = far - camera.eye;
    Ray::new(camera.eye.to_array(), direction.to_array(), camera.z_far)
        .with_context(|| format!("building the camera ray for pixel {pixel:?}"))
}

/// The fixture mesh plus one offset quad for the selected entering face.
fn highlighted_mesh(faces: &[VoxelFace], hit: &Hit, color: [f32; 4]) -> Result<Mesh> {
    let dir = hit
        .face
        .context("a selected hit must have an entering face")?;
    let mut highlight = Mesh::from_voxel_faces(&[VoxelFace {
        cell: hit.cell,
        dir,
        color,
    }]);
    let step = dir.step();
    let normal = Vec3::new(step[0] as f32, step[1] as f32, step[2] as f32);
    ensure!(
        (normal.length() - 1.0).abs() < 1e-6,
        "face direction {:?} is not a unit axis",
        step
    );
    for vertex in &mut highlight.vertices {
        vertex.position =
            (Vec3::from_array(vertex.position) + normal * HIGHLIGHT_OFFSET).to_array();
    }

    let mut mesh = Mesh::from_voxel_faces(faces);
    let base_index = mesh.vertices.len() as u32;
    mesh.vertices.extend(highlight.vertices);
    mesh.indices.extend(
        highlight
            .indices
            .into_iter()
            .map(|index| index + base_index),
    );
    Ok(mesh)
}

fn render_mesh(
    gpu: &render::Gpu,
    mesh: &Mesh,
    view_proj: [[f32; 4]; 4],
    size: (u32, u32),
) -> Result<OffscreenImage> {
    let mut renderer = render::Renderer::new(gpu, render::COLOR_FORMAT, mesh, view_proj);
    render::render_offscreen(gpu, &mut renderer, size.0, size.1)
}

/// Checks that `image` carries exactly this shot's highlight at the selected face.
fn verify_highlight(
    image: &OffscreenImage,
    shot: &Shot,
    signature: &MarkerSignature,
    other: &MarkerSignature,
    view_proj: &[[f32; 4]; 4],
    size: (u32, u32),
) -> Result<()> {
    let stats = marker_stats(image, signature);
    ensure!(
        stats.count >= MIN_HIGHLIGHT_PIXELS,
        "shot {} highlighted only {} pixels of cell {:?}; expected at least {MIN_HIGHLIGHT_PIXELS}",
        shot.label,
        stats.count,
        shot.hit.cell
    );
    let bbox = stats
        .bbox
        .with_context(|| format!("shot {} found no highlight pixels", shot.label))?;
    ensure!(
        bbox.width() >= 4 && bbox.height() >= 4,
        "shot {} highlight is only {}x{} pixels, too small to be a selected face",
        shot.label,
        bbox.width(),
        bbox.height()
    );

    let dir = shot
        .hit
        .face
        .context("a selected hit must have an entering face")?;
    let step = dir.step();
    let face_centre = [
        shot.hit.cell[0] as f32 + 0.5 + step[0] as f32 * (0.5 + HIGHLIGHT_OFFSET),
        shot.hit.cell[1] as f32 + 0.5 + step[1] as f32 * (0.5 + HIGHLIGHT_OFFSET),
        shot.hit.cell[2] as f32 + 0.5 + step[2] as f32 * (0.5 + HIGHLIGHT_OFFSET),
    ];
    let centre_px = project_to_pixels(view_proj, face_centre, size);
    ensure!(
        bbox_contains(bbox, centre_px, FACE_CENTRE_SLACK),
        "shot {} highlight box {:?} does not contain the selected face centre {centre_px:?}",
        shot.label,
        bbox
    );

    let stray = marker_stats(image, other).count;
    ensure!(
        stray == 0,
        "shot {} frame contains {stray} pixels of the other highlight colour",
        shot.label
    );
    Ok(())
}

fn bbox_contains(bbox: BBox, point: (f32, f32), slack: f32) -> bool {
    point.0 >= bbox.min_x as f32 - slack
        && point.0 <= bbox.max_x as f32 + slack
        && point.1 >= bbox.min_y as f32 - slack
        && point.1 <= bbox.max_y as f32 + slack
}

/// Offset of one cell's palette index in an `LXVB` file.
///
/// This is the layout `fixtures/voxel/README.md` documents: a fixed header, four
/// bytes per palette entry, then one index per cell with X fastest, then Z, then
/// Y. [`edited_copy`] decodes what it writes here and compares every cell, so a
/// mistake in this arithmetic cannot pass silently.
fn cell_offset(dims: [usize; 3], palette_len: usize, cell: Cell) -> usize {
    HEADER_LEN + palette_len * PALETTE_ENTRY_LEN + (cell[1] * dims[2] + cell[2]) * dims[0] + cell[0]
}

/// Every cell of a subchunk in fixed X-fastest, then Z, then Y order.
fn all_cells(dims: [usize; 3]) -> Vec<Cell> {
    let [width, height, depth] = dims;
    let mut cells = Vec::with_capacity(width * height * depth);
    for y in 0..height {
        for z in 0..depth {
            for x in 0..width {
                cells.push([x, y, z]);
            }
        }
    }
    cells
}

/// A copy of the committed fixture bytes and the chunk they decode to.
struct EditedCopy {
    /// `source` with one cell's palette index replaced, and no other byte.
    bytes: Vec<u8>,
    /// The chunk [`Subchunk::decode`] reads out of those bytes.
    chunk: Subchunk,
}

/// Rewrites one cell's palette index in an in-memory copy of `source`.
fn replaced_cell(source: &[u8], chunk: &Subchunk, cell: Cell, index: u8) -> Result<Vec<u8>> {
    let offset = cell_offset(chunk.dims(), chunk.palette().len(), cell);
    let mut bytes = source.to_vec();
    let stored = bytes.get(offset).copied().with_context(|| {
        format!(
            "cell {cell:?} maps to byte {offset}, past the {}-byte file",
            source.len()
        )
    })?;
    ensure!(
        Some(stored) == chunk.index(cell),
        "byte {offset} holds index {stored} but the decoded cell {cell:?} holds {:?}",
        chunk.index(cell)
    );
    bytes[offset] = index;
    Ok(bytes)
}

/// `source` with one cell's index replaced, decoded and proven to differ nowhere else.
///
/// A write that restores the index already stored in the file changes no cell at
/// all, which is why this checks the changed set rather than requiring exactly
/// one. The result is a real [`Subchunk`], so the picker and the mesher see it
/// exactly as they see a decoded file. Nothing is written anywhere.
fn edited_copy(source: &[u8], chunk: &Subchunk, cell: Cell, index: u8) -> Result<EditedCopy> {
    let bytes = replaced_cell(source, chunk, cell, index)?;
    let edited = Subchunk::decode(&bytes).context("decoding the edited in-memory fixture")?;
    ensure!(
        edited.dims() == chunk.dims() && edited.palette() == chunk.palette(),
        "editing cell {cell:?} changed the fixture's dims or palette"
    );
    let changed: Vec<Cell> = all_cells(chunk.dims())
        .into_iter()
        .filter(|&cell| edited.index(cell) != chunk.index(cell))
        .collect();
    ensure!(
        changed.iter().all(|&changed| changed == cell),
        "editing cell {cell:?} also changed cells {changed:?}"
    );
    ensure!(
        edited.index(cell) == Some(index),
        "cell {cell:?} holds {:?} after the edit instead of index {index}",
        edited.index(cell)
    );
    Ok(EditedCopy {
        bytes,
        chunk: edited,
    })
}

/// One in-memory removal of the ray-picked cell and its exact undo.
struct RemovalProof {
    /// The fixture with the picked cell empty.
    removed: Subchunk,
    /// The fixture with the recorded index written back.
    restored: Subchunk,
    /// Palette index the picked cell carried before the removal.
    marker_index: u8,
    /// Where the same ray lands once that cell is empty.
    next_hit: Hit,
    /// What changed between the control frame and the removal frame.
    diff: PixelDiff,
    /// Marker-coloured pixels in the control frame, for the report.
    marker_before: usize,
    /// The frame with the picked cell empty.
    removed_frame: OffscreenImage,
    /// The frame after the undo.
    restored_frame: OffscreenImage,
}

/// Removes the ray-picked cell in memory, checks it, then restores it exactly.
///
/// `marker_shot` is the shot [`choose_shots`] aimed at the marker cell, so the
/// cell removed here is the one a camera ray actually selected. The undo writes
/// back the recorded index, not merely any solid one, and is checked against the
/// committed file's bytes rather than against a second decode of them.
fn render_removal(
    gpu: &render::Gpu,
    chunk: &Subchunk,
    marker_shot: &Shot,
    control: &OffscreenImage,
    view_proj: [[f32; 4]; 4],
    size: (u32, u32),
) -> Result<RemovalProof> {
    ensure!(
        Subchunk::decode(HILL_WITH_MARKER)? == *chunk,
        "the removal proof edits the committed file, but the chunk it got is not that file"
    );
    let marker = marker_shot.cell;
    ensure!(
        marker_shot.hit.cell == cell_i32(marker),
        "the marker shot entered cell {:?}, not the marker cell {marker:?}",
        marker_shot.hit.cell
    );
    let marker_index = chunk
        .index(marker)
        .with_context(|| format!("the marker cell {marker:?} is outside the subchunk"))?;
    ensure!(
        marker_index != AIR,
        "the ray picked cell {marker:?}, which already holds air"
    );

    // Remove exactly that cell, in a copy of the file's bytes.
    let removed = edited_copy(HILL_WITH_MARKER, chunk, marker, AIR)?;
    ensure!(
        !removed.chunk.is_solid(marker) && removed.chunk.solid_count() + 1 == chunk.solid_count(),
        "the removal left {} solid cells, expected one fewer than {}",
        removed.chunk.solid_count(),
        chunk.solid_count()
    );
    let removed_frame = render_mesh(
        gpu,
        &Mesh::from_voxel_faces(&removed.chunk.exposed_faces()),
        view_proj,
        size,
    )?;

    // The block is gone from the picture, and the hill behind it is not.
    let marker_signature = MarkerSignature::new(chunk.color(marker_index));
    let marker_before = marker_stats(control, &marker_signature).count;
    ensure!(
        marker_before >= MIN_HIGHLIGHT_PIXELS,
        "the control frame shows only {marker_before} marker-coloured pixels, so the \
         removal has nothing visible to remove"
    );
    let marker_after = marker_stats(&removed_frame, &marker_signature).count;
    ensure!(
        marker_after == 0,
        "the frame still shows {marker_after} marker-coloured pixels after removing {marker:?}"
    );
    let diff = pixel_diff(control, &removed_frame)?;
    ensure!(
        diff.count >= MIN_HIGHLIGHT_PIXELS && diff.bbox.is_some(),
        "removing cell {marker:?} changed only {} pixels of the frame",
        diff.count
    );

    // The same ray now reaches the occupied cell behind the one it removed.
    let next_hit = pick(&removed.chunk, &marker_shot.ray).with_context(|| {
        format!(
            "the marker ray reaches no solid cell once {marker:?} is empty; \
             this proof documents cell {NEXT_AFTER_REMOVAL:?} behind it"
        )
    })?;
    ensure!(
        next_hit.cell == cell_i32(NEXT_AFTER_REMOVAL),
        "with {marker:?} empty the ray enters {:?} through {:?} at {:.3}, not the \
         documented cell {NEXT_AFTER_REMOVAL:?}",
        next_hit.cell,
        next_hit.face,
        next_hit.distance
    );
    ensure!(
        next_hit.distance > marker_shot.hit.distance,
        "the next cell is at {:.3}, not past the removed block at {:.3}",
        next_hit.distance,
        marker_shot.hit.distance
    );
    ensure!(
        next_hit.face.is_some() && removed.chunk.is_solid(NEXT_AFTER_REMOVAL),
        "the ray's next hit {:?} is not an occupied cell entered through a face",
        next_hit
    );

    // Undo: write the recorded index back and require the committed bytes.
    let restored = edited_copy(HILL_WITH_MARKER, chunk, marker, marker_index)?;
    ensure!(
        restored.bytes == HILL_WITH_MARKER,
        "the restored copy is not byte-identical to the committed fixture file"
    );
    ensure!(
        restored.chunk == *chunk,
        "the restored chunk differs from the original it was removed from"
    );
    ensure!(
        restored.chunk.exposed_faces() == chunk.exposed_faces(),
        "the restored fixture meshes differently from the original"
    );
    let restored_frame = render_mesh(
        gpu,
        &Mesh::from_voxel_faces(&restored.chunk.exposed_faces()),
        view_proj,
        size,
    )?;
    ensure!(
        restored_frame == *control,
        "the restored frame is not byte-identical to the control frame"
    );
    Ok(RemovalProof {
        removed: removed.chunk,
        restored: restored.chunk,
        marker_index,
        next_hit,
        diff,
        marker_before,
        removed_frame,
        restored_frame,
    })
}
/// The four output paths for one run, all derived from the `--out` base.
struct Outputs {
    /// The unhighlighted control frame, at exactly the `--out` path.
    control: PathBuf,
    /// The first shot's highlighted frame.
    a: PathBuf,
    /// The second shot's highlighted frame.
    b: PathBuf,
    /// The frame drawn for the ray that missed.
    miss: PathBuf,
    /// The frame with the ray-picked cell removed; `--removal` only.
    removed: PathBuf,
    /// The frame after the removal was undone; `--removal` only.
    restored: PathBuf,
}

fn output_paths(base: &Path) -> Result<Outputs> {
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
    Ok(Outputs {
        control: sibling(""),
        a: sibling("-a"),
        b: sibling("-b"),
        miss: sibling("-miss"),
        removed: sibling("-removed"),
        restored: sibling("-restored"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_camera(size: (u32, u32)) -> (FixturePair, Camera, [[f32; 4]; 4]) {
        let pair = FixturePair::load().expect("fixture pair decodes");
        let aspect = size.0 as f32 / size.1 as f32;
        let camera = framing_camera(pair.with_marker.bounds(), aspect);
        let view_proj = camera.view_proj(aspect);
        (pair, camera, view_proj)
    }

    #[test]
    fn two_projected_centre_rays_select_two_different_cells() {
        for size in [(960, 540), (641, 359)] {
            let (pair, camera, view_proj) = fixture_camera(size);
            let shots = choose_shots(
                &pair.with_marker,
                pair.marker_cell,
                &camera,
                &view_proj,
                size,
            )
            .expect("two visible fixture cells");
            assert_eq!(shots.len(), 2);
            assert_ne!(shots[0].hit.cell, shots[1].hit.cell);
            assert_ne!(shots[0].pixel, shots[1].pixel);
            assert_ne!(shots[0].ray.direction(), shots[1].ray.direction());
            assert!(shots.iter().all(|shot| shot.hit.face.is_some()));

            let marker = shots
                .iter()
                .find(|shot| shot.label == "marker")
                .expect("the marker cell is selectable");
            assert_eq!(marker.cell, pair.marker_cell);
            assert_eq!(marker.hit.cell, cell_i32(pair.marker_cell));
            assert_eq!(marker.cell, [8, 6, 8]);
        }
    }

    #[test]
    fn screen_corner_ray_misses_the_fixture() {
        let (pair, camera, view_proj) = fixture_camera((960, 540));
        let ray = screen_ray(&camera, &view_proj, (960, 540), (0.5, 0.5))
            .expect("a camera ray through the corner");
        assert!(pick(&pair.with_marker, &ray).is_none());
    }

    #[test]
    fn highlight_mesh_adds_one_offset_quad_in_front_of_the_face() {
        let (pair, _, _) = fixture_camera((960, 540));
        let faces = pair.with_marker.exposed_faces();
        let hit = Hit {
            cell: cell_i32(pair.marker_cell),
            face: Some(mesh::FaceDir::PosY),
            distance: 1.0,
        };
        let mesh = highlighted_mesh(&faces, &hit, HIGHLIGHT_A).expect("highlight mesh");
        let base = Mesh::from_voxel_faces(&faces);
        assert_eq!(mesh.vertices.len(), base.vertices.len() + 4);
        assert_eq!(mesh.indices.len(), base.indices.len() + 6);

        let mut reference = Mesh::from_voxel_faces(&[VoxelFace {
            cell: hit.cell,
            dir: mesh::FaceDir::PosY,
            color: HIGHLIGHT_A,
        }]);
        for vertex in &mut reference.vertices {
            vertex.position[1] += HIGHLIGHT_OFFSET;
        }
        for (got, want) in mesh.vertices[base.vertices.len()..]
            .iter()
            .zip(&reference.vertices)
        {
            assert!((0..3).all(|axis| (got.position[axis] - want.position[axis]).abs() < 1e-6));
            assert_eq!(got.color, HIGHLIGHT_A);
        }
        assert_eq!(
            &mesh.indices[base.indices.len()..],
            reference
                .indices
                .iter()
                .map(|index| index + base.vertices.len() as u32)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn arguments_default_and_validate() {
        let request = parse_args(std::iter::empty()).unwrap().expect("a request");
        assert_eq!(request.out, PathBuf::from(DEFAULT_OUT));
        assert_eq!(request.size, DEFAULT_SIZE);
        assert!(!request.removal, "the removal proof must be opt-in");

        let request = parse_args(
            ["--out", "a.png", "--size", "320x200"]
                .into_iter()
                .map(String::from),
        )
        .unwrap()
        .expect("a request");
        assert_eq!(request.out, PathBuf::from("a.png"));
        assert_eq!(request.size, (320, 200));

        let request = parse_args(["--removal"].into_iter().map(String::from))
            .unwrap()
            .expect("a request");
        assert!(request.removal);
        assert_eq!(request.out, PathBuf::from(DEFAULT_OUT));
        assert_eq!(request.size, DEFAULT_SIZE);

        assert!(
            parse_args(["--help"].into_iter().map(String::from))
                .unwrap()
                .is_none()
        );
        for bad in [
            vec!["--size", "0x10"],
            vec!["--size", "320"],
            vec!["--out"],
            vec!["--nope"],
        ] {
            let failed = parse_args(bad.iter().copied().map(String::from)).is_err();
            assert!(failed, "{bad:?} should fail");
        }
    }

    #[test]
    fn output_paths_are_siblings_of_the_base() {
        let outputs = output_paths(Path::new("target/pick.png")).expect("paths");
        assert_eq!(outputs.control, PathBuf::from("target/pick.png"));
        assert_eq!(outputs.a, PathBuf::from("target/pick-a.png"));
        assert_eq!(outputs.b, PathBuf::from("target/pick-b.png"));
        assert_eq!(outputs.miss, PathBuf::from("target/pick-miss.png"));
        assert_eq!(outputs.removed, PathBuf::from("target/pick-removed.png"));
        assert_eq!(outputs.restored, PathBuf::from("target/pick-restored.png"));

        let outputs = output_paths(Path::new("pick")).expect("a path with no directory");
        assert_eq!(outputs.control, PathBuf::from("pick.png"));
        assert!(output_paths(Path::new("..")).is_err());
    }

    /// Whether the caller said a GPU is mandatory. Unset keeps this test
    /// self-skipping, so GPU-less CI passes; `1` makes a missing adapter fail.
    fn gpu_required() -> bool {
        matches!(std::env::var("LITHICRAFT_REQUIRE_GPU").as_deref(), Ok("1"))
    }

    #[test]
    fn highlighted_frames_differ_from_the_control_and_the_miss_matches_it() {
        let size = DEFAULT_SIZE;
        let (pair, camera, view_proj) = fixture_camera(size);
        let shots = choose_shots(
            &pair.with_marker,
            pair.marker_cell,
            &camera,
            &view_proj,
            size,
        )
        .expect("two visible fixture cells");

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

        let proof = render_proof(&gpu, &pair.with_marker, &shots, view_proj, size)
            .expect("the four frames agree with the selected cells");
        assert_eq!(proof.images.len(), 2);
        assert_eq!(proof.miss, proof.control);
        assert_eq!(proof.control.width, size.0);
        assert_eq!(proof.control.height, size.1);
        for image in &proof.images {
            assert_ne!(image, &proof.control);
        }
    }

    #[test]
    fn the_removal_rewrites_exactly_one_byte_and_one_cell() {
        let pair = FixturePair::load().expect("fixture pair decodes");
        let chunk = &pair.with_marker;
        let marker = pair.marker_cell;
        let removed = edited_copy(HILL_WITH_MARKER, chunk, marker, AIR).expect("an in-memory edit");

        let differing: Vec<usize> = HILL_WITH_MARKER
            .iter()
            .zip(&removed.bytes)
            .enumerate()
            .filter(|(_, (before, after))| before != after)
            .map(|(at, _)| at)
            .collect();
        assert_eq!(
            differing,
            [cell_offset(chunk.dims(), chunk.palette().len(), marker)],
            "the removal must rewrite the marker cell's index byte and nothing else"
        );
        assert_eq!(removed.bytes.len(), HILL_WITH_MARKER.len());
        assert_eq!(removed.chunk.dims(), chunk.dims());
        assert_eq!(removed.chunk.palette(), chunk.palette());

        assert_eq!(removed.chunk.index(marker), Some(AIR));
        assert!(!removed.chunk.is_solid(marker));
        assert_eq!(removed.chunk.solid_count() + 1, chunk.solid_count());
        let survivors = all_cells(chunk.dims())
            .into_iter()
            .filter(|&cell| cell != marker && removed.chunk.index(cell) != chunk.index(cell))
            .count();
        assert_eq!(survivors, 0, "no other cell may change");
        // The removal really is visible to the mesher, not just to the indices.
        let before = chunk.exposed_faces();
        let after = removed.chunk.exposed_faces();
        assert_ne!(after, before);
        assert!(
            before.len() > after.len(),
            "removing a block can only stop drawing its own faces: {} -> {}",
            before.len(),
            after.len()
        );
    }

    #[test]
    fn the_recorded_index_restores_the_committed_fixture() {
        let pair = FixturePair::load().expect("fixture pair decodes");
        let chunk = &pair.with_marker;
        let marker = pair.marker_cell;
        let index = chunk
            .index(marker)
            .expect("the marker cell is inside the chunk");

        let removed = edited_copy(HILL_WITH_MARKER, chunk, marker, AIR).expect("a removal");
        assert!(!removed.chunk.is_solid(marker));

        let restored = edited_copy(HILL_WITH_MARKER, chunk, marker, index).expect("an undo");
        assert_eq!(restored.bytes, HILL_WITH_MARKER);
        assert_eq!(restored.chunk.index(marker), Some(index));
        assert_eq!(restored.chunk.solid_count(), chunk.solid_count());
        assert_eq!(restored.chunk, *chunk);
        assert_eq!(restored.chunk.exposed_faces(), chunk.exposed_faces());

        let original = Mesh::from_voxel_faces(&chunk.exposed_faces());
        let after = Mesh::from_voxel_faces(&restored.chunk.exposed_faces());
        assert_eq!(original.vertices, after.vertices);
        assert_eq!(original.indices, after.indices);
    }

    #[test]
    fn the_marker_ray_reaches_the_documented_cell_once_the_marker_is_gone() {
        let size = DEFAULT_SIZE;
        let (pair, camera, view_proj) = fixture_camera(size);
        let shots = choose_shots(
            &pair.with_marker,
            pair.marker_cell,
            &camera,
            &view_proj,
            size,
        )
        .expect("two visible fixture cells");
        let marker_shot = shots
            .iter()
            .find(|shot| shot.label == "marker")
            .expect("the marker cell is selectable");
        assert_eq!(marker_shot.hit.cell, cell_i32(pair.marker_cell));

        let removed = edited_copy(HILL_WITH_MARKER, &pair.with_marker, marker_shot.cell, AIR)
            .expect("a removal");
        let next = pick(&removed.chunk, &marker_shot.ray)
            .expect("the ray reaches the cell behind the marker");
        assert_eq!(next.cell, cell_i32(NEXT_AFTER_REMOVAL));
        assert_eq!(next.cell, [7, 5, 7]);
        assert_eq!(
            next.face,
            Some(mesh::FaceDir::PosY),
            "the grass top behind the marker is entered from above"
        );
        assert!(
            next.distance > marker_shot.hit.distance,
            "the next hit must be past the removed block: {} vs {}",
            next.distance,
            marker_shot.hit.distance
        );
        assert!(removed.chunk.is_solid(NEXT_AFTER_REMOVAL));
        // The unedited fixture still selects the marker cell at the same pixel.
        assert_eq!(
            pick(&pair.with_marker, &marker_shot.ray).map(|hit| hit.cell),
            Some(cell_i32(pair.marker_cell))
        );
    }

    #[test]
    fn the_removal_changes_the_frame_and_the_restore_matches_the_control() {
        let size = DEFAULT_SIZE;
        let (pair, camera, view_proj) = fixture_camera(size);
        let shots = choose_shots(
            &pair.with_marker,
            pair.marker_cell,
            &camera,
            &view_proj,
            size,
        )
        .expect("two visible fixture cells");
        let marker_shot = shots
            .iter()
            .find(|shot| shot.label == "marker")
            .expect("the marker cell is selectable");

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

        let control = render_mesh(
            &gpu,
            &Mesh::from_voxel_faces(&pair.with_marker.exposed_faces()),
            view_proj,
            size,
        )
        .expect("the control frame");
        let proof = render_removal(
            &gpu,
            &pair.with_marker,
            marker_shot,
            &control,
            view_proj,
            size,
        )
        .expect("the removal and its undo agree with the fixture");
        println!(
            "metal: {} px changed by the removal, {} marker px -> 0, {} solid cells -> {}, \
             restored frame == control ({} bytes)",
            proof.diff.count,
            proof.marker_before,
            pair.with_marker.solid_count(),
            proof.removed.solid_count(),
            proof.restored_frame.rgba.len()
        );
        assert_ne!(proof.removed_frame, control);
        assert_eq!(proof.restored_frame, control);
        assert_eq!(proof.restored, pair.with_marker);
        assert_eq!(proof.next_hit.cell, cell_i32(NEXT_AFTER_REMOVAL));
    }
}
