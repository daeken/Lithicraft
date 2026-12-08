//! Vertical collision and grounding against bounded synthetic solid cells.
//!
//! This is the offline grounding slice: a tiny, pure companion to
//! [`crate::offline_collision`]. It takes a feet position, a vertical
//! displacement and a [`CellGrid`], and returns where the box ends up on Y and
//! whether a solid cell stopped it. It owns no state, reads no clock and
//! imports neither the renderer, the movement model, the window nor the
//! network, exactly like the walk helper it sits beside:
//!
//! * **In:** a [`CellGrid`], a feet position, a vertical displacement, and a
//!   [`PlayerBox`] (half width and height).
//! * **Out:** a [`VerticalOutcome`] with the resulting feet position and which
//!   vertical direction was blocked, plus [`grounded`] as a standing test.
//!
//! A host drives it the same way it drives [`crate::offline_collision::walk`]:
//! take the vertical displacement one frame would have applied, hand it to
//! [`sweep`], and adopt the returned position. The horizontal axes are never
//! touched here; a host walks on X and Z first, then grounds on Y.
//!
//! # Cell grid convention
//!
//! Cells follow the same convention as [`crate::offline_collision`]: cell
//! `(i, j, k)` covers `[i, i + 1) x [j, j + 1) x [k, k + 1)`, `j` is up +Y,
//! the grid is bounded and an index outside it is **air**. The top face of a
//! solid cell at `j` is therefore the plane `y = j + 1`, and a box that sits
//! flush on it is not overlapping it.
//!
//! # Sweep resolution
//!
//! 1. The displacement is shortened to [`MAX_SWEEP_DISTANCE`] in magnitude when
//!    it is longer, so one call can never teleport through the world, and the
//!    horizon is reported as [`VerticalOutcome::clipped`].
//! 2. The remaining displacement is split into sub-steps no longer than
//!    [`MAX_SUBSTEP_DISTANCE`], so a one-cell floor or ceiling cannot be
//!    skipped by a fast move. This is what the thin-floor test pins down.
//! 3. Each sub-step is a candidate pose that is either clear or blocked. A
//!    blocked sub-step does not move and is refined by bisection until the box
//!    rests flush against the face that stopped it; the sweep then stops,
//!    because everything past that face is blocked too. The refinement is a
//!    fixed number of iterations, so the result is deterministic and short of
//!    contact by at most a few f32 ulps for the step sizes this slice allows.
//! 4. The result is `landed` when a downward sweep was stopped, `head_blocked`
//!    when an upward sweep was stopped, and neither when the sweep ran to its
//!    full length in open air.
//!
//! # Explicitly not implemented
//!
//! * No gravity, terminal velocity, jumping, coyote time, step-up, crouching,
//!   swimming, ladders or any other vertical rule. A sweep is a displacement,
//!   not a physics model; an upward sweep exists only so a ceiling can stop it.
//! * No push-out: a box that already overlaps a solid cell reads as
//!   [`grounded`] and cannot sweep out of the overlap. A host must not spawn
//!   the player inside a block.
//! * No autonomy: this does not decide *when* to fall, how fast, or that a
//!   grounded player may jump. Grounding is proven here; jumping is not.
//! * No claim of compatibility with Bedrock collision, its player box, slab
//!   shapes or its gravity. The constants are this slice's own.
//! * No world, chunk, entity, asset or network awareness.
//!
//! # Testing
//!
//! The module needs `glam` and [`crate::offline_collision`] beyond std, so its
//! tests are deterministic and run without a window, GPU or server. Once wired
//! into the crate:
//!
//! ```text
//! cargo test --lib offline_grounding
//! ```

#![forbid(unsafe_code)]

use glam::Vec3;

use crate::offline_collision::{CellGrid, MAX_SUBSTEP_DISTANCE, PlayerBox, fits};

/// Longest vertical distance, in world units, that one [`sweep`] applies.
///
/// Chosen to match [`crate::offline_collision::MAX_WALK_DISTANCE`], so a host
/// passes one bounded step's worth of travel on either axis and neither call
/// can move the player further than that in one go.
pub const MAX_SWEEP_DISTANCE: f32 = 1.0;

/// How far below the feet [`grounded`] looks for a supporting face.
///
/// A solid cell whose top is within this distance under the box counts as
/// support. It absorbs the sub-ulp gap a bisection leaves when a sweep stops
/// flush, and it is small enough not to call a visible gap a floor.
pub const SUPPORT_PROBE: f32 = 1.0e-3;

/// Bisection iterations used to refine a blocked sweep onto its contact face.
const CONTACT_REFINEMENT_STEPS: u32 = 20;

// The constant relationships the sweep logic relies on.
const _: () = assert!(MAX_SUBSTEP_DISTANCE > 0.0 && MAX_SUBSTEP_DISTANCE <= MAX_SWEEP_DISTANCE);
const _: () = assert!(SUPPORT_PROBE > 0.0 && SUPPORT_PROBE < MAX_SUBSTEP_DISTANCE);

/// Where a vertical sweep ended and what stopped it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VerticalOutcome {
    /// Feet position after the sweep. X and Z are the input values unchanged.
    pub position: Vec3,
    /// Whether a downward sweep stopped on the top face of a solid cell, i.e.
    /// the feet now rest on that cell.
    pub landed: bool,
    /// Whether an upward sweep stopped on the bottom face of a solid cell, i.e.
    /// the head is capped by it.
    pub head_blocked: bool,
    /// Whether the requested distance exceeded [`MAX_SWEEP_DISTANCE`] and was
    /// shortened.
    pub clipped: bool,
}

impl VerticalOutcome {
    /// Whether the sweep was stopped in either direction.
    pub fn is_blocked(self) -> bool {
        self.landed || self.head_blocked
    }

    /// Whether the sweep ended standing on a solid cell.
    ///
    /// This is [`VerticalOutcome::landed`], named for the reading a host
    /// usually wants: after a downward sweep, may gravity be applied again?
    pub fn standing(self) -> bool {
        self.landed
    }
}

/// Sweeps `foot` vertically by `distance` through `grid` for the default
/// [`PlayerBox`].
///
/// Returns `None`, without moving anything, when `foot` or `distance` is not
/// finite. See [`sweep_with`] for the full rules.
pub fn sweep(grid: &CellGrid, foot: Vec3, distance: f32) -> Option<VerticalOutcome> {
    sweep_with(grid, foot, distance, PlayerBox::DEFAULT)
}

/// Sweeps `foot` vertically by `distance` through `grid` for `player`.
///
/// A negative `distance` moves the feet down and a positive one moves them up;
/// the X and Z components of `foot` are preserved and the horizontal axes are
/// never resolved here. The distance is clipped to [`MAX_SWEEP_DISTANCE`] in
/// magnitude and swept in sub-steps no longer than [`MAX_SUBSTEP_DISTANCE`];
/// the sweep stops flush against the first solid face it meets and reports the
/// direction that stopped it. Returns `None` when `foot` or `distance` has a
/// non-finite component.
pub fn sweep_with(
    grid: &CellGrid,
    foot: Vec3,
    distance: f32,
    player: PlayerBox,
) -> Option<VerticalOutcome> {
    if !is_finite(foot) || !distance.is_finite() {
        return None;
    }

    let clipped = distance.abs() > MAX_SWEEP_DISTANCE;
    let distance = distance.clamp(-MAX_SWEEP_DISTANCE, MAX_SWEEP_DISTANCE);

    let mut position = foot;
    let mut landed = false;
    let mut head_blocked = false;

    if distance != 0.0 {
        // `distance` is finite and non-zero, so this is at least one sub-step.
        let substeps = (distance.abs() / MAX_SUBSTEP_DISTANCE).ceil().max(1.0) as u32;
        let step = distance / substeps as f32;

        for _ in 0..substeps {
            let candidate = Vec3::new(position.x, position.y + step, position.z);
            if fits(grid, candidate, player) {
                position = candidate;
                continue;
            }

            position = contact_between(grid, position, step, player);
            if step < 0.0 {
                landed = true;
            } else {
                head_blocked = true;
            }
            break;
        }
    }

    Some(VerticalOutcome {
        position,
        landed,
        head_blocked,
        clipped,
    })
}

/// Whether `foot` is standing on a solid cell for `player`.
///
/// True when a box sunk by [`SUPPORT_PROBE`] would overlap a solid cell, i.e.
/// the top face of some solid cell lies at or just below the feet while the box
/// covers that cell horizontally. A box already overlapping a solid cell also
/// reads as grounded, because it is certainly not falling; see the module
/// notes about spawn poses. Non-finite input is not grounded.
pub fn grounded(grid: &CellGrid, foot: Vec3, player: PlayerBox) -> bool {
    if !is_finite(foot) {
        return false;
    }
    let sunk = Vec3::new(foot.x, foot.y - SUPPORT_PROBE, foot.z);
    !fits(grid, sunk, player)
}

fn is_finite(value: Vec3) -> bool {
    value.x.is_finite() && value.y.is_finite() && value.z.is_finite()
}

/// The legal feet position between `position` (clear) and `position + step`
/// (blocked), found by bisection and left short of the contact face by at most
/// one bisection interval.
fn contact_between(grid: &CellGrid, position: Vec3, step: f32, player: PlayerBox) -> Vec3 {
    let mut legal = 0.0f32;
    let mut blocked = 1.0f32;
    for _ in 0..CONTACT_REFINEMENT_STEPS {
        let mid = 0.5 * (legal + blocked);
        let candidate = Vec3::new(position.x, position.y + step * mid, position.z);
        if fits(grid, candidate, player) {
            legal = mid;
        } else {
            blocked = mid;
        }
    }
    Vec3::new(position.x, position.y + step * legal, position.z)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOX: PlayerBox = PlayerBox::DEFAULT;

    fn grid(dims: [usize; 3]) -> CellGrid {
        CellGrid::new(dims).expect("dimensions within bounds")
    }

    fn assert_close(actual: Vec3, expected: Vec3) {
        assert!(
            (actual - expected).length() <= 1.0e-4,
            "{actual:?} != {expected:?}"
        );
    }

    fn sweep_ok(grid: &CellGrid, foot: Vec3, distance: f32) -> VerticalOutcome {
        sweep(grid, foot, distance).expect("finite input")
    }

    /// A grid whose bottom layer is solid everywhere, so it has a floor at
    /// `y = 1.0`.
    fn floored(dims: [usize; 3]) -> CellGrid {
        let mut grid = grid(dims);
        for x in 0..dims[0] {
            for z in 0..dims[2] {
                assert!(grid.set_solid([x, 0, z], true));
            }
        }
        grid
    }

    #[test]
    fn standing_on_a_slab_is_supported() {
        let mut grid = floored([4, 4, 4]);
        // One extra slab cell on top of the floor at (1, 1, 1).
        assert!(grid.set_solid([1, 1, 1], true));

        let on_slab = Vec3::new(1.5, 2.0, 1.5);
        assert!(grounded(&grid, on_slab, BOX));
        assert!(grounded(&grid, Vec3::new(1.5, 1.0, 1.5), BOX));

        // A box with its feet just above the slab is not supported yet.
        assert!(!grounded(&grid, Vec3::new(1.5, 2.05, 1.5), BOX));
        // Nor is one beside the slab, standing over the floor only.
        assert!(!grounded(&grid, Vec3::new(2.5, 2.0, 1.5), BOX));

        // A downward sweep from the slab face cannot sink into it.
        let outcome = sweep_ok(&grid, on_slab, -0.3);
        assert_close(outcome.position, on_slab);
        assert!(outcome.landed);
        assert!(outcome.standing());
        assert!(!outcome.head_blocked);
        assert!(!outcome.clipped);
        assert_eq!(outcome.position.x, on_slab.x);
        assert_eq!(outcome.position.z, on_slab.z);
    }

    #[test]
    fn stepping_off_the_slab_edge_falls_and_lands_on_the_floor() {
        let mut grid = floored([4, 5, 4]);
        // A two-high block under x in 0..2 only, so x >= 2 has no slab.
        for x in 0..2 {
            for z in 0..4 {
                assert!(grid.set_solid([x, 1, z], true));
            }
        }

        // Supported on the slab, unsupported once the box is past its edge.
        let on_slab = Vec3::new(1.5, 2.0, 1.5);
        let past_edge = Vec3::new(2.5, 2.0, 1.5);
        assert!(grounded(&grid, on_slab, BOX));
        assert!(!grounded(&grid, past_edge, BOX));

        // Two bounded fall steps of half a unit: free, then flush on the floor.
        let first = sweep_ok(&grid, past_edge, -0.5);
        assert_close(first.position, Vec3::new(2.5, 1.5, 1.5));
        assert!(!first.is_blocked());

        let second = sweep_ok(&grid, first.position, -0.5);
        assert_close(second.position, Vec3::new(2.5, 1.0, 1.5));
        assert!(grounded(&grid, second.position, BOX));

        // The next step is blocked and leaves the feet on the floor.
        let third = sweep_ok(&grid, second.position, -0.5);
        assert_close(third.position, Vec3::new(2.5, 1.0, 1.5));
        assert!(third.landed);
        assert!(third.standing());
        assert!(!third.head_blocked);
    }

    #[test]
    fn a_thin_floor_is_never_crossed_by_bounded_falls() {
        // Exactly one solid cell layer is all that holds the player up.
        let grid = floored([3, 6, 3]);
        let start = Vec3::new(1.5, 3.0, 1.5);
        let mut foot = start;
        let mut landed = false;

        for _ in 0..10 {
            let outcome = sweep_ok(&grid, foot, -MAX_SWEEP_DISTANCE);
            foot = outcome.position;
            assert!(
                foot.y >= 1.0 - 1.0e-4,
                "fell through the floor to {}",
                foot.y
            );
            if outcome.landed {
                landed = true;
                assert_close(foot, Vec3::new(1.5, 1.0, 1.5));
                // Stay landed however hard the sweep pushes.
                let again = sweep_ok(&grid, foot, -MAX_SWEEP_DISTANCE);
                assert_close(again.position, foot);
                assert!(again.landed);
                break;
            }
        }

        assert!(landed, "a one-cell floor must stop a bounded fall");

        // An oversized request is clipped, not applied, and still stops on the
        // same face.
        let clipped = sweep_ok(&grid, start, -100.0);
        assert!(clipped.clipped);
        assert_close(clipped.position, Vec3::new(1.5, 2.0, 1.5));
        assert!(!clipped.is_blocked());
    }

    #[test]
    fn a_ceiling_stops_an_upward_sweep() {
        let mut grid = floored([4, 6, 4]);
        // A ceiling cell whose bottom face is at y = 3.0.
        assert!(grid.set_solid([1, 3, 1], true));

        // Feet at 1.0 with the default 1.8 box leave 0.2 of headroom.
        let start = Vec3::new(1.5, 1.0, 1.5);
        let outcome = sweep_ok(&grid, start, 0.5);
        assert_close(outcome.position, Vec3::new(1.5, 1.2, 1.5));
        assert!(outcome.head_blocked);
        assert!(!outcome.landed);
        assert!(outcome.is_blocked());
        assert!(!grounded(&grid, outcome.position, BOX));

        // Already flush: another push up changes nothing.
        let again = sweep_ok(&grid, outcome.position, 0.25);
        assert_close(again.position, outcome.position);
        assert!(again.head_blocked);

        // Without the ceiling the same sweep moves freely.
        let open = floored([4, 6, 4]);
        let free = sweep_ok(&open, start, 0.5);
        assert_close(free.position, Vec3::new(1.5, 1.5, 1.5));
        assert!(!free.is_blocked());
    }

    #[test]
    fn the_world_edge_is_air_in_both_directions() {
        // No solid cells at all: nothing to stand on, nothing to hit.
        let grid = grid([2, 2, 2]);
        let start = Vec3::new(0.5, 0.0, 0.5);
        assert!(!grounded(&grid, start, BOX));

        let down = sweep_ok(&grid, start, -1.0);
        assert_close(down.position, Vec3::new(0.5, -1.0, 0.5));
        assert!(!down.is_blocked());

        let up = sweep_ok(&grid, start, 1.0);
        assert_close(up.position, Vec3::new(0.5, 1.0, 0.5));
        assert!(!up.is_blocked());
    }

    #[test]
    fn a_zero_sweep_is_a_no_op() {
        let grid = floored([3, 3, 3]);
        let start = Vec3::new(1.5, 1.0, 1.5);
        let outcome = sweep_ok(&grid, start, 0.0);
        assert_eq!(outcome.position, start);
        assert!(!outcome.is_blocked());
        assert!(!outcome.clipped);
        assert!(grounded(&grid, start, BOX));
    }

    #[test]
    fn non_finite_input_is_rejected() {
        let grid = floored([3, 3, 3]);
        assert!(sweep(&grid, Vec3::new(f32::NAN, 1.0, 1.0), -0.1).is_none());
        assert!(sweep(&grid, Vec3::new(1.5, 1.0, f32::INFINITY), -0.1).is_none());
        assert!(sweep(&grid, Vec3::new(1.5, 1.0, 1.5), f32::NAN).is_none());
        assert!(sweep(&grid, Vec3::new(1.5, 1.0, 1.5), f32::INFINITY).is_none());
        assert!(!grounded(&grid, Vec3::new(f32::NAN, 1.0, 1.5), BOX));
    }

    #[test]
    fn a_taller_box_is_capped_earlier_under_the_same_ceiling() {
        let mut grid = floored([4, 7, 4]);
        // A ceiling cell whose bottom face is at y = 4.0.
        assert!(grid.set_solid([1, 4, 1], true));

        let start = Vec3::new(1.5, 1.0, 1.5);
        let rise = 0.8;

        // 2.5 tall: the head reaches the ceiling 0.5 above the feet.
        let tall = PlayerBox::new(0.3, 2.5).expect("valid box");
        let capped = sweep_with(&grid, start, rise, tall).expect("finite input");
        assert_close(capped.position, Vec3::new(1.5, 4.0 - 2.5, 1.5));
        assert!(capped.head_blocked);
        assert!(!capped.landed);

        // The default 1.8 box has the headroom and moves the whole rise.
        let free = sweep_ok(&grid, start, rise);
        assert_close(free.position, Vec3::new(1.5, 1.0 + rise, 1.5));
        assert!(!free.is_blocked());
    }
}
