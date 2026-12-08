//! Neighbourhood-aware face culling across adjoining owned voxel chunks.
//!
//! [`crate::voxel_fixture`] meshes one bounded `LXVB` subchunk in isolation:
//! every cell on that subchunk's outer boundary is treated as touching air.
//! This module adds the next offline step. Up to [`MAX_CHUNKS`] decoded
//! subchunks are placed at integer cell origins, and a face is emitted only
//! when the cell it points at is empty *across the whole neighbourhood*.
//! A block that continues into the chunk beside it therefore loses the face
//! on the seam, while a block with air across the seam keeps it.
//!
//! # What this is, and what it is not
//!
//! This is fixture-only geometry, not a world format and not a compatibility
//! claim. The chunks are the same owned `LXVB` files as `voxel_fixture`, their
//! palettes stay file-local, and nothing here reads Bedrock subchunk storage,
//! stock textures, lighting data, ambient occlusion, block models or a
//! resource pack. Cross-chunk occlusion compares one palette index against
//! [`AIR`]; it says nothing about how a real server stitches subchunks or
//! which blocks touch which.
//!
//! Space outside every placed chunk counts as air, exactly like the isolated
//! fixture's outside. Chunks may not overlap, may be separated by gaps, and
//! their origins are world cell coordinates on the same unit-cube convention
//! as [`crate::voxel_fixture`]: a chunk at `origin` puts its local cell
//! `(x, y, z)` at world cell `origin + (x, y, z)`.
//!
//! This module is currently exercised by the client test suite; the preview
//! still renders its original single-subchunk fixture.

use anyhow::{Result, bail, ensure};

use crate::mesh::{FaceDir, VoxelFace};
use crate::voxel_fixture::{AIR, Subchunk, face_shade};

/// Largest number of chunks one neighbourhood may hold.
///
/// Four is enough for a 2x2 cluster, which exercises both horizontal seam
/// orientations at once, while keeping every traversal and query bounded.
pub const MAX_CHUNKS: usize = 4;

/// Largest absolute value of a chunk origin, in cells.
///
/// The bound keeps every world cell well inside `i32` and `f32` exact-integer
/// range, so neighbour steps and bounds cannot overflow or lose precision.
pub const MAX_ORIGIN: i32 = 4096;

/// A decoded subchunk placed at a world cell origin.
#[derive(Clone, Copy, Debug)]
struct PlacedChunk<'a> {
    origin: [i32; 3],
    chunk: &'a Subchunk,
}

impl PlacedChunk<'_> {
    /// Palette index at `world_cell`, or `None` outside this chunk.
    fn index(&self, world_cell: [i32; 3]) -> Option<u8> {
        let dims = self.chunk.dims();
        let mut local = [0usize; 3];
        for (axis, &value) in world_cell.iter().enumerate() {
            let offset = value.checked_sub(self.origin[axis])?;
            let offset = usize::try_from(offset).ok()?;
            if offset >= dims[axis] {
                return None;
            }
            local[axis] = offset;
        }
        self.chunk.index(local)
    }

    /// World cell of a local cell that is known to be inside the chunk.
    fn world_cell(&self, local: [usize; 3]) -> [i32; 3] {
        [
            self.origin[0] + local[0] as i32,
            self.origin[1] + local[1] as i32,
            self.origin[2] + local[2] as i32,
        ]
    }
}

/// A bounded set of non-overlapping chunks, queried in world cell coordinates.
///
/// Build one with [`Neighborhood::new`] plus [`Neighborhood::add`], or with
/// [`Neighborhood::adjoining`] for the common two-chunk seam. Chunks are
/// decoded elsewhere; this type only borrows them.
#[derive(Clone, Debug)]
pub struct Neighborhood<'a> {
    chunks: Vec<PlacedChunk<'a>>,
}

impl<'a> Neighborhood<'a> {
    /// An empty neighbourhood: no chunks, everything is air.
    pub fn new() -> Self {
        Self { chunks: Vec::new() }
    }

    /// How many chunks are placed.
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    /// Places `chunk` with its low corner at `origin`, in world cells.
    ///
    /// Rejects origins beyond [`MAX_ORIGIN`], more than [`MAX_CHUNKS`] chunks
    /// and any chunk whose cell volume overlaps an already placed one. A
    /// rejected placement leaves the neighbourhood unchanged.
    pub fn add(&mut self, origin: [i32; 3], chunk: &'a Subchunk) -> Result<()> {
        ensure!(
            self.chunks.len() < MAX_CHUNKS,
            "a neighbourhood holds at most {MAX_CHUNKS} chunks"
        );
        ensure!(
            origin
                .iter()
                .all(|axis| axis.unsigned_abs() <= MAX_ORIGIN as u32),
            "chunk origin {origin:?} is outside ±{MAX_ORIGIN} cells"
        );
        let dims = chunk.dims();
        for placed in &self.chunks {
            ensure!(
                !boxes_overlap(origin, dims, placed.origin, placed.chunk.dims()),
                "a chunk at {origin:?} with dims {dims:?} overlaps the chunk at {:?} with dims {:?}",
                placed.origin,
                placed.chunk.dims()
            );
        }
        self.chunks.push(PlacedChunk { origin, chunk });
        Ok(())
    }

    /// Places `second` directly against `first` along a positive axis.
    ///
    /// `first` sits at the origin; `second` starts at `first`'s extent along
    /// `direction`, which must be [`FaceDir::PosX`], [`FaceDir::PosY`] or
    /// [`FaceDir::PosZ`]. The two chunks must have equal extents on the other
    /// two axes so the seam covers whole cell faces.
    pub fn adjoining(
        first: &'a Subchunk,
        second: &'a Subchunk,
        direction: FaceDir,
    ) -> Result<Self> {
        let axis = match direction {
            FaceDir::PosX => 0,
            FaceDir::PosY => 1,
            FaceDir::PosZ => 2,
            FaceDir::NegX | FaceDir::NegY | FaceDir::NegZ => {
                bail!("chunks can only adjoin along a positive axis, not {direction:?}");
            }
        };
        let first_dims = first.dims();
        let second_dims = second.dims();
        for other in 0..3 {
            if other != axis {
                ensure!(
                    first_dims[other] == second_dims[other],
                    "chunks of {first_dims:?} and {second_dims:?} cells do not line up across the {direction:?} seam: axis {other} differs"
                );
            }
        }
        let mut second_origin = [0i32; 3];
        second_origin[axis] = first_dims[axis] as i32;
        let mut neighborhood = Self::new();
        neighborhood.add([0i32; 3], first)?;
        neighborhood.add(second_origin, second)?;
        Ok(neighborhood)
    }

    /// Palette index at `world_cell`, or `None` where no chunk covers it.
    pub fn index(&self, world_cell: [i32; 3]) -> Option<u8> {
        self.chunks
            .iter()
            .find_map(|placed| placed.index(world_cell))
    }

    /// Whether `world_cell` holds a non-air block in any placed chunk.
    /// Cell positions outside every chunk are empty.
    pub fn is_solid(&self, world_cell: [i32; 3]) -> bool {
        self.index(world_cell).is_some_and(|index| index != AIR)
    }

    /// How many cells hold a non-air block across all chunks.
    pub fn solid_count(&self) -> usize {
        self.chunks
            .iter()
            .map(|placed| placed.chunk.solid_count())
            .sum()
    }

    /// Every face that touches empty space, in world cell coordinates.
    ///
    /// A face is emitted when its own cell is solid and the cell one step
    /// along [`FaceDir::step`] is not solid in any placed chunk. Faces come out
    /// in world-cell order across chunks sorted by origin (X, then Y, then Z)
    /// and in [`FaceDir::ALL`] order within a cell, so the mesh is deterministic
    /// and independent of the order chunks were added.
    pub fn exposed_faces(&self) -> Vec<VoxelFace> {
        let mut faces = Vec::new();
        for placed in self.chunks_in_order() {
            let dims = placed.chunk.dims();
            for y in 0..dims[1] {
                for z in 0..dims[2] {
                    for x in 0..dims[0] {
                        let index = placed
                            .chunk
                            .index([x, y, z])
                            .expect("the cell is inside the chunk");
                        if index == AIR {
                            continue;
                        }
                        let cell = placed.world_cell([x, y, z]);
                        let color = placed.chunk.color(index);
                        for dir in FaceDir::ALL {
                            if !self.is_solid(step_cell(cell, dir)) {
                                faces.push(VoxelFace {
                                    cell,
                                    dir,
                                    color: shade(color, face_shade(dir)),
                                });
                            }
                        }
                    }
                }
            }
        }
        faces
    }

    /// World bounds of the solid cells, minimum and maximum corner.
    ///
    /// An empty neighbourhood has zero-size bounds at the origin, matching
    /// [`Subchunk::bounds`] for an empty chunk.
    pub fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        let mut min = [i32::MAX; 3];
        let mut max = [i32::MIN; 3];
        let mut any = false;
        for placed in &self.chunks {
            let dims = placed.chunk.dims();
            for y in 0..dims[1] {
                for z in 0..dims[2] {
                    for x in 0..dims[0] {
                        if !placed.chunk.is_solid([x, y, z]) {
                            continue;
                        }
                        any = true;
                        let cell = placed.world_cell([x, y, z]);
                        for axis in 0..3 {
                            min[axis] = min[axis].min(cell[axis]);
                            max[axis] = max[axis].max(cell[axis] + 1);
                        }
                    }
                }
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

    /// Chunks sorted by origin, which makes face order insertion-independent.
    fn chunks_in_order(&self) -> Vec<&PlacedChunk<'a>> {
        let mut sorted: Vec<&PlacedChunk<'a>> = self.chunks.iter().collect();
        sorted.sort_by_key(|placed| (placed.origin[0], placed.origin[1], placed.origin[2]));
        sorted
    }
}

impl Default for Neighborhood<'_> {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether two half-open cell boxes share at least one cell.
fn boxes_overlap(
    a_origin: [i32; 3],
    a_dims: [usize; 3],
    b_origin: [i32; 3],
    b_dims: [usize; 3],
) -> bool {
    (0..3).all(|axis| {
        let a_min = i64::from(a_origin[axis]);
        let a_max = a_min + a_dims[axis] as i64;
        let b_min = i64::from(b_origin[axis]);
        let b_max = b_min + b_dims[axis] as i64;
        a_min < b_max && b_min < a_max
    })
}

/// The cell one step along `dir` from `cell`.
fn step_cell(cell: [i32; 3], dir: FaceDir) -> [i32; 3] {
    let step = dir.step();
    [cell[0] + step[0], cell[1] + step[1], cell[2] + step[2]]
}

/// Multiplies a color's RGB channels by `factor`, keeping its alpha.
fn shade(color: [f32; 4], factor: f32) -> [f32; 4] {
    [
        color[0] * factor,
        color[1] * factor,
        color[2] * factor,
        color[3],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voxel_fixture::{FORMAT_VERSION, FixturePair, HILL_WITH_MARKER, MAGIC};

    /// The synthetic block color every hand-built chunk here uses.
    const BLOCK: [u8; 4] = [200, 160, 80, 255];

    /// Encodes a chunk in the documented `LXVB` v1 layout.
    ///
    /// The format itself belongs to `voxel_fixture`; this local copy only
    /// builds the in-memory chunks these tests need. The first test encodes a
    /// committed fixture back to its exact bytes, so the copy cannot drift from
    /// the real reader unnoticed.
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
        vec![[0, 0, 0, 0], BLOCK]
    }

    fn decode(dims: [usize; 3], cells: &[u8]) -> Subchunk {
        Subchunk::decode(&encode(dims, &palette(), cells)).expect("valid synthetic subchunk")
    }

    fn solid(dims: [usize; 3]) -> Subchunk {
        decode(dims, &vec![1; dims[0] * dims[1] * dims[2]])
    }

    fn empty(dims: [usize; 3]) -> Subchunk {
        decode(dims, &vec![0; dims[0] * dims[1] * dims[2]])
    }

    fn neighborhood<'a>(chunks: &[([i32; 3], &'a Subchunk)]) -> Neighborhood<'a> {
        let mut neighborhood = Neighborhood::new();
        for &(origin, chunk) in chunks {
            neighborhood.add(origin, chunk).expect("valid placement");
        }
        neighborhood
    }

    fn dir_index(dir: FaceDir) -> usize {
        FaceDir::ALL
            .iter()
            .position(|candidate| *candidate == dir)
            .expect("FaceDir::ALL lists every direction")
    }

    /// Geometry reduced to (cell, direction) pairs, sorted for comparison.
    fn keyed(faces: &[VoxelFace]) -> Vec<([i32; 3], usize)> {
        let mut keys: Vec<([i32; 3], usize)> = faces
            .iter()
            .map(|face| (face.cell, dir_index(face.dir)))
            .collect();
        keys.sort_unstable();
        keys
    }

    /// Independent reference: walk every solid world cell in the neighbourhood
    /// bounds and emit a face for each empty neighbour. It ignores the
    /// mesher's chunk traversal, so traversal, count or duplicate mistakes show
    /// up as a mismatch.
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
                    for dir in FaceDir::ALL {
                        if !neighborhood.is_solid(step_cell(cell, dir)) {
                            keys.push((cell, dir_index(dir)));
                        }
                    }
                }
            }
        }
        keys.sort_unstable();
        keys
    }

    fn has(faces: &[VoxelFace], cell: [i32; 3], dir: FaceDir) -> bool {
        faces
            .iter()
            .any(|face| face.cell == cell && face.dir == dir)
    }

    #[test]
    fn encoder_matches_the_committed_file() {
        let pair = FixturePair::load().expect("fixture pair decodes");
        let chunk = &pair.with_marker;
        let palette: Vec<[u8; 4]> = chunk
            .palette()
            .iter()
            .map(|entry| {
                [
                    (entry[0] * 255.0).round() as u8,
                    (entry[1] * 255.0).round() as u8,
                    (entry[2] * 255.0).round() as u8,
                    if entry[3] > 0.5 { u8::MAX } else { 0 },
                ]
            })
            .collect();
        assert_eq!(
            encode(chunk.dims(), &palette, chunk.cells()).as_slice(),
            HILL_WITH_MARKER,
            "the local test encoder must reproduce the committed file byte for byte"
        );
    }

    #[test]
    fn one_chunk_reproduces_the_isolated_mesh() {
        let pair = FixturePair::load().expect("fixture pair decodes");
        for chunk in [&pair.with_marker, &pair.without_marker] {
            let neighborhood = neighborhood(&[([0, 0, 0], chunk)]);
            assert_eq!(neighborhood.exposed_faces(), chunk.exposed_faces());
            assert_eq!(neighborhood.bounds(), chunk.bounds());
            assert_eq!(neighborhood.solid_count(), chunk.solid_count());
        }
    }

    #[test]
    fn x_seam_culls_the_faces_between_solid_chunks() {
        let left = solid([2, 1, 1]);
        let right = solid([1, 1, 1]);
        let neighborhood =
            Neighborhood::adjoining(&left, &right, FaceDir::PosX).expect("adjoining chunks");
        let faces = neighborhood.exposed_faces();

        assert_eq!(
            faces.len(),
            14,
            "10 faces for the bar plus 6 for the block, minus the shared pair"
        );
        assert!(
            !has(&faces, [1, 0, 0], FaceDir::PosX),
            "the seam face on the left survived"
        );
        assert!(
            !has(&faces, [2, 0, 0], FaceDir::NegX),
            "the seam face on the right survived"
        );
        assert!(has(&faces, [0, 0, 0], FaceDir::NegX));
        assert!(has(&faces, [2, 0, 0], FaceDir::PosX));
        assert_eq!(keyed(&faces), brute_force_keys(&neighborhood));
        assert_eq!(neighborhood.chunk_count(), 2);
        assert_eq!(neighborhood.solid_count(), 3);
    }

    #[test]
    fn air_across_the_seam_keeps_both_faces() {
        // The neighbour's seam cell is empty, so nothing is hidden.
        let left = solid([2, 1, 1]);
        let right = decode([2, 1, 1], &[0, 1]);
        let neighborhood =
            Neighborhood::adjoining(&left, &right, FaceDir::PosX).expect("adjoining chunks");
        let faces = neighborhood.exposed_faces();
        assert_eq!(faces.len(), 16);
        assert!(has(&faces, [1, 0, 0], FaceDir::PosX));
        assert!(has(&faces, [3, 0, 0], FaceDir::NegX));
        assert_eq!(keyed(&faces), brute_force_keys(&neighborhood));

        // The same when it is the left chunk's seam cell that is empty.
        let left = decode([2, 1, 1], &[1, 0]);
        let right = solid([1, 1, 1]);
        let neighborhood =
            Neighborhood::adjoining(&left, &right, FaceDir::PosX).expect("adjoining chunks");
        let faces = neighborhood.exposed_faces();
        assert_eq!(faces.len(), 12);
        assert!(has(&faces, [0, 0, 0], FaceDir::PosX));
        assert!(has(&faces, [2, 0, 0], FaceDir::NegX));
        assert_eq!(keyed(&faces), brute_force_keys(&neighborhood));
    }

    #[test]
    fn z_seam_culls_the_faces_between_solid_chunks() {
        let near = solid([1, 1, 2]);
        let far = solid([1, 1, 1]);
        let neighborhood =
            Neighborhood::adjoining(&near, &far, FaceDir::PosZ).expect("adjoining chunks");
        let faces = neighborhood.exposed_faces();

        assert_eq!(faces.len(), 14);
        assert!(!has(&faces, [0, 0, 1], FaceDir::PosZ));
        assert!(!has(&faces, [0, 0, 2], FaceDir::NegZ));
        assert!(has(&faces, [0, 0, 0], FaceDir::NegZ));
        assert!(has(&faces, [0, 0, 2], FaceDir::PosZ));
        assert_eq!(keyed(&faces), brute_force_keys(&neighborhood));
        assert_eq!(neighborhood.bounds(), ([0.0; 3], [1.0, 1.0, 3.0]));
    }

    #[test]
    fn y_seam_stacks_cull_the_shared_faces() {
        let bottom = solid([1, 1, 1]);
        let top = solid([1, 1, 1]);
        let neighborhood =
            Neighborhood::adjoining(&bottom, &top, FaceDir::PosY).expect("adjoining chunks");
        let faces = neighborhood.exposed_faces();

        assert_eq!(faces.len(), 10);
        assert!(!has(&faces, [0, 0, 0], FaceDir::PosY));
        assert!(!has(&faces, [0, 1, 0], FaceDir::NegY));
        assert!(has(&faces, [0, 0, 0], FaceDir::NegY));
        assert!(has(&faces, [0, 1, 0], FaceDir::PosY));
        assert_eq!(keyed(&faces), brute_force_keys(&neighborhood));
        assert_eq!(neighborhood.bounds(), ([0.0; 3], [1.0, 2.0, 1.0]));
    }

    #[test]
    fn both_horizontal_seams_in_one_cluster() {
        let a = solid([2, 2, 2]);
        let b = solid([2, 2, 2]);
        let c = solid([2, 2, 2]);
        let d = solid([2, 2, 2]);
        let neighborhood = neighborhood(&[
            ([0, 0, 0], &a),
            ([2, 0, 0], &b),
            ([0, 0, 2], &c),
            ([2, 0, 2], &d),
        ]);
        let faces = neighborhood.exposed_faces();

        // The four chunks form one 4x2x4 solid box: only its skin is left.
        assert_eq!(faces.len(), 64);
        assert_eq!(keyed(&faces), brute_force_keys(&neighborhood));
        for face in &faces {
            match face.dir {
                FaceDir::PosX | FaceDir::NegX => {
                    assert!(matches!(face.cell[0], 0 | 3), "interior X face {face:?}");
                }
                FaceDir::PosY | FaceDir::NegY => {
                    assert!(matches!(face.cell[1], 0 | 1), "interior Y face {face:?}");
                }
                FaceDir::PosZ | FaceDir::NegZ => {
                    assert!(matches!(face.cell[2], 0 | 3), "interior Z face {face:?}");
                }
            }
        }
    }

    #[test]
    fn face_order_does_not_depend_on_insertion_order() {
        let left = solid([3, 2, 2]);
        let right = solid([1, 2, 2]);
        let forward = neighborhood(&[([0, 0, 0], &left), ([3, 0, 0], &right)]);
        let reverse = neighborhood(&[([3, 0, 0], &right), ([0, 0, 0], &left)]);
        assert_eq!(forward.exposed_faces(), reverse.exposed_faces());
    }

    #[test]
    fn committed_fixture_against_a_solid_neighbour() {
        let pair = FixturePair::load().expect("fixture pair decodes");
        let left = &pair.with_marker;
        let right = solid([16, 16, 16]);
        let neighborhood =
            Neighborhood::adjoining(left, &right, FaceDir::PosX).expect("adjoining chunks");

        let mut seam_pairs = 0;
        for y in 0..16 {
            for z in 0..16 {
                if left.is_solid([15, y, z]) {
                    seam_pairs += 1;
                }
            }
        }
        assert!(
            seam_pairs > 0,
            "the fixture's +X boundary never meets the neighbour"
        );

        let faces = neighborhood.exposed_faces();
        assert_eq!(
            faces.len(),
            left.exposed_faces().len() + right.exposed_faces().len() - 2 * seam_pairs,
            "each solid pair across the seam removes exactly two faces"
        );
        assert_eq!(keyed(&faces), brute_force_keys(&neighborhood));
    }

    #[test]
    fn an_empty_neighbour_changes_nothing() {
        let pair = FixturePair::load().expect("fixture pair decodes");
        let left = &pair.with_marker;
        let air = empty([16, 16, 16]);
        let neighborhood =
            Neighborhood::adjoining(left, &air, FaceDir::PosX).expect("adjoining chunks");
        assert_eq!(neighborhood.exposed_faces(), left.exposed_faces());
        assert_eq!(neighborhood.bounds(), left.bounds());
        assert_eq!(neighborhood.solid_count(), left.solid_count());
    }

    #[test]
    fn world_cell_queries_span_origins_and_gaps() {
        let low = decode([1, 1, 2], &[1, 0]);
        let high = decode([2, 1, 1], &[0, 1]);
        let neighborhood = neighborhood(&[([0, 0, 0], &low), ([1, 0, 2], &high)]);

        assert_eq!(neighborhood.index([0, 0, 0]), Some(1));
        assert_eq!(
            neighborhood.index([1, 0, 2]),
            Some(AIR),
            "the neighbour's first cell exists and is air"
        );
        assert_eq!(neighborhood.index([2, 0, 2]), Some(1));
        assert_eq!(neighborhood.index([0, 2, 0]), None);
        assert_eq!(neighborhood.index([3, 0, 2]), None, "outside every chunk");
        assert!(!neighborhood.is_solid([1, 0, 2]));
        assert_eq!(neighborhood.solid_count(), 2);
    }

    #[test]
    fn bounds_follow_origins_and_stay_empty_when_air() {
        assert_eq!(Neighborhood::new().bounds(), ([0.0; 3], [0.0; 3]));
        assert!(Neighborhood::new().exposed_faces().is_empty());

        let one = solid([1, 1, 1]);
        let two = solid([2, 1, 1]);
        let neighborhood = neighborhood(&[([16, 5, 4], &one), ([-2, 3, 0], &two)]);
        assert_eq!(neighborhood.bounds(), ([-2.0, 3.0, 0.0], [17.0, 6.0, 5.0]));
    }

    #[test]
    fn placement_validation_rejects_bad_layouts() {
        let chunk = solid([2, 2, 2]);
        let mut neighborhood = Neighborhood::new();
        neighborhood
            .add([0, 0, 0], &chunk)
            .expect("first placement");
        assert!(
            neighborhood.add([1, 0, 0], &chunk).is_err(),
            "overlapping chunks must be rejected"
        );
        assert!(
            neighborhood.add([MAX_ORIGIN + 1, 0, 0], &chunk).is_err(),
            "an origin beyond MAX_ORIGIN must be rejected"
        );
        assert_eq!(
            neighborhood.chunk_count(),
            1,
            "a rejected placement must not partially apply"
        );

        let small = solid([1, 1, 1]);
        let mut full = Neighborhood::new();
        for index in 0..MAX_CHUNKS as i32 {
            full.add([index * 2, 0, 0], &small)
                .expect("distinct placements");
        }
        assert!(
            full.add([MAX_CHUNKS as i32 * 2, 0, 0], &small).is_err(),
            "one chunk past the cap must be rejected"
        );

        assert!(Neighborhood::adjoining(&chunk, &chunk, FaceDir::NegX).is_err());
        assert!(Neighborhood::adjoining(&chunk, &chunk, FaceDir::NegY).is_err());
        let wide = solid([2, 2, 1]);
        let mismatched = solid([1, 3, 1]);
        assert!(
            Neighborhood::adjoining(&wide, &mismatched, FaceDir::PosX).is_err(),
            "chunks with different cross-sections cannot share a whole-cell seam"
        );
        let aligned = solid([1, 2, 1]);
        let joined =
            Neighborhood::adjoining(&wide, &aligned, FaceDir::PosX).expect("aligned chunks");
        assert_eq!(joined.chunk_count(), 2);
        assert_eq!(joined.bounds(), ([0.0; 3], [3.0, 2.0, 1.0]));
    }

    #[test]
    fn faces_are_solid_against_air_and_shaded_from_the_palette() {
        let a = solid([2, 1, 2]);
        let b = solid([1, 1, 1]);
        let neighborhood = neighborhood(&[([0, 0, 0], &a), ([2, 0, 0], &b)]);
        let base = [
            f32::from(BLOCK[0]) / 255.0,
            f32::from(BLOCK[1]) / 255.0,
            f32::from(BLOCK[2]) / 255.0,
        ];
        let faces = neighborhood.exposed_faces();
        assert!(!faces.is_empty());
        for face in &faces {
            assert!(
                neighborhood.is_solid(face.cell),
                "face cell {:?} is not solid",
                face.cell
            );
            assert!(
                !neighborhood.is_solid(step_cell(face.cell, face.dir)),
                "face at {:?} points at a solid cell",
                face.cell
            );
            assert_eq!(face.color[3], 1.0);
            for (channel, base) in face.color.iter().zip(base) {
                let expected = base * face_shade(face.dir);
                assert!(
                    (channel - expected).abs() < 1e-6,
                    "face color {face:?} is not the shaded palette color"
                );
            }
        }
    }
}
