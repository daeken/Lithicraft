//! Axis-aligned walk collision against bounded synthetic solid cells.
//!
//! This is the offline collision slice: a tiny, pure helper that takes a feet
//! position, a horizontal displacement and a grid of solid cells, and returns
//! the position the walk ends at. It is deliberately independent of the window,
//! the GPU, the clock and the network, and it owns no state of its own:
//!
//! * **In:** a [`CellGrid`] of solid cells, a feet position, a horizontal
//!   displacement, and a [`PlayerBox`] (half width and height).
//! * **Out:** a [`WalkOutcome`] with the resulting feet position and which axes
//!   were blocked.
//!
//! A host drives it the same way it drives [`crate::offline_motion`]: take the
//! displacement one `offline_motion::Motion::step` would have applied, hand it
//! to [`walk`], and adopt the returned position. Nothing here imports the
//! renderer, the movement model or the window.
//!
//! # Cell grid convention
//!
//! Cells sit on the integer lattice: cell `(i, j, k)` covers the half-open box
//! `[i, i + 1) x [j, j + 1) x [k, k + 1)`, with `i` along +X, `j` up +Y and `k`
//! along +Z. The grid is bounded: it has fixed dimensions and a cell index
//! outside them is **air**, not solid, so the synthetic world simply ends. A
//! grid never spans negative cell indices; a host that needs a world offset
//! applies it outside this module.
//!
//! # Walk resolution
//!
//! Collision is resolved per axis, in sub-steps:
//!
//! 1. The horizontal displacement is shortened to [`MAX_WALK_DISTANCE`] when it
//!    is longer, so one call can never teleport across the world. The vertical
//!    component of the input is ignored and the feet height never changes.
//! 2. The remaining displacement is split into sub-steps no longer than
//!    [`MAX_SUBSTEP_DISTANCE`], so a solid cell cannot be skipped over by a
//!    fast move.
//! 3. Each sub-step moves X first, then Z. An axis whose candidate position
//!    would overlap a solid cell does not move and is reported as blocked; the
//!    other axis still moves. That is what makes a diagonal walk into a wall
//!    *slide* along it instead of stopping dead.
//! 4. A blocked axis is refined by bisection until the box rests against the
//!    cell face, so the walk ends flush with the wall instead of an arbitrary
//!    sub-step short of it. The refinement is a fixed number of iterations, so
//!    it stays deterministic; the result is short of contact by at most one
//!    f32 ulp for the step sizes this slice allows.
//!
//! The player is an axis-aligned box: half width `w` on X and Z, and height `h`
//! above the feet on +Y. A solid cell blocks the walk when it overlaps that box
//! at any height between the feet and the head, so a solid cell above the feet
//! (a low ceiling) blocks just as a solid cell at the feet does. Touching a cell
//! face exactly is allowed and is not an overlap.
//!
//! # Explicitly not implemented
//!
//! * No gravity, jumping, step-up, crouching, swimming, friction, inertia or
//!   any vertical movement at all. The walk is horizontal-only.
//! * No push-out: if the box already overlaps a solid cell, the walk simply
//!   cannot move into more overlap; a host must not spawn the player inside a
//!   block and expect to be extracted.
//! * No claim of compatibility with Bedrock collision, its player box, its
//!   step height or its movement rules. The constants are this slice's own and
//!   exist to make the helper deterministic and testable.
//! * No world, chunk or entity awareness, no assets and no networking.
//!
//! # Testing
//!
//! The module needs only `glam` beyond std, so its tests are deterministic and
//! run without a window, a GPU or a server. Once wired into the crate:
//!
//! ```text
//! cargo test --offline offline_collision
//! ```

#![forbid(unsafe_code)]

use glam::Vec3;

/// Largest permitted grid edge, in cells, on each axis.
///
/// The clamp keeps a synthetic grid bounded in memory and in the work done per
/// query; it is not a Bedrock chunk size.
pub const MAX_DIM: usize = 64;

/// Largest permitted number of cells in one [`CellGrid`].
pub const MAX_CELLS: usize = MAX_DIM * MAX_DIM * MAX_DIM;

/// Longest horizontal distance, in world units, that one [`walk`] applies.
///
/// Chosen to match the furthest a single `offline_motion::Motion::step` can
/// travel at the offline walking speed, so a host can pass a step's
/// displacement through unchanged and still get a bounded move.
pub const MAX_WALK_DISTANCE: f32 = 1.0;

/// Longest sub-step, in world units, used to sweep a walk.
///
/// A sub-step is at most a quarter of a cell edge, so a solid cell cannot be
/// stepped over by a move that is otherwise legal.
pub const MAX_SUBSTEP_DISTANCE: f32 = 0.25;

/// Bisection iterations used to refine a blocked axis onto its contact face.
const CONTACT_REFINEMENT_STEPS: u32 = 20;

/// Half width, on X and Z, of the default synthetic player box.
///
/// Chosen for the slice; it is not a claim about Bedrock's player box.
pub const DEFAULT_HALF_WIDTH: f32 = 0.3;

/// Height, above the feet, of the default synthetic player box.
///
/// Chosen for the slice; it is not a claim about Bedrock's player height and it
/// is deliberately independent of `offline_motion::EYE_HEIGHT`.
pub const DEFAULT_HEIGHT: f32 = 1.8;

/// Largest permitted player height, in world units.
///
/// The clamp bounds how many vertical cells one query can span; it is not a
/// Bedrock player height.
pub const MAX_PLAYER_HEIGHT: f32 = 8.0;

// The defaults must always be a box `PlayerBox::new` would accept.
const _: () = assert!(DEFAULT_HALF_WIDTH > 0.0 && DEFAULT_HALF_WIDTH < 0.5);
const _: () = assert!(DEFAULT_HEIGHT > 0.0 && DEFAULT_HEIGHT <= MAX_PLAYER_HEIGHT);
const _: () = assert!(MAX_SUBSTEP_DISTANCE > 0.0 && MAX_SUBSTEP_DISTANCE < MAX_WALK_DISTANCE);

/// A bounded lattice of solid and air cells.
///
/// Every cell starts as air. A grid is created with explicit dimensions, and a
/// cell index outside them reads as air, so the synthetic world has a hard
/// edge. Cell `(i, j, k)` covers `[i, i + 1) x [j, j + 1) x [k, k + 1)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellGrid {
    dims: [usize; 3],
    solid: Vec<bool>,
}

impl CellGrid {
    /// A grid of `dims` cells, all air.
    ///
    /// Returns `None` when any edge is zero or above [`MAX_DIM`], or when the
    /// total cell count would be zero or would exceed [`MAX_CELLS`].
    pub fn new(dims: [usize; 3]) -> Option<Self> {
        if dims.iter().any(|&edge| edge == 0 || edge > MAX_DIM) {
            return None;
        }
        let count = dims[0]
            .checked_mul(dims[1])
            .and_then(|count| count.checked_mul(dims[2]))?;
        if count == 0 || count > MAX_CELLS {
            return None;
        }
        Some(Self {
            dims,
            solid: vec![false; count],
        })
    }

    /// The grid dimensions, in cells.
    pub fn dims(&self) -> [usize; 3] {
        self.dims
    }

    /// Total number of cells, solid or air.
    pub fn cell_count(&self) -> usize {
        self.solid.len()
    }

    /// Number of solid cells.
    pub fn solid_count(&self) -> usize {
        self.solid.iter().filter(|&&solid| solid).count()
    }

    /// The flat index of a cell, or `None` when it lies outside the grid.
    pub fn index(&self, cell: [usize; 3]) -> Option<usize> {
        if cell[0] >= self.dims[0] || cell[1] >= self.dims[1] || cell[2] >= self.dims[2] {
            return None;
        }
        Some((cell[1] * self.dims[2] + cell[2]) * self.dims[0] + cell[0])
    }

    /// Whether a cell is solid. Out-of-grid cells are air.
    pub fn is_solid(&self, cell: [usize; 3]) -> bool {
        match self.index(cell) {
            Some(index) => self.solid[index],
            None => false,
        }
    }

    /// Sets a cell solid or air. Returns `false`, changing nothing, when the
    /// cell lies outside the grid.
    pub fn set_solid(&mut self, cell: [usize; 3], solid: bool) -> bool {
        match self.index(cell) {
            Some(index) => {
                self.solid[index] = solid;
                true
            }
            None => false,
        }
    }

    /// Whether the cell containing `point` is solid. Out-of-grid points and
    /// non-finite points are air.
    ///
    /// This is a single-point lookup; it is not the player box test and does
    /// not imply collision behaviour on its own.
    pub fn is_solid_at(&self, point: Vec3) -> bool {
        if !point.is_finite() {
            return false;
        }
        let cell = point.floor();
        if cell.x < 0.0 || cell.y < 0.0 || cell.z < 0.0 {
            return false;
        }
        // `as usize` saturates, so a huge coordinate simply misses the grid.
        self.is_solid([cell.x as usize, cell.y as usize, cell.z as usize])
    }
}

/// The axis-aligned box a walk moves, as a half width and a height.
///
/// The box is centred on the feet position horizontally and extends from the
/// feet upward by [`PlayerBox::height`]. Half widths are restricted so the box
/// is always thinner than one cell on X and Z, which keeps a single sub-step
/// from skipping a cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerBox {
    half_width: f32,
    height: f32,
}

impl PlayerBox {
    /// The default synthetic box: [`DEFAULT_HALF_WIDTH`] by [`DEFAULT_HEIGHT`].
    pub const DEFAULT: Self = Self {
        half_width: DEFAULT_HALF_WIDTH,
        height: DEFAULT_HEIGHT,
    };

    /// A box with the given half width and height.
    ///
    /// Returns `None` unless both are finite, the half width is strictly
    /// between zero and `0.5`, and the height is strictly positive and at most
    /// [`MAX_PLAYER_HEIGHT`].
    pub fn new(half_width: f32, height: f32) -> Option<Self> {
        if !half_width.is_finite() || !height.is_finite() {
            return None;
        }
        if half_width <= 0.0 || half_width >= 0.5 {
            return None;
        }
        if height <= 0.0 || height > MAX_PLAYER_HEIGHT {
            return None;
        }
        Some(Self { half_width, height })
    }

    /// Half width on X and Z.
    pub fn half_width(self) -> f32 {
        self.half_width
    }

    /// Height above the feet.
    pub fn height(self) -> f32 {
        self.height
    }
}

impl Default for PlayerBox {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Where a walk ended and what stopped it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WalkOutcome {
    /// Feet position after the walk; the Y component is unchanged.
    pub position: Vec3,
    /// Whether X movement was blocked by a solid cell at any sub-step.
    pub blocked_x: bool,
    /// Whether Z movement was blocked by a solid cell at any sub-step.
    pub blocked_z: bool,
    /// Whether the requested horizontal distance exceeded
    /// [`MAX_WALK_DISTANCE`] and was shortened.
    pub clipped: bool,
}

impl WalkOutcome {
    /// Whether the walk was stopped on at least one axis.
    pub fn is_blocked(self) -> bool {
        self.blocked_x || self.blocked_z
    }
}

/// Walks `foot` by the horizontal part of `delta` through `grid` for the
/// default [`PlayerBox`].
///
/// Returns `None`, without moving anything, when `foot` or `delta` has a
/// non-finite component. See [`walk_with`] for the full rules.
pub fn walk(grid: &CellGrid, foot: Vec3, delta: Vec3) -> Option<WalkOutcome> {
    walk_with(grid, foot, delta, PlayerBox::DEFAULT)
}

/// Walks `foot` by the horizontal part of `delta` through `grid` for `player`.
///
/// The Y component of `delta` is ignored and the returned position keeps the
/// input feet height. The horizontal distance is clipped to
/// [`MAX_WALK_DISTANCE`] and swept in sub-steps no longer than
/// [`MAX_SUBSTEP_DISTANCE`]; each sub-step tries X, then Z, and an axis that
/// would overlap a solid cell does not move, resting against the face that
/// stopped it. Returns `None` when `foot` or `delta` has a non-finite
/// component.
pub fn walk_with(
    grid: &CellGrid,
    foot: Vec3,
    delta: Vec3,
    player: PlayerBox,
) -> Option<WalkOutcome> {
    if !is_finite(foot) || !is_finite(delta) {
        return None;
    }

    let horizontal = Vec3::new(delta.x, 0.0, delta.z);
    let requested = horizontal.length();
    let distance = requested.min(MAX_WALK_DISTANCE);
    let clipped = requested > MAX_WALK_DISTANCE;

    let mut position = foot;
    let mut blocked_x = false;
    let mut blocked_z = false;

    if distance > 0.0 {
        let direction = horizontal / requested;
        // `distance` is positive and finite, so this is at least one sub-step.
        let substeps = (distance / MAX_SUBSTEP_DISTANCE).ceil().max(1.0) as u32;
        let step = direction * (distance / substeps as f32);

        for _ in 0..substeps {
            if step.x != 0.0 {
                let (moved, blocked) = advance_axis(grid, position, Vec3::X * step.x, player);
                position = moved;
                blocked_x |= blocked;
            }
            if step.z != 0.0 {
                let (moved, blocked) = advance_axis(grid, position, Vec3::Z * step.z, player);
                position = moved;
                blocked_z |= blocked;
            }
        }
    }

    Some(WalkOutcome {
        position,
        blocked_x,
        blocked_z,
        clipped,
    })
}

fn is_finite(value: Vec3) -> bool {
    value.x.is_finite() && value.y.is_finite() && value.z.is_finite()
}

/// Moves `position` by `delta` along one axis, stopping flush at a solid cell.
///
/// `delta` must have a non-zero component on exactly one axis. Returns the new
/// position and whether the axis was blocked. When blocked, the legal distance
/// along the axis is found by bisection between the current position (legal)
/// and the candidate (blocked), so the result is the contact position and never
/// inside a solid cell.
fn advance_axis(grid: &CellGrid, position: Vec3, delta: Vec3, player: PlayerBox) -> (Vec3, bool) {
    let candidate = position + delta;
    if !overlaps(grid, candidate, player) {
        return (candidate, false);
    }

    let mut legal = 0.0f32;
    let mut blocked = 1.0f32;
    for _ in 0..CONTACT_REFINEMENT_STEPS {
        let mid = 0.5 * (legal + blocked);
        if overlaps(grid, position + delta * mid, player) {
            blocked = mid;
        } else {
            legal = mid;
        }
    }
    (position + delta * legal, true)
}

/// The inclusive range of integer cell indices that overlap `[low, high]` on
/// one axis.
///
/// Cell `i` covers `[i, i + 1)`, so the overlapping indices are the integers
/// strictly between `low - 1` and `high`. Touching a face is not an overlap,
/// which is what lets a stopped walk sit flush against a wall.
fn cell_range(low: f32, high: f32) -> (i32, i32) {
    let first = (low - 1.0).floor() as i32 + 1;
    let last = high.ceil() as i32 - 1;
    (first, last)
}

/// Whether `player` at `foot` overlaps any solid cell.
///
/// This is the same query [`walk`] uses, exposed so a host can validate a spawn
/// position: a box that overlaps a solid cell is not a pose the walk model will
/// ever leave, because every candidate move still overlaps it. Touching a cell
/// face counts as clear, exactly as it does for a walk. Returns `false` when
/// `foot` is not finite.
pub fn fits(grid: &CellGrid, foot: Vec3, player: PlayerBox) -> bool {
    is_finite(foot) && !overlaps(grid, foot, player)
}

/// Whether `player` at `foot` overlaps any solid cell.
fn overlaps(grid: &CellGrid, foot: Vec3, player: PlayerBox) -> bool {
    let (x_first, x_last) = cell_range(foot.x - player.half_width, foot.x + player.half_width);
    let (y_first, y_last) = cell_range(foot.y, foot.y + player.height);
    let (z_first, z_last) = cell_range(foot.z - player.half_width, foot.z + player.half_width);

    // Negative and out-of-grid cells are air; `is_solid` rejects them.
    for y in y_first..=y_last {
        if y < 0 {
            continue;
        }
        for z in z_first..=z_last {
            if z < 0 {
                continue;
            }
            for x in x_first..=x_last {
                if x < 0 {
                    continue;
                }
                if grid.is_solid([x as usize, y as usize, z as usize]) {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(dims: [usize; 3]) -> CellGrid {
        CellGrid::new(dims).expect("dimensions within bounds")
    }

    fn assert_close(actual: Vec3, expected: Vec3) {
        assert!(
            (actual - expected).length() <= 1.0e-5,
            "{actual:?} != {expected:?}"
        );
    }

    fn walk_ok(grid: &CellGrid, foot: Vec3, delta: Vec3) -> WalkOutcome {
        walk(grid, foot, delta).expect("finite input")
    }

    fn wall(grid: &mut CellGrid, cell: [usize; 3], height: usize) {
        for y in 0..height {
            assert!(grid.set_solid([cell[0], y, cell[2]], true));
        }
    }

    #[test]
    fn open_grid_moves_the_full_distance() {
        let grid = grid([4, 2, 4]);
        let start = Vec3::new(0.5, 0.0, 0.5);
        let outcome = walk_ok(&grid, start, Vec3::new(0.4, 0.0, 0.0));
        assert_close(outcome.position, Vec3::new(0.9, 0.0, 0.5));
        assert!(!outcome.is_blocked());
        assert!(!outcome.clipped);
    }

    #[test]
    fn wall_stops_the_walk_flush_against_its_face() {
        let mut grid = grid([4, 2, 4]);
        wall(&mut grid, [2, 0, 0], 2);

        // One full step is enough to cross the last 0.7 units to the face.
        let start = Vec3::new(1.0, 0.0, 0.5);
        let outcome = walk_ok(&grid, start, Vec3::new(1.0, 0.0, 0.0));

        // The wall face is at x = 2; the default half width is 0.3.
        assert_close(outcome.position, Vec3::new(1.7, 0.0, 0.5));
        assert!(outcome.blocked_x);
        assert!(!outcome.blocked_z);
    }

    #[test]
    fn walking_away_from_a_wall_is_allowed() {
        let mut grid = grid([4, 2, 4]);
        wall(&mut grid, [2, 0, 0], 2);

        // Flush against the wall face, already stopped there.
        let start = Vec3::new(1.7, 0.0, 0.5);
        let outcome = walk_ok(&grid, start, Vec3::new(-0.4, 0.0, 0.0));
        assert_close(outcome.position, Vec3::new(1.3, 0.0, 0.5));
        assert!(!outcome.is_blocked());
    }

    #[test]
    fn walking_along_a_wall_is_not_blocked() {
        let mut grid = grid([4, 2, 4]);
        for z in 0..4 {
            wall(&mut grid, [2, 0, z], 2);
        }

        // Flush at x = 1.7 and moving only in Z: the box touches, not overlaps.
        let start = Vec3::new(1.7, 0.0, 0.5);
        let outcome = walk_ok(&grid, start, Vec3::new(0.0, 0.0, 0.6));
        assert_close(outcome.position, Vec3::new(1.7, 0.0, 1.1));
        assert!(!outcome.is_blocked());
    }

    #[test]
    fn diagonal_into_a_wall_slides_along_it() {
        let mut grid = grid([4, 2, 4]);
        for z in 0..4 {
            wall(&mut grid, [2, 0, z], 2);
        }

        let start = Vec3::new(1.5, 0.0, 0.5);
        let outcome = walk_ok(&grid, start, Vec3::new(0.5, 0.0, 0.5));

        // X rests against the wall; Z still advances the full distance.
        assert_close(outcome.position, Vec3::new(1.7, 0.0, 1.0));
        assert!(outcome.blocked_x);
        assert!(!outcome.blocked_z);
    }

    #[test]
    fn corner_blocks_both_axes() {
        let mut grid = grid([4, 2, 4]);
        // An L-shaped corner: one wall on x = 2 and another on z = 2.
        for z in 0..4 {
            wall(&mut grid, [2, 0, z], 2);
        }
        for x in 0..4 {
            wall(&mut grid, [x, 0, 2], 2);
        }

        let start = Vec3::new(1.5, 0.0, 1.5);
        let outcome = walk_ok(&grid, start, Vec3::new(0.5, 0.0, 0.5));

        // Both axes stop flush, 0.3 from their own wall face.
        assert_close(outcome.position, Vec3::new(1.7, 0.0, 1.7));
        assert!(outcome.blocked_x);
        assert!(outcome.blocked_z);
    }

    #[test]
    fn thin_wall_is_not_stepped_over() {
        let mut grid = grid([6, 2, 2]);
        wall(&mut grid, [2, 0, 0], 2);
        wall(&mut grid, [2, 0, 1], 2);

        // A step long enough to land past the wall if it were not swept.
        let start = Vec3::new(1.0, 0.0, 0.5);
        let outcome = walk_ok(&grid, start, Vec3::new(0.9, 0.0, 0.0));

        assert_close(outcome.position, Vec3::new(1.7, 0.0, 0.5));
        assert!(outcome.blocked_x);
        assert!(!outcome.clipped);
    }

    #[test]
    fn long_step_is_clipped_to_the_maximum() {
        let grid = grid([4, 2, 4]);
        let start = Vec3::new(0.5, 0.0, 0.5);
        let outcome = walk_ok(&grid, start, Vec3::new(1000.0, 0.0, 0.0));

        assert!(outcome.clipped);
        assert!(!outcome.is_blocked());
        assert_close(outcome.position, start + Vec3::X * MAX_WALK_DISTANCE);

        // A clipped diagonal keeps its direction and the same total distance.
        let outcome = walk_ok(&grid, start, Vec3::new(1000.0, 0.0, 1000.0));
        assert!(outcome.clipped);
        let travelled = outcome.position - start;
        assert_close(
            travelled,
            Vec3::new(1.0, 0.0, 1.0) * (MAX_WALK_DISTANCE / 2.0f32.sqrt()),
        );
    }

    #[test]
    fn a_long_step_still_stops_at_a_wall() {
        let mut grid = grid([4, 2, 4]);
        wall(&mut grid, [1, 0, 0], 2);

        let start = Vec3::new(0.5, 0.0, 0.5);
        let outcome = walk_ok(&grid, start, Vec3::new(1000.0, 0.0, 0.0));

        assert!(outcome.clipped);
        assert_close(outcome.position, Vec3::new(0.7, 0.0, 0.5));
        assert!(outcome.blocked_x);
    }

    #[test]
    fn zero_delta_does_nothing() {
        let grid = grid([2, 1, 2]);
        let start = Vec3::new(0.5, 0.0, 0.5);
        let outcome = walk_ok(&grid, start, Vec3::ZERO);
        assert_eq!(outcome.position, start);
        assert!(!outcome.is_blocked());
        assert!(!outcome.clipped);
    }

    #[test]
    fn vertical_component_is_ignored() {
        let grid = grid([4, 4, 4]);
        let start = Vec3::new(0.5, 1.0, 0.5);
        let outcome = walk_ok(&grid, start, Vec3::new(0.0, 5.0, 0.0));
        assert_eq!(outcome.position, start);
        assert!(!outcome.is_blocked());
        assert!(!outcome.clipped);
    }

    #[test]
    fn non_finite_input_is_rejected() {
        let grid = grid([2, 1, 2]);
        let start = Vec3::new(0.5, 0.0, 0.5);
        assert!(walk(&grid, Vec3::new(f32::NAN, 0.0, 0.0), Vec3::X).is_none());
        assert!(walk(&grid, start, Vec3::new(f32::INFINITY, 0.0, 0.0)).is_none());
        assert!(walk(&grid, start, Vec3::new(0.1, f32::NEG_INFINITY, 0.0)).is_none());
    }

    #[test]
    fn solid_above_the_feet_blocks_a_tall_box() {
        let mut grid = grid([4, 3, 4]);
        assert!(grid.set_solid([0, 1, 0], true));

        let start = Vec3::new(0.5, 0.0, 0.5);
        let outcome = walk_ok(&grid, start, Vec3::new(0.4, 0.0, 0.0));
        assert_close(outcome.position, start);
        assert!(outcome.blocked_x);
    }

    #[test]
    fn a_short_box_fits_under_the_same_solid() {
        let mut grid = grid([4, 3, 4]);
        assert!(grid.set_solid([0, 1, 0], true));

        let short = PlayerBox::new(0.3, 0.5).expect("valid box");
        let start = Vec3::new(0.5, 0.0, 0.5);
        let outcome =
            walk_with(&grid, start, Vec3::new(0.4, 0.0, 0.0), short).expect("finite input");
        assert_close(outcome.position, Vec3::new(0.9, 0.0, 0.5));
        assert!(!outcome.is_blocked());
    }

    #[test]
    fn solid_below_the_feet_does_not_block() {
        let mut grid = grid([4, 3, 4]);
        assert!(grid.set_solid([0, 0, 0], true));

        let start = Vec3::new(0.5, 1.0, 0.5);
        let outcome = walk_ok(&grid, start, Vec3::new(0.4, 0.0, 0.0));
        assert_close(outcome.position, Vec3::new(0.9, 1.0, 0.5));
        assert!(!outcome.is_blocked());
    }

    #[test]
    fn out_of_grid_cells_are_air() {
        let grid = grid([2, 1, 1]);
        let start = Vec3::new(0.5, 0.0, 0.5);
        let outcome = walk_ok(&grid, start, Vec3::new(1.0, 0.0, 0.0));
        assert_close(outcome.position, Vec3::new(1.5, 0.0, 0.5));
        assert!(!outcome.is_blocked());
    }

    #[test]
    fn starting_inside_a_solid_is_not_pushed_out() {
        let mut grid = grid([2, 2, 2]);
        assert!(grid.set_solid([0, 0, 0], true));

        let start = Vec3::new(0.5, 0.0, 0.5);
        let outcome = walk_ok(&grid, start, Vec3::new(0.1, 0.0, 0.0));
        assert_eq!(outcome.position, start);
        assert!(outcome.blocked_x);
    }

    #[test]
    fn default_player_box_is_accepted() {
        assert_eq!(PlayerBox::DEFAULT, PlayerBox::default());
        assert_eq!(
            PlayerBox::new(DEFAULT_HALF_WIDTH, DEFAULT_HEIGHT),
            Some(PlayerBox::DEFAULT)
        );
    }

    #[test]
    fn fits_agrees_with_the_walk_about_a_starting_pose() {
        let mut grid = grid([4, 2, 4]);
        wall(&mut grid, [2, 0, 0], 2);

        // Open air and a box flush against the wall face are both clear.
        assert!(fits(&grid, Vec3::new(0.5, 0.0, 0.5), PlayerBox::DEFAULT));
        assert!(fits(&grid, Vec3::new(1.7, 0.0, 0.5), PlayerBox::DEFAULT));
        // The box spans y 0..1.8, so a solid cell at its feet level covers it.
        assert!(!fits(&grid, Vec3::new(2.5, 0.0, 0.5), PlayerBox::DEFAULT));
        assert!(!fits(
            &grid,
            Vec3::new(f32::NAN, 0.0, 0.5),
            PlayerBox::DEFAULT
        ));

        // A walk from a pose that fits can move; from a pose that does not, it
        // cannot escape the overlap.
        let free = Vec3::new(1.7, 0.0, 0.5);
        assert!(!walk_ok(&grid, free, Vec3::new(-0.4, 0.0, 0.0)).is_blocked());
        let stuck = Vec3::new(2.5, 0.0, 0.5);
        let outcome = walk_ok(&grid, stuck, Vec3::new(-0.4, 0.0, 0.0));
        assert_eq!(outcome.position, stuck);
        assert!(outcome.blocked_x);
    }

    #[test]
    fn invalid_player_boxes_are_rejected() {
        assert!(PlayerBox::new(0.0, 1.8).is_none());
        assert!(PlayerBox::new(0.5, 1.8).is_none());
        assert!(PlayerBox::new(-0.3, 1.8).is_none());
        assert!(PlayerBox::new(f32::NAN, 1.8).is_none());
        assert!(PlayerBox::new(0.3, 0.0).is_none());
        assert!(PlayerBox::new(0.3, MAX_PLAYER_HEIGHT + 0.1).is_none());
        assert!(PlayerBox::new(0.3, 1.8).is_some());
    }

    #[test]
    fn invalid_grid_dimensions_are_rejected() {
        assert!(CellGrid::new([0, 1, 1]).is_none());
        assert!(CellGrid::new([MAX_DIM + 1, 1, 1]).is_none());
        assert!(CellGrid::new([1, 1, 1]).is_some());
        assert!(CellGrid::new([MAX_DIM; 3]).is_some());
    }

    #[test]
    fn cells_outside_the_grid_cannot_be_set() {
        let mut grid = grid([2, 2, 2]);
        assert!(!grid.set_solid([2, 0, 0], true));
        assert!(!grid.set_solid([0, 2, 0], true));
        assert_eq!(grid.solid_count(), 0);
        assert_eq!(grid.cell_count(), 8);
        assert!(grid.set_solid([1, 1, 1], true));
        assert_eq!(grid.solid_count(), 1);
        assert!(grid.is_solid([1, 1, 1]));
    }

    #[test]
    fn points_map_to_cells() {
        let mut grid = grid([2, 2, 2]);
        assert!(grid.set_solid([1, 0, 1], true));
        assert!(!grid.is_solid_at(Vec3::new(0.999, 0.0, 1.5)));
        assert!(grid.is_solid_at(Vec3::new(1.0, 0.0, 1.0)));
        assert!(grid.is_solid_at(Vec3::new(1.999, 0.999, 1.999)));
        assert!(!grid.is_solid_at(Vec3::new(2.0, 0.0, 1.0)));
        assert!(!grid.is_solid_at(Vec3::new(-0.1, 0.0, 1.0)));
        assert!(!grid.is_solid_at(Vec3::new(f32::NAN, 0.0, 1.0)));
    }
}
