//! Owned voxel fixture: palette/index bytes, normalized cells, exposed faces,
//! pixels.
//!
//! # What this format is, and what it is not
//!
//! `LXVB` is Lithicraft's own container for one bounded subchunk of voxels. It
//! exists so the world-to-pixels path can be exercised offline with data that
//! is entirely ours: file layout, version byte, palette rules, cell ordering
//! and bounds are defined here and nowhere else.
//!
//! It is **not** the Bedrock subchunk format. This module decodes no Mojang
//! data, shares no field layout with Bedrock's storage, and supports no
//! compatibility claim about a Bedrock world file or server. The palette is
//! file-local: there is no global block registry, so the same index in two
//! files may mean two different colors. Every color in the committed fixtures
//! is an original placeholder, not a Minecraft asset.
//!
//! # Layout (all integers little-endian, fixed width as shown)
//!
//! ```text
//! offset 0   magic      4 bytes   ASCII `LXVB`
//! offset 4   version    1 byte    1
//! offset 5   flags      1 byte    must be 0
//! offset 6   width      1 byte    cells along +X, 1..=16
//! offset 7   height     1 byte    cells along +Y, 1..=16
//! offset 8   depth      1 byte    cells along +Z, 1..=16
//! offset 9   palette    1 byte    palette entries, 2..=16
//! offset 10  reserved   2 bytes   must be 0
//! offset 12  palette    palette * 4 bytes, RGBA8 per entry
//! ...        cells      width * height * depth bytes, one palette index each
//! ```
//!
//! Palette index 0 is air and its entry is all zeros; the other entries must be
//! opaque. Cells are stored with X fastest, then Z, then Y, so the index of cell
//! `(x, y, z)` is `(y * depth + z) * width + x`. The file must be exactly as long
//! as its header says: a short or padded file is rejected rather than guessed at.
//!
//! # Normalized coordinates
//!
//! Cell `(x, y, z)` occupies the unit cube `[x, x + 1] x [y, y + 1] x [z, z + 1]`
//! in world units, with the subchunk's low corner at the origin. Decoding
//! produces those integer cells and nothing scales, offsets or rotates them
//! afterwards; the mesher and the camera see the same coordinates.
//!
//! # The committed pair
//!
//! [`HILL_WITH_MARKER`] and [`HILL_WITHOUT_MARKER`] are two 16x16x16 files whose
//! bytes differ in exactly one cell: the single marker block on the hill's
//! summit. Rendering both through one camera shows that changing that block and
//! nothing else changes exactly the marker's pixels.
//!
//! Nothing in this module falls back to the synthetic smoke scene: the fixture
//! command decodes these bytes or it fails.

use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use glam::{Mat4, Vec3};

use crate::mesh::{FaceDir, Mesh, VoxelFace};
use crate::pixels::{self, BBox, MarkerSignature, MarkerStats, marker_stats};
use crate::render::{self, Camera, OffscreenImage};

/// File magic, ASCII `LXVB`.
pub const MAGIC: [u8; 4] = *b"LXVB";
/// The only format version this build reads.
pub const FORMAT_VERSION: u8 = 1;
/// Largest supported extent along any axis, in cells.
pub const MAX_AXIS: usize = 16;
/// Largest supported cell count, which bounds every decode allocation.
pub const MAX_CELLS: usize = MAX_AXIS * MAX_AXIS * MAX_AXIS;
/// Palette index reserved for empty space.
pub const AIR: u8 = 0;
/// Header length in bytes, magic through the reserved bytes.
pub const HEADER_LEN: usize = 12;
/// Bytes per palette entry (RGBA8).
pub const PALETTE_ENTRY_LEN: usize = 4;
/// Vertical field of view used to frame the fixture.
pub const FOV_Y_DEGREES: f32 = 42.0;
/// Extra camera distance beyond the exact fit, as a multiplier.
pub const FRAMING_MARGIN: f32 = 1.12;
/// Marker pixels the offline check requires before it passes.
pub const MIN_MARKER_PIXELS: usize = 200;

/// A cell position inside a subchunk, counted in cells from the low corner.
pub type Cell = [usize; 3];

/// A decoded `LXVB` subchunk in normalized world coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct Subchunk {
    dims: [usize; 3],
    palette: Vec<[f32; 4]>,
    cells: Vec<u8>,
}

impl Subchunk {
    /// Decodes an `LXVB` file, rejecting anything outside the documented bounds.
    ///
    /// Every rejection is an error, never a partial decode and never a fallback
    /// scene: unsupported versions, bad dims, mismatched lengths, out-of-range
    /// palette indices and unusable palette entries all fail here.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(
            bytes.len() >= HEADER_LEN,
            "voxel fixture is {} bytes, shorter than the {HEADER_LEN}-byte header",
            bytes.len()
        );
        ensure!(
            bytes[..MAGIC.len()] == MAGIC,
            "voxel fixture does not start with the LXVB magic"
        );
        ensure!(
            bytes[4] == FORMAT_VERSION,
            "voxel fixture version {} is unsupported; this build reads version {FORMAT_VERSION}",
            bytes[4]
        );
        ensure!(
            bytes[5] == 0,
            "voxel fixture flags are {}, expected 0",
            bytes[5]
        );
        let dims = [bytes[6] as usize, bytes[7] as usize, bytes[8] as usize];
        let palette_len = bytes[9] as usize;
        ensure!(
            dims.iter().all(|axis| (1..=MAX_AXIS).contains(axis)),
            "voxel fixture dims {dims:?} are outside 1..={MAX_AXIS} cells per axis"
        );
        ensure!(
            (2..=MAX_AXIS).contains(&palette_len),
            "voxel fixture palette length {palette_len} is outside 2..={MAX_AXIS} (index {AIR} is air)"
        );
        ensure!(
            bytes[10] == 0 && bytes[11] == 0,
            "voxel fixture reserved header bytes must be zero"
        );

        let volume = dims[0] * dims[1] * dims[2];
        debug_assert!(volume <= MAX_CELLS);
        let palette_bytes = palette_len * PALETTE_ENTRY_LEN;
        let expected_len = HEADER_LEN + palette_bytes + volume;
        ensure!(
            bytes.len() == expected_len,
            "voxel fixture is {} bytes; its header ({dims:?} cells, {palette_len} palette entries) needs {expected_len}",
            bytes.len()
        );

        let mut palette = Vec::with_capacity(palette_len);
        for (index, entry) in bytes[HEADER_LEN..HEADER_LEN + palette_bytes]
            .as_chunks::<PALETTE_ENTRY_LEN>()
            .0
            .iter()
            .enumerate()
        {
            let [r, g, b, a] = *entry;
            if index == AIR as usize {
                ensure!(
                    [r, g, b, a] == [0, 0, 0, 0],
                    "voxel fixture air entry is {entry:?}, expected all zeros"
                );
            } else {
                ensure!(
                    a == u8::MAX,
                    "voxel fixture palette entry {index} is not opaque (alpha {a})"
                );
            }
            palette.push([
                f32::from(r) / 255.0,
                f32::from(g) / 255.0,
                f32::from(b) / 255.0,
                1.0,
            ]);
        }
        // Air carries no color, so it can never be mistaken for a block.
        palette[AIR as usize][3] = 0.0;

        let cells = bytes[HEADER_LEN + palette_bytes..].to_vec();
        for (offset, &index) in cells.iter().enumerate() {
            ensure!(
                (index as usize) < palette_len,
                "voxel cell {offset} has palette index {index}, outside the {palette_len}-entry palette"
            );
        }

        Ok(Self {
            dims,
            palette,
            cells,
        })
    }

    pub fn dims(&self) -> [usize; 3] {
        self.dims
    }

    pub fn palette(&self) -> &[[f32; 4]] {
        &self.palette
    }

    /// Raw palette indices in cell order; used by tests to compare files.
    #[cfg(test)]
    pub fn cells(&self) -> &[u8] {
        &self.cells
    }

    /// Palette index at `cell`, or `None` outside the subchunk.
    pub fn index(&self, cell: Cell) -> Option<u8> {
        if cell
            .iter()
            .zip(&self.dims)
            .any(|(&value, &dim)| value >= dim)
        {
            return None;
        }
        Some(self.cells[self.offset(cell)])
    }

    /// Linear RGB color of a palette index; air has alpha 0.
    pub fn color(&self, index: u8) -> [f32; 4] {
        self.palette[index as usize]
    }

    /// Whether `cell` holds a non-air block. Cells outside the subchunk are empty.
    pub fn is_solid(&self, cell: Cell) -> bool {
        self.index(cell).is_some_and(|index| index != AIR)
    }

    /// How many cells hold a non-air block.
    pub fn solid_count(&self) -> usize {
        self.cells.iter().filter(|&&index| index != AIR).count()
    }

    /// Whether the face of `cell` in `dir` touches empty space.
    ///
    /// Cells outside the subchunk count as empty, so the fixture's boundary
    /// shows its outer faces instead of pretending an invisible neighbour
    /// hides them.
    pub fn is_exposed(&self, cell: Cell, dir: FaceDir) -> bool {
        let step = dir.step();
        let mut neighbor = [0usize; 3];
        for (axis, (&value, &delta)) in cell.iter().zip(&step).enumerate() {
            let moved = value as i32 + delta;
            if moved < 0 || moved as usize >= self.dims[axis] {
                return true;
            }
            neighbor[axis] = moved as usize;
        }
        !self.is_solid(neighbor)
    }

    /// Every face that touches empty space, already shaded.
    ///
    /// Faces come out in cell order (X fastest, then Z, then Y) and in
    /// [`FaceDir::ALL`] order within a cell, so the mesh is deterministic.
    pub fn exposed_faces(&self) -> Vec<VoxelFace> {
        let mut faces = Vec::new();
        for (offset, &index) in self.cells.iter().enumerate() {
            if index == AIR {
                continue;
            }
            let cell = self.cell_at(offset);
            let color = self.color(index);
            for dir in FaceDir::ALL {
                if self.is_exposed(cell, dir) {
                    faces.push(VoxelFace {
                        cell: [cell[0] as i32, cell[1] as i32, cell[2] as i32],
                        dir,
                        color: shade(color, face_shade(dir)),
                    });
                }
            }
        }
        faces
    }

    /// Normalized world bounds of the solid cells, minimum and maximum corner.
    ///
    /// This is plain cell arithmetic: a solid cell contributes its low corner to
    /// the minimum and its far corner to the maximum. An empty subchunk has
    /// zero-size bounds at the origin.
    pub fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        let mut min = [usize::MAX; 3];
        let mut max = [0usize; 3];
        let mut any = false;
        for (offset, &index) in self.cells.iter().enumerate() {
            if index == AIR {
                continue;
            }
            any = true;
            let cell = self.cell_at(offset);
            for (axis, &value) in cell.iter().enumerate() {
                min[axis] = min[axis].min(value);
                max[axis] = max[axis].max(value + 1);
            }
        }
        if !any {
            return ([0.0; 3], [0.0; 3]);
        }
        (
            [min[0] as f32, min[1] as f32, min[2] as f32],
            [max[0] as f32, max[1] as f32, max[2] as f32],
        )
    }

    /// Linear offset of a cell that is known to be inside the subchunk.
    fn offset(&self, cell: Cell) -> usize {
        (cell[1] * self.dims[2] + cell[2]) * self.dims[0] + cell[0]
    }

    /// The cell a linear offset belongs to; the inverse of [`Subchunk::offset`].
    fn cell_at(&self, offset: usize) -> Cell {
        let [width, _, depth] = self.dims;
        let rest = offset / width;
        [offset % width, rest / depth, rest % depth]
    }
}

/// The fixed shading factor for faces pointing in `dir`.
///
/// This is a flat stand-in for lighting, not a simulation: it only multiplies
/// the palette color by one scalar, so a block's channel ratios survive and the
/// pixel check can recognize it under any face.
pub fn face_shade(dir: FaceDir) -> f32 {
    match dir {
        FaceDir::PosY => 1.0,
        FaceDir::NegY => 0.45,
        FaceDir::PosX | FaceDir::NegX => 0.72,
        FaceDir::NegZ | FaceDir::PosZ => 0.62,
    }
}

/// Multiplies a color's RGB channels by `factor`, keeping it opaque.
fn shade(color: [f32; 4], factor: f32) -> [f32; 4] {
    [color[0] * factor, color[1] * factor, color[2] * factor, 1.0]
}

/// Bytes of `fixtures/voxel/hill-with-marker.lxsub`.
pub const HILL_WITH_MARKER: &[u8] = include_bytes!("../fixtures/voxel/hill-with-marker.lxsub");
/// Bytes of `fixtures/voxel/hill-without-marker.lxsub`.
pub const HILL_WITHOUT_MARKER: &[u8] =
    include_bytes!("../fixtures/voxel/hill-without-marker.lxsub");

/// The committed fixture pair and the one cell that separates them.
#[derive(Clone, Debug)]
pub struct FixturePair {
    /// The file that carries the marker block.
    pub with_marker: Subchunk,
    /// The same file with that one cell empty.
    pub without_marker: Subchunk,
    /// The single cell whose palette index differs between the two files.
    pub marker_cell: Cell,
}

impl FixturePair {
    /// Decodes both committed files and finds the cell that differs.
    ///
    /// A pair that differs in zero or several cells is an error: the point of
    /// the pair is that exactly one block, and therefore exactly one byte of
    /// voxel data, changes.
    pub fn load() -> Result<Self> {
        let with_marker =
            Subchunk::decode(HILL_WITH_MARKER).context("decoding hill-with-marker.lxsub")?;
        let without_marker =
            Subchunk::decode(HILL_WITHOUT_MARKER).context("decoding hill-without-marker.lxsub")?;
        ensure!(
            with_marker.dims == without_marker.dims,
            "fixture pair has different dims: {:?} and {:?}",
            with_marker.dims,
            without_marker.dims
        );
        ensure!(
            with_marker.palette == without_marker.palette,
            "fixture pair has different palettes"
        );

        let mut differing = Vec::new();
        for (offset, (a, b)) in with_marker
            .cells
            .iter()
            .zip(&without_marker.cells)
            .enumerate()
        {
            if a != b {
                differing.push(with_marker.cell_at(offset));
            }
        }
        ensure!(
            differing.len() == 1,
            "fixture pair differs in {} cells, expected exactly one marker block",
            differing.len()
        );
        Ok(Self {
            with_marker,
            without_marker,
            marker_cell: differing[0],
        })
    }

    /// Palette index the marker cell carries in the marker fixture.
    pub fn marker_index(&self) -> u8 {
        self.with_marker
            .index(self.marker_cell)
            .expect("the marker cell is inside the decoded subchunk")
    }

    /// Palette index the same cell carries in the plain fixture.
    pub fn plain_index(&self) -> u8 {
        self.without_marker
            .index(self.marker_cell)
            .expect("the marker cell is inside the decoded subchunk")
    }

    /// Linear color of the marker block, taken from the decoded palette.
    pub fn marker_color(&self) -> [f32; 4] {
        self.with_marker.color(self.marker_index())
    }

    /// The marker cell's center in normalized world coordinates.
    pub fn marker_center(&self) -> [f32; 3] {
        [
            self.marker_cell[0] as f32 + 0.5,
            self.marker_cell[1] as f32 + 0.5,
            self.marker_cell[2] as f32 + 0.5,
        ]
    }
}

/// Camera that fits `bounds` into the frame, looking from the +X/+Y/+Z side.
///
/// The distance is solved from the box corners and the vertical field of view,
/// then padded by [`FRAMING_MARGIN`], so the whole fixture is on screen at any
/// aspect ratio this is called with.
pub fn framing_camera(bounds: ([f32; 3], [f32; 3]), aspect: f32) -> Camera {
    let (min, max) = (Vec3::from_array(bounds.0), Vec3::from_array(bounds.1));
    let center = (min + max) * 0.5;
    let direction = Vec3::new(1.0, 0.62, 1.25).normalize();
    let forward = -direction;
    let right = forward.cross(Vec3::Y).normalize();
    let up = right.cross(forward);

    let half_fov_y = (FOV_Y_DEGREES * 0.5).to_radians();
    let tan_y = half_fov_y.tan();
    let tan_x = tan_y * aspect.max(1e-3);

    let mut distance: f32 = 0.0;
    for x in [min.x, max.x] {
        for y in [min.y, max.y] {
            for z in [min.z, max.z] {
                let rel = Vec3::new(x, y, z) - center;
                let depth = rel.dot(forward);
                distance = distance.max(rel.dot(right).abs() / tan_x - depth);
                distance = distance.max(rel.dot(up).abs() / tan_y - depth);
            }
        }
    }
    let distance = distance.max(1.0) * FRAMING_MARGIN;

    Camera {
        eye: center + direction * distance,
        target: center,
        up: Vec3::Y,
        fov_y_degrees: FOV_Y_DEGREES,
        z_near: 0.1,
        z_far: distance * 4.0,
    }
}

/// Projects a world point to pixel coordinates (origin top-left).
pub fn project_to_pixels(
    view_proj: &[[f32; 4]; 4],
    point: [f32; 3],
    size: (u32, u32),
) -> (f32, f32) {
    let clip = Mat4::from_cols_array_2d(view_proj) * Vec3::from_array(point).extend(1.0);
    let ndc = (clip.x / clip.w, clip.y / clip.w);
    (
        (ndc.0 * 0.5 + 0.5) * size.0 as f32,
        (0.5 - ndc.1 * 0.5) * size.1 as f32,
    )
}

/// Both fixtures rendered through one camera and one pipeline.
pub struct RenderedPair {
    pub with_marker: OffscreenImage,
    pub plain: OffscreenImage,
    /// The view-projection both frames used.
    pub view_proj: [[f32; 4]; 4],
}

/// Renders the two fixtures at `size`, framing them from the same camera.
pub fn render_pair(
    gpu: &render::Gpu,
    pair: &FixturePair,
    size: (u32, u32),
) -> Result<RenderedPair> {
    let (width, height) = size;
    ensure!(
        width > 0 && height > 0,
        "render size {width}x{height} must be non-zero"
    );
    let aspect = width as f32 / height as f32;
    let view_proj = framing_camera(pair.with_marker.bounds(), aspect).view_proj(aspect);

    let render = |chunk: &Subchunk| -> Result<OffscreenImage> {
        let mesh = Mesh::from_voxel_faces(&chunk.exposed_faces());
        let mut renderer = render::Renderer::new(gpu, render::COLOR_FORMAT, &mesh, view_proj);
        render::render_offscreen(gpu, &mut renderer, width, height)
    };

    Ok(RenderedPair {
        with_marker: render(&pair.with_marker)?,
        plain: render(&pair.without_marker)?,
        view_proj,
    })
}

/// Pixels that differ between two frames, plus a mask image of them.
pub struct PixelDiff {
    pub count: usize,
    pub bbox: Option<BBox>,
    /// White where the frames differ, black elsewhere.
    pub image: OffscreenImage,
}

/// Compares two frames pixel by pixel and renders the difference as a mask.
pub fn pixel_diff(a: &OffscreenImage, b: &OffscreenImage) -> Result<PixelDiff> {
    ensure!(
        a.width == b.width && a.height == b.height,
        "cannot diff a {}x{} frame against a {}x{} frame",
        a.width,
        a.height,
        b.width,
        b.height
    );
    let mut rgba = Vec::with_capacity(a.rgba.len());
    let mut count = 0;
    let mut bbox: Option<BBox> = None;
    for y in 0..a.height {
        for x in 0..a.width {
            if a.pixel(x, y) == b.pixel(x, y) {
                rgba.extend_from_slice(&[0, 0, 0, 255]);
            } else {
                count += 1;
                bbox = Some(extend_bbox(bbox, x, y));
                rgba.extend_from_slice(&[255, 255, 255, 255]);
            }
        }
    }
    Ok(PixelDiff {
        count,
        bbox,
        image: OffscreenImage {
            width: a.width,
            height: a.height,
            rgba,
        },
    })
}

fn extend_bbox(bbox: Option<BBox>, x: u32, y: u32) -> BBox {
    match bbox {
        None => BBox {
            min_x: x,
            min_y: y,
            max_x: x,
            max_y: y,
        },
        Some(b) => BBox {
            min_x: b.min_x.min(x),
            min_y: b.min_y.min(y),
            max_x: b.max_x.max(x),
            max_y: b.max_y.max(y),
        },
    }
}

fn bbox_contains(bbox: BBox, point: (f32, f32), slack: f32) -> bool {
    point.0 >= bbox.min_x as f32 - slack
        && point.0 <= bbox.max_x as f32 + slack
        && point.1 >= bbox.min_y as f32 - slack
        && point.1 <= bbox.max_y as f32 + slack
}

/// Everything one fixture run measures, before anything is asserted.
pub struct RunReport {
    pub marker_cell: Cell,
    pub marker_color: [f32; 4],
    pub faces_with_marker: usize,
    pub faces_plain: usize,
    /// Pixels of the marker color in the frame that has the marker block.
    pub marker: MarkerStats,
    /// Pixels of the marker color in the frame where the block is gone.
    pub plain_marker: MarkerStats,
    pub diff: PixelDiff,
    /// Marker pixels that did not change when the block was removed.
    pub marker_pixels_unchanged: usize,
    /// Changed pixels that are not marker pixels.
    pub non_marker_pixels_changed: usize,
    /// Where the marker cell's center lands, in pixels.
    pub marker_center_px: (f32, f32),
}

impl RunReport {
    /// Fails unless the marker block is visible and is the only pixel change.
    pub fn verify(&self) -> Result<()> {
        ensure!(
            self.marker.looks_like_marker(MIN_MARKER_PIXELS),
            "marker check failed: found {} pixels of {:?} in bbox {:?}; expected at least {MIN_MARKER_PIXELS} in a compact patch",
            self.marker.count,
            self.marker_color,
            self.marker.bbox
        );
        ensure!(
            self.plain_marker.count == 0,
            "the plain fixture still shows {} pixels of the marker color (bbox {:?})",
            self.plain_marker.count,
            self.plain_marker.bbox
        );
        ensure!(
            self.diff.count >= MIN_MARKER_PIXELS,
            "only {} pixels changed when the marker block was emptied; expected at least {MIN_MARKER_PIXELS}",
            self.diff.count
        );
        ensure!(
            self.marker_pixels_unchanged == 0,
            "{} pixels show the marker color in both frames, so the picture does not follow the data",
            self.marker_pixels_unchanged
        );
        ensure!(
            self.non_marker_pixels_changed == 0,
            "{} pixels changed outside the marker block; exactly one block may differ",
            self.non_marker_pixels_changed
        );
        ensure!(
            self.marker
                .bbox
                .is_some_and(|bbox| bbox_contains(bbox, self.marker_center_px, 1.0)),
            "the marker cell {:?} projects to {:?}, outside its own pixel patch {:?}",
            self.marker_cell,
            self.marker_center_px,
            self.marker.bbox
        );
        Ok(())
    }
}

/// Measures both frames without asserting, so a failing run can still write
/// its images and print what it saw.
pub fn measure(pair: &FixturePair, rendered: &RenderedPair) -> Result<RunReport> {
    let marker_color = pair.marker_color();
    let signature = MarkerSignature::new(marker_color);
    let marker = marker_stats(&rendered.with_marker, &signature);
    let plain_marker = marker_stats(&rendered.plain, &signature);
    let diff = pixel_diff(&rendered.with_marker, &rendered.plain)?;

    let mut marker_pixels_unchanged = 0;
    let mut non_marker_pixels_changed = 0;
    for y in 0..rendered.with_marker.height {
        for x in 0..rendered.with_marker.width {
            let with = rendered.with_marker.pixel(x, y);
            let plain = rendered.plain.pixel(x, y);
            match (signature.matches(with), with != plain) {
                (true, false) => marker_pixels_unchanged += 1,
                (false, true) => non_marker_pixels_changed += 1,
                _ => {}
            }
        }
    }

    Ok(RunReport {
        marker_cell: pair.marker_cell,
        marker_color,
        faces_with_marker: pair.with_marker.exposed_faces().len(),
        faces_plain: pair.without_marker.exposed_faces().len(),
        marker,
        plain_marker,
        diff,
        marker_pixels_unchanged,
        non_marker_pixels_changed,
        marker_center_px: project_to_pixels(
            &rendered.view_proj,
            pair.marker_center(),
            (rendered.with_marker.width, rendered.with_marker.height),
        ),
    })
}

/// Output paths and render size for the offline fixture command.
pub struct RunOptions {
    pub size: (u32, u32),
    pub marker_out: PathBuf,
    pub plain_out: PathBuf,
    pub diff_out: PathBuf,
}

/// Renders the fixture pair, writes three PNGs and verifies the pixel claim.
pub fn run(options: &RunOptions) -> Result<RunReport> {
    let pair = FixturePair::load()?;
    let dims = pair.with_marker.dims();
    let (bounds_min, bounds_max) = pair.with_marker.bounds();
    ensure!(
        pair.with_marker.solid_count() > 0,
        "the marker fixture has no solid cells"
    );
    println!(
        "fixture: LXVB v{FORMAT_VERSION} {dims:?} cells, palette {} entries, {} + {} solid cells, normalized bounds {bounds_min:?}..{bounds_max:?}",
        pair.with_marker.palette().len(),
        pair.with_marker.solid_count(),
        pair.without_marker.solid_count()
    );
    println!(
        "marker: cell {:?} index {} {:?} -> plain index {}",
        pair.marker_cell,
        pair.marker_index(),
        pair.marker_color(),
        pair.plain_index()
    );

    let instance = render::create_instance();
    let gpu = pollster::block_on(render::Gpu::init(&instance, None))
        .context("initializing wgpu (is a Metal device available?)")?;
    println!(
        "adapter: {} ({:?}, {:?})",
        gpu.adapter_info.name, gpu.adapter_info.backend, gpu.adapter_info.device_type
    );

    let rendered = render_pair(&gpu, &pair, options.size)?;
    let report = measure(&pair, &rendered)?;

    pixels::write_png(&options.marker_out, &rendered.with_marker)?;
    pixels::write_png(&options.plain_out, &rendered.plain)?;
    pixels::write_png(&options.diff_out, &report.diff.image)?;

    println!(
        "faces: {} with the marker, {} without ({} triangles each way)",
        report.faces_with_marker,
        report.faces_plain,
        report.faces_with_marker * 2
    );
    println!(
        "rendered {}x{} -> {} and {}",
        options.size.0,
        options.size.1,
        options.marker_out.display(),
        options.plain_out.display()
    );
    match report.marker.bbox {
        Some(bbox) => println!(
            "marker: {} px in a {}x{} patch at x {}..{} y {}..{}; center projects to {:.1},{:.1}",
            report.marker.count,
            bbox.width(),
            bbox.height(),
            bbox.min_x,
            bbox.max_x,
            bbox.min_y,
            bbox.max_y,
            report.marker_center_px.0,
            report.marker_center_px.1
        ),
        None => println!("marker: no marker pixels found"),
    }
    println!(
        "plain: {} marker-colored px; diff: {} px changed in bbox {:?} -> {}",
        report.plain_marker.count,
        report.diff.count,
        report.diff.bbox,
        options.diff_out.display()
    );

    report.verify()?;
    println!("voxel fixture OK");
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encodes a subchunk in the documented layout, for tests that need cells
    /// the committed fixtures do not contain.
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

    fn palette() -> Vec<[u8; 4]> {
        vec![[0, 0, 0, 0], [255, 255, 255, 255]]
    }

    fn decode(dims: [usize; 3], cells: &[u8]) -> Subchunk {
        Subchunk::decode(&encode(dims, &palette(), cells)).expect("valid test subchunk")
    }

    fn corners(bounds: ([f32; 3], [f32; 3])) -> Vec<[f32; 3]> {
        let (min, max) = bounds;
        let mut corners = Vec::new();
        for x in [min[0], max[0]] {
            for y in [min[1], max[1]] {
                for z in [min[2], max[2]] {
                    corners.push([x, y, z]);
                }
            }
        }
        corners
    }

    fn offset_of(dims: [usize; 3], cell: Cell) -> usize {
        (cell[1] * dims[2] + cell[2]) * dims[0] + cell[0]
    }

    #[test]
    fn committed_pair_differs_in_one_byte_and_one_cell() {
        let a = HILL_WITH_MARKER;
        let b = HILL_WITHOUT_MARKER;
        assert_eq!(a.len(), b.len(), "the pair must be the same size");
        let differing: Vec<usize> = (0..a.len()).filter(|&i| a[i] != b[i]).collect();
        assert_eq!(
            differing.len(),
            1,
            "the pair must differ in exactly one byte, got {differing:?}"
        );

        let pair = FixturePair::load().expect("fixture pair decodes");
        let dims = pair.with_marker.dims();
        assert_eq!(dims, [16, 16, 16]);
        assert_ne!(
            pair.marker_index(),
            AIR,
            "the marker fixture has a block there"
        );
        assert_eq!(pair.plain_index(), AIR, "the plain fixture has none");
        assert!(pair.with_marker.is_solid(pair.marker_cell));
        assert!(!pair.without_marker.is_solid(pair.marker_cell));

        // That byte is the marker cell's index, and it is the only voxel that
        // differs between the decoded grids.
        let offset = HEADER_LEN
            + pair.with_marker.palette().len() * PALETTE_ENTRY_LEN
            + offset_of(dims, pair.marker_cell);
        assert_eq!(differing[0], offset);
        let solid_diff = pair
            .with_marker
            .cells()
            .iter()
            .zip(pair.without_marker.cells())
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(solid_diff, 1, "only the marker cell may differ");

        // Marker color comes from the file itself, not from a global registry.
        assert_eq!(
            pair.marker_color(),
            pair.with_marker.palette()[pair.marker_index() as usize]
        );
        assert_eq!(pair.marker_color()[3], 1.0);
        let (min, max) = pair.with_marker.bounds();
        assert_eq!(min, [0.0, 0.0, 0.0]);
        assert_eq!(max[0], 16.0);
        assert_eq!(max[2], 16.0);
        assert_eq!(
            max[1],
            (pair.marker_cell[1] + 1) as f32,
            "the marker block is the highest cell in its file"
        );
    }

    #[test]
    fn decode_rejects_malformed_files() {
        let good = HILL_WITH_MARKER.to_vec();
        let mut cases: Vec<(&str, Vec<u8>)> = Vec::new();
        cases.push(("empty", Vec::new()));
        cases.push(("short header", good[..HEADER_LEN - 1].to_vec()));
        {
            let mut bytes = good.clone();
            bytes[0] = b'X';
            cases.push(("bad magic", bytes));
        }
        {
            let mut bytes = good.clone();
            bytes[4] = FORMAT_VERSION + 1;
            cases.push(("future version", bytes));
        }
        {
            let mut bytes = good.clone();
            bytes[5] = 1;
            cases.push(("flags", bytes));
        }
        {
            let mut bytes = good.clone();
            bytes[6] = 0;
            cases.push(("zero width", bytes));
        }
        {
            let mut bytes = good.clone();
            bytes[7] = (MAX_AXIS + 1) as u8;
            cases.push(("oversized axis", bytes));
        }
        {
            let mut bytes = good.clone();
            bytes[9] = 1;
            cases.push(("palette without air plus a block", bytes));
        }
        {
            let mut bytes = good.clone();
            bytes[10] = 1;
            cases.push(("reserved byte", bytes));
        }
        {
            let mut bytes = good.clone();
            bytes.push(0);
            cases.push(("padded", bytes));
        }
        {
            let mut bytes = good.clone();
            let last = bytes.len() - 1;
            bytes[last] = 5;
            cases.push(("palette index", bytes));
        }
        {
            let mut bytes = good.clone();
            bytes[HEADER_LEN + PALETTE_ENTRY_LEN + 3] = 0;
            cases.push(("transparent block", bytes));
        }
        {
            let mut bytes = good.clone();
            bytes[HEADER_LEN] = 9;
            cases.push(("colored air", bytes));
        }

        for (name, bytes) in cases {
            let error = Subchunk::decode(&bytes).expect_err(name);
            assert!(!error.to_string().is_empty(), "{name}: empty error message");
        }
    }

    #[test]
    fn neighbour_cells_hide_shared_faces() {
        let lone = decode([2, 2, 2], &[1, 0, 0, 0, 0, 0, 0, 0]);
        let faces = lone.exposed_faces();
        assert_eq!(faces.len(), 6, "a lone cell shows every face");
        assert_eq!(
            faces.iter().map(|face| face.dir).collect::<Vec<_>>(),
            FaceDir::ALL.to_vec(),
            "directions come out in a fixed order"
        );
        assert!(faces.iter().all(|face| face.cell == [0, 0, 0]));
        assert_eq!(lone.bounds(), ([0.0; 3], [1.0; 3]));

        // A cell stacked on top hides the two shared faces.
        let mut cells = [0u8; 8];
        cells[0] = 1;
        cells[4] = 1; // (0, 1, 0) in a 2x2x2 grid
        let stacked = decode([2, 2, 2], &cells);
        let faces = stacked.exposed_faces();
        assert_eq!(faces.len(), 10);
        assert!(
            !faces
                .iter()
                .any(|face| face.cell == [0, 0, 0] && face.dir == FaceDir::PosY),
            "the lower cell still shows its shared top face"
        );
        assert!(
            !faces
                .iter()
                .any(|face| face.cell == [0, 1, 0] && face.dir == FaceDir::NegY),
            "the upper cell still shows its shared bottom face"
        );
        assert_eq!(stacked.bounds(), ([0.0, 0.0, 0.0], [1.0, 2.0, 1.0]));

        // A fully buried cell contributes nothing.
        let solid = decode([3, 3, 3], &[1; 27]);
        let faces = solid.exposed_faces();
        assert_eq!(faces.len(), 6 * 9, "only the shell faces the outside");
        assert!(
            faces.iter().all(|face| face.cell != [1, 1, 1]),
            "the buried centre cell emitted a face"
        );
    }

    #[test]
    fn normalized_coordinates_are_cell_coordinates() {
        // A single block at (1, 0, 0) of a 2x1x1 subchunk occupies 1..2 on X.
        let chunk = decode([2, 1, 1], &[0, 1]);
        assert_eq!(chunk.bounds(), ([1.0, 0.0, 0.0], [2.0, 1.0, 1.0]));
        let faces = chunk.exposed_faces();
        assert_eq!(faces.len(), 6);
        for face in &faces {
            assert!(face.cell == [1, 0, 0]);
            assert_eq!(face.color[3], 1.0);
        }
        // The +X face sits exactly one world unit along X.
        let pos_x = faces
            .iter()
            .find(|face| face.dir == FaceDir::PosX)
            .expect("there is a +X face");
        let mesh = Mesh::from_voxel_faces(std::slice::from_ref(pos_x));
        for vertex in &mesh.vertices {
            assert!((vertex.position[0] - 2.0).abs() < 1e-5);
        }

        // Shading only scales the palette color.
        let base = chunk.color(1);
        for face in &faces {
            for (channel, reference) in face.color.iter().zip(&base).take(3) {
                let ratio = if *reference == 0.0 {
                    0.0
                } else {
                    channel / reference
                };
                assert!(
                    (0.0..=1.0).contains(&ratio),
                    "face color left the palette hue"
                );
            }
        }
    }

    #[test]
    fn fixture_faces_follow_the_marker_cell() {
        let pair = FixturePair::load().expect("fixture pair");
        let with_faces = pair.with_marker.exposed_faces();
        let plain_faces = pair.without_marker.exposed_faces();
        let marker = [
            pair.marker_cell[0] as i32,
            pair.marker_cell[1] as i32,
            pair.marker_cell[2] as i32,
        ];
        let at_marker: Vec<FaceDir> = with_faces
            .iter()
            .filter(|face| face.cell == marker)
            .map(|face| face.dir)
            .collect();
        assert_eq!(
            at_marker,
            [
                FaceDir::NegX,
                FaceDir::NegZ,
                FaceDir::PosX,
                FaceDir::PosY,
                FaceDir::PosZ
            ],
            "the marker block's bottom face rests on the block below it"
        );
        assert!(
            !plain_faces.iter().any(|face| face.cell == marker),
            "the plain fixture still emits the marker block's faces"
        );

        // Emptying one cell hides five faces and reveals exactly one.
        let below = [marker[0], marker[1] - 1, marker[2]];
        assert!(
            !with_faces
                .iter()
                .any(|face| face.cell == below && face.dir == FaceDir::PosY),
            "the block under the marker already shows a top face"
        );
        assert!(
            plain_faces
                .iter()
                .any(|face| face.cell == below && face.dir == FaceDir::PosY),
            "the block under the marker should show its top once the marker is gone"
        );
        assert_eq!(with_faces.len(), plain_faces.len() + 4);

        // Every face carries a color from this file's palette, scaled by one of
        // the fixed face shades: no caller-supplied or global color sneaks in.
        let shades = [
            face_shade(FaceDir::PosY),
            face_shade(FaceDir::NegY),
            face_shade(FaceDir::NegX),
            face_shade(FaceDir::NegZ),
        ];
        for face in &with_faces {
            assert_eq!(face.color[3], 1.0, "face colors stay opaque");
            let derived = pair.with_marker.palette().iter().any(|entry| {
                entry[3] == 1.0
                    && shades.iter().any(|&factor| {
                        (0..3).all(|axis| (face.color[axis] - entry[axis] * factor).abs() < 1e-6)
                    })
            });
            assert!(
                derived,
                "face color {:?} is not a shaded palette color",
                face.color
            );
        }
    }

    #[test]
    fn framing_camera_keeps_the_whole_fixture_on_screen() {
        let pair = FixturePair::load().expect("fixture pair");
        let bounds = pair.with_marker.bounds();
        for size in [(960, 540), (961, 541), (320, 200), (200, 320)] {
            let aspect = size.0 as f32 / size.1 as f32;
            let view_proj = framing_camera(bounds, aspect).view_proj(aspect);
            let matrix = Mat4::from_cols_array_2d(&view_proj);
            for corner in corners(bounds) {
                let clip = matrix * Vec3::from_array(corner).extend(1.0);
                assert!(
                    clip.w > 0.0,
                    "{size:?}: corner {corner:?} is behind the camera"
                );
                let ndc = [clip.x / clip.w, clip.y / clip.w, clip.z / clip.w];
                for (axis, value) in ndc.iter().enumerate().take(2) {
                    assert!(
                        (-1.0..=1.0).contains(value),
                        "{size:?}: corner {corner:?} is outside the frustum on axis {axis}: {value}"
                    );
                }
                assert!(
                    (0.0..=1.0).contains(&ndc[2]),
                    "{size:?}: corner {corner:?} is outside the depth range: {}",
                    ndc[2]
                );
            }
            let (px, py) = project_to_pixels(&view_proj, pair.marker_center(), size);
            assert!(
                px > 0.0 && px < size.0 as f32 && py > 0.0 && py < size.1 as f32,
                "{size:?}: the marker cell projects off screen at {px},{py}"
            );
        }
        // A taller-than-wide window must not silently crop the fixture either.
        let portrait = framing_camera(bounds, 9.0 / 16.0);
        assert!(portrait.z_far > 0.0 && portrait.z_near > 0.0);
    }

    /// Renders both fixtures on the GPU and checks that emptying the marker
    /// block changes exactly the marker's pixels. Skipped (not failed) on
    /// machines without a wgpu adapter, like the other GPU test.
    #[test]
    fn marker_block_is_the_only_pixel_change() {
        let instance = render::create_instance();
        let Ok(gpu) = pollster::block_on(render::Gpu::init(&instance, None)) else {
            eprintln!("skipping: no wgpu adapter available");
            return;
        };
        let pair = FixturePair::load().expect("fixture pair");
        let rendered = render_pair(&gpu, &pair, (960, 540)).expect("offscreen renders");
        let report = measure(&pair, &rendered).expect("fixture metrics");
        report.verify().expect("fixture check");
        assert_eq!(report.faces_with_marker, report.faces_plain + 4);
        assert!(report.marker.count > 0);
        assert_eq!(report.diff.count, report.marker.count);
    }
}
