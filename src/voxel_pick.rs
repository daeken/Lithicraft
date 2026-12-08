//! Pure offline voxel picking against the owned `LXVB` fixture.
//!
//! This is a small, CPU-only prototype: given a finite camera ray in the same
//! normalized world coordinates [`crate::voxel_fixture`] uses, it returns the
//! first non-air cell the ray enters and the face it enters through. It reads
//! a grid through [`SolidVoxels`] and never writes to it; there is no edit,
//! selection highlight, mouse or window input, renderer, physics or network
//! path here.
//!
//! # What this is, and what it is not
//!
//! The grid is the owned fixture's normalized cell space: cell `(x, y, z)` is
//! the unit cube `[x, x + 1] x [y, y + 1] x [z, z + 1]`, and [`SolidVoxels`]
//! is implemented for [`Subchunk`]. This is not Bedrock block picking. It says
//! nothing about a server, block shapes, a real reach distance, a world file,
//! or the client's future mouse handling, and nothing calls it from the window
//! or the fixture render path yet.
//!
//! # Coordinate and boundary policy
//!
//! A ray origin belongs to cell `floor(origin)` on each axis. An origin exactly
//! on a cell boundary therefore belongs to the cell on the **positive** side of
//! that boundary, and an axis-aligned ray lying in a boundary plane travels
//! through the cells on the positive side of that plane. Cells outside a
//! decoded subchunk are empty, matching [`Subchunk::is_solid`].
//!
//! # Starting inside a solid cell
//!
//! If the origin cell is solid, the result is that cell at distance `0.0` with
//! `face: None`: the segment starts inside the cell, so it entered no face.
//!
//! # Traversal and ties
//!
//! The walk is an Amanatides & Woo grid traversal in normalized direction
//! space, one axis step at a time. When two or three axes reach their next
//! boundary at exactly the same distance, axes are stepped in **X, then Y,
//! then Z** order. A cell that the segment touches only at an edge or a corner
//! can therefore still be the hit when that fixed order reaches it first; the
//! reported face is the face crossed by the axis step that entered the cell.
//! Distances use plain `f32` comparisons with no epsilon: a face reached
//! exactly at `max_distance` is inside the range, one bit past it is not.
//!
//! # Bounds and validity
//!
//! A [`Ray`] is only built through [`Ray::new`], which rejects non-finite
//! origins, directions and ranges, a direction with no finite non-zero length,
//! an origin component outside `+-`[`MAX_ORIGIN`], and a range outside
//! `0.0..=`[`MAX_RANGE`]. The direction does not have to be a unit vector; it
//! is normalized once, so [`Hit::distance`] is always in fixture world units.
//! A valid ray that finds no solid cell within its range returns `None`.
//!
//! Its limits and boundary rules are Lithicraft conventions, not observed
//! client or server behavior.

// The window's Play view and the offscreen preview both call `pick`, but the
// accessors and constants on `Ray` still only appear in tests, so the module
// keeps this allowance rather than annotating each of them. The network path
// and the fixture render use none of it.
#![allow(dead_code)]

use std::fmt;

use glam::Vec3;

use crate::mesh::FaceDir;
use crate::voxel_fixture::Subchunk;

/// Largest absolute origin component a [`Ray`] may carry.
///
/// This is a generous prototype bound (2^20 fixture units) that keeps cell
/// indices inside an `i32` and makes every traversal finite. Fixture
/// coordinates are 0..=16, so this only rejects patently unusable input.
pub const MAX_ORIGIN: f32 = 1_048_576.0;
/// Longest ray segment, in fixture world units.
///
/// Picking is a short-range query; this bound keeps one call to at most a few
/// thousand traversal steps even when every cell along the way is empty.
pub const MAX_RANGE: f32 = 1024.0;

/// A finite, bounded camera ray in normalized fixture coordinates.
///
/// Build it with [`Ray::new`]; the fields are private so every `pick` call
/// works from a validated ray.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ray {
    origin: Vec3,
    direction: Vec3,
    max_distance: f32,
}

impl Ray {
    /// Validates `origin`, `direction` and `max_distance` and normalizes the
    /// direction.
    ///
    /// `direction` may be any finite vector with a finite, non-zero length;
    /// it is stored normalized. `max_distance` is inclusive and measured in
    /// fixture world units.
    pub fn new(origin: [f32; 3], direction: [f32; 3], max_distance: f32) -> Result<Self, RayError> {
        let origin = Vec3::from_array(origin);
        if !origin.is_finite() {
            return Err(RayError::NonFiniteOrigin);
        }
        if origin.abs().max_element() > MAX_ORIGIN {
            return Err(RayError::OriginOutOfRange);
        }

        let direction = Vec3::from_array(direction);
        if !direction.is_finite() {
            return Err(RayError::NonFiniteDirection);
        }
        let length = direction.length();
        if length == 0.0 {
            return Err(RayError::ZeroDirection);
        }
        if !length.is_finite() {
            return Err(RayError::DirectionTooLong);
        }

        if !max_distance.is_finite() {
            return Err(RayError::NonFiniteRange);
        }
        if max_distance < 0.0 {
            return Err(RayError::NegativeRange);
        }
        if max_distance > MAX_RANGE {
            return Err(RayError::RangeTooLong);
        }

        Ok(Self {
            origin,
            direction: direction / length,
            max_distance,
        })
    }

    /// Ray origin in normalized fixture coordinates.
    pub fn origin(&self) -> Vec3 {
        self.origin
    }

    /// Unit direction the ray travels along.
    pub fn direction(&self) -> Vec3 {
        self.direction
    }

    /// Inclusive maximum distance from the origin, in world units.
    pub fn max_distance(&self) -> f32 {
        self.max_distance
    }
}

/// Why a candidate ray is not usable for picking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RayError {
    /// An origin component was NaN or infinite.
    NonFiniteOrigin,
    /// An origin component was outside `+-`[`MAX_ORIGIN`].
    OriginOutOfRange,
    /// A direction component was NaN or infinite.
    NonFiniteDirection,
    /// The direction had zero (or unrepresentably small) length.
    ZeroDirection,
    /// The direction was finite but its length overflowed `f32`.
    DirectionTooLong,
    /// `max_distance` was NaN or infinite.
    NonFiniteRange,
    /// `max_distance` was negative.
    NegativeRange,
    /// `max_distance` exceeded [`MAX_RANGE`].
    RangeTooLong,
}

impl fmt::Display for RayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonFiniteOrigin => f.write_str("ray origin is not finite"),
            Self::OriginOutOfRange => {
                write!(f, "ray origin is outside +-{MAX_ORIGIN} fixture units")
            }
            Self::NonFiniteDirection => f.write_str("ray direction is not finite"),
            Self::ZeroDirection => f.write_str("ray direction has zero length"),
            Self::DirectionTooLong => f.write_str("ray direction length is not finite"),
            Self::NonFiniteRange => f.write_str("ray range is not finite"),
            Self::NegativeRange => f.write_str("ray range is negative"),
            Self::RangeTooLong => write!(f, "ray range exceeds {MAX_RANGE} fixture units"),
        }
    }
}

impl std::error::Error for RayError {}

/// The first solid cell a ray enters, and how it entered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    /// Integer cell coordinates in the same normalized space as the fixture.
    pub cell: [i32; 3],
    /// Face of `cell` the ray crossed into it, or `None` when the ray started
    /// inside the cell.
    pub face: Option<FaceDir>,
    /// Distance from the ray origin to that face, in world units.
    pub distance: f32,
}

/// Read-only access to a bounded (or unbounded) set of solid cells.
///
/// Cells outside the grid are simply not solid. Implementations must be pure:
/// `pick` may call [`SolidVoxels::is_solid`] many times for one query.
pub trait SolidVoxels {
    /// Whether the cell at integer coordinates `cell` holds a non-air block.
    fn is_solid(&self, cell: [i32; 3]) -> bool;
}

impl SolidVoxels for Subchunk {
    fn is_solid(&self, cell: [i32; 3]) -> bool {
        if cell.iter().any(|&value| value < 0) {
            return false;
        }
        Subchunk::is_solid(self, [cell[0] as usize, cell[1] as usize, cell[2] as usize])
    }
}

/// Returns the first solid cell along `ray`, or `None` within its range.
///
/// See the module documentation for the origin-in-solid, boundary, tie and
/// range policies. The grid is only read; `pick` owns no state between calls.
pub fn pick(grid: &impl SolidVoxels, ray: &Ray) -> Option<Hit> {
    let origin = ray.origin;
    let direction = ray.direction;

    let mut cell = [0i32; 3];
    let mut step = [0i32; 3];
    let mut next_crossing = [f32::INFINITY; 3];
    let mut crossing_stride = [f32::INFINITY; 3];

    for axis in 0..3 {
        let start = origin[axis];
        let base = start.floor();
        cell[axis] = base as i32;
        let component = direction[axis];
        if component > 0.0 {
            step[axis] = 1;
            next_crossing[axis] = (base + 1.0 - start) / component;
            crossing_stride[axis] = 1.0 / component;
        } else if component < 0.0 {
            step[axis] = -1;
            next_crossing[axis] = (base - start) / component;
            crossing_stride[axis] = -1.0 / component;
        }
    }

    if grid.is_solid(cell) {
        return Some(Hit {
            cell,
            face: None,
            distance: 0.0,
        });
    }

    loop {
        // Strict `<` keeps the lowest axis index on an exact tie: X, then Y,
        // then Z.
        let mut axis = 0;
        for candidate in 1..3 {
            if next_crossing[candidate] < next_crossing[axis] {
                axis = candidate;
            }
        }

        let crossing = next_crossing[axis];
        if crossing > ray.max_distance {
            return None;
        }

        cell[axis] += step[axis];
        if grid.is_solid(cell) {
            // Crossing `-0.0` happens when the origin lies exactly on the
            // boundary the ray is entering; report a plain `0.0` distance.
            let distance = if crossing == 0.0 { 0.0 } else { crossing };
            return Some(Hit {
                cell,
                face: Some(entering_face(axis, step[axis])),
                distance,
            });
        }
        next_crossing[axis] += crossing_stride[axis];
    }
}

/// Face of a cell that a step along `axis` in `step` direction enters through.
fn entering_face(axis: usize, step: i32) -> FaceDir {
    debug_assert_ne!(step, 0, "a finite crossing always has a step direction");
    match axis {
        0 if step > 0 => FaceDir::NegX,
        0 => FaceDir::PosX,
        1 if step > 0 => FaceDir::NegY,
        1 => FaceDir::PosY,
        _ if step > 0 => FaceDir::NegZ,
        _ => FaceDir::PosZ,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voxel_fixture::FixturePair;

    /// A tiny synthetic grid for tests that need cells the committed fixture
    /// does not contain. It has no file format and no parser.
    struct Grid(Vec<[i32; 3]>);

    impl SolidVoxels for Grid {
        fn is_solid(&self, cell: [i32; 3]) -> bool {
            self.0.contains(&cell)
        }
    }

    fn grid(cells: &[[i32; 3]]) -> Grid {
        Grid(cells.to_vec())
    }

    fn ray(origin: [f32; 3], direction: [f32; 3], max_distance: f32) -> Ray {
        Ray::new(origin, direction, max_distance).expect("test ray is valid")
    }

    #[test]
    fn axis_aligned_rays_enter_through_the_opposite_face() {
        let target = [2, 2, 2];
        let cases = [
            ([-0.5, 2.5, 2.5], [1.0, 0.0, 0.0], FaceDir::NegX),
            ([5.5, 2.5, 2.5], [-1.0, 0.0, 0.0], FaceDir::PosX),
            ([2.5, -0.5, 2.5], [0.0, 1.0, 0.0], FaceDir::NegY),
            ([2.5, 5.5, 2.5], [0.0, -1.0, 0.0], FaceDir::PosY),
            ([2.5, 2.5, -0.5], [0.0, 0.0, 1.0], FaceDir::NegZ),
            ([2.5, 2.5, 5.5], [0.0, 0.0, -1.0], FaceDir::PosZ),
        ];
        let single = grid(&[target]);
        for (origin, direction, expected_face) in cases {
            let hit = pick(&single, &ray(origin, direction, 16.0))
                .unwrap_or_else(|| panic!("ray {origin:?} {direction:?} missed"));
            assert_eq!(hit.cell, target);
            assert_eq!(hit.face, Some(expected_face));
            assert_eq!(hit.distance, 2.5);
        }

        // A direction does not have to be a unit vector: the stored direction
        // is normalized, so the distance stays in world units.
        let scaled = ray([-0.5, 2.5, 2.5], [3.0, 0.0, 0.0], 16.0);
        assert!((scaled.direction().length() - 1.0).abs() < 1e-6);
        let hit = pick(&single, &scaled).expect("scaled direction still hits");
        assert_eq!(hit.cell, target);
        assert_eq!(hit.face, Some(FaceDir::NegX));
        assert_eq!(hit.distance, 2.5);
    }

    #[test]
    fn nearest_solid_cell_wins() {
        let both = grid(&[[1, 0, 0], [4, 0, 0]]);

        let from_low = pick(&both, &ray([-0.5, 0.5, 0.5], [1.0, 0.0, 0.0], 16.0))
            .expect("the +X ray hits the first solid");
        assert_eq!(from_low.cell, [1, 0, 0]);
        assert_eq!(from_low.face, Some(FaceDir::NegX));
        assert_eq!(from_low.distance, 1.5);

        let from_high = pick(&both, &ray([7.5, 0.5, 0.5], [-1.0, 0.0, 0.0], 16.0))
            .expect("the -X ray hits the nearer solid");
        assert_eq!(from_high.cell, [4, 0, 0]);
        assert_eq!(from_high.face, Some(FaceDir::PosX));
        assert_eq!(from_high.distance, 2.5);
    }

    #[test]
    fn range_is_inclusive_and_bounds_the_query() {
        let single = grid(&[[2, 0, 0]]);
        let at_range = |max_distance| ray([-0.5, 0.5, 0.5], [1.0, 0.0, 0.0], max_distance);

        // The entry face is exactly 2.5 units away, so 2.5 includes it and a
        // shorter range does not.
        let hit = pick(&single, &at_range(2.5)).expect("range includes the entry face");
        assert_eq!(hit.cell, [2, 0, 0]);
        assert_eq!(hit.distance, 2.5);
        assert!(pick(&single, &at_range(2.0)).is_none());
        assert!(pick(&single, &at_range(0.0)).is_none());

        // Empty cells consume range: a solid whose face is at 4.5 is out of
        // reach of a 4.0-unit ray.
        let far = grid(&[[4, 0, 0]]);
        assert!(pick(&far, &at_range(4.0)).is_none());
        assert_eq!(
            pick(&far, &at_range(4.5))
                .expect("4.5 reaches the face")
                .distance,
            4.5
        );
    }

    #[test]
    fn origin_inside_solid_is_a_zero_distance_hit_without_a_face() {
        let inside = grid(&[[1, 1, 1]]);
        for max_distance in [0.0, 1.0] {
            let hit = pick(
                &inside,
                &ray([1.5, 1.5, 1.5], [1.0, 0.0, 0.0], max_distance),
            )
            .expect("the origin cell itself is solid");
            assert_eq!(hit.cell, [1, 1, 1]);
            assert_eq!(hit.face, None);
            assert_eq!(hit.distance, 0.0);
        }
    }

    #[test]
    fn boundary_points_belong_to_the_positive_cell() {
        // Origin exactly on the low face of a solid cell: the origin cell is
        // that solid, at distance zero.
        let solid = grid(&[[2, 0, 0]]);
        let hit = pick(&solid, &ray([2.0, 0.5, 0.5], [1.0, 0.0, 0.0], 1.0))
            .expect("the origin is on the solid's own low face");
        assert_eq!(hit.cell, [2, 0, 0]);
        assert_eq!(hit.face, None);
        assert_eq!(hit.distance, 0.0);

        // Heading away from the positive side crosses into the cell below the
        // boundary at distance zero, through its +X face.
        let below = grid(&[[1, 0, 0]]);
        let hit = pick(&below, &ray([2.0, 0.5, 0.5], [-1.0, 0.0, 0.0], 1.0))
            .expect("the ray enters cell 1 immediately");
        assert_eq!(hit.cell, [1, 0, 0]);
        assert_eq!(hit.face, Some(FaceDir::PosX));
        assert_eq!(hit.distance, 0.0);

        // A ray lying in the y = 2 plane visits only cells at y = 2, never the
        // cells at y = 1 on the other side of that plane.
        let positive_side = grid(&[[2, 1, 0], [2, 2, 0]]);
        let plane_ray = ray([-0.5, 2.0, 0.5], [1.0, 0.0, 0.0], 16.0);
        let hit = pick(&positive_side, &plane_ray).expect("the positive-side cell is hit");
        assert_eq!(hit.cell, [2, 2, 0]);
        assert_eq!(hit.face, Some(FaceDir::NegX));
        assert_eq!(hit.distance, 2.5);

        let negative_side = grid(&[[2, 1, 0]]);
        assert!(
            pick(&negative_side, &plane_ray).is_none(),
            "a boundary-plane ray must not visit cells on the negative side"
        );
    }

    #[test]
    fn exact_crossing_ties_step_x_then_y_then_z() {
        let start = [-0.5, -0.5, -0.5];
        let diagonal = [1.0, 1.0, 1.0];
        let run = |cells: &[[i32; 3]]| {
            let grid = grid(cells);
            pick(&grid, &ray(start, diagonal, 8.0)).expect("diagonal ray hits")
        };

        // X is the first axis stepped, so the cell behind the -X face wins even
        // though all three crossings are at the same distance.
        let x_hit = run(&[[0, -1, -1]]);
        assert_eq!(x_hit.cell, [0, -1, -1]);
        assert_eq!(x_hit.face, Some(FaceDir::NegX));

        // If only the Y neighbour is solid, the X step lands in empty space and
        // the Y step takes the hit, reporting the -Y face.
        let y_hit = run(&[[0, 0, -1]]);
        assert_eq!(y_hit.cell, [0, 0, -1]);
        assert_eq!(y_hit.face, Some(FaceDir::NegY));

        // The corner cell is reached only after the X and Y steps; the Z step
        // enters it through its -Z face.
        let z_hit = run(&[[0, 0, 0]]);
        assert_eq!(z_hit.cell, [0, 0, 0]);
        assert_eq!(z_hit.face, Some(FaceDir::NegZ));

        // With every candidate solid, X order decides.
        let all_hit = run(&[[0, -1, -1], [0, 0, -1], [0, 0, 0]]);
        assert_eq!(all_hit.cell, [0, -1, -1]);
        assert_eq!(all_hit.face, Some(FaceDir::NegX));

        assert_eq!(x_hit.distance, y_hit.distance);
        assert_eq!(x_hit.distance, z_hit.distance);
        assert!((x_hit.distance - 0.5 * 3.0f32.sqrt()).abs() < 1e-6);
    }

    #[test]
    fn rays_that_miss_or_are_out_of_shape_return_none() {
        let single = grid(&[[2, 2, 2]]);
        assert!(pick(&single, &ray([-0.5, 0.5, 0.5], [1.0, 0.0, 0.0], 16.0)).is_none());
        assert!(pick(&single, &ray([2.5, -0.5, 2.5], [0.0, 1.0, 0.0], 1.0)).is_none());
        assert!(pick(&single, &ray([-0.5, -0.5, -0.5], [1.0, 0.0, 0.0], 16.0)).is_none());
    }

    #[test]
    fn invalid_rays_are_rejected() {
        let valid_origin = [0.0, 0.0, 0.0];
        let valid_direction = [1.0, 0.0, 0.0];
        let cases = [
            (
                [f32::NAN, 0.0, 0.0],
                valid_direction,
                1.0,
                RayError::NonFiniteOrigin,
            ),
            (
                [0.0, f32::INFINITY, 0.0],
                valid_direction,
                1.0,
                RayError::NonFiniteOrigin,
            ),
            (
                [MAX_ORIGIN + 1.0, 0.0, 0.0],
                valid_direction,
                1.0,
                RayError::OriginOutOfRange,
            ),
            (
                valid_origin,
                [f32::NAN, 0.0, 0.0],
                1.0,
                RayError::NonFiniteDirection,
            ),
            (
                valid_origin,
                [0.0, f32::NEG_INFINITY, 0.0],
                1.0,
                RayError::NonFiniteDirection,
            ),
            (valid_origin, [0.0, 0.0, 0.0], 1.0, RayError::ZeroDirection),
            (
                valid_origin,
                [f32::MAX, f32::MAX, 0.0],
                1.0,
                RayError::DirectionTooLong,
            ),
            (
                valid_origin,
                valid_direction,
                f32::NAN,
                RayError::NonFiniteRange,
            ),
            (
                valid_origin,
                valid_direction,
                f32::INFINITY,
                RayError::NonFiniteRange,
            ),
            (valid_origin, valid_direction, -1.0, RayError::NegativeRange),
            (
                valid_origin,
                valid_direction,
                MAX_RANGE + 1.0,
                RayError::RangeTooLong,
            ),
        ];

        for (origin, direction, max_distance, expected) in cases {
            assert_eq!(
                Ray::new(origin, direction, max_distance),
                Err(expected),
                "origin {origin:?} direction {direction:?} range {max_distance}"
            );
        }

        // The range boundary itself is valid and the ray is degenerately
        // short, which is still a well-defined query.
        assert!(Ray::new(valid_origin, valid_direction, MAX_RANGE).is_ok());
        assert!(Ray::new(valid_origin, valid_direction, 0.0).is_ok());
    }

    #[test]
    fn fixture_marker_is_the_first_solid_below_an_above_ray() {
        let pair = FixturePair::load().expect("fixture pair decodes");
        let dims = pair.with_marker.dims();
        let (_, max) = pair.with_marker.bounds();
        let [x, y, z] = pair.marker_cell;
        assert!(y + 1 < dims[1], "the marker is not the top of its column");

        let origin = [x as f32 + 0.5, max[1] + 1.5, z as f32 + 0.5];
        let ray = ray(origin, [0.0, -1.0, 0.0], 16.0);

        let hit = pick(&pair.with_marker, &ray).expect("the marker column is solid");
        assert_eq!(hit.cell, [x as i32, y as i32, z as i32]);
        assert_eq!(hit.face, Some(FaceDir::PosY));
        assert_eq!(hit.distance, 1.5);

        // Emptying that one cell moves the hit down one block: the ray travels
        // one more unit before reaching the block the marker sat on.
        let plain = pick(&pair.without_marker, &ray).expect("the column below is solid");
        assert_eq!(plain.cell, [x as i32, y as i32 - 1, z as i32]);
        assert_eq!(plain.face, Some(FaceDir::PosY));
        assert_eq!(plain.distance, 2.5);
    }
}
