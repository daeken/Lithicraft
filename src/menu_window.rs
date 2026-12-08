//! The offline title/settings menu in a real window.
//!
//! Opt-in through `--menu`, so the existing smoke window keeps its behaviour.
//! This module is the first client-side presenter: it owns the event loop, the
//! window and the swapchain, turns menu events into [`InputEvent`]s, routes
//! scene keys to [`lithicraft::offline_motion`], and draws whichever view the
//! menu asked for. `--window`, `--out`, `--scene`, `--voxel-fixture` and
//! `--menu --out` keep their previous behaviour.
//!
//! * [`View::Menu`] is the painted display list from [`lithicraft::ui::paint`],
//!   uploaded as a texture by [`crate::menu_renderer`]. The offscreen preview
//!   PNGs use that same paint, so they show what this window shows.
//! * [`View::Scene`] is the local synthetic smoke scene drawn through the same
//!   [`Renderer`] as the existing window and PNG paths. It is not a world from
//!   a server and not a Bedrock session.
//!
//! Play enters the scene. There, physical W/A/S/D walk relative to the view, the
//! arrow keys turn it (left/right yaw, up/down pitch) through the offline motion
//! model, and every step is resolved against a collision grid built from the
//! same scene data the mesh is drawn from, so a slab that is drawn is a slab
//! that blocks. Space jumps from a slab the walker is standing on. The player
//! starts standing on the lowest slab, turned toward the marker. Escape returns
//! to the menu and releases every held key, and losing window focus does the
//! same, so a dropped key-up cannot leave the walker moving; pressing Play again
//! resumes the last pose.
//!
//! Look can also come from the mouse, without taking the pointer away from the
//! desktop. Holding the left button in the scene and dragging turns the view by
//! the difference between successive pointer positions, so the cursor stays
//! visible and ungrabbed and the client never moves or hides it. Releasing the
//! button, leaving the window, losing focus or pressing Escape ends the drag,
//! and the first position after any of those is only a fresh reference, so the
//! view cannot jump when a drag begins or the pointer comes back. The arrow
//! keys look whether or not a drag is in progress.
//!
//! Gravity is part of the fixture too: a walker whose feet lose their slab
//! falls, accelerating up to a bounded speed and sweeping down in steps that
//! cannot pass through a slab, and lands on the next drawn slab top below.
//! Support comes only from the drawn slabs — the collision grid starts at the
//! lowest slab's bottom — so walking off the outermost edge leaves nothing to
//! stand on. Rather than invent an invisible floor, that fall continues below
//! the grid and the fixture resets the walker to the spawn pose at an explicit
//! documented depth ([`FALL_RESET_DEPTH`]).
//!
//! Space jumps, but only from slab support: one press starts one hop, the rise
//! is swept up in bounded steps so a slab overhead caps the head instead of
//! being passed through, and the same gravity brings the walker back down onto
//! the slab it left. Holding Space does not hop again, pressing it in the air
//! does nothing, and there is no step-up, so a hop cannot mount a higher slab.
//!
//! Play can also highlight what the camera is looking at. With
//! `LITHICRAFT_SELECTION=1`, the viewport-centre ray picks the first slab cell
//! it enters within [`SELECTION_REACH`] world units and the entering face is
//! drawn as a depth-tested quad, so a cell hidden behind a slab is not
//! highlighted. The ray leaves the eye along the view's forward axis, which is
//! the centre pixel at every field of view and aspect ratio. The marker is drawn
//! but not solid, so it can never be selected, and a miss draws the plain scene
//! exactly as before. Nothing is edited, broken or placed.
//!
//! Settings are applied to the things they name: the field of view becomes the
//! scene camera's vertical FOV and fullscreen asks the window for borderless
//! fullscreen, so the labels only claim what the host has actually done. The
//! marker is drawn but deliberately not solid, and cells outside the grid are
//! air. The deterministic tests exercise key mapping, pose, collision, falls and
//! camera math — not the delivery of physical key events by the windowing
//! system.
//!
//! # Limits and exit status
//!
//! The window surface is only ever configured at an extent [`SurfaceBounds`]
//! accepted: the device's `max_texture_dimension_2d` and this client's
//! [`crate::window_limits::MAX_SURFACE_PIXELS`] budget are checked before every
//! `configure` — the requested `--size`, the extent the window actually got,
//! every resize, and the replay after an `Outdated` surface. A `--size` or
//! resize past a limit is refused with the limit named, the last accepted extent
//! and the layout that matches it stay drawn, and a later resize that fits
//! recovers. A minimized (zero) window changes nothing. A request that keeps the
//! physical extent still re-lays-out the menu, so a display scale change reaches
//! the logical layout without touching the surface. A `Lost` surface is a
//! terminal error: wgpu 30 asks for a new surface created over the window rather
//! than a `configure`, which this run does not do.
//!
//! `--frames N` caps the redraws *handled*, not the frames presented, so a run
//! with no desktop still ends; a capped run that presented no frame is a failure,
//! as is any window, initialization or draw error. The event loop reports success
//! when it exits, so the run keeps its first failure and returns it from [`run`]
//! for the process exit status. An interactive close stays a clean exit.
//!
//! Nothing here opens a socket, reads game assets or imitates Bedrock JSON UI.

use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, ensure};
use glam::Vec3;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Fullscreen, Window, WindowId};

use lithicraft::offline_collision::{
    CellGrid, DEFAULT_HALF_WIDTH, DEFAULT_HEIGHT, PlayerBox, WalkOutcome, fits, walk,
};
use lithicraft::offline_grounding::{MAX_SWEEP_DISTANCE, VerticalOutcome, grounded, sweep};
use lithicraft::offline_motion::{MAX_STEP_SECONDS, Motion, MoveKey, WALK_SPEED};
use lithicraft::ui::paint;
use lithicraft::ui::{
    Action, InputEvent, Key as UiKey, Menu, MouseButton as UiMouseButton, Options as UiOptions,
    Scene, Size,
};

use crate::menu_renderer::MenuRenderer;
use crate::mesh::{FaceDir, Mesh, VoxelFace};
use crate::render::{self, Camera, Gpu, Renderer};
use crate::scene::{Marker, Scene as WorldScene};
use crate::voxel_pick::{Ray, SolidVoxels, pick};
use crate::window_limits::{
    ExtentRejection, FrameLimit, ResizeDecision, SurfaceBounds, frame_limit,
};

/// Options for the menu window.
#[derive(Clone, Debug)]
pub struct Options {
    pub title: String,
    pub size: (u32, u32),
    /// Handle at most this many redraws, then exit; `0` keeps the window open.
    ///
    /// The count is redraws *attempted*, not frames presented, so a run whose
    /// window is occluded — or whose session has no desktop — still ends. Such a
    /// run exits nonzero rather than passing for one that drew; see
    /// [`crate::window_limits::frame_limit`].
    pub max_frames: u32,
    /// Highlight the slab cell the viewport-centre ray selects while playing.
    /// Off by default, so every existing `--menu` run keeps the plain scene.
    pub select: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            title: view_title(View::Menu).to_string(),
            size: (960, 540),
            max_frames: 0,
            select: selection_opt_in(),
        }
    }
}

/// Whether `LITHICRAFT_SELECTION` asks for the Play selection highlight.
///
/// Off unless the variable is exactly `1` or `true`, so the existing `--menu`
/// smoke run, its frame count and its output are unchanged by default. This is
/// a fixture switch, like `LITHICRAFT_REQUIRE_GPU`, not a Bedrock setting, and
/// it only changes what the local synthetic scene draws.
fn selection_opt_in() -> bool {
    selection_opt_in_from(std::env::var("LITHICRAFT_SELECTION").ok().as_deref())
}

/// The decision [`selection_opt_in`] makes for one variable value.
fn selection_opt_in_from(value: Option<&str>) -> bool {
    matches!(value, Some("1") | Some("true"))
}

/// Opens a window showing the offline menu and blocks the calling thread until
/// it is closed (or `max_frames` redraws have been handled).
pub fn run(scene: &WorldScene, mesh: &Mesh, options: Options) -> Result<()> {
    let event_loop = EventLoop::new().context("creating the event loop")?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let instance = render::create_instance();
    let mut app = App {
        instance,
        options,
        scene,
        mesh,
        state: None,
        ticks: 0,
        presented: 0,
        failure: None,
    };
    event_loop
        .run_app(&mut app)
        .context("running the event loop")?;
    // A window, initialization or draw failure ends the loop through
    // `event_loop.exit`, which reports success; the failure the run recorded
    // decides the exit status instead.
    match app.failure.take() {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Which view the window is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    /// The offline title or settings screen.
    Menu,
    /// The local synthetic scene, drawn by the 3D renderer.
    Scene,
}

/// Something only the window itself can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Apply these preferences (window fullscreen, scene camera FOV).
    Apply(UiOptions),
    /// Close the client.
    Quit,
}

/// Keyboard look rate, in radians per second while an arrow key is held.
pub const KEYBOARD_LOOK_RATE: f32 = 1.8;

/// Radians of view turn per logical pixel of drag.
///
/// This is the fixture's own sensitivity, not a Bedrock setting: roughly 0.14
/// degrees per pixel, using the same logical coordinates the menu is laid out
/// in so the feel does not change with the display scale factor.
pub const MOUSE_LOOK_RADIANS_PER_PIXEL: f32 = 0.0025;

/// The most the view may turn from one drag sample, in radians on each axis.
///
/// A drag sample is the difference between two pointer positions, and pointer
/// events are not guaranteed to arrive one per frame, so this is what bounds a
/// stalled queue or a wild position: a hundred pixels at
/// [`MOUSE_LOOK_RADIANS_PER_PIXEL`], far more than a deliberate flick, and
/// anything larger is that same quarter radian rather than a spin.
pub const MAX_MOUSE_LOOK_PER_SAMPLE: f32 = 0.25;

const _: () = assert!(MOUSE_LOOK_RADIANS_PER_PIXEL > 0.0 && MAX_MOUSE_LOOK_PER_SAMPLE > 0.0);

/// A physical key the offline scene reacts to.
///
/// Movement is W/A/S/D, looking is the arrow keys and jumping is Space. The
/// menu keeps its own use of the arrows and of Space, so these actions only
/// apply while [`View::Scene`] is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneKey {
    Forward,
    Back,
    Left,
    Right,
    LookLeft,
    LookRight,
    LookUp,
    LookDown,
    Jump,
}

/// The scene action a winit key means, if the scene routes it.
///
/// The mapping reads `logical_key`, so it follows the layout the user's system
/// reports: the key labelled W walks forward whether or not it sits where a US
/// keyboard puts it. Unmapped keys are ignored.
fn scene_key(key: &Key) -> Option<SceneKey> {
    match key {
        Key::Character(text) => {
            let text = text.as_str();
            if text.eq_ignore_ascii_case("w") {
                Some(SceneKey::Forward)
            } else if text.eq_ignore_ascii_case("s") {
                Some(SceneKey::Back)
            } else if text.eq_ignore_ascii_case("a") {
                Some(SceneKey::Left)
            } else if text.eq_ignore_ascii_case("d") {
                Some(SceneKey::Right)
            } else {
                None
            }
        }
        Key::Named(NamedKey::ArrowLeft) => Some(SceneKey::LookLeft),
        Key::Named(NamedKey::ArrowRight) => Some(SceneKey::LookRight),
        Key::Named(NamedKey::ArrowUp) => Some(SceneKey::LookUp),
        Key::Named(NamedKey::ArrowDown) => Some(SceneKey::LookDown),
        Key::Named(NamedKey::Space) => Some(SceneKey::Jump),
        _ => None,
    }
}

/// How far beyond the player's half width the spawn stands from the slab edge
/// it uses as a corner, so the whole player box rests on the slab.
pub const SPAWN_CLEARANCE: f32 = 0.2;
/// Downward acceleration of the offline Play fixture, in world units per second
/// squared.
///
/// This is the fixture's own number, picked so a one-slab drop reads clearly at
/// the bounded frame time. It is not a claim about Bedrock gravity.
pub const GRAVITY: f32 = 24.0;

/// Fastest downward speed the offline Play fixture allows, in world units per
/// second.
///
/// The bound is what keeps a fall inside one sweep: [`MAX_FALL_SPEED`] times
/// [`MAX_STEP_SECONDS`] is exactly [`MAX_SWEEP_DISTANCE`], so even a stalled
/// frame asks for at most one bounded vertical step and cannot step over a slab.
pub const MAX_FALL_SPEED: f32 = 4.0;

/// Upward speed a jump starts with, in world units per second.
///
/// The bound mirrors [`MAX_FALL_SPEED`]: [`JUMP_SPEED`] times
/// [`MAX_STEP_SECONDS`] is exactly [`MAX_SWEEP_DISTANCE`], so the longest frame
/// the fixture accepts asks for at most one bounded upward sweep. [`GRAVITY`]
/// spends the speed in about a sixth of a second and the hop peaks roughly a
/// third of a world unit above the slab it left — a fixture hop, not a claim
/// about Bedrock's jump.
pub const JUMP_SPEED: f32 = 4.0;

/// How far below the lowest drawn slab a fall may go before the fixture puts the
/// walker back at the spawn pose.
///
/// The fixture ends at its slabs: cells outside the collision grid are air, so
/// a walker that steps off the outermost edge has nothing to land on. This is
/// the explicit replacement for an invisible floor, and it is a reset rather
/// than collision — see [`Client::reset_if_below_the_world`].
pub const FALL_RESET_DEPTH: f32 = 4.0;

/// How far, in world units, the Play selection ray reaches from the eye.
///
/// Chosen for this slice; it is not a claim about Bedrock's reach or its
/// interaction range. The picker's range is inclusive, so a face exactly this
/// far away is still selected.
pub const SELECTION_REACH: f32 = 6.0;

/// Linear RGBA colour of the selection highlight.
///
/// A yellow no slab top or marker in the synthetic scene uses, so the highlight
/// can be found in a rendered frame without mistaking scene geometry for it.
pub const SELECTION_COLOR: [f32; 4] = [1.0, 0.86, 0.12, 1.0];

/// How far outside the selected face the highlight quad sits, in world units.
///
/// Enough to win the depth test against the slab's own coplanar face without
/// reading as a gap from the distances Play is viewed at.
pub const SELECTION_OFFSET: f32 = 0.02;

const _: () = assert!(SELECTION_REACH > 0.0 && SELECTION_REACH <= 1024.0);
const _: () = assert!(SELECTION_OFFSET > 0.0 && SELECTION_OFFSET < 0.25);

// One frame of falling must always fit inside one vertical sweep, so the
// sweep's own clipping can never silently shorten a fall.
const _: () =
    assert!(MAX_FALL_SPEED > 0.0 && MAX_FALL_SPEED * MAX_STEP_SECONDS <= MAX_SWEEP_DISTANCE);
// The same bound holds for a jump: the fastest rise also fits one sweep.
const _: () = assert!(JUMP_SPEED > 0.0 && JUMP_SPEED * MAX_STEP_SECONDS <= MAX_SWEEP_DISTANCE);
const _: () = assert!(GRAVITY > 0.0 && FALL_RESET_DEPTH > 0.0);

/// The collision world behind the offline Play scene, plus where the player
/// starts in it.
///
/// The grid is derived from the same [`WorldScene`] data [`Mesh::from_scene`]
/// turns into triangles, so a cell is solid exactly where a drawn slab fills a
/// whole world cell. Every fixture slab is axis-aligned with whole-number
/// corners, which is what makes that derivation exact; a slab that does not fit
/// the lattice is an error instead of a quietly wrong world.
///
/// The grid covers every drawn slab's full body, including the part below
/// `y = 0`, so a slab top is a face you can stand on because the slab is under
/// it — not because the fixture invented a floor. World height is offset from
/// grid row 0 by [`PlayWorld::origin_y`]; use the provided translation helpers
/// instead of indexing the grid with world coordinates.
#[derive(Clone, Debug)]
pub struct PlayWorld {
    grid: CellGrid,
    /// World Y of grid row 0: the lowest drawn slab's bottom.
    origin_y: f32,
    spawn: Motion,
}

impl PlayWorld {
    /// Builds the collision grid and the spawn pose for `scene`.
    ///
    /// Only the lattice cells a slab actually fills are solid, and the grid
    /// starts at the lowest slab's bottom, so every drawn slab body is present.
    /// There is no floor of the fixture's own: the lowest slab's top is a
    /// surface because that slab is there, and the space past the outermost
    /// edge is air.
    pub fn from_scene(scene: &WorldScene) -> Result<Self> {
        ensure!(
            !scene.slabs.is_empty(),
            "the play scene has no slab to stand on"
        );

        let mut dims = [0usize; 3];
        let mut origin_y = f32::INFINITY;
        let mut highest = f32::NEG_INFINITY;
        for slab in &scene.slabs {
            let corners = [
                slab.min_xz[0],
                slab.max_xz[0],
                slab.min_xz[1],
                slab.max_xz[1],
                slab.bottom_y,
                slab.top_y,
            ];
            ensure!(
                corners
                    .iter()
                    .all(|value| value.is_finite() && is_whole(*value)),
                "slab at {:?}..{:?} is not on the whole-cell lattice the collision grid uses",
                slab.min_xz,
                slab.max_xz
            );
            ensure!(
                slab.min_xz[0] >= 0.0 && slab.min_xz[1] >= 0.0,
                "slab at {:?}..{:?} starts outside the collision grid, which covers x, z >= 0",
                slab.min_xz,
                slab.max_xz
            );
            ensure!(
                slab.min_xz[0] < slab.max_xz[0]
                    && slab.min_xz[1] < slab.max_xz[1]
                    && slab.bottom_y <= slab.top_y,
                "slab at {:?}..{:?} is inverted or empty",
                slab.min_xz,
                slab.max_xz
            );
            dims[0] = dims[0].max(slab.max_xz[0] as usize);
            dims[2] = dims[2].max(slab.max_xz[1] as usize);
            origin_y = origin_y.min(slab.bottom_y);
            highest = highest.max(slab.top_y);
        }
        ensure!(
            highest > origin_y,
            "the play scene has no slab volume to collide with"
        );
        dims[1] = (highest - origin_y) as usize;

        let mut grid = CellGrid::new(dims).with_context(|| {
            format!("the scene needs a {dims:?} collision grid, which is out of bounds")
        })?;
        for slab in &scene.slabs {
            let (x0, x1) = (slab.min_xz[0] as usize, slab.max_xz[0] as usize);
            let (z0, z1) = (slab.min_xz[1] as usize, slab.max_xz[1] as usize);
            // The grid starts at the lowest slab bottom, so every slab body maps
            // to whole rows and nothing below it exists to stand on.
            let (y0, y1) = (
                (slab.bottom_y - origin_y) as usize,
                (slab.top_y - origin_y) as usize,
            );
            for y in y0..y1 {
                for z in z0..z1 {
                    for x in x0..x1 {
                        ensure!(
                            grid.set_solid([x, y, z], true),
                            "cell ({x}, {y}, {z}) is outside the collision grid"
                        );
                    }
                }
            }
        }

        let world = Self {
            grid,
            origin_y,
            spawn: spawn_motion(scene)?,
        };
        let feet = world.spawn.position();
        ensure!(
            world.fits_at(feet),
            "the spawn pose {feet:?} overlaps a solid cell"
        );
        ensure!(
            world.grounded_at(feet),
            "the spawn pose {feet:?} is not standing on a drawn slab"
        );
        Ok(world)
    }

    /// The collision grid, in grid space: world Y is offset by
    /// [`PlayWorld::origin_y`].
    ///
    /// The client only reaches the grid through the translated helpers above,
    /// so this accessor exists for the geometry tests that pin what is solid.
    #[cfg(test)]
    pub fn grid(&self) -> &CellGrid {
        &self.grid
    }

    /// The lowest drawn slab's bottom, which is world Y of grid row 0.
    pub fn origin_y(&self) -> f32 {
        self.origin_y
    }

    /// A world-space pose in the grid's own coordinates.
    pub fn to_grid(&self, point: Vec3) -> Vec3 {
        grid_point(point, self.origin_y())
    }

    /// A grid-space point in world coordinates.
    pub fn to_world(&self, point: Vec3) -> Vec3 {
        world_point(point, self.origin_y())
    }

    /// Whether the default player box at world `foot` overlaps a solid cell.
    pub fn fits_at(&self, foot: Vec3) -> bool {
        fits(&self.grid, self.to_grid(foot), PlayerBox::DEFAULT)
    }

    /// Whether the default player box at world `foot` is standing on a slab.
    pub fn grounded_at(&self, foot: Vec3) -> bool {
        grounded(&self.grid, self.to_grid(foot), PlayerBox::DEFAULT)
    }

    /// Walks `foot` horizontally by `delta` in world space.
    pub fn walk_from(&self, foot: Vec3, delta: Vec3) -> Option<WalkOutcome> {
        let outcome = walk(&self.grid, self.to_grid(foot), delta)?;
        Some(WalkOutcome {
            position: self.to_world(outcome.position),
            ..outcome
        })
    }

    /// Sweeps `foot` vertically by `distance` in world space.
    pub fn sweep_from(&self, foot: Vec3, distance: f32) -> Option<VerticalOutcome> {
        let outcome = sweep(&self.grid, self.to_grid(foot), distance)?;
        Some(VerticalOutcome {
            position: self.to_world(outcome.position),
            ..outcome
        })
    }

    /// The world height below which a fall is out of the fixture.
    pub fn fall_reset_y(&self) -> f32 {
        self.origin_y - FALL_RESET_DEPTH
    }

    /// The first slab cell a ray from `eye` along `direction` enters within
    /// `reach` world units.
    ///
    /// The ray is shifted into the grid's own rows first, so [`Self::origin_y`]
    /// never leaks into the pick. Only cells a drawn slab fills are solid, which
    /// is the same grid the walk collides against, so the decorative marker can
    /// never be selected. A ray whose origin is already inside a solid cell has
    /// no entering face to highlight and selects nothing, and so does a
    /// non-finite or zero-length ray: this returns `None` rather than guessing.
    pub fn selection(&self, eye: Vec3, direction: Vec3, reach: f32) -> Option<Selection> {
        let ray = Ray::new(self.to_grid(eye).to_array(), direction.to_array(), reach).ok()?;
        let hit = pick(&GridVoxels(&self.grid), &ray)?;
        Some(Selection {
            cell: hit.cell,
            face: hit.face?,
            distance: hit.distance,
        })
    }

    /// The pose Play starts from; the client clones it, so re-entering the
    /// scene resumes wherever the player left off.
    pub fn spawn(&self) -> &Motion {
        &self.spawn
    }
}

/// One cell the Play selection ray enters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Selection {
    /// Cell in [`PlayWorld`]'s grid coordinates; world Y is these rows plus
    /// [`PlayWorld::origin_y`].
    pub cell: [i32; 3],
    /// The face the ray crossed into the cell through.
    pub face: FaceDir,
    /// Distance from the eye to that face, in world units.
    pub distance: f32,
}

/// A [`CellGrid`] seen through the picker's read-only cell test.
///
/// Negative cells and cells outside the grid are air, exactly as they are for
/// collision, so the pick and the walk agree about where the world ends.
struct GridVoxels<'a>(&'a CellGrid);

impl SolidVoxels for GridVoxels<'_> {
    fn is_solid(&self, cell: [i32; 3]) -> bool {
        if cell.iter().any(|&value| value < 0) {
            return false;
        }
        self.0
            .is_solid([cell[0] as usize, cell[1] as usize, cell[2] as usize])
    }
}

/// `base` plus the entering-face quad of `selection`, in world space.
///
/// The quad is the same one the offscreen selection preview draws: the selected
/// cell's face, pushed [`SELECTION_OFFSET`] outward along its own normal so it
/// wins the depth test against the coplanar slab face, and translated by
/// [`PlayWorld::origin_y`] into the scene's world height. It carries the
/// selection colour and the renderer's own per-vertex shading, so it is drawn by
/// the same depth-tested pass as the slabs.
///
/// It is appended to `base` rather than drawn on its own, because
/// [`Renderer::set_mesh`] replaces everything the scene draws: a quad-only mesh
/// hid the slabs whenever something was targeted. The quad's indices are rebased
/// onto `base`'s vertex range with checked arithmetic, so a range that cannot fit
/// `u32` returns `None` and the caller keeps the plain terrain.
fn highlight_mesh(world: &PlayWorld, base: &Mesh, selection: Selection) -> Option<Mesh> {
    let mut quad = Mesh::from_voxel_faces(&[VoxelFace {
        cell: selection.cell,
        dir: selection.face,
        color: SELECTION_COLOR,
    }]);
    let [dx, dy, dz] = selection.face.step();
    let offset = [dx as f32, dy as f32, dz as f32].map(|value| value * SELECTION_OFFSET);
    for vertex in &mut quad.vertices {
        vertex.position[0] += offset[0];
        vertex.position[1] += world.origin_y() + offset[1];
        vertex.position[2] += offset[2];
    }

    let first = u32::try_from(base.vertices.len()).ok()?;
    let indices: Vec<u32> = quad
        .indices
        .iter()
        .map(|index| first.checked_add(*index))
        .collect::<Option<Vec<_>>>()?;
    let mut mesh = base.clone();
    mesh.vertices.extend(quad.vertices);
    mesh.indices.extend(indices);
    Some(mesh)
}

/// `point` translated from world Y into the grid's rows.
fn grid_point(point: Vec3, origin_y: f32) -> Vec3 {
    Vec3::new(point.x, point.y - origin_y, point.z)
}

/// `point` translated from the grid's rows into world Y.
fn world_point(point: Vec3, origin_y: f32) -> Vec3 {
    Vec3::new(point.x, point.y + origin_y, point.z)
}

/// Whether `value` is a finite whole number, so it names a cell boundary.
fn is_whole(value: f32) -> bool {
    value.fract() == 0.0
}

/// Where the player starts: standing on the lowest slab, in the corner of it
/// farthest from the marker, turned toward the middle of the marker.
///
/// The farthest corner is what keeps the spawn clear of a marker standing on
/// that same slab. The pose is only a candidate: [`PlayWorld::from_scene`]
/// checks that it is legal and supported once the whole world exists.
fn spawn_motion(scene: &WorldScene) -> Result<Motion> {
    let lowest = scene
        .slabs
        .iter()
        .copied()
        .min_by(|a, b| {
            a.top_y
                .total_cmp(&b.top_y)
                .then(a.min_xz[0].total_cmp(&b.min_xz[0]))
                .then(a.min_xz[1].total_cmp(&b.min_xz[1]))
        })
        .context("the play scene has no slab to stand on")?;

    let inset = DEFAULT_HALF_WIDTH + SPAWN_CLEARANCE;
    ensure!(
        lowest.max_xz[0] - lowest.min_xz[0] >= 2.0 * inset
            && lowest.max_xz[1] - lowest.min_xz[1] >= 2.0 * inset,
        "the lowest slab is too narrow to stand on"
    );
    let corners = [
        [lowest.min_xz[0] + inset, lowest.min_xz[1] + inset],
        [lowest.max_xz[0] - inset, lowest.min_xz[1] + inset],
        [lowest.min_xz[0] + inset, lowest.max_xz[1] - inset],
        [lowest.max_xz[0] - inset, lowest.max_xz[1] - inset],
    ];
    let mut corner = corners[0];
    let mut farthest = -1.0f32;
    for candidate in corners {
        let distance =
            (candidate[0] - scene.marker.x).powi(2) + (candidate[1] - scene.marker.z).powi(2);
        if distance > farthest {
            corner = candidate;
            farthest = distance;
        }
    }

    let feet = Vec3::new(corner[0], lowest.top_y, corner[1]);
    ensure!(
        !marker_overlaps_player(&scene.marker, feet),
        "the spawn pose at {feet:?} stands inside the marker"
    );

    let mut motion =
        Motion::new(feet).with_context(|| format!("the spawn pose {feet:?} is not finite"))?;
    let (marker_min, marker_max) = (scene.marker.min(), scene.marker.max());
    let middle = Vec3::new(
        scene.marker.x,
        (marker_min[1] + marker_max[1]) * 0.5,
        scene.marker.z,
    );
    let offset = middle - motion.eye();
    let yaw = (-offset.x).atan2(-offset.z);
    let pitch = offset.y.atan2(offset.x.hypot(offset.z));
    ensure!(
        motion.set_view(yaw, pitch),
        "the spawn view angles are not finite"
    );
    Ok(motion)
}

/// Whether the marker's bounding box and the default player box at `foot`
/// overlap on every axis. Touching a face is not an overlap, the same rule the
/// walk uses.
fn marker_overlaps_player(marker: &Marker, foot: Vec3) -> bool {
    let (min, max) = (marker.min(), marker.max());
    let player_min = [
        foot.x - DEFAULT_HALF_WIDTH,
        foot.y,
        foot.z - DEFAULT_HALF_WIDTH,
    ];
    let player_max = [
        foot.x + DEFAULT_HALF_WIDTH,
        foot.y + DEFAULT_HEIGHT,
        foot.z + DEFAULT_HALF_WIDTH,
    ];
    (0..3).all(|axis| min[axis] < player_max[axis] && player_min[axis] < max[axis])
}

/// Arrow-key look state; positive yaw turns left and positive pitch looks up,
/// matching [`lithicraft::offline_motion::ViewAngles`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct LookKeys {
    left: bool,
    right: bool,
    up: bool,
    down: bool,
}

impl LookKeys {
    fn clear(&mut self) {
        *self = Self::default();
    }

    /// Yaw and pitch axes in -1..1, with opposing keys cancelled.
    fn axes(self) -> (f32, f32) {
        let axis = |positive: bool, negative: bool| {
            f32::from(u8::from(positive)) - f32::from(u8::from(negative))
        };
        (axis(self.left, self.right), axis(self.up, self.down))
    }
}

/// The client's own state: the menu, which view is showing, the preferences the
/// host has applied, and the offline walker the scene camera follows.
///
/// Pure state and input routing, no winit beyond the key mapping and no GPU, so
/// the whole flow is testable without opening a window.
#[derive(Clone, Debug)]
pub struct Client {
    menu: Menu,
    view: View,
    applied: UiOptions,
    world: PlayWorld,
    motion: Motion,
    look: LookKeys,
    /// Whether the primary button is held for drag look.
    dragging: bool,
    /// The last pointer position of the current drag, in window logical pixels.
    /// `None` until the first position after the press: that one is only a
    /// reference, so a drag never turns the view by a stale jump.
    drag_from: Option<(f32, f32)>,
    /// Downward speed gravity has built up; zero while standing on a slab.
    fall_speed: f32,
    /// Upward speed the current jump has left; zero when not rising.
    rise_speed: f32,
    /// Whether Space is held, so only a fresh press starts a jump.
    jump_held: bool,
}

impl Client {
    /// A client on the title screen for a drawable area of `size`, standing at
    /// `world`'s spawn ready for Play.
    pub fn new(size: Size, world: PlayWorld) -> Self {
        let motion = world.spawn().clone();
        Self {
            menu: Menu::new(size),
            view: View::Menu,
            applied: UiOptions::default(),
            world,
            motion,
            look: LookKeys::default(),
            dragging: false,
            drag_from: None,
            fall_speed: 0.0,
            rise_speed: 0.0,
            jump_held: false,
        }
    }

    /// The offline walker's pose and view; [`Self::camera`] is derived from it.
    pub fn motion(&self) -> &Motion {
        &self.motion
    }

    /// The scene camera: the walker's eye and view direction with the applied
    /// field of view. Clipping planes are the smoke camera's.
    pub fn camera(&self) -> Camera {
        let frame = self.motion().view_frame();
        Camera {
            eye: frame.eye,
            target: frame.target,
            up: frame.up,
            fov_y_degrees: f32::from(self.applied().field_of_view),
            ..Camera::smoke()
        }
    }

    /// The collision world behind the scene. Read-only: the selection only ever
    /// reads it, and a caller must not grow, shrink or edit the play area
    /// through it.
    pub fn world(&self) -> &PlayWorld {
        &self.world
    }

    /// What the viewport-centre ray selects, within [`SELECTION_REACH`] world
    /// units, or `None` when it reaches no slab cell.
    ///
    /// The centre pixel is the view's forward axis whatever the field of view
    /// or aspect ratio, so this is [`Motion::forward`] from the eye and is the
    /// same cell on every window size. It is also the ray the walk collides
    /// along, because both read the same grid.
    pub fn selection(&self) -> Option<Selection> {
        let frame = self.motion.view_frame();
        self.world
            .selection(frame.eye, frame.target - frame.eye, SELECTION_REACH)
    }

    /// Routes one physical scene key. Returns whether the scene consumed it;
    /// keys are ignored outside [`View::Scene`], so the menu keeps its own
    /// arrow-key navigation and the walker cannot move behind it.
    pub fn scene_key(&mut self, key: SceneKey, pressed: bool) -> bool {
        if self.view != View::Scene {
            return false;
        }
        match key {
            SceneKey::Forward => self.motion.set_held(MoveKey::Forward, pressed),
            SceneKey::Back => self.motion.set_held(MoveKey::Back, pressed),
            SceneKey::Left => self.motion.set_held(MoveKey::Left, pressed),
            SceneKey::Right => self.motion.set_held(MoveKey::Right, pressed),
            SceneKey::LookLeft => self.look.left = pressed,
            SceneKey::LookRight => self.look.right = pressed,
            SceneKey::LookUp => self.look.up = pressed,
            SceneKey::LookDown => self.look.down = pressed,
            SceneKey::Jump => {
                // Only the press edge starts a jump: a held Space cannot hop
                // again when the walker lands, and a repeated press event is
                // not a second press.
                let start = pressed && !self.jump_held;
                self.jump_held = pressed;
                if start {
                    self.jump();
                }
            }
        }
        true
    }

    /// Releases every held movement and look key without moving or turning.
    ///
    /// Called on focus loss and whenever the scene is left, so a key-up the
    /// window never saw cannot leave the walker stuck in motion.
    pub fn clear_held(&mut self) {
        self.motion.clear_held();
        self.look.clear();
        self.jump_held = false;
    }

    /// Whether the left button is held for drag look.
    pub fn is_dragging(&self) -> bool {
        self.dragging
    }

    /// Starts or ends a drag-look press.
    ///
    /// Only the primary button and only while playing: in the menu a press and
    /// release are the painted screen's own, so nothing is dragged there.
    /// Every press and release drops the stored position, so the next motion is
    /// a fresh reference rather than a turn from wherever the pointer was
    /// before. Returns whether the scene consumed the press.
    pub fn drag_button(&mut self, button: UiMouseButton, pressed: bool) -> bool {
        if self.view != View::Scene || button != UiMouseButton::Primary {
            return false;
        }
        self.dragging = pressed;
        self.drag_from = None;
        true
    }

    /// Routes one pointer position to drag look, in window logical pixels.
    ///
    /// The first position of a drag, after a press, a leave or a lost focus, is
    /// only a reference: no turn comes out of an absent or stale sample, so
    /// starting a drag or coming back to the window cannot jump the view. Later
    /// positions turn the view by their difference from the previous one, and
    /// that difference is bounded and finite-checked before it is applied.
    /// Non-finite positions reset the reference instead of poisoning it.
    /// Returns whether the view changed.
    pub fn drag_moved(&mut self, x: f32, y: f32) -> bool {
        if self.view != View::Scene || !self.is_dragging() {
            return false;
        }
        if !x.is_finite() || !y.is_finite() {
            self.drag_from = None;
            return false;
        }
        let Some((from_x, from_y)) = self.drag_from.replace((x, y)) else {
            return false;
        };
        self.turn_by(x - from_x, y - from_y)
    }

    /// Ends an in-progress drag without turning anything.
    ///
    /// The release, leaving the window, a lost focus and Escape all come here,
    /// so no part of a finished press can keep looking.
    pub fn end_drag(&mut self) {
        self.dragging = false;
        self.drag_from = None;
    }

    /// The window lost focus: release every held key and end any drag.
    ///
    /// A background window must not keep the walker moving or the view
    /// turning after the player has looked away.
    pub fn lost_focus(&mut self) {
        self.clear_held();
        self.end_drag();
    }

    /// Turns the view from one relative drag sample, in logical pixels.
    ///
    /// Moving the pointer right turns the view right and moving it down looks
    /// down. Only while playing: outside that the pointer belongs to the menu
    /// and this changes nothing. Non-finite samples are ignored and each axis
    /// is clipped to [`MAX_MOUSE_LOOK_PER_SAMPLE`], so a wild sample cannot
    /// spin the view. Returns whether the view changed.
    fn turn_by(&mut self, dx: f32, dy: f32) -> bool {
        if !dx.is_finite() || !dy.is_finite() {
            return false;
        }
        // Positive yaw turns left, so pointer motion to the right is the
        // negative axis; positive pitch looks up, so downward motion is too.
        let yaw = (-dx * MOUSE_LOOK_RADIANS_PER_PIXEL)
            .clamp(-MAX_MOUSE_LOOK_PER_SAMPLE, MAX_MOUSE_LOOK_PER_SAMPLE);
        let pitch = (-dy * MOUSE_LOOK_RADIANS_PER_PIXEL)
            .clamp(-MAX_MOUSE_LOOK_PER_SAMPLE, MAX_MOUSE_LOOK_PER_SAMPLE);
        self.motion.look(yaw, pitch)
    }

    /// The downward speed gravity has built up, in world units per second.
    ///
    /// Zero whenever the walker is standing on a slab; [`MAX_FALL_SPEED`] at
    /// most, so the next frame's fall always fits one sweep.
    pub fn fall_speed(&self) -> f32 {
        self.fall_speed
    }

    /// The upward speed the current jump has left, in world units per second.
    ///
    /// [`JUMP_SPEED`] at the instant a jump starts, shrinking by [`GRAVITY`] as
    /// it rises, and zero once it has peaked, been capped by a slab overhead or
    /// come back down to a slab.
    pub fn rise_speed(&self) -> f32 {
        self.rise_speed
    }

    /// Advances the offline walker by `delta_seconds`, bounded by the motion
    /// model, and reports whether the pose or view changed.
    ///
    /// Look happens first, the walk is resolved against the scene's collision
    /// grid — a blocked axis leaves the player resting against the face that
    /// stopped it — and then gravity acts on the resulting footprint. Outside
    /// [`View::Scene`], or for a non-finite or negative delta, nothing happens
    /// and this returns `false`.
    pub fn advance(&mut self, delta_seconds: f32) -> bool {
        if self.view != View::Scene || !delta_seconds.is_finite() || delta_seconds < 0.0 {
            return false;
        }
        let delta = delta_seconds.min(MAX_STEP_SECONDS);
        let (yaw_axis, pitch_axis) = self.look.axes();
        let view = self.motion.view();
        let position = self.motion.position();
        if yaw_axis != 0.0 || pitch_axis != 0.0 {
            self.motion.look(
                yaw_axis * KEYBOARD_LOOK_RATE * delta,
                pitch_axis * KEYBOARD_LOOK_RATE * delta,
            );
        }
        let direction = self.motion.intent().world_direction(self.motion.view());
        if direction != Vec3::ZERO
            && let Some(outcome) = self
                .world
                .walk_from(position, direction * (WALK_SPEED * delta))
        {
            self.motion.set_position(outcome.position);
        }
        self.settle(delta);
        self.motion.view() != view || self.motion.position() != position
    }

    /// Applies one bounded step of vertical motion: a jump on the way up, or
    /// gravity on the way down.
    ///
    /// A supported pose that is not jumping does not fall at all, which is what
    /// makes standing on a slab exact instead of a slow sink. Otherwise the fall
    /// speed accelerates by [`GRAVITY`] up to [`MAX_FALL_SPEED`] and the box is
    /// swept down through the collision grid; a blocked sweep lands the feet
    /// flush on the face that stopped them and drops the speed back to zero. A
    /// rise is the same shape upwards: see [`Self::rise`]. Neither direction
    /// moves further than [`MAX_SWEEP_DISTANCE`] in one step, so a stalled frame
    /// cannot pass through a slab either way.
    fn settle(&mut self, delta: f32) {
        if self.rise_speed() > 0.0 {
            self.rise(delta);
        } else if !self.world.grounded_at(self.motion.position()) {
            self.fall_speed = (self.fall_speed + GRAVITY * delta).min(MAX_FALL_SPEED);
            debug_assert!((0.0..=MAX_FALL_SPEED).contains(&self.fall_speed()));
            let distance = -self.fall_speed * delta;
            if let Some(outcome) = self.world.sweep_from(self.motion.position(), distance) {
                debug_assert!(
                    !outcome.clipped,
                    "MAX_FALL_SPEED * MAX_STEP_SECONDS must fit one sweep"
                );
                self.motion.set_position(outcome.position);
            }
        }
        // Nothing is falling once the feet rest on a slab. A sweep that lands
        // exactly flush is not a blocked sweep, so ask again after the move.
        if self.world.grounded_at(self.motion.position()) {
            self.fall_speed = 0.0;
        }
        self.reset_if_below_the_world();
    }

    /// Applies one bounded step of a jump's rise, or ends the rise.
    ///
    /// The rise speed is spent against [`GRAVITY`], and the distance uses the
    /// step's average speed, so a frame at the delta bound loses the same height
    /// as several short ones instead of swallowing the whole hop. The feet are
    /// swept up through the collision grid in one bounded step, and a blocked
    /// sweep ends the rise with the head flush under the slab that stopped it;
    /// gravity takes over from the next step.
    fn rise(&mut self, delta: f32) {
        let before = self.rise_speed;
        let after = before - GRAVITY * delta;
        let distance = (before + after) * 0.5 * delta;
        self.rise_speed = after.max(0.0);
        debug_assert!((0.0..=JUMP_SPEED).contains(&self.rise_speed));
        debug_assert!((0.0..=MAX_SWEEP_DISTANCE).contains(&distance));
        if distance <= 0.0 {
            return;
        }
        if let Some(outcome) = self.world.sweep_from(self.motion.position(), distance) {
            debug_assert!(
                !outcome.clipped,
                "JUMP_SPEED * MAX_STEP_SECONDS must fit one sweep"
            );
            self.motion.set_position(outcome.position);
            if outcome.head_blocked {
                self.rise_speed = 0.0;
            }
        }
    }

    /// Starts one jump, from a slab the walker is standing on.
    ///
    /// Support is the collision grid, which is built from the drawn slabs, so
    /// this only ever pushes off a surface the scene shows. A jump in the air,
    /// in the middle of the same hop, or without support does nothing. Returns
    /// whether a jump started.
    fn jump(&mut self) -> bool {
        if self.rise_speed() > 0.0 || !self.world.grounded_at(self.motion.position()) {
            return false;
        }
        self.rise_speed = JUMP_SPEED;
        self.fall_speed = 0.0;
        true
    }

    /// Puts the walker back at the spawn pose when it has fallen out of the
    /// fixture.
    ///
    /// The fixture ends at its slabs: cells outside the collision grid are air,
    /// so a walk off the outermost edge has nothing anywhere below it. Instead
    /// of catching the player on an invisible floor, the fall is allowed to
    /// continue to [`PlayWorld::fall_reset_y`] and the pose is then reset to the
    /// spawn. This is a reset, not collision: the position jumps to the spawn,
    /// the spawn view angles return, and both vertical speeds go to zero. Held
    /// keys stay held, because they are input, not world state.
    fn reset_if_below_the_world(&mut self) {
        if self.motion.position().y >= self.world.fall_reset_y() {
            return;
        }
        let spawn = self.world.spawn();
        self.motion.set_position(spawn.position());
        debug_assert!(
            self.motion
                .set_view(spawn.view().yaw(), spawn.view().pitch())
        );
        self.fall_speed = 0.0;
        self.rise_speed = 0.0;
    }

    pub fn view(&self) -> View {
        self.view
    }

    pub fn menu(&self) -> &Menu {
        &self.menu
    }

    /// The preferences the host has applied. The menu's labels show the same
    /// values, because every change is applied as it arrives.
    pub fn applied(&self) -> UiOptions {
        self.applied
    }

    /// Route one input event, returning a host-level command when one is due.
    pub fn handle(&mut self, event: InputEvent) -> Option<Command> {
        match self.view {
            View::Scene => {
                match event {
                    InputEvent::Key {
                        key: UiKey::Escape,
                        pressed: true,
                    } => {
                        // Escape leaves the scene; an in-progress drag ends
                        // with it, and the menu gets its own pointer semantics
                        // back. The stored pointer position is from before
                        // Play, so the hover is dropped as well.
                        self.end_drag();
                        self.view = View::Menu;
                        self.clear_held();
                        self.menu.handle(InputEvent::PointerLeft);
                    }
                    // The scene's pointer input is drag look and nothing else:
                    // it never reaches the menu and never moves the walker.
                    InputEvent::PointerMoved { x, y } => {
                        self.drag_moved(x, y);
                    }
                    InputEvent::PointerButton { button, pressed } => {
                        self.drag_button(button, pressed);
                    }
                    InputEvent::PointerLeft => self.end_drag(),
                    // Resizes still reach the menu so it comes back laid out
                    // for the window's current size.
                    InputEvent::Resize { .. } => {
                        self.menu.handle(event);
                    }
                    InputEvent::Key { .. } => {}
                }
                None
            }
            View::Menu => match self.menu.handle(event) {
                Some(Action::StartOffline) => {
                    self.view = View::Scene;
                    None
                }
                Some(Action::Quit) => Some(Command::Quit),
                Some(Action::OptionsChanged(options)) => {
                    self.applied = options;
                    Some(Command::Apply(options))
                }
                None => None,
            },
        }
    }
}

/// The menu key a winit key means, if the menu routes it.
fn menu_key(key: &Key, modifiers: ModifiersState) -> Option<UiKey> {
    match key {
        Key::Named(NamedKey::ArrowUp) => Some(UiKey::Up),
        Key::Named(NamedKey::ArrowDown) => Some(UiKey::Down),
        Key::Named(NamedKey::ArrowLeft) => Some(UiKey::Left),
        Key::Named(NamedKey::ArrowRight) => Some(UiKey::Right),
        Key::Named(NamedKey::Enter) => Some(UiKey::Enter),
        Key::Named(NamedKey::Space) => Some(UiKey::Space),
        Key::Named(NamedKey::Escape) => Some(UiKey::Escape),
        Key::Named(NamedKey::Tab) if modifiers.shift_key() => Some(UiKey::BackTab),
        Key::Named(NamedKey::Tab) => Some(UiKey::Tab),
        Key::Named(NamedKey::Home) => Some(UiKey::Home),
        Key::Named(NamedKey::End) => Some(UiKey::End),
        _ => None,
    }
}

/// The menu button a winit mouse button means, if the menu routes it.
fn menu_button(button: MouseButton) -> Option<UiMouseButton> {
    match button {
        MouseButton::Left => Some(UiMouseButton::Primary),
        MouseButton::Right => Some(UiMouseButton::Secondary),
        _ => None,
    }
}

/// Window title for a view; both say plainly that no server is involved.
fn view_title(view: View) -> &'static str {
    match view {
        View::Menu => "Lithicraft - offline menu (no server)",
        View::Scene => "Lithicraft - local synthetic scene (no server)",
    }
}

/// Everything that exists only while the window does.
struct WindowState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    /// The bounds every `configure` of this surface goes through.
    bounds: SurfaceBounds,
    /// The last resize this window refused, so a drag past a limit explains
    /// itself once instead of on every resize event.
    refused: Option<(u32, u32)>,
    gpu: Gpu,
    client: Client,
    menu: MenuRenderer,
    scene: Renderer,
    /// The unhighlighted fixture mesh, restored when the selection goes away.
    base_mesh: Mesh,
    /// The selection the scene mesh currently draws, if any; `None` means the
    /// plain fixture is uploaded. Only a change here triggers a mesh upload.
    selection: Option<Selection>,
    /// Whether the Play selection highlight is enabled for this window.
    select_enabled: bool,
    /// Whether borderless fullscreen is currently requested.
    fullscreen: bool,
    /// Menu images painted and uploaded so far.
    paints: u32,
    /// Size and display list of the image in the menu texture, so a pointer
    /// move that changes nothing costs no paint and no upload.
    painted: Option<((u32, u32), Scene)>,
    /// When the previous frame advanced the walker; `None` until the first.
    last_tick: Option<Instant>,
    modifiers: ModifiersState,
}

impl WindowState {
    fn new(
        instance: &wgpu::Instance,
        window: Arc<Window>,
        scene_data: &WorldScene,
        mesh: &Mesh,
        select: bool,
        requested: (u32, u32),
    ) -> Result<Self> {
        let surface = instance
            .create_surface(window.clone())
            .context("creating the window surface")?;
        let gpu = pollster::block_on(Gpu::init(instance, Some(&surface)))?;

        let capabilities = surface.get_capabilities(&gpu.adapter);
        let format = preferred_format(&capabilities);
        // The start extent is gated before the first `configure`: a run that
        // asked for a size the device cannot draw fails here, with the limit and
        // the way out, instead of panicking inside wgpu or playing at whatever
        // size the compositor clamped the window to.
        let bounds = SurfaceBounds::new(gpu.device.limits().max_texture_dimension_2d);
        bounds.requested(requested)?;
        let size = window.inner_size();
        let (width, height) = bounds.initial((size.width, size.height))?;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width,
            height,
            present_mode: wgpu::PresentMode::AutoVsync,
            alpha_mode: capabilities.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&gpu.device, &config);

        // The layout follows the extent the surface actually got, not the request
        // the compositor may have clamped.
        let (logical_width, logical_height) = logical_size(width, height, window.scale_factor());
        let client = Client::new(
            Size {
                width: logical_width,
                height: logical_height,
            },
            PlayWorld::from_scene(scene_data)?,
        );
        let painted = client.menu().scene();
        let image = paint::render_scene(&painted, config.width, config.height);
        let menu = MenuRenderer::new(&gpu, format, &image);
        let view_proj = client.camera().view_proj(aspect(&config));
        let scene = Renderer::new(&gpu, format, mesh, view_proj);

        let painted_size = (config.width, config.height);
        Ok(Self {
            window,
            surface,
            config,
            bounds,
            refused: None,
            gpu,
            client,
            menu,
            scene,
            base_mesh: mesh.clone(),
            selection: None,
            select_enabled: select,
            fullscreen: false,
            // `new` painted and uploaded the first image above.
            paints: 1,
            painted: Some((painted_size, painted)),
            last_tick: None,
            modifiers: ModifiersState::empty(),
        })
    }

    /// Applies a resize or a display scale change to the surface and the view.
    ///
    /// The surface is only ever configured at an extent the bounds accept, so a
    /// minimized (zero) or over-limit request changes nothing: the last accepted
    /// extent — and the layout that matches it — stays, the refusal is reported
    /// once, and a later request that fits recovers. A request that keeps the
    /// physical extent still re-lays-out the view, which is how a scale-factor
    /// change reaches the menu's logical layout without touching the surface.
    ///
    /// Returns whether anything needs drawing: a reconfigured surface or a new
    /// layout. A refused request changes nothing and returns `false`.
    fn resize(&mut self, size: PhysicalSize<u32>) -> bool {
        let configured = (self.config.width, self.config.height);
        let layout = resize_layout(&self.bounds, configured, size, self.window.scale_factor());
        match layout {
            ResizeLayout::Configure { extent, logical } => {
                self.config.width = extent.0;
                self.config.height = extent.1;
                self.surface.configure(&self.gpu.device, &self.config);
                self.refused = None;
                self.relayout(logical);
                true
            }
            ResizeLayout::Relayout { logical } => {
                self.relayout(logical);
                true
            }
            ResizeLayout::Keep(why) => {
                let requested = (size.width, size.height);
                if self.refused != Some(requested) {
                    self.refused = Some(requested);
                    eprintln!(
                        "window: keeping the {}x{} surface: {}; it is drawn again once the window \
                         fits",
                        self.config.width,
                        self.config.height,
                        why.describe()
                    );
                }
                false
            }
        }
    }

    /// Re-lays the menu and the scene camera out for a new logical window size.
    fn relayout(&mut self, logical: (f32, f32)) {
        self.client.handle(InputEvent::Resize {
            width: logical.0,
            height: logical.1,
        });
        self.update_scene_camera();
        self.repaint();
    }

    /// Re-paint and upload the menu when it is the visible view and something
    /// it draws has actually changed.
    fn repaint(&mut self) {
        if self.client.view() != View::Menu {
            return;
        }
        let size = (self.config.width, self.config.height);
        let scene = self.client.menu().scene();
        if !needs_paint(self.painted.as_ref(), size, &scene) {
            return;
        }
        let image = paint::render_scene(&scene, size.0, size.1);
        self.menu.upload(&self.gpu, &image);
        self.painted = Some((size, scene));
        self.paints += 1;
    }

    fn update_scene_camera(&self) {
        if self.client.view() != View::Scene {
            return;
        }
        let view_proj = self.client.camera().view_proj(aspect(&self.config));
        self.scene.set_view_proj(&self.gpu.queue, view_proj);
    }

    /// Shows the viewport-centre selection highlight, or the plain fixture when
    /// nothing is selected or the feature is off.
    ///
    /// Call once per frame after the walker moved. The pick itself is cheap, but
    /// the mesh upload only happens when the selected cell or face actually
    /// changed, so standing still re-uploads nothing and a miss keeps the plain
    /// mesh, which is exactly what the scene drew before this feature existed.
    fn update_selection(&mut self) {
        let wanted = if self.select_enabled && self.client.view() == View::Scene {
            self.client.selection()
        } else {
            None
        };
        self.show_selection(wanted);
    }

    /// Uploads the mesh for `selection` when it differs from what is drawn.
    fn show_selection(&mut self, selection: Option<Selection>) {
        if selection == self.selection {
            return;
        }
        self.selection = selection;
        let mesh = match selection {
            Some(selection) => {
                match highlight_mesh(self.client.world(), &self.base_mesh, selection) {
                    Some(mesh) => mesh,
                    None => {
                        println!(
                            "selection: the scene mesh is too large to highlight; drawing it plain"
                        );
                        self.base_mesh.clone()
                    }
                }
            }
            None => self.base_mesh.clone(),
        };
        self.scene.set_mesh(&self.gpu, &mesh);
        match selection {
            Some(selection) => println!(
                "selection: cell {:?} face {:?} at {:.3} blocks",
                selection.cell, selection.face, selection.distance
            ),
            None => println!("selection: none within {SELECTION_REACH} blocks of the eye"),
        }
    }

    /// Apply the preferences the menu just changed.
    fn apply(&mut self, options: UiOptions) {
        if options.fullscreen != self.fullscreen {
            self.fullscreen = options.fullscreen;
            self.window.set_fullscreen(if options.fullscreen {
                Some(Fullscreen::Borderless(None))
            } else {
                None
            });
            println!(
                "settings: borderless fullscreen {}",
                if options.fullscreen {
                    "requested"
                } else {
                    "released"
                }
            );
        }
        self.update_scene_camera();
        println!(
            "settings: field of view now {} degrees on the local scene camera",
            options.field_of_view
        );
    }

    /// Draws one frame. Returns whether a frame was actually presented; an
    /// occluded or stale surface is a skip, not an error.
    ///
    /// `Outdated` replays `config`, which only ever holds an extent the bounds
    /// accepted, so a stale surface cannot resurrect a refused size. `Lost` is
    /// terminal instead: wgpu 30 asks for a new surface created over the window,
    /// which this window does not create, so reconfiguring the old one would turn
    /// a lost surface into a loop of failed draws.
    fn draw(&mut self) -> Result<bool> {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated => {
                // Fail closed: the invariant is that `config` is always an
                // extent the device accepted, so this cannot configure past it.
                self.bounds
                    .check(self.config.width, self.config.height)
                    .map_err(|why| {
                        anyhow::anyhow!(
                            "the surface is configured at {}x{}, which cannot be replayed: {}",
                            self.config.width,
                            self.config.height,
                            why.describe()
                        )
                    })?;
                self.surface.configure(&self.gpu.device, &self.config);
                println!("window: outdated surface reconfigured");
                return Ok(false);
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                return Err(anyhow::anyhow!(
                    "the window surface was lost; wgpu 30 needs a new surface created from the \
                     window before it can be drawn into again, which this run does not do"
                ));
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(false);
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err(anyhow::anyhow!(
                    "surface validation error while acquiring a texture"
                ));
            }
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("menu-window-encoder"),
            });
        match self.client.view() {
            View::Menu => self.menu.draw(&mut encoder, &view),
            View::Scene => self.scene.draw(
                &self.gpu,
                &mut encoder,
                &view,
                self.config.width,
                self.config.height,
            ),
        }
        self.gpu.queue.submit(Some(encoder.finish()));
        self.gpu.queue.present(frame);
        Ok(true)
    }
}

/// Whether the painted texture is stale for this size and display list.
///
/// Hover and cursor motion arrive far more often than the menu's appearance
/// changes, so an unchanged frame must not repaint 500k pixels or upload them.
fn needs_paint(painted: Option<&((u32, u32), Scene)>, size: (u32, u32), scene: &Scene) -> bool {
    match painted {
        Some((painted_size, painted_scene)) => *painted_size != size || painted_scene != scene,
        None => true,
    }
}

/// The size a physical extent lays the menu out at.
fn logical_size(width: u32, height: u32, scale_factor: f64) -> (f32, f32) {
    let logical = PhysicalSize::new(width, height).to_logical::<f32>(scale_factor);
    (logical.width, logical.height)
}

/// What one `Resized` (or display scale change) event does to the window.
///
/// The decision is pure so a test can pin the two halves of it apart: a physical
/// extent only reconfigures the surface when the bounds accept it, while the
/// logical layout follows the extent in force even when that extent did not move
/// — which is what carries a scale-factor change to the menu. A request that
/// cannot be configured leaves both the surface and the layout at the last
/// accepted extent.
#[derive(Clone, Copy, Debug, PartialEq)]
enum ResizeLayout {
    /// The bounds accepted this extent: configure the surface, then lay out.
    Configure {
        extent: (u32, u32),
        logical: (f32, f32),
    },
    /// The extent is unchanged, but the layout still follows it.
    Relayout { logical: (f32, f32) },
    /// The request cannot be configured: keep the surface and the layout.
    Keep(ExtentRejection),
}

/// The layout one resize event asks for; see [`ResizeLayout`].
fn resize_layout(
    bounds: &SurfaceBounds,
    configured: (u32, u32),
    size: PhysicalSize<u32>,
    scale_factor: f64,
) -> ResizeLayout {
    match bounds.resize(configured, (size.width, size.height)) {
        ResizeDecision::Accept { width, height } => ResizeLayout::Configure {
            extent: (width, height),
            logical: logical_size(width, height, scale_factor),
        },
        ResizeDecision::Unchanged => ResizeLayout::Relayout {
            logical: logical_size(configured.0, configured.1, scale_factor),
        },
        ResizeDecision::Refuse(why) => ResizeLayout::Keep(why),
    }
}

struct App<'a> {
    instance: wgpu::Instance,
    options: Options,
    /// The scene data the mesh was built from; the Play collision grid is
    /// derived from it rather than from the triangles.
    scene: &'a WorldScene,
    mesh: &'a Mesh,
    state: Option<WindowState>,
    /// Redraw requests handled, whether or not a frame could be presented.
    ticks: u32,
    presented: u32,
    /// The first failure that ended the run.
    ///
    /// The event loop stops by exiting, which reports success, so the failure is
    /// kept here and returned by [`run`] once the loop has returned.
    failure: Option<anyhow::Error>,
}

/// Routes one input event to the client and acts on whatever it asks for.
fn route(event_loop: &ActiveEventLoop, state: &mut WindowState, event: InputEvent) {
    let before = state.client.view();
    let command = state.client.handle(event);
    let after = state.client.view();
    if after != before {
        state.window.set_title(view_title(after));
        // A view change is a transition: the next frame must not inherit the
        // time since the last one, or entering or resuming Play could apply a
        // stale delta — a bounded step, but a step the player never asked for.
        state.last_tick = None;
        match after {
            View::Scene => {
                println!(
                    "scene: local synthetic scene; W/A/S/D walk against the scene's own \
                     slabs, arrow keys look, Space jumps from a slab you stand on, and a \
                     walk off the edge falls and lands on the slab below when there is \
                     one. Escape returns to the menu. "
                );
                if state.select_enabled {
                    println!(
                        "selection: LITHICRAFT_SELECTION=1; the viewport-centre ray \
                         highlights the slab cell it enters within {SELECTION_REACH} \
                         blocks. Nothing is edited, broken or placed."
                    );
                }
                state.update_scene_camera();
                state.update_selection();
            }
            View::Menu => println!("menu: offline title screen"),
        }
    }
    match command {
        Some(Command::Quit) => {
            println!("menu: quit requested");
            event_loop.exit();
            return;
        }
        Some(Command::Apply(options)) => state.apply(options),
        None => {}
    }
    state.repaint();
    state.window.request_redraw();
}

impl App<'_> {
    /// Handles one redraw request and acts on what it decided.
    fn frame(&mut self, event_loop: &ActiveEventLoop) {
        match self.step() {
            Ok(Step::Continue) => {}
            Ok(Step::Stop) => event_loop.exit(),
            Err(error) => self.fail(event_loop, error),
        }
    }

    /// Ends the run with `error`, keeping the first failure for the exit status.
    fn fail(&mut self, event_loop: &ActiveEventLoop, error: anyhow::Error) {
        if self.failure.is_none() {
            self.failure = Some(error);
        } else {
            log::warn!("a later failure while shutting down: {error:#}");
        }
        event_loop.exit();
    }

    /// One redraw: advance the walker, draw, and decide whether to run on.
    ///
    /// Every running frame asks for the next redraw — including a capped one whose
    /// frame was skipped — so a run with no drawable window still wakes up, reaches
    /// its cap, and fails there instead of waiting forever for a redraw the
    /// compositor will never send.
    fn step(&mut self) -> Result<Step> {
        let App {
            options,
            state,
            ticks,
            presented,
            ..
        } = self;
        // A redraw before the window exists yet does nothing, but it must not end
        // the run: `resumed` is what creates the window.
        let Some(state) = state.as_mut() else {
            return Ok(Step::Continue);
        };
        let frames = options.max_frames;
        if frames > 0 && *ticks >= frames {
            return Ok(Step::Stop);
        }
        *ticks += 1;

        // Advance the offline walker from held keys and the real elapsed time.
        // The motion model bounds the delta, so a stalled frame cannot move the
        // camera by more than `MAX_STEP_SECONDS` worth of walking or turning.
        let now = Instant::now();
        let delta = state
            .last_tick
            .map_or(0.0, |last| now.duration_since(last).as_secs_f32());
        state.last_tick = Some(now);
        if state.client.advance(delta) {
            state.update_scene_camera();
        }
        state.update_selection();

        if state.draw().context("drawing a frame")? {
            *presented += 1;
        }
        if *presented == 1 {
            println!(
                "window: presented {} at {}x{} ({} menu paint(s), {})",
                view_title(state.client.view()),
                state.config.width,
                state.config.height,
                state.paints,
                state.gpu.adapter_info.name
            );
        }
        match frame_limit(frames, *ticks, *presented) {
            FrameLimit::Running => {
                state.window.request_redraw();
                Ok(Step::Continue)
            }
            FrameLimit::Reached => {
                println!(
                    "window: {} redraw(s), {} frame(s) presented, exiting",
                    *ticks, *presented
                );
                Ok(Step::Stop)
            }
            FrameLimit::ReachedWithoutFrame => {
                println!(
                    "window: {} redraw(s), 0 frame(s) presented, exiting",
                    *ticks
                );
                anyhow::bail!(
                    "--frames {frames} handled {ticks} redraw(s) but presented no frame: the window \
                     is occluded or this session has no desktop; `--menu --out` renders the same \
                     menu offscreen, and dropping --frames runs the window interactively"
                )
            }
        }
    }
}

/// What one redraw did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// Keep running.
    Continue,
    /// Stop the loop cleanly.
    Stop,
}

impl ApplicationHandler for App<'_> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        let attributes = Window::default_attributes()
            .with_title(self.options.title.clone())
            .with_inner_size(PhysicalSize::new(self.options.size.0, self.options.size.1));
        let window = match event_loop.create_window(attributes) {
            Ok(window) => Arc::new(window),
            Err(error) => {
                self.fail(
                    event_loop,
                    anyhow::Error::new(error).context("creating the window"),
                );
                return;
            }
        };
        let select = self.options.select;
        let created = WindowState::new(
            &self.instance,
            window.clone(),
            self.scene,
            self.mesh,
            select,
            self.options.size,
        );
        match created {
            Ok(state) => {
                let (image_width, image_height) = state.menu.size();
                println!(
                    "window: menu at {}x{} ({}x{} logical, {image_width}x{image_height} image) \
                     on {} ({:?})",
                    state.config.width,
                    state.config.height,
                    state.client.menu().size().width,
                    state.client.menu().size().height,
                    state.gpu.adapter_info.name,
                    state.gpu.adapter_info.backend
                );
                println!(
                    "menu: offline only; no server list, no session, no identity. \
                     Play shows the local synthetic scene, Escape backs out, \
                     Escape on the title quits."
                );
                self.state = Some(state);
                window.request_redraw();
            }
            Err(error) => self.fail(event_loop, error.context("initializing the menu window")),
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        if self.state.is_none() {
            return;
        }
        let scale = {
            let state = self.state.as_ref().expect("checked above");
            state.window.scale_factor()
        };
        let Some(state) = self.state.as_mut() else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            // A request the bounds refuse leaves the surface and the layout at
            // the last accepted extent and asks for no redraw of its own; one
            // that fits — or a scale change that keeps the physical extent —
            // reconfigures and re-lays-out here.
            WindowEvent::Resized(size) => {
                if state.resize(size) {
                    state.window.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                let size = state.window.inner_size();
                if state.resize(size) {
                    state.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => self.frame(event_loop),
            WindowEvent::ModifiersChanged(modifiers) => state.modifiers = modifiers.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                let pressed = event.state == ElementState::Pressed;
                // While the scene is showing, physical movement and look keys
                // belong to the walker; the menu never sees them. Escape still
                // goes through the menu routing below so it backs out.
                if state.client.view() == View::Scene
                    && let Some(key) = scene_key(&event.logical_key)
                {
                    state.client.scene_key(key, pressed);
                    state.window.request_redraw();
                    return;
                }
                let Some(key) = menu_key(&event.logical_key, state.modifiers) else {
                    return;
                };
                route(event_loop, state, InputEvent::Key { key, pressed });
            }
            WindowEvent::Focused(focused) => {
                if !focused {
                    // Key-up can be lost when the window loses focus, and so
                    // can a button release; stop the walker and any drag so the
                    // player does not keep moving or turning after looking
                    // away.
                    state.modifiers = ModifiersState::empty();
                    state.client.lost_focus();
                }
                // Time the window did not animate must not be replayed on the
                // first frame after the change: gravity would apply a step the
                // player did not see coming.
                state.last_tick = None;
            }
            WindowEvent::CursorMoved { position, .. } => {
                let point = position.to_logical::<f32>(scale);
                route(
                    event_loop,
                    state,
                    InputEvent::PointerMoved {
                        x: point.x,
                        y: point.y,
                    },
                );
            }
            WindowEvent::CursorLeft { .. } => route(event_loop, state, InputEvent::PointerLeft),
            WindowEvent::MouseInput {
                state: button_state,
                button,
                ..
            } => {
                let Some(button) = menu_button(button) else {
                    return;
                };
                let pressed = button_state == ElementState::Pressed;
                route(
                    event_loop,
                    state,
                    InputEvent::PointerButton { button, pressed },
                );
            }
            _ => {}
        }
    }

    /// A `--frames` run is a smoke test: it drives its own frames from
    /// [`Self::about_to_wait`] so it terminates even where the compositor never
    /// asks for a redraw.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.failure.is_some() {
            return;
        }
        if self.options.max_frames > 0 && self.ticks < self.options.max_frames {
            self.frame(event_loop);
        }
    }
}

fn aspect(config: &wgpu::SurfaceConfiguration) -> f32 {
    config.width as f32 / config.height.max(1) as f32
}

/// Picks an sRGB surface format when one is available.
///
/// This is the same rule as the smoke window: the menu texture is sRGB and the
/// blit assumes an sRGB target, and the scene renderer's lighting math stays
/// identical between the window, this menu and the offline PNG.
fn preferred_format(capabilities: &wgpu::SurfaceCapabilities) -> wgpu::TextureFormat {
    const PREFERRED: [wgpu::TextureFormat; 2] = [
        wgpu::TextureFormat::Rgba8UnormSrgb,
        wgpu::TextureFormat::Bgra8UnormSrgb,
    ];
    PREFERRED
        .iter()
        .copied()
        .find(|format| capabilities.formats.contains(format))
        .or_else(|| capabilities.formats.first().copied())
        .unwrap_or(wgpu::TextureFormat::Bgra8Unorm)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::Vertex;
    use crate::pixels::{BBox, MarkerSignature, marker_stats, srgb_encode};
    use crate::render::OffscreenImage;
    use crate::scene::Slab;
    use lithicraft::ui::{Button, Target};

    /// The collision world of the default smoke scene, which is what `--menu`
    /// plays.
    fn world() -> PlayWorld {
        PlayWorld::from_scene(&WorldScene::default_smoke()).expect("the smoke scene is playable")
    }

    /// The smoke scene plus one slab floating two units above part of the lowest
    /// slab: the ceiling a jump bumps into.
    fn ceiling_world() -> PlayWorld {
        let mut scene = WorldScene::default_smoke();
        scene.slabs.push(Slab {
            min_xz: [8.0, 8.0],
            max_xz: [12.0, 12.0],
            bottom_y: 2.0,
            top_y: 3.0,
            top_color: [0.5, 0.5, 0.55, 1.0],
        });
        PlayWorld::from_scene(&scene).expect("the ceiling scene is playable")
    }

    /// The height an open-air hop reaches: the rise speed spent against the
    /// fixture's gravity.
    fn jump_apex() -> f32 {
        JUMP_SPEED * JUMP_SPEED / (2.0 * GRAVITY)
    }

    fn client() -> Client {
        Client::new(
            Size {
                width: 960.0,
                height: 540.0,
            },
            world(),
        )
    }

    fn press(client: &mut Client, key: UiKey) -> Option<Command> {
        client.handle(InputEvent::Key { key, pressed: true })
    }

    fn entering_scene() -> Client {
        let mut client = client();
        assert_eq!(press(&mut client, UiKey::Enter), None);
        assert_eq!(client.view(), View::Scene);
        client
    }

    #[test]
    fn menu_keys_map_and_other_keys_do_not() {
        let empty = ModifiersState::empty();
        for (named, expected) in [
            (NamedKey::ArrowUp, UiKey::Up),
            (NamedKey::ArrowDown, UiKey::Down),
            (NamedKey::ArrowLeft, UiKey::Left),
            (NamedKey::ArrowRight, UiKey::Right),
            (NamedKey::Enter, UiKey::Enter),
            (NamedKey::Space, UiKey::Space),
            (NamedKey::Escape, UiKey::Escape),
            (NamedKey::Tab, UiKey::Tab),
            (NamedKey::Home, UiKey::Home),
            (NamedKey::End, UiKey::End),
        ] {
            assert_eq!(menu_key(&Key::Named(named), empty), Some(expected));
        }
        assert_eq!(
            menu_key(&Key::Named(NamedKey::Tab), ModifiersState::SHIFT),
            Some(UiKey::BackTab)
        );
        assert_eq!(menu_key(&Key::Character("a".into()), empty), None);
    }

    #[test]
    fn only_the_primary_and_secondary_mouse_buttons_are_routed() {
        assert_eq!(menu_button(MouseButton::Left), Some(UiMouseButton::Primary));
        assert_eq!(
            menu_button(MouseButton::Right),
            Some(UiMouseButton::Secondary)
        );
        assert_eq!(menu_button(MouseButton::Middle), None);
        assert_eq!(menu_button(MouseButton::Back), None);
    }

    #[test]
    fn the_client_starts_on_the_title_screen_with_applied_defaults() {
        let client = client();
        assert_eq!(client.view(), View::Menu);
        assert_eq!(client.menu().scene().texts().next(), Some("Lithicraft"));
        assert_eq!(client.applied(), UiOptions::default());
    }

    #[test]
    fn play_shows_the_local_scene_and_escape_returns_to_the_menu() {
        let mut client = client();
        assert_eq!(press(&mut client, UiKey::Enter), None);
        assert_eq!(client.view(), View::Scene);

        // Nothing in the scene quits, and menu keys do not act on it.
        assert_eq!(press(&mut client, UiKey::Down), None);
        assert_eq!(press(&mut client, UiKey::Enter), None);
        assert_eq!(client.view(), View::Scene);

        assert_eq!(press(&mut client, UiKey::Escape), None);
        assert_eq!(client.view(), View::Menu);
        assert_eq!(client.menu().scene().texts().next(), Some("Lithicraft"));
    }

    #[test]
    fn escape_on_the_title_screen_quits() {
        let mut client = client();
        assert_eq!(press(&mut client, UiKey::Escape), Some(Command::Quit));
    }

    #[test]
    fn settings_changes_are_reported_for_application_and_shown() {
        let mut client = client();
        press(&mut client, UiKey::Down);
        press(&mut client, UiKey::Enter);
        assert_eq!(client.menu().scene().texts().next(), Some("Settings"));

        // Fullscreen row is focused: Enter toggles it and the host is told.
        let command = press(&mut client, UiKey::Enter);
        assert_eq!(
            command,
            Some(Command::Apply(UiOptions {
                fullscreen: true,
                field_of_view: 70,
            }))
        );
        assert!(client.applied().fullscreen);

        // Move to the field of view row, then step it with the keyboard.
        assert_eq!(press(&mut client, UiKey::Down), None);
        let command = press(&mut client, UiKey::Right);
        assert_eq!(
            command,
            Some(Command::Apply(UiOptions {
                fullscreen: true,
                field_of_view: 80,
            }))
        );
        assert_eq!(client.applied().field_of_view, 80);
        assert!(
            client.menu().scene().texts().any(|text| text == "80"),
            "the settings screen must show the value that was applied"
        );
    }

    #[test]
    fn an_unchanged_menu_frame_is_not_repainted() {
        let mut client = client();
        let size = (960, 540);
        let scene = client.menu().scene();
        assert!(needs_paint(None, size, &scene), "nothing is painted yet");

        let painted = Some((size, scene.clone()));
        assert!(!needs_paint(painted.as_ref(), size, &scene));
        assert!(
            needs_paint(painted.as_ref(), (1280, 720), &scene),
            "a resized window needs a new image"
        );

        // Moving focus rewrites the display list, so the cached image is stale.
        press(&mut client, UiKey::Down);
        let moved = client.menu().scene();
        assert_ne!(moved, scene);
        assert!(needs_paint(painted.as_ref(), size, &moved));
    }

    #[test]
    fn resizes_still_reach_the_menu_while_the_scene_is_showing() {
        let mut client = client();
        press(&mut client, UiKey::Enter);
        assert_eq!(client.view(), View::Scene);
        client.handle(InputEvent::Resize {
            width: 1280.0,
            height: 720.0,
        });
        assert_eq!(client.menu().size().width, 1280.0);
        assert_eq!(client.menu().size().height, 720.0);
        assert_eq!(press(&mut client, UiKey::Escape), None);
        assert_eq!(client.menu().size().width, 1280.0);
    }

    #[test]
    fn a_resize_reconfigures_only_what_the_bounds_accept() {
        let bounds = SurfaceBounds::new(8192);
        assert_eq!(
            resize_layout(&bounds, (960, 540), PhysicalSize::new(1280, 720), 1.0),
            ResizeLayout::Configure {
                extent: (1280, 720),
                logical: (1280.0, 720.0),
            }
        );
        // The same extent is not configured again, but the layout still follows
        // the window.
        assert_eq!(
            resize_layout(&bounds, (960, 540), PhysicalSize::new(960, 540), 1.0),
            ResizeLayout::Relayout {
                logical: (960.0, 540.0)
            }
        );
        // A minimized window keeps the last accepted extent and layout.
        assert_eq!(
            resize_layout(&bounds, (960, 540), PhysicalSize::new(0, 0), 1.0),
            ResizeLayout::Keep(ExtentRejection::Empty)
        );
        // So does a request past the device's texture limit.
        assert_eq!(
            resize_layout(&bounds, (960, 540), PhysicalSize::new(9000, 540), 1.0),
            ResizeLayout::Keep(ExtentRejection::TooWide {
                width: 9000,
                max: 8192,
            })
        );
    }

    #[test]
    fn a_display_scale_change_relayouts_without_reconfiguring_the_surface() {
        let bounds = SurfaceBounds::new(8192);
        let physical = PhysicalSize::new(1920, 1080);
        assert_eq!(
            resize_layout(&bounds, (1920, 1080), physical, 1.0),
            ResizeLayout::Relayout {
                logical: (1920.0, 1080.0)
            }
        );
        assert_eq!(
            resize_layout(&bounds, (1920, 1080), physical, 2.0),
            ResizeLayout::Relayout {
                logical: (960.0, 540.0)
            },
            "the layout follows the new scale even though the extent did not move"
        );
    }

    #[test]
    fn drag_look_turns_the_view_only_with_the_button_held_in_the_scene() {
        let mut client = client();
        let start = client.motion().view();

        // The menu keeps its own press and release: nothing is dragged there.
        assert!(!client.drag_button(UiMouseButton::Primary, true));
        assert!(!client.is_dragging());
        assert!(!client.drag_moved(40.0, 0.0));
        assert_eq!(client.motion().view(), start);

        // In the scene, motion without a held button is not look input.
        assert_eq!(press(&mut client, UiKey::Enter), None);
        assert!(!client.drag_moved(40.0, 40.0));
        assert_eq!(client.motion().view(), start);
        assert!(
            !client.drag_button(UiMouseButton::Secondary, true),
            "only the primary button drags the view"
        );
        assert!(!client.is_dragging());

        assert!(client.drag_button(UiMouseButton::Primary, true));
        assert!(client.is_dragging());
        // The first position of a drag is a reference, not a turn: the pointer
        // may be anywhere, including where it was before Play.
        assert!(!client.drag_moved(200.0, 200.0));
        assert_eq!(client.motion().view(), start);

        assert!(client.drag_moved(240.0, 200.0));
        let turned = client.motion().view();
        assert!(
            (start.yaw() - turned.yaw() - 40.0 * MOUSE_LOOK_RADIANS_PER_PIXEL).abs() <= 1.0e-6,
            "dragging right must turn right, got {} from {}",
            turned.yaw(),
            start.yaw()
        );
        assert_eq!(turned.pitch(), start.pitch());

        assert!(client.drag_moved(240.0, 240.0));
        let looked_down = client.motion().view();
        assert!(
            (start.pitch() - looked_down.pitch() - 40.0 * MOUSE_LOOK_RADIANS_PER_PIXEL).abs()
                <= 1.0e-6,
            "dragging down must look down"
        );
        assert_eq!(looked_down.yaw(), turned.yaw());

        // Release ends the drag, and motion afterwards is not look input.
        assert!(client.drag_button(UiMouseButton::Primary, false));
        assert!(!client.is_dragging());
        let before = client.motion().view();
        assert!(!client.drag_moved(400.0, 400.0));
        assert_eq!(client.motion().view(), before);
    }

    #[test]
    fn a_drag_resets_on_leave_focus_escape_and_re_entry() {
        let mut client = entering_scene();
        assert!(client.drag_button(UiMouseButton::Primary, true));
        assert!(!client.drag_moved(100.0, 100.0));
        assert!(client.drag_moved(140.0, 100.0));

        // Leaving the window ends the drag, and coming back cannot jump the
        // view from the last position it saw.
        assert_eq!(client.handle(InputEvent::PointerLeft), None);
        assert!(!client.is_dragging());
        let left = client.motion().view();
        assert!(!client.drag_moved(640.0, 400.0));
        assert_eq!(client.motion().view(), left);

        // A new press takes a new reference, even if the old button state was
        // never released.
        assert!(client.drag_button(UiMouseButton::Primary, true));
        assert!(!client.drag_moved(640.0, 400.0));
        assert_eq!(client.motion().view(), left);
        assert!(client.drag_moved(690.0, 400.0));
        let turned = client.motion().view();
        assert!((left.yaw() - turned.yaw() - 50.0 * MOUSE_LOOK_RADIANS_PER_PIXEL).abs() <= 1.0e-6);

        // Focus loss ends it too, and the first position after is a reference.
        client.lost_focus();
        assert!(!client.is_dragging());
        let focused = client.motion().view();
        assert!(!client.drag_moved(900.0, 10.0));
        assert_eq!(client.motion().view(), focused);

        // Escape ends the drag with the scene; pointer motion in the menu is
        // menu input again, not look.
        assert!(client.drag_button(UiMouseButton::Primary, true));
        assert!(!client.drag_moved(10.0, 10.0));
        assert_eq!(press(&mut client, UiKey::Escape), None);
        assert_eq!(client.view(), View::Menu);
        assert!(!client.is_dragging());
        let menu_view = client.motion().view();
        assert!(!client.drag_moved(500.0, 500.0));
        assert_eq!(client.motion().view(), menu_view);
        assert!(!client.drag_button(UiMouseButton::Primary, true));
    }

    #[test]
    fn a_drag_sample_rejects_bad_positions_and_is_bounded() {
        let mut client = entering_scene();
        assert!(client.drag_button(UiMouseButton::Primary, true));
        assert!(!client.drag_moved(0.0, 0.0));

        // A non-finite position drops the reference instead of poisoning the
        // next difference.
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(!client.drag_moved(bad, 0.0));
            assert!(!client.drag_moved(0.0, bad));
        }
        let start = client.motion().view();
        assert_eq!(client.motion().view(), start);
        assert!(
            !client.drag_moved(0.0, 0.0),
            "the bad positions left no reference to turn from"
        );

        // One sample turns at most MAX_MOUSE_LOOK_PER_SAMPLE per axis, so a
        // stalled queue or a wild position cannot spin the view.
        assert!(client.drag_moved(1.0e30, 0.0));
        let yawed = client.motion().view();
        assert!((start.yaw() - yawed.yaw() - MAX_MOUSE_LOOK_PER_SAMPLE).abs() <= 1.0e-6);

        // A fresh press takes a new reference, and a sample exactly at the bound
        // is applied in full rather than rounded away.
        assert!(client.drag_button(UiMouseButton::Primary, true));
        assert!(!client.drag_moved(0.0, 0.0));
        let limit_pixels = MAX_MOUSE_LOOK_PER_SAMPLE / MOUSE_LOOK_RADIANS_PER_PIXEL;
        let before = client.motion().view();
        assert!(client.drag_moved(limit_pixels, 0.0));
        let after = client.motion().view();
        assert!((before.yaw() - after.yaw() - MAX_MOUSE_LOOK_PER_SAMPLE).abs() <= 1.0e-5);

        // The same bound applies to pitch, which the motion model still clamps
        // at its own limit.
        assert!(client.drag_moved(limit_pixels, -1.0e30));
        let pitched = client.motion().view();
        assert!((pitched.pitch() - (after.pitch() + MAX_MOUSE_LOOK_PER_SAMPLE)).abs() <= 1.0e-6);
        assert!(pitched.pitch() < lithicraft::offline_motion::PITCH_LIMIT);
    }

    #[test]
    fn escape_returns_menu_pointer_semantics_after_a_drag() {
        let mut client = client();
        let play = client
            .menu()
            .layout()
            .rect_of(Target::Button(Button::Play))
            .expect("Play is laid out")
            .center();
        assert_eq!(
            client.handle(InputEvent::PointerMoved {
                x: play.x,
                y: play.y,
            }),
            None
        );
        assert_eq!(client.menu().hovered(), Some(Target::Button(Button::Play)));
        for pressed in [true, false] {
            assert_eq!(
                client.handle(InputEvent::PointerButton {
                    button: UiMouseButton::Primary,
                    pressed,
                }),
                None
            );
        }
        assert_eq!(client.view(), View::Scene);

        // In the scene a press is drag look, not a menu click, and motion
        // without the button held is not look input.
        assert_eq!(
            client.handle(InputEvent::PointerMoved {
                x: play.x,
                y: play.y,
            }),
            None
        );
        assert!(!client.is_dragging());
        assert_eq!(
            client.handle(InputEvent::PointerButton {
                button: UiMouseButton::Primary,
                pressed: true,
            }),
            None
        );
        assert!(client.is_dragging());
        assert_eq!(
            client.handle(InputEvent::PointerMoved {
                x: play.x + 60.0,
                y: play.y,
            }),
            None
        );
        assert_eq!(
            client.view(),
            View::Scene,
            "a press in the scene never starts or quits anything"
        );

        assert_eq!(press(&mut client, UiKey::Escape), None);
        assert_eq!(client.view(), View::Menu);
        assert!(!client.is_dragging());
        assert_eq!(
            client.menu().hovered(),
            None,
            "the menu must not come back hovering where the cursor used to be"
        );

        // And the menu really is clickable again.
        assert_eq!(
            client.handle(InputEvent::PointerMoved {
                x: play.x,
                y: play.y,
            }),
            None
        );
        assert_eq!(client.menu().hovered(), Some(Target::Button(Button::Play)));
    }

    #[test]
    fn play_starts_on_the_lowest_slab_turned_toward_the_marker() {
        let mut client = client();
        let camera = client.camera();
        assert_eq!(camera.fov_y_degrees, 70.0);
        assert_eq!(camera.up, Vec3::Y);

        // The lowest slab's top is y = 0; the spawn is inset from its corner
        // farthest from the marker, with the eye one eye height up.
        let feet = client.motion().position();
        assert_eq!(feet, Vec3::new(0.5, 0.0, 0.5));
        assert!(
            (camera.eye - (feet + Vec3::Y * lithicraft::offline_motion::EYE_HEIGHT)).length()
                <= 1.0e-6
        );
        assert!((camera.eye - Camera::smoke().eye).length() > 1.0);

        // It faces the middle of the marker, not the old smoke target.
        let marker = WorldScene::default_smoke().marker;
        let (min, max) = (marker.min(), marker.max());
        let middle = Vec3::new(marker.x, (min[1] + max[1]) * 0.5, marker.z);
        let direction = (camera.target - camera.eye).normalize();
        assert!((direction - (middle - camera.eye).normalize()).length() <= 1.0e-5);

        // The field of view comes from the settings the host applied through
        // the same menu flow the window uses, and leaves the pose alone.
        press(&mut client, UiKey::Down);
        press(&mut client, UiKey::Enter);
        press(&mut client, UiKey::Down);
        press(&mut client, UiKey::Right);
        assert_eq!(client.camera().fov_y_degrees, 80.0);
        assert_eq!(client.camera().eye, camera.eye);
    }

    #[test]
    fn wasd_walks_and_arrows_look_only_while_playing() {
        assert_eq!(
            scene_key(&Key::Character("w".into())),
            Some(SceneKey::Forward)
        );
        assert_eq!(
            scene_key(&Key::Character("W".into())),
            Some(SceneKey::Forward)
        );
        assert_eq!(scene_key(&Key::Character("a".into())), Some(SceneKey::Left));
        assert_eq!(scene_key(&Key::Character("s".into())), Some(SceneKey::Back));
        assert_eq!(
            scene_key(&Key::Character("d".into())),
            Some(SceneKey::Right)
        );
        assert_eq!(
            scene_key(&Key::Named(NamedKey::ArrowLeft)),
            Some(SceneKey::LookLeft)
        );
        assert_eq!(
            scene_key(&Key::Named(NamedKey::ArrowRight)),
            Some(SceneKey::LookRight)
        );
        assert_eq!(
            scene_key(&Key::Named(NamedKey::ArrowUp)),
            Some(SceneKey::LookUp)
        );
        assert_eq!(
            scene_key(&Key::Named(NamedKey::ArrowDown)),
            Some(SceneKey::LookDown)
        );
        assert_eq!(scene_key(&Key::Character("q".into())), None);
        assert_eq!(scene_key(&Key::Named(NamedKey::Enter)), None);
        assert_eq!(scene_key(&Key::Named(NamedKey::Escape)), None);

        // The menu keeps the arrows to itself: scene keys are inert there.
        let mut client = client();
        assert!(!client.scene_key(SceneKey::Forward, true));
        assert!(!client.scene_key(SceneKey::LookLeft, true));
        assert!(client.motion().intent().is_idle());
        assert_eq!(press(&mut client, UiKey::Enter), None);

        // Once playing, presses and releases are tracked.
        assert!(client.scene_key(SceneKey::Forward, true));
        assert!(client.motion().is_held(MoveKey::Forward));
        assert!(client.scene_key(SceneKey::Forward, false));
        assert!(!client.motion().is_held(MoveKey::Forward));
    }

    #[test]
    fn walking_moves_the_camera_forward_at_the_walk_speed() {
        let mut client = entering_scene();
        let before = client.camera();
        let flat = client.motion().view().flat_forward();
        assert!(client.scene_key(SceneKey::Forward, true));
        assert!(client.advance(0.1));
        let after = client.camera();

        let moved = after.eye - before.eye;
        assert!((moved - flat * (lithicraft::offline_motion::WALK_SPEED * 0.1)).length() <= 1.0e-4);
        assert!(moved.y.abs() <= 1.0e-6, "walking stays horizontal");
        assert_eq!(after.fov_y_degrees, before.fov_y_degrees);
        let direction = |camera: Camera| (camera.target - camera.eye).normalize();
        assert!((direction(after) - direction(before)).length() <= 1.0e-5);
    }

    #[test]
    fn the_collision_grid_is_the_drawn_slab_geometry() {
        let world = world();
        let grid = world.grid();
        // Grid row 0 is the lowest drawn slab's bottom, so the walker stands on
        // real cells instead of on an invisible floor at y = 0.
        assert_eq!(world.to_grid(Vec3::ZERO).y, 2.0, "grid row 0 is y = -2");
        assert_eq!(grid.dims(), [32, 6, 32]);
        assert_eq!(grid.solid_count(), 3840, "16 * 16 * (2 + 4 + 3 + 6) cells");

        // Every slab body is present: the lowest slab's two rows below its top,
        // and the taller slabs' rows up to their own tops.
        assert!(grid.is_solid([0, 0, 0]) && grid.is_solid([0, 1, 0]));
        assert!(
            !grid.is_solid([0, 2, 0]),
            "the y = 0 top is a face, not a cell"
        );
        assert!(grid.is_solid([16, 2, 0]) && grid.is_solid([16, 3, 0]));
        assert!(
            !grid.is_solid([16, 4, 0]),
            "the y = 2 terrace top is a face"
        );
        assert!(grid.is_solid([24, 5, 24]));
        assert!(!grid.is_solid([24, 6, 24]), "the tallest slab top is y = 4");

        // Every solid cell lies under the top of a slab drawn over it, so the
        // grid cannot grow a wall the picture does not show.
        let scene = WorldScene::default_smoke();
        let origin_y = world.origin_y();
        for y in 0..grid.dims()[1] {
            for z in 0..grid.dims()[2] {
                for x in 0..grid.dims()[0] {
                    if !grid.is_solid([x, y, z]) {
                        continue;
                    }
                    let world_y = y as f32 + origin_y;
                    let covering = scene.slabs.iter().any(|slab| {
                        slab.contains_xz(x as f32 + 0.5, z as f32 + 0.5)
                            && slab.top_y >= world_y + 1.0
                            && slab.bottom_y <= world_y
                    });
                    assert!(
                        covering,
                        "cell ({x}, {y}, {z}) is solid with no drawn slab over it"
                    );
                }
            }
        }

        // Moving the marker moves no slab, so it changes no solid cell.
        let moved = PlayWorld::from_scene(&WorldScene::moved_marker_fixture()).expect("playable");
        assert_eq!(moved.grid(), grid);
    }

    #[test]
    fn the_marker_is_decorative_and_never_part_of_the_collision_grid() {
        // `inside` says whether part of the marker lies within the grid at all;
        // the default marker floats entirely above it, while the moved marker
        // stands on the lowest slab.
        for (scene, touches_grid) in [
            (WorldScene::default_smoke(), false),
            (WorldScene::moved_marker_fixture(), true),
        ] {
            let world = PlayWorld::from_scene(&scene).expect("the fixture is playable");
            let grid = world.grid();
            let (min, max) = (scene.marker.min(), scene.marker.max());
            let mut inside = 0;
            for y in min[1].floor() as i32..=max[1].floor() as i32 {
                let row = world.to_grid(Vec3::new(0.0, y as f32, 0.0)).y;
                if row < 0.0 {
                    continue;
                }
                let row = row as usize;
                if row >= grid.dims()[1] {
                    continue;
                }
                for z in min[2].floor() as i32..=max[2].floor() as i32 {
                    for x in min[0].floor() as i32..=max[0].floor() as i32 {
                        let corner = [x as f32, y as f32, z as f32];
                        let overlaps = (0..3)
                            .all(|axis| corner[axis] + 1.0 > min[axis] && corner[axis] < max[axis]);
                        if !overlaps || x < 0 || z < 0 {
                            continue;
                        }
                        let (x, z) = (x as usize, z as usize);
                        if x >= grid.dims()[0] || z >= grid.dims()[2] {
                            continue;
                        }
                        inside += 1;
                        assert!(
                            !grid.is_solid([x, row, z]),
                            "the marker is drawn, not solid, but cell ({x}, {y}, {z}) is"
                        );
                    }
                }
            }
            assert_eq!(
                inside > 0,
                touches_grid,
                "the marker must actually cross the grid for this check to mean anything"
            );
        }
    }

    #[test]
    fn the_spawn_stands_on_the_lowest_slab_clear_of_the_marker() {
        // `overhead` says whether the marker hangs above the player's reachable
        // band. The player's height never changes, so the default marker cannot
        // be touched at all; the moved marker stands at head height, which is
        // why the spawn keeps its distance from the footprint instead.
        for (scene, overhead) in [
            (WorldScene::default_smoke(), true),
            (WorldScene::moved_marker_fixture(), false),
        ] {
            let world = PlayWorld::from_scene(&scene).expect("the fixture is playable");
            let feet = world.spawn().position();
            let lowest = scene
                .slabs
                .iter()
                .map(|slab| slab.top_y)
                .fold(f32::INFINITY, f32::min);
            assert_eq!(feet.y, lowest, "the feet stand on the lowest slab top");
            assert!(
                world.fits_at(feet),
                "the spawn must be a pose the walk can start from"
            );
            assert!(
                world.grounded_at(feet),
                "the spawn must be held up by the slab it stands on"
            );
            assert!(!marker_overlaps_player(&scene.marker, feet));

            // Both fixtures share the slabs, so the same corner wins: farthest
            // from the marker, inset by the half width plus the clearance.
            assert_eq!((feet.x, feet.z), (0.5, 0.5));
            let slab = scene
                .slabs
                .iter()
                .find(|slab| slab.contains_xz(feet.x, feet.z))
                .expect("the spawn stands on a slab");
            assert_eq!(slab.top_y, lowest);
            assert!(
                world.spawn().view().pitch() > 0.0,
                "the marker is above the eye"
            );
            assert_eq!(
                scene.marker.min()[1] >= feet.y + DEFAULT_HEIGHT,
                overhead,
                "the marker's height decides whether it is reachable at all"
            );
        }
    }

    #[test]
    fn a_scene_off_the_cell_lattice_is_refused() {
        let mut scene = WorldScene::default_smoke();
        scene.slabs[0].min_xz[0] = 0.5;
        let error = PlayWorld::from_scene(&scene).expect_err("half cells are unsupported");
        assert!(
            format!("{error:#}").contains("whole-cell lattice"),
            "unexpected error: {error:#}"
        );
    }

    #[test]
    fn walking_stops_at_the_slab_wall_instead_of_passing_through_it() {
        use std::f32::consts::FRAC_PI_2;

        let mut client = entering_scene();
        // Look toward +X: the raised slab's side face is the plane x = 16.
        assert!(client.motion.set_view(-FRAC_PI_2, 0.0));
        assert!(client.scene_key(SceneKey::Forward, true));
        let contact = 16.0 - DEFAULT_HALF_WIDTH;
        for step in 0..24 {
            client.advance(MAX_STEP_SECONDS);
            let position = client.motion().position();
            assert!(
                position.x <= contact + 1.0e-3,
                "step {step} walked into the slab: {position:?}"
            );
        }
        let feet = client.motion().position();
        assert!(
            (feet.x - contact).abs() <= 1.0e-3,
            "rests against the wall at {feet:?}"
        );
        assert!((feet.z - 0.5).abs() <= 1.0e-6, "the walk stays on its axis");
        assert_eq!(feet.y, 0.0, "the feet keep their height");
    }

    #[test]
    fn a_blocked_axis_slides_along_the_wall() {
        use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};

        let mut client = entering_scene();
        assert!(client.motion.set_view(-FRAC_PI_2, 0.0));
        assert!(client.scene_key(SceneKey::Forward, true));
        for _ in 0..20 {
            client.advance(MAX_STEP_SECONDS);
        }
        let stalled = client.motion().position();
        assert!(
            (stalled.x - 15.7).abs() <= 1.0e-3,
            "reaches the wall: {stalled:?}"
        );

        // Face the diagonal between +X and +Z: X is blocked, Z keeps going.
        assert!(client.motion.set_view(-FRAC_PI_2 - FRAC_PI_4, 0.0));
        for _ in 0..4 {
            client.advance(MAX_STEP_SECONDS);
        }
        let slid = client.motion().position();
        assert!(
            (slid.x - stalled.x).abs() <= 1.0e-3,
            "the blocked axis must not move: {slid:?}"
        );
        assert!(
            slid.z - stalled.z > 2.0,
            "the free axis must keep moving: {slid:?}"
        );
        assert!(slid.x <= 15.7 + 1.0e-3, "never inside the slab: {slid:?}");
    }

    #[test]
    fn the_spawn_is_supported_and_gravity_leaves_a_grounded_walker_alone() {
        let world = world();
        let spawn = world.spawn().position();
        assert!(world.fits_at(spawn), "the spawn pose is legal");
        assert!(
            world.grounded_at(spawn),
            "the lowest slab holds the spawn up; there is no floor under it"
        );

        let mut client = entering_scene();
        for step in 0..12 {
            assert!(
                !client.advance(MAX_STEP_SECONDS),
                "step {step}: a supported walker must not move on its own"
            );
            assert_eq!(client.motion().position(), spawn);
            assert_eq!(client.fall_speed(), 0.0);
        }
    }

    #[test]
    fn walking_the_lowest_slab_neither_sinks_nor_lifts_the_feet() {
        let mut client = entering_scene();
        let start = client.motion().position();
        assert!(client.scene_key(SceneKey::Forward, true));
        for _ in 0..4 {
            client.advance(MAX_STEP_SECONDS);
            assert_eq!(
                client.motion().position().y,
                start.y,
                "walking the lowest slab neither sinks nor lifts the feet"
            );
            assert_eq!(client.fall_speed(), 0.0);
            assert_eq!(client.rise_speed(), 0.0);
        }
    }

    #[test]
    fn space_starts_one_bounded_jump_from_slab_support() {
        assert_eq!(
            scene_key(&Key::Named(NamedKey::Space)),
            Some(SceneKey::Jump),
            "Space is the scene's jump key"
        );
        assert!(jump_apex() > 0.0 && jump_apex() < MAX_SWEEP_DISTANCE);

        let mut client = entering_scene();
        let start = client.motion().position();
        let view = client.motion().view();
        assert!(client.scene_key(SceneKey::Jump, true));
        assert_eq!(client.rise_speed(), JUMP_SPEED);
        assert_eq!(client.fall_speed(), 0.0);
        assert!(client.scene_key(SceneKey::Jump, false));

        let mut highest = start.y;
        let mut rose = false;
        let mut steps = 0;
        loop {
            client.advance(1.0 / 60.0);
            steps += 1;
            assert!(
                steps < 240,
                "the hop never landed: {:?}",
                client.motion().position()
            );
            let feet = client.motion().position();
            highest = highest.max(feet.y);
            assert!(
                feet.y >= start.y - 1.0e-4,
                "step {steps}: a hop cannot sink through the slab it left: {feet:?}"
            );
            assert!(
                feet.y - start.y <= jump_apex() + 1.0e-3,
                "step {steps}: a hop cannot rise past its own speed and gravity: {feet:?}"
            );
            assert_eq!(feet.x, start.x);
            assert_eq!(feet.z, start.z);
            if feet.y > start.y + 1.0e-3 {
                rose = true;
            }
            if rose && client.world.grounded_at(feet) {
                break;
            }
        }

        let landed = client.motion().position();
        assert!(rose, "pressing Space has to lift the walker");
        assert!(
            highest - start.y >= jump_apex() - 1.0e-2,
            "the hop should reach its apex, got {highest}"
        );
        assert!(
            (landed.y - start.y).abs() <= 1.0e-4,
            "gravity lands the feet back on the slab: {landed:?}"
        );
        assert!(client.world.grounded_at(landed));
        assert_eq!(client.rise_speed(), 0.0);
        assert_eq!(client.fall_speed(), 0.0);
        assert_eq!(
            client.motion().view(),
            view,
            "a jump does not turn the view"
        );
    }

    #[test]
    fn a_jump_needs_slab_support_and_a_fresh_press() {
        // Walk off the tallest slab, exactly as the fall test does.
        let mut client = entering_scene();
        assert!(client.motion.set_position(Vec3::new(24.0, 4.0, 17.0)));
        assert!(client.motion.set_view(0.0, 0.0));
        assert!(client.scene_key(SceneKey::Forward, true));
        assert!(client.advance(MAX_STEP_SECONDS));
        assert!(client.advance(MAX_STEP_SECONDS));
        client.scene_key(SceneKey::Forward, false);
        assert!(client.motion().position().y < 4.0, "the walk is falling");
        assert!(client.fall_speed() > 0.0);

        // Space in the air starts nothing and does not interrupt the fall.
        let falling_from = client.motion().position();
        assert!(client.scene_key(SceneKey::Jump, true));
        assert_eq!(client.rise_speed(), 0.0, "there is no air jump");
        client.scene_key(SceneKey::Jump, false);
        assert!(client.advance(MAX_STEP_SECONDS));
        assert!(
            client.motion().position().y < falling_from.y,
            "the fall carries on past an airborne press"
        );
        assert_eq!(client.rise_speed(), 0.0);

        // Releasing and pressing again while still rising is not a second hop.
        let mut client = entering_scene();
        assert!(client.scene_key(SceneKey::Jump, true));
        client.advance(1.0 / 60.0);
        let rising = client.rise_speed();
        assert!(rising > 0.0 && rising < JUMP_SPEED);
        assert!(client.scene_key(SceneKey::Jump, false));
        assert!(client.scene_key(SceneKey::Jump, true));
        assert_eq!(client.rise_speed(), rising, "no jump starts mid-hop");
    }

    #[test]
    fn holding_space_does_not_start_a_second_jump() {
        let mut client = entering_scene();
        let start = client.motion().position();
        assert!(client.scene_key(SceneKey::Jump, true));
        assert_eq!(client.rise_speed(), JUMP_SPEED);
        let mut started = 1;

        // The key stays down, so the window keeps delivering presses for it.
        // Only the first one may start a hop, and none may start one on landing.
        let mut rose = false;
        let mut steps = 0;
        loop {
            client.advance(1.0 / 60.0);
            steps += 1;
            assert!(steps < 240, "the held jump never settled");
            let feet = client.motion().position();
            if feet.y > start.y + 1.0e-3 {
                rose = true;
            }
            let before = client.rise_speed();
            assert!(client.scene_key(SceneKey::Jump, true));
            if client.rise_speed() == JUMP_SPEED {
                started += 1;
            }
            assert_eq!(
                client.rise_speed(),
                before,
                "a repeat of a held press is not a new jump"
            );
            if rose && client.world.grounded_at(feet) {
                break;
            }
        }
        assert_eq!(started, 1, "only the first press starts a hop");
        assert!(rose);
        let landed = client.motion().position();
        assert!((landed.y - start.y).abs() <= 1.0e-4);

        // Still held, and standing: the walker stays put.
        for _ in 0..12 {
            assert!(client.scene_key(SceneKey::Jump, true));
            client.advance(1.0 / 60.0);
            assert_eq!(client.motion().position(), landed);
            assert_eq!(client.rise_speed(), 0.0);
        }

        // A release and a fresh press do start one more hop.
        assert!(client.scene_key(SceneKey::Jump, false));
        assert!(client.scene_key(SceneKey::Jump, true));
        assert_eq!(client.rise_speed(), JUMP_SPEED);
    }

    #[test]
    fn a_slab_overhead_caps_the_jump_and_gravity_brings_it_back() {
        let mut client = Client::new(
            Size {
                width: 960.0,
                height: 540.0,
            },
            ceiling_world(),
        );
        assert_eq!(press(&mut client, UiKey::Enter), None);
        assert_eq!(client.view(), View::Scene);

        // Stand on the lowest slab, directly under the floating one.
        let feet = Vec3::new(10.0, 0.0, 10.0);
        assert!(client.motion.set_position(feet));
        assert!(client.world.fits_at(feet));
        assert!(client.world.grounded_at(feet));

        // The ceiling's underside is two units up and the box is 1.8 tall, so a
        // capped hop can rise 0.2 where an open one reaches the apex above.
        let clearance = 2.0 - DEFAULT_HEIGHT;
        assert!(
            clearance < jump_apex(),
            "the test only proves a cap if an open hop would have gone higher"
        );

        assert!(client.scene_key(SceneKey::Jump, true));
        assert!(client.scene_key(SceneKey::Jump, false));
        let mut highest = feet.y;
        let mut bumped = false;
        let mut steps = 0;
        loop {
            client.advance(1.0 / 60.0);
            steps += 1;
            assert!(
                steps < 240,
                "the capped hop never ended: {:?}",
                client.motion().position()
            );
            let at = client.motion().position();
            highest = highest.max(at.y);
            assert!(
                at.y <= clearance + 1.0e-4,
                "the head must stop under the slab overhead: {at:?}"
            );
            if client.rise_speed() == 0.0 && at.y > feet.y + 1.0e-3 && !client.world.grounded_at(at)
            {
                bumped = true;
            }
            if at.y <= feet.y + 1.0e-4 && client.world.grounded_at(at) && highest > feet.y + 0.1 {
                break;
            }
        }

        assert!(bumped, "the rise has to end in the air under the slab");
        assert!(
            highest - feet.y >= clearance - 1.0e-3,
            "the hop should reach the slab overhead, got {highest}"
        );
        let landed = client.motion().position();
        assert!(
            (landed.y - feet.y).abs() <= 1.0e-4,
            "gravity brings the walker back to the slab: {landed:?}"
        );
        assert!(client.world.grounded_at(landed));
        assert_eq!(client.rise_speed(), 0.0);
        assert_eq!(client.fall_speed(), 0.0);
    }

    #[test]
    fn a_walk_off_the_terrace_falls_and_lands_on_the_slab_below() {
        let mut client = entering_scene();
        // Stand on the tallest slab (top y = 4) near its -Z edge and face -Z.
        assert!(client.motion.set_position(Vec3::new(24.0, 4.0, 17.0)));
        assert!(client.motion.set_view(0.0, 0.0));
        assert!(client.world.fits_at(client.motion.position()));

        assert!(client.scene_key(SceneKey::Forward, true));
        assert!(client.advance(MAX_STEP_SECONDS));
        // The box still straddles the tall slab, so it is still standing on it.
        let straddling = client.motion().position();
        assert_eq!(straddling.y, 4.0);
        assert_eq!(client.fall_speed(), 0.0);
        assert!(client.world.grounded_at(straddling));

        assert!(client.advance(MAX_STEP_SECONDS));
        let falling = client.motion().position();
        assert!(falling.y < 4.0, "the walk over the edge starts the fall");
        assert!(
            falling.y >= 4.0 - MAX_SWEEP_DISTANCE,
            "one frame falls at most one bounded sweep: {falling:?}"
        );
        assert!(client.fall_speed() > 0.0);
        assert!(!client.world.grounded_at(falling));
        client.scene_key(SceneKey::Forward, false);

        // The y = 2 terrace is the next surface down, and it holds.
        let mut steps = 0;
        loop {
            assert!(
                steps < 8,
                "the walker never landed: {:?}",
                client.motion().position()
            );
            if client.world.grounded_at(client.motion().position()) {
                break;
            }
            assert!(client.advance(MAX_STEP_SECONDS));
            let feet = client.motion().position();
            assert!(feet.y >= 2.0 - 1.0e-4, "fell through the terrace: {feet:?}");
            steps += 1;
        }
        let landed = client.motion().position();
        assert!(
            (landed.y - 2.0).abs() <= 1.0e-4,
            "lands on the y = 2 terrace: {landed:?}"
        );
        assert_eq!(client.fall_speed(), 0.0);
    }

    #[test]
    fn a_walk_off_the_fixture_edge_falls_and_resets_to_the_spawn() {
        let mut client = entering_scene();
        let spawn = client.motion().position();
        let spawn_view = client.motion().view();
        let reset_y = world().fall_reset_y();
        assert_eq!(reset_y, world().origin_y() - FALL_RESET_DEPTH);
        assert!(
            reset_y < world().origin_y(),
            "the reset depth is below the lowest drawn slab"
        );

        // +yaw looks toward -X, where the lowest slab's edge is the world edge.
        assert!(client.motion.set_view(std::f32::consts::FRAC_PI_2, 0.0));
        assert!(client.scene_key(SceneKey::Forward, true));
        assert!(client.advance(MAX_STEP_SECONDS));
        client.scene_key(SceneKey::Forward, false);

        let off = client.motion().position();
        assert!(
            off.x < 0.0,
            "one bounded step walks the box off the world: {off:?}"
        );
        assert!(
            off.y < spawn.y,
            "nothing holds the walker up out there: {off:?}"
        );
        assert!(client.fall_speed() > 0.0);

        let mut feet = off;
        let mut reset = false;
        for step in 0..12 {
            client.advance(MAX_STEP_SECONDS);
            let next = client.motion().position();
            if next == spawn {
                reset = true;
                break;
            }
            assert!(
                feet.y - next.y <= MAX_SWEEP_DISTANCE,
                "step {step}: one frame falls at most one bounded sweep: {feet:?} -> {next:?}"
            );
            assert!(
                next.y >= reset_y,
                "step {step}: fell past the documented reset depth: {next:?}"
            );
            feet = next;
        }
        assert!(reset, "a walker below the fixture comes back to the spawn");
        assert_eq!(client.motion().view(), spawn_view);
        assert_eq!(client.fall_speed(), 0.0);
    }

    #[test]
    fn a_stalled_frame_cannot_fall_through_a_slab() {
        let mut client = entering_scene();
        // Airborne just above the y = 2 terrace, then a huge frame time.
        assert!(client.motion.set_position(Vec3::new(24.0, 2.9, 8.0)));
        assert!(!client.world.grounded_at(client.motion().position()));
        assert!(client.advance(30.0));
        let feet = client.motion().position();
        assert!(
            (feet.y - 2.0).abs() <= 1.0e-4,
            "a stalled frame still stops on the terrace: {feet:?}"
        );
        assert!(client.world.grounded_at(feet));
        assert_eq!(client.fall_speed(), 0.0);
    }

    #[test]
    fn a_fall_survives_focus_loss_and_is_frozen_by_escape() {
        let mut client = entering_scene();
        // Airborne over the y = 1 terrace, beside the tallest slab.
        assert!(client.motion.set_position(Vec3::new(15.0, 4.0, 17.0)));
        assert!(!client.world.grounded_at(client.motion().position()));
        assert!(client.advance(MAX_STEP_SECONDS));
        let falling = client.motion().position();
        assert!((falling.y - 3.0).abs() <= 1.0e-4, "{falling:?}");

        // Focus loss releases keys and nothing else: the fall keeps going.
        client.clear_held();
        assert_eq!(client.motion().position(), falling);
        assert!(client.advance(MAX_STEP_SECONDS));
        let lower = client.motion().position();
        assert!((lower.y - 2.0).abs() <= 1.0e-4, "{lower:?}");

        // Escape leaves the scene, and time does not advance in the menu.
        assert_eq!(press(&mut client, UiKey::Escape), None);
        assert_eq!(client.view(), View::Menu);
        assert!(!client.advance(MAX_STEP_SECONDS));
        assert_eq!(client.motion().position(), lower);

        // Play resumes the same fall onto the terrace at y = 1.
        assert_eq!(press(&mut client, UiKey::Enter), None);
        assert_eq!(client.view(), View::Scene);
        assert!(client.advance(MAX_STEP_SECONDS));
        let landed = client.motion().position();
        assert!((landed.y - 1.0).abs() <= 1.0e-4, "{landed:?}");
        assert!(client.world.grounded_at(landed));
        assert_eq!(client.fall_speed(), 0.0);
    }

    #[test]
    fn arrow_keys_turn_the_camera_and_clamp_the_pitch() {
        let mut client = entering_scene();
        let start = client.motion().view();
        assert!(client.scene_key(SceneKey::LookLeft, true));
        assert!(client.advance(0.1));
        let turned = client.motion().view();
        assert!((turned.yaw() - start.yaw() - KEYBOARD_LOOK_RATE * 0.1).abs() <= 1.0e-5);
        assert_eq!(turned.pitch(), start.pitch());
        assert!(client.scene_key(SceneKey::LookLeft, false));

        // Opposing look keys cancel instead of doubling the rate.
        let yaw = client.motion().view().yaw();
        assert!(client.scene_key(SceneKey::LookLeft, true));
        assert!(client.scene_key(SceneKey::LookRight, true));
        assert!(!client.advance(0.1));
        assert_eq!(client.motion().view().yaw(), yaw);
        client.clear_held();

        // Holding up long enough reaches the clamp; the camera stays defined.
        assert!(client.scene_key(SceneKey::LookUp, true));
        for _ in 0..8 {
            client.advance(MAX_STEP_SECONDS);
        }
        assert_eq!(
            client.motion().view().pitch(),
            lithicraft::offline_motion::PITCH_LIMIT
        );
        let camera = client.camera();
        assert!((camera.target - camera.eye).length() > 0.99);
    }

    #[test]
    fn advance_bounds_the_delta_and_rejects_bad_ones() {
        let mut client = entering_scene();
        assert!(client.scene_key(SceneKey::Forward, true));
        let start = client.camera().eye;
        assert!(client.advance(10.0));
        let moved = (client.camera().eye - start).length();
        assert!(
            (moved - lithicraft::offline_motion::WALK_SPEED * MAX_STEP_SECONDS).abs() <= 1.0e-4,
            "a huge delta moves at most one bounded step, got {moved}"
        );
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.5] {
            assert!(!client.advance(bad));
        }

        // Time does not advance the walker outside the scene.
        assert_eq!(press(&mut client, UiKey::Escape), None);
        assert_eq!(client.view(), View::Menu);
        assert!(!client.advance(0.1));
    }

    #[test]
    fn losing_focus_or_leaving_the_scene_releases_held_keys() {
        let mut client = entering_scene();
        client.scene_key(SceneKey::Forward, true);
        client.scene_key(SceneKey::LookLeft, true);
        assert!(client.advance(0.1));
        let pose = client.motion().position();
        let view = client.motion().view();

        // Focus loss: movement and look stop, pose and view stay put, and a
        // drag ends rather than continuing after the player looks away.
        assert!(client.drag_button(UiMouseButton::Primary, true));
        client.lost_focus();
        assert!(!client.motion().is_held(MoveKey::Forward));
        assert!(!client.is_dragging());
        assert!(!client.advance(0.5));
        assert_eq!(client.motion().position(), pose);
        assert_eq!(client.motion().view(), view);

        // Escape leaves the scene and clears as well; re-entering is still.
        client.scene_key(SceneKey::Forward, true);
        assert_eq!(press(&mut client, UiKey::Escape), None);
        assert_eq!(client.view(), View::Menu);
        assert!(!client.motion().is_held(MoveKey::Forward));
        assert_eq!(press(&mut client, UiKey::Enter), None);
        assert_eq!(client.view(), View::Scene);
        assert!(!client.advance(0.5));
        assert_eq!(client.motion().position(), pose);
    }

    /// Offscreen Metal evidence that walking and jumping change the rendered
    /// fixture.
    ///
    /// Ignored by default because it needs a GPU adapter. It drives the same
    /// [`Client`] and camera the window uses; it is evidence that the pose
    /// reaches pixels, not evidence that a physical key reached the window.
    /// Run with `cargo test --offline --bin lithicraft -- --ignored`.
    #[test]
    #[ignore = "needs a Metal device; run explicitly with --ignored"]
    fn metal_walking_changes_the_rendered_fixture() -> Result<()> {
        let instance = render::create_instance();
        let gpu = pollster::block_on(Gpu::init(&instance, None))?;
        let scene = WorldScene::default_smoke();
        let mesh = Mesh::from_scene(&scene);
        let mut client = entering_scene();
        let (width, height) = (960u32, 540u32);
        let aspect = width as f32 / height as f32;
        let mut renderer = Renderer::new(
            &gpu,
            render::COLOR_FORMAT,
            &mesh,
            client.camera().view_proj(aspect),
        );
        let before = render::render_offscreen(&gpu, &mut renderer, width, height)?;

        // Six bounded steps from the spawn: the walk is diagonal and open in
        // that direction, so this is a walk, not an immediate stop.
        let start = client.motion().position();
        client.scene_key(SceneKey::Forward, true);
        for _ in 0..6 {
            assert!(client.advance(MAX_STEP_SECONDS));
        }
        client.scene_key(SceneKey::Forward, false);
        let walked = (client.motion().position() - start).length();
        assert!(
            walked > 4.0,
            "the walk has to reach new ground, got {walked}"
        );
        assert_eq!(client.motion().position().y, start.y);
        renderer.set_view_proj(&gpu.queue, client.camera().view_proj(aspect));
        let after = render::render_offscreen(&gpu, &mut renderer, width, height)?;

        let changed = before
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(after.rgba.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a != b)
            .count();
        println!("metal: {changed} pixels changed after {walked} units of walking");
        assert!(changed > 10_000, "walking should move the fixture image");

        // A jump lifts the eye and comes back down onto the same slab height,
        // and the lifted frame is its own image.
        let feet = client.motion().position();
        let eye = client.camera().eye;
        assert!(client.scene_key(SceneKey::Jump, true));
        assert!(client.scene_key(SceneKey::Jump, false));
        assert!(client.advance(MAX_STEP_SECONDS));
        assert!(
            client.camera().eye.y > eye.y,
            "the jump should lift the eye: {eye:?} -> {:?}",
            client.camera().eye
        );
        renderer.set_view_proj(&gpu.queue, client.camera().view_proj(aspect));
        let jumped = render::render_offscreen(&gpu, &mut renderer, width, height)?;
        let hop_changed = after
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(jumped.rgba.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a != b)
            .count();
        println!("metal: {hop_changed} pixels changed after the jump");
        assert!(
            hop_changed > 1_000,
            "the jump should move the fixture image"
        );

        for _ in 0..8 {
            if client.world.grounded_at(client.motion().position()) {
                break;
            }
            assert!(client.advance(MAX_STEP_SECONDS));
        }
        let landed = client.motion().position();
        assert!(
            client.world.grounded_at(landed),
            "the jump lands back on the slab: {landed:?}"
        );
        assert!(
            (landed.y - feet.y).abs() <= 1.0e-4,
            "the hop returns to the same slab height: {landed:?}"
        );
        Ok(())
    }

    #[test]
    fn the_fallback_surface_format_is_still_usable() {
        let capabilities = wgpu::SurfaceCapabilities {
            formats: vec![wgpu::TextureFormat::Bgra8Unorm],
            ..Default::default()
        };
        assert_eq!(
            preferred_format(&capabilities),
            wgpu::TextureFormat::Bgra8Unorm
        );
    }

    #[test]
    fn the_selection_opt_in_is_off_unless_it_asks_explicitly() {
        for off in [None, Some(""), Some("0"), Some("false"), Some("yes")] {
            assert!(!selection_opt_in_from(off), "{off:?} must not opt in");
        }
        for on in [Some("1"), Some("true")] {
            assert!(selection_opt_in_from(on), "{on:?} must opt in");
        }
        // The window default follows the same rule, so the existing `--menu`
        // smoke run keeps the plain scene unless the variable is set.
        assert!(!Options::default().select || selection_opt_in());
    }

    #[test]
    fn the_spawn_view_selects_nothing_within_reach() {
        // Play opens looking at the marker on the far slab, far beyond reach, so
        // the first frame draws the plain scene exactly as it did before.
        let client = client();
        assert_eq!(client.selection(), None);
    }

    #[test]
    fn looking_down_selects_the_slab_cell_under_the_eye() {
        let world = world();
        let eye = Vec3::new(8.0, 3.0, 8.0);
        let selection = world
            .selection(eye, Vec3::NEG_Y, SELECTION_REACH)
            .expect("the lowest slab is under the eye");
        // The lowest slab tops out at world 0, and grid row 1 is world -1..0.
        assert_eq!(selection.cell, [8, 1, 8]);
        assert_eq!(selection.face, FaceDir::PosY);
        assert!((selection.distance - 3.0).abs() <= 1.0e-5);
        assert_eq!(world.origin_y() + selection.cell[1] as f32 + 1.0, 0.0);
    }

    #[test]
    fn reach_is_bounded_and_inclusive_at_the_entered_face() {
        let world = world();
        let eye = Vec3::new(8.0, 3.0, 8.0);
        let hit = world
            .selection(eye, Vec3::NEG_Y, SELECTION_REACH)
            .expect("the slab is in reach");
        // Exactly the entered-face distance is still a hit: the picker's range
        // is inclusive and the selection inherits that rule.
        assert_eq!(world.selection(eye, Vec3::NEG_Y, hit.distance), Some(hit));
        // A hair short of the face, or no range at all, selects nothing.
        assert_eq!(
            world.selection(eye, Vec3::NEG_Y, hit.distance - 0.001),
            None
        );
        assert_eq!(world.selection(eye, Vec3::NEG_Y, 0.0), None);
        assert_eq!(world.selection(eye, Vec3::NEG_Y, -1.0), None);
        // A ray that never meets the grid is a miss at any reach.
        assert_eq!(
            world.selection(Vec3::new(8.0, 20.0, 8.0), Vec3::Y, SELECTION_REACH),
            None
        );
    }

    #[test]
    fn the_decorative_marker_is_air_for_the_selection() {
        let scene = WorldScene::default_smoke();
        let world = PlayWorld::from_scene(&scene).expect("playable");
        let marker = &scene.marker;
        let middle = marker.cube_bottom_y() + marker.cube_size * 0.5;
        let cube = world.to_grid(Vec3::new(marker.x, middle, marker.z)).floor();
        assert!(
            !world
                .grid()
                .is_solid([cube.x as usize, cube.y as usize, cube.z as usize]),
            "the marker must not be solid in the collision grid"
        );
        // A ray straight through the cube travels the whole marker and selects
        // nothing, because the decoration is not part of the world.
        let start = Vec3::new(marker.x, middle, marker.z - marker.cube_size);
        assert_eq!(
            world.selection(start, Vec3::Z, marker.cube_size * 2.0),
            None
        );
    }

    #[test]
    fn the_highlight_is_the_entering_face_offset_outward_in_world_space() {
        let scene = WorldScene::default_smoke();
        let world = world();
        let base = Mesh::from_scene(&scene);
        let top = Selection {
            cell: [8, 1, 8],
            face: FaceDir::PosY,
            distance: 3.0,
        };
        let mesh = highlight_mesh(&world, &base, top).expect("the fixture mesh fits u32");
        assert_eq!(
            mesh.vertices.len(),
            base.vertices.len() + 4,
            "one quad per selected face"
        );
        assert_eq!(mesh.indices.len(), base.indices.len() + 6);
        assert_eq!(mesh.marker_vertices, base.marker_vertices);
        assert_eq!(
            &mesh.vertices[..base.vertices.len()],
            &base.vertices[..],
            "the terrain vertices must be the ones `base` already had"
        );
        let quad = &mesh.vertices[base.vertices.len()..];
        for vertex in quad {
            assert_eq!(vertex.color, SELECTION_COLOR);
        }
        let (min, max) = vertex_bounds(quad).expect("a quad has bounds");
        // The cell's top plane is grid row 2, which `origin_y` maps to the slab
        // top at world y 0; the quad sits above it by the offset and spans the
        // cell's one-unit footprint.
        let top_y = world.origin_y() + 2.0 + SELECTION_OFFSET;
        let close = |a: f32, b: f32| (a - b).abs() <= 1.0e-5;
        assert!(close(min[0], 8.0) && close(max[0], 9.0), "{min:?}..{max:?}");
        assert!(
            close(min[1], top_y) && close(max[1], top_y),
            "{min:?}..{max:?}"
        );
        assert!(close(min[2], 8.0) && close(max[2], 9.0), "{min:?}..{max:?}");

        // A side face moves only on its own axis and keeps the world height.
        let side = Selection {
            cell: [8, 1, 8],
            face: FaceDir::NegX,
            distance: 3.0,
        };
        let mesh = highlight_mesh(&world, &base, side).expect("the fixture mesh fits u32");
        let (min, max) = vertex_bounds(&mesh.vertices[base.vertices.len()..]).expect("a quad");
        assert!(close(min[0], 8.0 - SELECTION_OFFSET));
        assert!(close(max[0], 8.0 - SELECTION_OFFSET));
        assert!(
            close(min[1], world.origin_y() + 1.0) && close(max[1], world.origin_y() + 2.0),
            "{min:?}..{max:?}"
        );
        assert!(close(min[2], 8.0) && close(max[2], 9.0));
    }

    /// The mesh `show_selection` uploads while something is targeted: the whole
    /// terrain, with the highlight appended rather than swapped in for it.
    #[test]
    fn the_highlight_composes_with_the_terrain_instead_of_replacing_it() {
        let scene = WorldScene::default_smoke();
        let world = world();
        let base = Mesh::from_scene(&scene);
        assert!(
            base.triangle_count() >= 12 * 4,
            "the fixture draws four slabs, so a quad-only mesh would visibly hide them"
        );
        assert!(
            !base.marker_vertices.is_empty(),
            "the fixture mesh marks its marker vertices"
        );

        for selection in [
            Selection {
                cell: [8, 1, 8],
                face: FaceDir::PosY,
                distance: 3.0,
            },
            Selection {
                cell: [8, 1, 8],
                face: FaceDir::NegX,
                distance: 3.0,
            },
            Selection {
                cell: [0, 4, 0],
                face: FaceDir::PosZ,
                distance: 5.0,
            },
        ] {
            let mesh = highlight_mesh(&world, &base, selection).expect("the fixture mesh fits u32");
            assert_eq!(
                mesh.triangle_count(),
                base.triangle_count() + 2,
                "the highlight adds one face to the drawn terrain for {selection:?}"
            );
            assert_eq!(mesh.vertices.len(), base.vertices.len() + 4);
            assert_eq!(
                &mesh.vertices[..base.vertices.len()],
                &base.vertices[..],
                "the terrain keeps every vertex it had"
            );
            assert_eq!(
                &mesh.indices[..base.indices.len()],
                &base.indices[..],
                "the terrain keeps every triangle it had"
            );

            // The appended indices address only the appended vertices, rebased
            // by the base mesh's vertex count, so no new triangle reaches back
            // into the terrain's index range.
            let quad = Mesh::from_voxel_faces(&[VoxelFace {
                cell: selection.cell,
                dir: selection.face,
                color: SELECTION_COLOR,
            }]);
            let expected: Vec<u32> = quad
                .indices
                .iter()
                .map(|index| index + base.vertices.len() as u32)
                .collect();
            assert_eq!(&mesh.indices[base.indices.len()..], &expected[..]);
            assert!(
                mesh.indices
                    .iter()
                    .all(|index| (*index as usize) < mesh.vertices.len()),
                "every index must address a vertex that exists"
            );
            assert_eq!(
                mesh.marker_vertices, base.marker_vertices,
                "the marker range still names the marker, not the quad"
            );
        }
    }

    #[test]
    fn the_client_ray_is_the_view_centre_and_follows_the_look() {
        let mut client = entering_scene();
        assert_eq!(client.selection(), None, "the spawn looks past the fixture");

        // Turn down with the real key path until the slab under the feet is in
        // front of the centre pixel.
        assert!(client.scene_key(SceneKey::LookDown, true));
        for _ in 0..4 {
            assert!(client.advance(MAX_STEP_SECONDS));
        }
        assert!(client.scene_key(SceneKey::LookDown, false));

        let selection = client
            .selection()
            .expect("looking down hits the slab the walker stands on");
        assert_eq!(selection.face, FaceDir::PosY);
        // The spawn stands in the lowest slab's corner cell (0, *, 0).
        assert_eq!([selection.cell[0], selection.cell[2]], [0, 0]);
        assert!(selection.distance < SELECTION_REACH);
        let pitch = client.motion().view().pitch();
        let expected = lithicraft::offline_motion::EYE_HEIGHT / -pitch.sin();
        assert!(
            (selection.distance - expected).abs() <= 1.0e-3,
            "the ray reaches the slab top along the view axis: {} vs {expected}",
            selection.distance
        );

        // Looking back up loses it again, so the highlight is not sticky.
        assert!(client.scene_key(SceneKey::LookUp, true));
        for _ in 0..8 {
            client.advance(MAX_STEP_SECONDS);
        }
        assert_eq!(client.selection(), None);
    }

    /// Whether a GPU is mandatory for this run, the same rule the smoke tests
    /// use: unset keeps the GPU test self-skipping, `1` makes the skip fail.
    fn gpu_required() -> bool {
        std::env::var("LITHICRAFT_REQUIRE_GPU").as_deref() == Ok("1")
    }

    #[test]
    fn the_selection_highlight_renders_in_front_of_the_slab_on_the_primary_backend() {
        let instance = render::create_instance();
        let Ok(gpu) = pollster::block_on(Gpu::init(&instance, None)) else {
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

        let scene = WorldScene::default_smoke();
        let world = PlayWorld::from_scene(&scene).expect("playable");
        let mesh = Mesh::from_scene(&scene);
        let (width, height) = (960u32, 540u32);
        let aspect = width as f32 / height as f32;

        // Almost straight down at the lowest slab from just above it: a hit
        // whose entered face is the slab top.
        let eye = Vec3::new(8.0, 1.6, 8.0);
        let direction = Vec3::new(0.0, -1.0, -0.15).normalize();
        let selection = world
            .selection(eye, direction, SELECTION_REACH)
            .expect("the slab top is under the eye");
        assert_eq!(selection.face, FaceDir::PosY);
        let camera = Camera {
            eye,
            target: eye + direction,
            up: Vec3::Y,
            ..Camera::smoke()
        };
        let view_proj = camera.view_proj(aspect);
        let signature = MarkerSignature::new(SELECTION_COLOR);

        let mut renderer = Renderer::new(&gpu, render::COLOR_FORMAT, &mesh, view_proj);
        let base =
            render::render_offscreen(&gpu, &mut renderer, width, height).expect("base render");
        let plain = marker_stats(&base, &signature);
        assert_eq!(
            plain.count, 0,
            "the plain fixture must show no selection colour: {plain:?}"
        );

        let composed = highlight_mesh(&world, &mesh, selection).expect("the fixture mesh fits u32");
        renderer.set_mesh(&gpu, &composed);
        let lit = render::render_offscreen(&gpu, &mut renderer, width, height)
            .expect("highlighted render");
        let stats = marker_stats(&lit, &signature);
        println!(
            "metal: {} selection px in a {width}x{height} frame",
            stats.count
        );
        assert!(
            stats.count >= 100,
            "the depth-tested highlight should be visible: {stats:?}"
        );

        // It is drawn where the selected face projects, not elsewhere.
        let cell = selection.cell;
        let normal = selection.face.normal();
        let center = Vec3::new(
            cell[0] as f32 + 0.5 + normal[0] * 0.5,
            cell[1] as f32 + 0.5 + normal[1] * 0.5 + world.origin_y(),
            cell[2] as f32 + 0.5 + normal[2] * 0.5,
        );
        let (px, py) = project_pixel(&view_proj, center, width, height).expect("face in view");
        let bbox = stats.bbox.expect("highlight pixels have a box");
        // Perspective makes the near edge of a quad look larger than the far
        // one, so the box centre is not the projected face centre; the face
        // centre has to fall inside the box.
        assert!(
            bbox.min_x as f32 - 2.0 <= px
                && px <= bbox.max_x as f32 + 2.0
                && bbox.min_y as f32 - 2.0 <= py
                && py <= bbox.max_y as f32 + 2.0,
            "projected face centre {px},{py} is outside the highlight box {bbox:?}"
        );
        // One cell face, not a slab-sized wash: this eye is 1.6 units up, so
        // the quad is large but still a small part of the frame.
        assert!(
            stats.count < (width * height / 2) as usize,
            "the highlight covers too much of the frame: {stats:?}"
        );

        // Composing, not substituting: outside the highlight the frame is the
        // plain frame, pixel for pixel, so the terrain the window used to hide
        // is still drawn. The box is dilated because the quad is drawn
        // `SELECTION_OFFSET` above the slab it hugs, which shifts its silhouette
        // by a pixel or two at this eye height.
        let clear = clear_bytes();
        let (examined, changed, terrain) =
            compare_outside(&base, &lit, bbox, HIGHLIGHT_MARGIN, clear);
        println!(
            "metal: {terrain} terrain px of {examined} outside the highlight box ({changed} changed)"
        );
        assert_eq!(
            changed, 0,
            "the highlighted frame must keep the plain frame outside the highlight box"
        );
        assert!(
            terrain >= 2000,
            "the frame must still draw a substantial amount of terrain around the highlight: \
             {terrain} of {examined} px"
        );

        // A miss keeps the plain frame: no selection colour anywhere, and the
        // exact bytes the terrain-only mesh drew before the highlight existed.
        renderer.set_mesh(&gpu, &mesh);
        let miss =
            render::render_offscreen(&gpu, &mut renderer, width, height).expect("miss render");
        assert_eq!(
            marker_stats(&miss, &signature).count,
            0,
            "a frame without a hit must draw no highlight"
        );
        let bytes_changed = miss
            .rgba
            .iter()
            .zip(base.rgba.iter())
            .filter(|(miss, base)| miss != base)
            .count();
        assert_eq!(
            bytes_changed, 0,
            "dropping the highlight must redraw the plain frame exactly"
        );
    }

    /// Pixels of slack around the highlight's box when asking whether the rest
    /// of the frame is unchanged.
    const HIGHLIGHT_MARGIN: u32 = 4;

    /// Bounds of a vertex slice, the same [`Mesh::bounds`] computes for a whole
    /// mesh.
    fn vertex_bounds(vertices: &[Vertex]) -> Option<([f32; 3], [f32; 3])> {
        let mut iter = vertices.iter();
        let first = iter.next()?.position;
        let (mut min, mut max) = (first, first);
        for vertex in iter {
            for axis in 0..3 {
                min[axis] = min[axis].min(vertex.position[axis]);
                max[axis] = max[axis].max(vertex.position[axis]);
            }
        }
        Some((min, max))
    }

    /// The sRGB bytes the renderer clears the target to.
    ///
    /// Deciding how much *terrain* a frame holds needs a reference for "empty";
    /// this is [`render::CLEAR_COLOR`] through the same encode an sRGB target
    /// applies. It is compared with a tolerance, because the GPU's rounding need
    /// not match `round()`.
    fn clear_bytes() -> [u8; 4] {
        let clear = render::CLEAR_COLOR;
        let encode = |value: f64| (srgb_encode(value as f32) * 255.0).round() as u8;
        [
            encode(clear.r),
            encode(clear.g),
            encode(clear.b),
            encode(clear.a),
        ]
    }

    /// Whether two RGBA8 colors agree within the GPU's own rounding.
    fn near_color(a: [u8; 4], b: [u8; 4]) -> bool {
        a.iter().zip(b.iter()).all(|(a, b)| a.abs_diff(*b) <= 2)
    }

    /// Compares two frames outside `bbox` dilated by `margin`.
    ///
    /// Returns the number of pixels in that region, how many of them differ
    /// between the frames, and how many are terrain rather than the clear color.
    fn compare_outside(
        before: &OffscreenImage,
        after: &OffscreenImage,
        bbox: BBox,
        margin: u32,
        clear: [u8; 4],
    ) -> (usize, usize, usize) {
        assert_eq!(
            (before.width, before.height),
            (after.width, after.height),
            "frames of different sizes cannot be compared"
        );
        let mut examined = 0;
        let mut changed = 0;
        let mut terrain = 0;
        for y in 0..before.height {
            for x in 0..before.width {
                let inside = x >= bbox.min_x.saturating_sub(margin)
                    && x <= bbox.max_x.saturating_add(margin)
                    && y >= bbox.min_y.saturating_sub(margin)
                    && y <= bbox.max_y.saturating_add(margin);
                if inside {
                    continue;
                }
                examined += 1;
                let pixel = before.pixel(x, y);
                if pixel != after.pixel(x, y) {
                    changed += 1;
                }
                if !near_color(pixel, clear) {
                    terrain += 1;
                }
            }
        }
        (examined, changed, terrain)
    }

    /// Projects a world point to pixel coordinates, or `None` behind the camera.
    fn project_pixel(
        view_proj: &[[f32; 4]; 4],
        point: Vec3,
        width: u32,
        height: u32,
    ) -> Option<(f32, f32)> {
        let matrix = glam::Mat4::from_cols_array_2d(view_proj);
        let clip = matrix * point.extend(1.0);
        if clip.w <= 0.0 {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        Some((
            (ndc.x * 0.5 + 0.5) * width as f32,
            (0.5 - ndc.y * 0.5) * height as f32,
        ))
    }
}
