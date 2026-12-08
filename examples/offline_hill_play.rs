//! Opt-in playable LXVB hill: walk it, look around, remove one block, move it.
//!
//! This example is the first host of [`crate::offline_hill::OfflineHill`]. It is
//! deliberately separate from the client binary: `src/main.rs`, the offline
//! menu, `--voxel-fixture`, `--pack-ui` and the default render path are
//! unchanged, and nothing here is reachable unless you build this example.
//!
//! ```text
//! cargo run --locked --example offline_hill_play
//! cargo run --locked --example offline_hill_play -- --out target/hill.png
//! ```
//!
//! # What it reuses, and what it adds
//!
//! The hill, its committed revision, the exact undo, the one-outstanding
//! removal rule and the placement of the block it holds all come from
//! [`crate::offline_hill`]. Walking, looking, the
//! player box and the collision grid come from `lithicraft::offline_motion`,
//! `lithicraft::offline_collision` and `lithicraft::offline_grounding`. The
//! renderer is `src/render.rs`, unchanged: this file only owns the window, the
//! input mapping and the per-frame order of `walk`, `sweep` and the hill's own
//! edits. It draws through the same [`Renderer`], pipeline and shader as every
//! other Lithicraft path, and it re-uploads geometry only when the committed
//! revision or the highlighted face changed ([`Play::mesh_key`]).
//!
//! # Controls
//!
//! | Input | Action |
//! | --- | --- |
//! | **W/A/S/D** | walk (collides with the live grid) |
//! | **arrow keys** | look |
//! | hold **left mouse** and drag | look; the pointer is never captured or hidden |
//! | **Space** | jump once from the cell you are standing on |
//! | **R** | remove the block the centre ray enters, within 6 units, and hold it |
//! | **P** | place the held block against the face the centre ray enters |
//! | **U** | undo that removal, if it still holds its block and the player box does not overlap the cell |
//! | **T** | respawn on the hill's deterministic supported pose |
//! | **Escape** | quit |
//!
//! `R`, `P`, `U`, `T` and `Space` act on the press, not on the repeat: holding a
//! key down does nothing more, and losing focus drops every held key and the
//! drag.
//!
//! # One block, moved by hand
//!
//! **R** does not destroy the block it picks, it holds its exact palette index,
//! and **P** puts it down again: the destination is the empty cell across the
//! face the centre ray enters, so the highlight shows both what **R** would take
//! and where **P** would put it. Placing back against the floor the removal
//! exposed returns the block to the very cell it came from; aiming elsewhere
//! moves it there and leaves the old cell empty. A placement uses the slot up, so
//! **U** afterwards refuses: there is no undo stack, and a move is final. There
//! is no supply of blocks either — the solid count after a move is the one it had
//! before it.
//!
//! # Feedback in the title bar
//!
//! The window title always says whether a block is held (and from where), what the
//! last action did, and how many solid cells the committed revision has, so the
//! state stays visible even when the surface is occluded. It is rewritten only
//! when that text changes; a still frame makes no window call. A refusal shows the
//! same reason the log line carries.
//!
//! # Where you start
//!
//! [`OfflineHill::spawn`] puts the player on top of the marker block. That is the
//! right pose for a respawn — it is supported and it survives the marker being
//! removed — but it is a poor place to start editing from, because the marker is
//! then directly underfoot and the centre ray never enters it. [`initial_pose`]
//! therefore derives a different start: the first supported pose beside the
//! marker, in a fixed direction order, whose eye can see the marker's centre
//! within [`REACH`]. It is computed from the loaded fixture rather than written
//! down as numbers, and a test proves the first **R** at that pose empties the
//! marker cell. Respawns still use the hill's own spawn.
//!
//! # Limits and exit status
//!
//! The window surface is only ever configured at an extent the adapter accepts:
//! [`ExtentGate`] checks the device's `max_texture_dimension_2d` and this
//! example's own pixel budget before every `configure`, including the first one
//! and the replay after an `Outdated` surface, so a refused extent is never
//! resurrected by a surface error. A `--size` that cannot be drawn is an error
//! before anything is configured; a resize that cannot be configured is refused,
//! the last accepted extent stays, and a later resize that fits reconfigures. A
//! `Lost` surface is terminal instead of replayed: wgpu 30 needs a new surface
//! created from the window before anything can be drawn again, which this example
//! does not do, so the run stops with that reason rather than looping over failed
//! draws. `--frames N` keeps its cap on redraws so a run with no desktop still
//! terminates, but a capped run that never presented a frame exits nonzero, as
//! does any window or draw failure: the event loop reports success when it exits,
//! so the run carries its own failure out to the exit status.
//!
//! # What this is not
//!
//! No block registry, no free placement, no undo of a placement, no undo stack,
//! no saved world and no persistence: the only block that can be placed is the
//! one a removal holds, in the one cell across a picked face, at most one removal
//! exists at a time, and quitting discards it.
//! No networking, no stock game assets and no compatibility claim — `LXVB`, the
//! reach, the player box, gravity and the jump are this project's prototype
//! numbers, not Bedrock behaviour.

#![forbid(unsafe_code)]

// The model and its dependencies are binary-private modules of the client, so
// the example path-includes the very same files the binary compiles. Nothing is
// copied: an edit to `offline_hill.rs` changes both hosts.
// The client modules below are shared with the binary, which uses all of them;
// this example needs only part, so dead code there is not a defect here.
// `offline_hill` and `voxel_pick` already allow dead code for their unwired
// binary callers, so they need no outer allow.
#[allow(dead_code)]
#[path = "../src/mesh.rs"]
mod mesh;
#[path = "../src/offline_hill.rs"]
mod offline_hill;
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
#[path = "../src/voxel_pick.rs"]
mod voxel_pick;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, ensure};
use glam::Vec3;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

use lithicraft::offline_collision::{PlayerBox, fits, walk};
use lithicraft::offline_grounding::{grounded, sweep};
use lithicraft::offline_motion::{
    EYE_HEIGHT, MAX_STEP_SECONDS, Motion, MoveKey, ViewAngles, WALK_SPEED,
};

use crate::mesh::{FaceDir, Mesh, VoxelFace};
use crate::offline_hill::{
    EditError, OfflineHill, PendingRemoval, Placement, REACH, Removal, Restore,
};
use crate::render::{Camera, Gpu, Renderer};
use crate::voxel_fixture::{Cell, FixturePair};

/// How fast the arrow keys turn the view, in radians per second.
const LOOK_KEY_RATE: f32 = 1.8;

/// Radians of view rotation per pixel of drag.
const MOUSE_LOOK_RADIANS_PER_PIXEL: f32 = 0.0025;

/// Largest rotation one drag sample may apply, so a jumpy pointer cannot spin
/// the view in a single event.
const MAX_MOUSE_LOOK_PER_SAMPLE: f32 = 0.25;

/// Downward acceleration, in world units per second squared.
///
/// The same prototype numbers the offline Play fixture uses, chosen so a
/// one-cell drop reads clearly and one frame of falling always fits one
/// [`sweep`] call.
const GRAVITY: f32 = 24.0;

/// Terminal falling speed, in world units per second.
const MAX_FALL_SPEED: f32 = 4.0;

/// Upward speed a jump starts with, in world units per second.
const JUMP_SPEED: f32 = 4.0;

/// How far below the lowest cell a fall has to go before the player is put back
/// on the hill, in world units.
const FALL_RESET_DEPTH: f32 = 4.0;

/// Colour of the highlighted face of the cell the centre ray enters.
const HIGHLIGHT_COLOR: [f32; 4] = [1.0, 0.86, 0.12, 1.0];

/// How far the highlight quad is pushed out of its own face, so it wins the
/// depth test against the coplanar block face instead of z-fighting with it.
const HIGHLIGHT_OFFSET: f32 = 0.02;

/// The player box every check in this example uses.
const PLAYER: PlayerBox = PlayerBox::DEFAULT;

/// The largest window surface this example will configure, in pixels.
///
/// A 6K panel is 6016x3384 = 20.4 Mpx and fits; 8K (7680x4320 = 33.2 Mpx) and
/// the absurd extents a mistyped `--size` or a confused compositor can ask for do
/// not. The device's own `max_texture_dimension_2d` still applies on top of this.
const MAX_SURFACE_PIXELS: u64 = 24_000_000;

// One frame of walking and one frame of falling each have to fit the bounded
// step their helper allows, so neither call can silently shorten a frame.
const _: () = assert!(WALK_SPEED > 0.0 && WALK_SPEED * MAX_STEP_SECONDS <= 1.0);
const _: () = assert!(MAX_FALL_SPEED > 0.0 && MAX_FALL_SPEED * MAX_STEP_SECONDS <= 1.0);
const _: () = assert!(JUMP_SPEED > 0.0 && JUMP_SPEED * MAX_STEP_SECONDS <= 1.0);
const _: () = assert!(GRAVITY > 0.0 && FALL_RESET_DEPTH > 0.0);
const _: () = assert!(MAX_MOUSE_LOOK_PER_SAMPLE > 0.0 && MOUSE_LOOK_RADIANS_PER_PIXEL > 0.0);
const _: () = assert!(HIGHLIGHT_OFFSET > 0.0 && HIGHLIGHT_OFFSET < 0.25);

/// Everything one key press can ask the session to do.
///
/// Movement and looking are held; the rest act once per press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Forward,
    Back,
    Left,
    Right,
    LookLeft,
    LookRight,
    LookUp,
    LookDown,
    Jump,
    Remove,
    Place,
    Undo,
    Respawn,
}

impl Action {
    /// Every action, in a fixed order, so the held-key set is a plain array.
    const ALL: [Self; 13] = [
        Self::Forward,
        Self::Back,
        Self::Left,
        Self::Right,
        Self::LookLeft,
        Self::LookRight,
        Self::LookUp,
        Self::LookDown,
        Self::Jump,
        Self::Remove,
        Self::Place,
        Self::Undo,
        Self::Respawn,
    ];

    /// Index into the held-key array.
    fn index(self) -> usize {
        match self {
            Self::Forward => 0,
            Self::Back => 1,
            Self::Left => 2,
            Self::Right => 3,
            Self::LookLeft => 4,
            Self::LookRight => 5,
            Self::LookUp => 6,
            Self::LookDown => 7,
            Self::Jump => 8,
            Self::Remove => 9,
            Self::Place => 10,
            Self::Undo => 11,
            Self::Respawn => 12,
        }
    }

    /// The movement key this action holds down, if it is one.
    fn move_key(self) -> Option<MoveKey> {
        match self {
            Self::Forward => Some(MoveKey::Forward),
            Self::Back => Some(MoveKey::Back),
            Self::Left => Some(MoveKey::Left),
            Self::Right => Some(MoveKey::Right),
            _ => None,
        }
    }
}

/// The action a winit key means, if this example routes it.
///
/// The mapping reads the logical key, so it follows the layout the system
/// reports: the key labelled W walks forward whatever position it sits in.
fn action_for(key: &Key) -> Option<Action> {
    match key {
        Key::Character(text) => {
            let text = text.as_str();
            if text.eq_ignore_ascii_case("w") {
                Some(Action::Forward)
            } else if text.eq_ignore_ascii_case("s") {
                Some(Action::Back)
            } else if text.eq_ignore_ascii_case("a") {
                Some(Action::Left)
            } else if text.eq_ignore_ascii_case("d") {
                Some(Action::Right)
            } else if text.eq_ignore_ascii_case("r") {
                Some(Action::Remove)
            } else if text.eq_ignore_ascii_case("p") {
                Some(Action::Place)
            } else if text.eq_ignore_ascii_case("u") {
                Some(Action::Undo)
            } else if text.eq_ignore_ascii_case("t") {
                Some(Action::Respawn)
            } else {
                None
            }
        }
        Key::Named(NamedKey::ArrowLeft) => Some(Action::LookLeft),
        Key::Named(NamedKey::ArrowRight) => Some(Action::LookRight),
        Key::Named(NamedKey::ArrowUp) => Some(Action::LookUp),
        Key::Named(NamedKey::ArrowDown) => Some(Action::LookDown),
        Key::Named(NamedKey::Space) => Some(Action::Jump),
        _ => None,
    }
}

/// The view angles that point from `eye` at `target`, if both are usable.
///
/// [`ViewAngles::forward`] is `(-sin yaw cos pitch, sin pitch, -cos yaw cos
/// pitch)`, so the inverse is a pitch from the vertical component and a yaw from
/// the two horizontal ones. A zero-length or non-finite difference has no
/// direction and returns `None` rather than an arbitrary angle.
fn look_towards(eye: Vec3, target: Vec3) -> Option<ViewAngles> {
    let offset = target - eye;
    let length = offset.length();
    if !(length.is_finite() && length > 0.0) {
        return None;
    }
    let direction = offset / length;
    let pitch = direction.y.clamp(-1.0, 1.0).asin();
    let yaw = (-direction.x).atan2(-direction.z);
    ViewAngles::new(yaw, pitch)
}

/// The supported pose this example starts from: beside the marker, looking at it.
///
/// The four horizontal neighbours of `marker` are tried in a fixed order, each
/// as "feet in the middle of that cell, at the marker's own height". The first
/// one whose box [`fits`], that is [`grounded`], and whose eye can pick the
/// marker cell within [`REACH`] wins. Nothing is hard-coded: the pose is derived
/// from the loaded hill, so it follows the fixture if the fixture moves.
///
/// Returns `None` if the fixture has no such pose, which would mean the marker is
/// not visible from the ground it stands on.
pub fn initial_pose(hill: &OfflineHill, marker: Cell) -> Option<(Vec3, ViewAngles)> {
    let (x, y, z) = (marker[0], marker[1], marker[2]);
    let centre = Vec3::new(x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5);
    let sides = [
        (x.checked_sub(1)?, z),
        (x.checked_add(1)?, z),
        (x, z.checked_sub(1)?),
        (x, z.checked_add(1)?),
    ];
    for (side_x, side_z) in sides {
        let feet = Vec3::new(side_x as f32 + 0.5, y as f32, side_z as f32 + 0.5);
        if !fits(hill.grid(), feet, PLAYER) || !grounded(hill.grid(), feet, PLAYER) {
            continue;
        }
        let eye = feet + Vec3::Y * EYE_HEIGHT;
        let Some(view) = look_towards(eye, centre) else {
            continue;
        };
        let Ok(Some(hit)) = hill.pick_from(eye, view.forward()) else {
            continue;
        };
        let Some(cell) = cell_of_hit(hit.cell) else {
            continue;
        };
        if cell == marker && hit.distance <= REACH {
            return Some((feet, view));
        }
    }
    None
}

/// A picked cell as a fixture cell, or `None` when it is outside the world.
fn cell_of_hit(cell: [i32; 3]) -> Option<Cell> {
    Some([
        usize::try_from(cell[0]).ok()?,
        usize::try_from(cell[1]).ok()?,
        usize::try_from(cell[2]).ok()?,
    ])
}

/// The cell and face the centre ray currently enters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Highlight {
    /// The picked cell in the picker's integer space, like [`Hit::cell`].
    pub cell: [i32; 3],
    pub face: FaceDir,
}

/// What the renderer was last given, so a still frame uploads nothing.
///
/// The revision counter moves on every committed edit, including an undo that
/// returns the world to an identical state, so this is exact rather than a guess
/// about geometry: the face is here because a highlight can change cell or face
/// while the revision stays the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeshKey {
    revision: u64,
    highlight: Option<Highlight>,
}

/// The outcome of the last edit, for the host to print.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EditStatus {
    /// A cell was emptied and its block is held.
    Removed { cell: Cell, index: u8 },
    /// The held block was placed in `cell`, leaving `from` empty.
    Placed { cell: Cell, index: u8, from: Cell },
    /// The outstanding removal was undone.
    Restored { cell: Cell, index: u8 },
    /// An edit or pick was refused; nothing changed.
    Refused(EditError),
    /// The player was put back on the hill's own spawn pose.
    Respawned { feet: Vec3 },
}

impl EditStatus {
    /// One line for the host to print, including the hill's new solid count.
    pub fn describe(self, solid_count: usize) -> String {
        match self {
            Self::Removed { cell, index } => format!(
                "removed {:?} (palette index {index}); {solid_count} solid cells left, press U to undo \
                 or P to put it down again",
                cell
            ),
            Self::Placed { cell, index, from } => format!(
                "placed palette index {index} at {cell:?}, leaving {from:?} empty; {solid_count} \
                 solid cells, the held block is used up"
            ),
            Self::Restored { cell, index } => format!(
                "restored {:?} exactly (palette index {index}); {solid_count} solid cells",
                cell
            ),
            Self::Refused(error) => format!("refused: {error}"),
            Self::Respawned { feet } => {
                format!("respawned at {feet:?}; {solid_count} solid cells")
            }
        }
    }
}

/// A short, single-line summary of an edit, for the window title.
impl EditStatus {
    /// What happened, in a few words: the cell and index, no counts or advice.
    pub fn headline(&self) -> String {
        match self {
            Self::Removed { cell, index } => format!("removed palette index {index} from {cell:?}"),
            Self::Placed { cell, index, .. } => format!("placed palette index {index} at {cell:?}"),
            Self::Restored { cell, index } => format!("restored palette index {index} at {cell:?}"),
            Self::Refused(error) => format!("refused: {error}"),
            Self::Respawned { feet } => {
                format!("respawned at ({:.1}, {:.1}, {:.1})", feet.x, feet.y, feet.z)
            }
        }
    }
}

/// The text the hill window's title bar shows, and what it last showed.
///
/// The title bar is the one piece of feedback that stays visible when the surface
/// cannot present (an occluded window, or a session with no desktop), so the held
/// block and the last action are reported there instead of through a new GPU
/// overlay or emulated text. [`Title::update`] hands the window text only when it
/// differs from what it already shows, so a still frame never talks to the window
/// server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Title {
    /// The text last given to the window, if any.
    shown: Option<String>,
}

impl Title {
    /// The title for one session state: the held block, the last result and the
    /// committed solid count.
    pub fn text(
        pending: Option<PendingRemoval>,
        last: Option<&EditStatus>,
        solid_count: usize,
    ) -> String {
        let held = match pending {
            Some(pending) => format!(
                "holding palette index {} from {:?}",
                pending.index, pending.cell
            ),
            None => String::from("nothing held"),
        };
        let last = match last {
            Some(status) => status.headline(),
            None => String::from("no action yet"),
        };
        format!("Lithicraft hill - {held} - last: {last} - {solid_count} solid cells")
    }

    /// The text to give the window, or `None` when it already shows it.
    pub fn update(&mut self, text: String) -> Option<String> {
        if self.shown.as_deref() == Some(text.as_str()) {
            return None;
        }
        self.shown = Some(text.clone());
        Some(text)
    }
}

/// The playable session: the hill, where the player is, and what is held.
///
/// Everything here is deterministic and free of clocks, GPUs and windows, so the
/// tests drive the same session the window does; the window only supplies
/// [`Play::advance`] deltas, key transitions and cursor samples.
pub struct Play {
    hill: OfflineHill,
    motion: Motion,
    /// The fixture's marker cell, which the initial pose is derived around.
    marker: Cell,
    /// The pose [`Play`] starts from, kept so a test or host can return to it.
    initial: (Vec3, ViewAngles),
    /// Vertical speed: positive is rising, negative is falling.
    vertical_speed: f32,
    /// Moves once per committed edit, so the mesh key can tell an undo from the
    /// identical earlier revision.
    revision: u64,
    /// Every action currently held, indexed by [`Action::index`].
    held: [bool; Action::ALL.len()],
    /// The last cursor position while the left button drags the view.
    drag: Option<(f64, f64)>,
    status: Option<EditStatus>,
}

impl Play {
    /// Loads the bundled hill and stands beside the marker looking at it.
    ///
    /// Fails rather than guessing if the fixture does not decode, if its marker
    /// is missing, or if no supported pose beside the marker can see it.
    pub fn new() -> Result<Self> {
        let hill = OfflineHill::load().context("loading the bundled LXVB hill")?;
        let pair = FixturePair::load().context("loading the bundled fixture pair")?;
        let marker = pair.marker_cell;
        ensure!(
            hill.index(marker) == Some(pair.marker_index()),
            "the hill's marker cell {marker:?} does not hold the fixture's marker index"
        );
        let (feet, view) = initial_pose(&hill, marker).with_context(|| {
            format!(
                "no supported pose beside the marker {marker:?} can see it within {REACH} units"
            )
        })?;
        let mut motion = Motion::new(feet).context("the initial pose is not finite")?;
        ensure!(
            motion.set_view(view.yaw(), view.pitch()),
            "the initial view angles were rejected"
        );
        Ok(Self {
            hill,
            motion,
            marker,
            initial: (feet, view),
            vertical_speed: 0.0,
            revision: 0,
            held: [false; Action::ALL.len()],
            drag: None,
            status: None,
        })
    }

    /// The world model, including the live collision grid and mesh.
    pub fn hill(&self) -> &OfflineHill {
        &self.hill
    }

    /// The fixture cell the initial pose is derived around.
    pub fn marker(&self) -> Cell {
        self.marker
    }

    /// The pose the session starts from: feet and view.
    pub fn start_pose(&self) -> (Vec3, ViewAngles) {
        self.initial
    }

    /// The player's feet.
    pub fn feet(&self) -> Vec3 {
        self.motion.position()
    }

    /// The player's eye.
    pub fn eye(&self) -> Vec3 {
        self.motion.eye()
    }

    /// The current view angles.
    pub fn view(&self) -> ViewAngles {
        self.motion.view()
    }

    /// The last edit outcome, taking it so each one is reported once.
    pub fn take_status(&mut self) -> Option<EditStatus> {
        self.status.take()
    }

    /// Whether a key-driven action is currently held.
    pub fn is_held(&self, action: Action) -> bool {
        self.held[action.index()]
    }

    /// Whether the player box is standing on the live grid.
    pub fn is_grounded(&self) -> bool {
        grounded(self.hill.grid(), self.feet(), PLAYER)
    }

    /// A camera at the player's eye, looking where the view angles point.
    pub fn camera(&self) -> Camera {
        let frame = self.motion.view_frame();
        Camera {
            eye: frame.eye,
            target: frame.target,
            up: frame.up,
            fov_y_degrees: 70.0,
            z_near: 0.1,
            z_far: 100.0,
        }
    }

    /// Sets the view directly, for a host or a test that needs a known aim.
    pub fn set_view(&mut self, yaw: f32, pitch: f32) -> bool {
        self.motion.set_view(yaw, pitch)
    }

    /// Moves the player to `feet` and forgets any vertical speed.
    ///
    /// This is a host hook — respawn uses it — and it does not check that the
    /// pose fits. Use [`Play::respawn`] to get back to a supported pose.
    pub fn place(&mut self, feet: Vec3) -> bool {
        let placed = self.motion.set_position(feet);
        if placed {
            self.vertical_speed = 0.0;
        }
        placed
    }

    /// One key transition.
    ///
    /// A held key that is pressed again — which is what an operating system's
    /// key repeat looks like — is not a new press, so `R`, `P`, `U`, `T` and
    /// `Space` act once per physical press. Movement and looking are held states and
    /// keep working until released.
    pub fn on_key(&mut self, action: Action, pressed: bool) {
        let slot = &mut self.held[action.index()];
        if *slot == pressed {
            return;
        }
        *slot = pressed;
        if let Some(key) = action.move_key() {
            self.motion.set_held(key, pressed);
        }
        if !pressed {
            return;
        }
        match action {
            Action::Jump => {
                if self.is_grounded() {
                    self.vertical_speed = JUMP_SPEED;
                }
            }
            Action::Remove => {
                let _ = self.remove();
            }
            Action::Place => {
                let _ = self.place_block();
            }
            Action::Undo => {
                let _ = self.undo();
            }
            Action::Respawn => self.respawn(),
            _ => {}
        }
    }

    /// Starts a drag-look at `(x, y)`; the pointer stays visible and unlocked.
    pub fn drag_start(&mut self, x: f64, y: f64) {
        if x.is_finite() && y.is_finite() {
            self.drag = Some((x, y));
        }
    }

    /// Turns the view by one bounded sample of the drag from the last position.
    pub fn drag_move(&mut self, x: f64, y: f64) {
        let Some((last_x, last_y)) = self.drag else {
            return;
        };
        if !(x.is_finite() && y.is_finite()) {
            return;
        }
        self.drag = Some((x, y));
        let yaw = self.bounded_look(x - last_x);
        let pitch = self.bounded_look(y - last_y);
        // A drag to the right turns right, which is a negative yaw in this
        // basis, and a drag down looks down.
        self.motion.look(-yaw, -pitch);
    }

    /// Ends the drag: later cursor motion turns nothing until a new one starts.
    pub fn drag_end(&mut self) {
        self.drag = None;
    }

    /// One drag sample's rotation, in radians, bounded per sample.
    fn bounded_look(&self, pixels: f64) -> f32 {
        let radians = (pixels as f32) * MOUSE_LOOK_RADIANS_PER_PIXEL;
        radians.clamp(-MAX_MOUSE_LOOK_PER_SAMPLE, MAX_MOUSE_LOOK_PER_SAMPLE)
    }

    /// Drops every held key and the drag: what losing focus does.
    pub fn lose_focus(&mut self) {
        self.held = [false; Action::ALL.len()];
        self.motion.clear_held();
        self.drag = None;
    }

    /// Removes the block the centre ray enters, through the hill's own rules.
    pub fn remove(&mut self) -> Result<Removal, EditError> {
        let result = self.hill.remove_from(self.eye(), self.motion.forward());
        if result.is_ok() {
            self.revision += 1;
        }
        self.record(result.map(|removal| EditStatus::Removed {
            cell: removal.cell,
            index: removal.index,
        }));
        result
    }

    /// Places the block the outstanding removal holds against the face the
    /// centre ray enters, using up the held slot.
    ///
    /// This is the other half of **R**: the same eye, the same direction and the
    /// same [`REACH`], so the block always lands in the empty cell across the
    /// face the highlight shows. A placement is final — **U** only cancels a
    /// removal that still holds its block — and every refusal changes nothing.
    pub fn place_block(&mut self) -> Result<Placement, EditError> {
        let feet = self.feet();
        let result = self
            .hill
            .place_from(self.eye(), self.motion.forward(), feet);
        if result.is_ok() {
            self.revision += 1;
        }
        self.record(result.map(|placement| EditStatus::Placed {
            cell: placement.cell,
            index: placement.index,
            from: placement.from,
        }));
        result
    }

    /// Undoes the outstanding removal, if the player box is clear of the cell.
    ///
    /// Only a removal that still holds its block can be undone: once **P** has
    /// placed it there is nothing pending, so this refuses with
    /// [`EditError::NothingPending`] and the moved block stays where it is.
    pub fn undo(&mut self) -> Result<Restore, EditError> {
        let feet = self.feet();
        let result = self.hill.restore(feet);
        if result.is_ok() {
            self.revision += 1;
        }
        self.record(result.map(|restore| EditStatus::Restored {
            cell: restore.cell,
            index: restore.index,
        }));
        result
    }

    /// Puts the player on the hill's own deterministic spawn pose.
    ///
    /// The core's spawn is always supported, so this is the recovery pose: a
    /// fall out of the world or the **T** key ends here.
    pub fn respawn(&mut self) {
        let feet = self.hill.respawn();
        self.place(feet);
        self.status = Some(EditStatus::Respawned { feet });
    }

    /// Records the last edit outcome.
    fn record(&mut self, outcome: Result<EditStatus, EditError>) {
        self.status = Some(match outcome {
            Ok(status) => status,
            Err(error) => EditStatus::Refused(error),
        });
    }

    /// The cell and face the centre ray enters right now, if any.
    ///
    /// This is the same ray the **R** key fires — same eye, same direction, same
    /// [`REACH`] — so the highlight always shows exactly what a removal would
    /// take. It reads the live grid, so a cell that was removed highlights
    /// nothing and the ray passes on to whatever is behind it.
    pub fn highlight(&self) -> Option<Highlight> {
        let hit = self
            .hill
            .pick_from(self.eye(), self.motion.forward())
            .ok()
            .flatten()?;
        Some(Highlight {
            cell: hit.cell,
            face: hit.face?,
        })
    }

    /// What the renderer holds, if it is current.
    pub fn mesh_key(&self) -> MeshKey {
        MeshKey {
            revision: self.revision,
            highlight: self.highlight(),
        }
    }

    /// The terrain of the committed revision, without the highlight.
    pub fn terrain_mesh(&self) -> &Mesh {
        self.hill.mesh()
    }

    /// Exactly what the renderer should draw: committed terrain plus the
    /// highlighted face, or the bare terrain when nothing is in reach.
    pub fn draw_mesh(&self) -> Mesh {
        let base = self.hill.mesh();
        match self
            .highlight()
            .and_then(|target| with_highlight(base, target))
        {
            Some(mesh) => mesh,
            None => base.clone(),
        }
    }

    /// Advances the session by `seconds`.
    ///
    /// Order per frame: look keys, one bounded horizontal `walk` over the live
    /// grid, one bounded vertical `sweep`, then the out-of-world check. A
    /// non-finite or negative delta is treated as zero, and the delta is clamped
    /// to [`MAX_STEP_SECONDS`] so a stalled frame cannot teleport the player.
    ///
    /// Returns whether anything moved, which the window uses to decide whether
    /// it needs another redraw.
    pub fn advance(&mut self, seconds: f32) -> bool {
        let delta = if seconds.is_finite() {
            seconds.clamp(0.0, MAX_STEP_SECONDS)
        } else {
            0.0
        };
        let mut moved = false;

        let mut yaw = 0.0;
        let mut pitch = 0.0;
        if self.is_held(Action::LookLeft) {
            yaw += LOOK_KEY_RATE * delta;
        }
        if self.is_held(Action::LookRight) {
            yaw -= LOOK_KEY_RATE * delta;
        }
        if self.is_held(Action::LookUp) {
            pitch += LOOK_KEY_RATE * delta;
        }
        if self.is_held(Action::LookDown) {
            pitch -= LOOK_KEY_RATE * delta;
        }
        if (yaw != 0.0 || pitch != 0.0) && self.motion.look(yaw, pitch) {
            moved = true;
        }

        let intent = self.motion.intent();
        if !intent.is_idle() {
            let step = intent.world_direction(self.motion.view()) * (WALK_SPEED * delta);
            if let Some(outcome) = walk(self.hill.grid(), self.feet(), step)
                && outcome.position != self.feet()
            {
                self.motion.set_position(outcome.position);
                moved = true;
            }
        }

        if delta > 0.0 {
            self.vertical_speed =
                (self.vertical_speed - GRAVITY * delta).clamp(-MAX_FALL_SPEED, MAX_FALL_SPEED);
            let distance = self.vertical_speed * delta;
            if distance != 0.0
                && let Some(outcome) = sweep(self.hill.grid(), self.feet(), distance)
            {
                if outcome.position != self.feet() {
                    self.motion.set_position(outcome.position);
                    moved = true;
                }
                if outcome.is_blocked() {
                    self.vertical_speed = 0.0;
                }
            }
        }

        if self.feet().y < self.fall_reset_y() {
            self.respawn();
            moved = true;
        }
        moved
    }

    /// The height below which a fall counts as out of the world.
    fn fall_reset_y(&self) -> f32 {
        self.hill.bounds().0[1] - FALL_RESET_DEPTH
    }
}

/// `base` plus the entering-face quad of `target`.
///
/// The quad is the selected cell's face pushed [`HIGHLIGHT_OFFSET`] out along its
/// own normal, so it wins the depth test against the coplanar block face and is
/// drawn *over* the terrain rather than instead of it. Its indices are rebased
/// onto `base`'s vertex range with checked arithmetic, so a range that cannot fit
/// `u32` returns `None` and the caller keeps the plain terrain.
fn with_highlight(base: &Mesh, target: Highlight) -> Option<Mesh> {
    let face = VoxelFace {
        cell: target.cell,
        dir: target.face,
        color: HIGHLIGHT_COLOR,
    };
    let mut quad = Mesh::from_voxel_faces(&[face]);
    let [dx, dy, dz] = target.face.step();
    let offset = [dx as f32, dy as f32, dz as f32].map(|value| value * HIGHLIGHT_OFFSET);
    for vertex in &mut quad.vertices {
        vertex.position[0] += offset[0];
        vertex.position[1] += offset[1];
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

/// What the command line asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// A file to write the offscreen captures to, instead of opening a window.
    pub out: Option<PathBuf>,
    /// Handle at most this many redraws, then exit; `0` keeps the window open.
    ///
    /// A run whose window is occluded, or whose session has no desktop, still
    /// terminates: the count is redraws handled, not frames presented. Such a run
    /// exits nonzero rather than passing for a run that drew — see [`FrameLimit`].
    pub frames: u32,
    /// Offscreen capture size in pixels.
    pub size: (u32, u32),
}

impl Default for Options {
    fn default() -> Self {
        Self {
            out: None,
            frames: 0,
            size: (960, 540),
        }
    }
}

impl Options {
    /// Parses `--out PATH`, `--frames N` and `--size WxH`.
    ///
    /// An unknown or malformed argument is an error rather than being ignored,
    /// so a typo cannot silently start a window when a capture was intended.
    pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Self> {
        let mut options = Self::default();
        let mut args = args.into_iter();
        while let Some(argument) = args.next() {
            match argument.as_str() {
                "--out" => {
                    let path = args.next().context("--out needs a file path after it")?;
                    ensure!(!path.is_empty(), "--out needs a non-empty file path");
                    options.out = Some(PathBuf::from(path));
                }
                "--frames" => {
                    let value = args
                        .next()
                        .context("--frames needs a frame count after it")?;
                    options.frames = value
                        .parse()
                        .with_context(|| format!("--frames {value} is not a frame count"))?;
                }
                "--size" => {
                    let value = args.next().context("--size needs WxH after it")?;
                    let (width, height) = value
                        .split_once('x')
                        .with_context(|| format!("--size {value} is not WxH"))?;
                    let width: u32 = width
                        .parse()
                        .with_context(|| format!("--size {value} has no usable width"))?;
                    let height: u32 = height
                        .parse()
                        .with_context(|| format!("--size {value} has no usable height"))?;
                    ensure!(
                        width > 0 && height > 0,
                        "--size {value} has a zero dimension"
                    );
                    options.size = (width, height);
                }
                other => anyhow::bail!(
                    "unknown argument {other:?}; this example takes --out PATH, --frames N and --size WxH"
                ),
            }
        }
        Ok(options)
    }
}

fn main() -> Result<()> {
    env_logger::init();
    let options = Options::parse(std::env::args().skip(1))?;
    match &options.out {
        Some(path) => capture(path, options.size),
        None => run_window(options),
    }
}

/// Writes `path`, then the same camera after a removal and after the undo.
///
/// All three frames use the fixed initial pose and the bare terrain — no
/// highlight quad — so the removal is the only difference between them. The undo
/// image is compared byte for byte with the first one, which is the readback
/// proof that the renderer is showing the committed revision and not a stale
/// upload.
fn capture(path: &Path, size: (u32, u32)) -> Result<()> {
    ensure!(
        size.0 > 0 && size.1 > 0,
        "the capture size {}x{} has a zero dimension",
        size.0,
        size.1
    );
    let mut play = Play::new()?;
    let instance = render::create_instance();
    let gpu = pollster::block_on(Gpu::init(&instance, None)).with_context(|| {
        format!(
            "no wgpu adapter for the {} backend; the capture needs a GPU",
            render::primary_backend_name()
        )
    })?;
    println!(
        "adapter: {} ({:?}, {:?})",
        gpu.adapter_info.name, gpu.adapter_info.backend, gpu.adapter_info.device_type
    );

    let aspect = size.0 as f32 / size.1 as f32;
    let mut renderer = Renderer::new(
        &gpu,
        render::COLOR_FORMAT,
        play.terrain_mesh(),
        play.camera().view_proj(aspect),
    );
    let before = render::render_offscreen(&gpu, &mut renderer, size.0, size.1)?;
    pixels::write_png(path, &before).with_context(|| format!("writing {}", path.display()))?;

    let removal = play.remove().context("removing the marker")?;
    renderer.set_mesh(&gpu, play.terrain_mesh());
    let removed_path = beside(path, "removed");
    let removed = render::render_offscreen(&gpu, &mut renderer, size.0, size.1)?;
    pixels::write_png(&removed_path, &removed)
        .with_context(|| format!("writing {}", removed_path.display()))?;

    let restore = play.undo().context("undoing the removal")?;
    renderer.set_mesh(&gpu, play.terrain_mesh());
    let undone_path = beside(path, "undone");
    let undone = render::render_offscreen(&gpu, &mut renderer, size.0, size.1)?;
    pixels::write_png(&undone_path, &undone)
        .with_context(|| format!("writing {}", undone_path.display()))?;

    let changed = before
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(removed.rgba.as_chunks::<4>().0.iter())
        .filter(|(a, b)| a != b)
        .count();
    let restored_identically = undone.rgba == before.rgba;
    println!(
        "hill: removed {:?} (index {}), restored {:?} (index {}); {changed} pixel(s) changed; undo byte-identical: {restored_identically}",
        removal.cell, removal.index, restore.cell, restore.index
    );
    println!(
        "hill: wrote {} , {} and {}",
        path.display(),
        removed_path.display(),
        undone_path.display()
    );
    ensure!(
        changed > 0,
        "the removal changed no pixels, so the renderer did not follow the revision"
    );
    ensure!(
        restored_identically,
        "the undo did not restore the bytes the first frame had"
    );
    Ok(())
}

/// `path` with `label` added before its extension: `hill.png` -> `hill-removed.png`.
fn beside(path: &Path, label: &str) -> PathBuf {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "hill".to_string());
    let name = match path.extension() {
        Some(extension) => format!("{stem}-{label}.{}", extension.to_string_lossy()),
        None => format!("{stem}-{label}.png"),
    };
    path.with_file_name(name)
}

/// Why a surface extent cannot be configured.
///
/// Checked before every `configure`, so an extent the device would reject never
/// reaches it: the window keeps the last extent that was accepted instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtentRejection {
    /// A zero width or height: nothing can be drawn into it.
    Empty,
    /// Wider than the device's `max_texture_dimension_2d`.
    TooWide { width: u32, max: u32 },
    /// Taller than the device's `max_texture_dimension_2d`.
    TooTall { height: u32, max: u32 },
    /// More pixels than [`MAX_SURFACE_PIXELS`].
    TooManyPixels { pixels: u64, budget: u64 },
}

impl ExtentRejection {
    /// One sentence naming the limit that was hit.
    pub fn describe(&self) -> String {
        match *self {
            Self::Empty => "a surface needs a nonzero width and height".to_string(),
            Self::TooWide { width, max } => {
                format!("a width of {width} px is past this device's {max} px texture limit")
            }
            Self::TooTall { height, max } => {
                format!("a height of {height} px is past this device's {max} px texture limit")
            }
            Self::TooManyPixels { pixels, budget } => {
                format!("{pixels} px is past this example's {budget} px surface budget")
            }
        }
    }
}

/// What a resize request does to the extent the surface is configured at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeDecision {
    /// Configure this accepted extent.
    Accept { width: u32, height: u32 },
    /// The request names the extent already configured; nothing to do.
    Unchanged,
    /// The request is past a limit; the last accepted extent stays configured.
    Refuse(ExtentRejection),
}

/// The limits a window surface extent has to respect before it is configured.
///
/// Everything the window does with an extent — the initial size, every resize,
/// and the replay after an `Outdated` surface — goes through this gate, so the
/// surface is only ever configured at a size the device accepted. A `Lost`
/// surface is not replayed at all: see [`WindowState::draw`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtentGate {
    /// The device's `max_texture_dimension_2d`.
    max_side: u32,
    /// This example's own budget, in pixels.
    max_pixels: u64,
}

impl ExtentGate {
    /// A gate built from the device limits, capped by [`MAX_SURFACE_PIXELS`].
    pub fn new(limits: &wgpu::Limits) -> Self {
        Self {
            max_side: limits.max_texture_dimension_2d,
            max_pixels: MAX_SURFACE_PIXELS,
        }
    }

    /// The gate for an initialized device.
    fn for_device(device: &wgpu::Device) -> Self {
        Self::new(&device.limits())
    }

    /// The widest extent the device accepts, in pixels.
    pub fn max_side(&self) -> u32 {
        self.max_side
    }

    /// `Ok` when `width`x`height` may be configured, otherwise the limit it hit.
    pub fn check(&self, width: u32, height: u32) -> std::result::Result<(), ExtentRejection> {
        if width == 0 || height == 0 {
            return Err(ExtentRejection::Empty);
        }
        if width > self.max_side {
            return Err(ExtentRejection::TooWide {
                width,
                max: self.max_side,
            });
        }
        if height > self.max_side {
            return Err(ExtentRejection::TooTall {
                height,
                max: self.max_side,
            });
        }
        let pixels = u64::from(width) * u64::from(height);
        if pixels > self.max_pixels {
            return Err(ExtentRejection::TooManyPixels {
                pixels,
                budget: self.max_pixels,
            });
        }
        Ok(())
    }

    /// What a resize to `requested` does to the currently configured `current`.
    pub fn resize(&self, current: (u32, u32), requested: (u32, u32)) -> ResizeDecision {
        match self.check(requested.0, requested.1) {
            Err(why) => ResizeDecision::Refuse(why),
            Ok(()) if requested == current => ResizeDecision::Unchanged,
            Ok(()) => ResizeDecision::Accept {
                width: requested.0,
                height: requested.1,
            },
        }
    }

    /// The extent a requested `--size` names, or why it cannot be drawn.
    ///
    /// Checked before the window is configured, so a run that asked for an extent
    /// the device cannot draw fails with the limit and the way out instead of
    /// playing at whatever size the compositor clamped the window to.
    pub fn requested(&self, size: (u32, u32)) -> Result<(u32, u32)> {
        match self.check(size.0, size.1) {
            Ok(()) => Ok(size),
            Err(why) => anyhow::bail!(
                "--size {}x{} cannot be used: {}; pass a smaller --size WxH",
                size.0,
                size.1,
                why.describe()
            ),
        }
    }

    /// The extent the window's surface starts at, or why it cannot start.
    ///
    /// A window that reports no size yet is configured at 1x1 rather than
    /// skipped; anything past a limit is an error naming the limit.
    pub fn initial(&self, size: (u32, u32)) -> Result<(u32, u32)> {
        let (width, height) = (size.0.max(1), size.1.max(1));
        match self.check(width, height) {
            Ok(()) => Ok((width, height)),
            Err(why) => anyhow::bail!(
                "the window is {width}x{height}, which cannot be configured: {}; a smaller window is \
                 drawn again",
                why.describe()
            ),
        }
    }
}

/// What a `--frames` run does after a redraw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameLimit {
    /// No cap (an interactive run), or the cap is not reached yet.
    Running,
    /// The cap is reached and frames reached the screen: a clean stop.
    Reached,
    /// The cap is reached with nothing ever presented: fail closed.
    ReachedWithoutFrame,
}

/// Whether a `--frames` run may keep going, stop, or has to stop as a failure.
///
/// `0` is an interactive run with no cap. A capped run that never presented a
/// frame — an occluded window, or a session with no desktop — is a failure, not a
/// quiet success: the redraw cap exists so such a run terminates, not so it can
/// pass for a run that drew something.
pub fn frame_limit(frames: u32, ticks: u32, presented: u32) -> FrameLimit {
    if frames == 0 || ticks < frames {
        FrameLimit::Running
    } else if presented == 0 {
        FrameLimit::ReachedWithoutFrame
    } else {
        FrameLimit::Reached
    }
}

/// Opens the window and plays until it is closed (or `--frames` frames ran).
fn run_window(options: Options) -> Result<()> {
    let play = Play::new()?;
    let event_loop = EventLoop::new().context("creating the event loop")?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let instance = render::create_instance();
    let mut app = App {
        options,
        play,
        instance,
        state: None,
        cursor: None,
        last_frame: Instant::now(),
        ticks: 0,
        presented: 0,
        last_status: None,
        title: Title::default(),
        failure: None,
    };
    event_loop
        .run_app(&mut app)
        .context("running the event loop")?;
    // A window or draw failure ends the loop through `event_loop.exit`, which
    // reports success; the failure the run recorded decides the exit status.
    match app.failure.take() {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Everything that only exists while the window does.
struct WindowState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    /// The extent gate every `configure` of this surface goes through.
    gate: ExtentGate,
    /// The last resize this window refused, so a drag past a limit explains
    /// itself once instead of on every resize event.
    refused: Option<(u32, u32)>,
    gpu: Gpu,
    renderer: Renderer,
    /// The mesh key the renderer currently holds.
    uploaded: Option<MeshKey>,
}

impl WindowState {
    fn new(
        instance: &wgpu::Instance,
        window: Arc<Window>,
        play: &Play,
        requested: (u32, u32),
    ) -> Result<Self> {
        let surface = instance
            .create_surface(window.clone())
            .context("creating the window surface")?;
        let gpu = pollster::block_on(Gpu::init(instance, Some(&surface)))?;
        let capabilities = surface.get_capabilities(&gpu.adapter);
        let format = preferred_format(&capabilities);
        // The starting extent is gated before the first `configure`: a window
        // that cannot be drawn at the size it was asked for fails here, with the
        // limit and the way out, instead of panicking inside wgpu.
        let gate = ExtentGate::for_device(&gpu.device);
        gate.requested(requested)?;
        let size = window.inner_size();
        let (width, height) = gate.initial((size.width, size.height))?;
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
        let aspect = config.width as f32 / config.height.max(1) as f32;
        let renderer = Renderer::new(
            &gpu,
            format,
            &play.draw_mesh(),
            play.camera().view_proj(aspect),
        );
        Ok(Self {
            window,
            surface,
            config,
            gate,
            refused: None,
            gpu,
            renderer,
            uploaded: Some(play.mesh_key()),
        })
    }

    /// Applies a resize only when the gate accepts it.
    ///
    /// A refused resize leaves `config` — and therefore the surface and the
    /// replay after a stale surface — at the last accepted extent, and a later
    /// resize that fits reconfigures and recovers. Returns whether the surface
    /// was reconfigured.
    fn resize(&mut self, size: PhysicalSize<u32>) -> bool {
        let current = (self.config.width, self.config.height);
        match self.gate.resize(current, (size.width, size.height)) {
            ResizeDecision::Accept { width, height } => {
                self.config.width = width;
                self.config.height = height;
                self.surface.configure(&self.gpu.device, &self.config);
                self.refused = None;
                true
            }
            ResizeDecision::Unchanged => false,
            ResizeDecision::Refuse(why) => {
                let requested = (size.width, size.height);
                if self.refused != Some(requested) {
                    self.refused = Some(requested);
                    eprintln!(
                        "hill: keeping the {}x{} surface: {}; it is drawn again once the window \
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

    /// Draws one frame. An occluded or stale surface is a skip, not an error.
    ///
    /// `Outdated` replays `config`, which only ever holds an extent the
    /// [`ExtentGate`] accepted, so a stale surface cannot resurrect a refused
    /// size. `Lost` is terminal instead: wgpu 30 wants a new surface created over
    /// the window before anything can be drawn into it, and reconfiguring the old
    /// one would turn a lost surface into a loop of failed draws.
    fn draw(&mut self) -> Result<bool> {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated => {
                replayable(&self.gate, self.config.width, self.config.height)?;
                self.surface.configure(&self.gpu.device, &self.config);
                println!("hill: outdated surface reconfigured");
                return Ok(false);
            }
            wgpu::CurrentSurfaceTexture::Lost => return Err(lost_surface_error()),
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(false);
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                anyhow::bail!("surface validation error while acquiring a texture");
            }
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("hill-encoder"),
            });
        self.renderer.draw(
            &self.gpu,
            &mut encoder,
            &view,
            self.config.width,
            self.config.height,
        );
        self.gpu.queue.submit(Some(encoder.finish()));
        self.gpu.queue.present(frame);
        Ok(true)
    }
}

struct App {
    options: Options,
    play: Play,
    instance: wgpu::Instance,
    state: Option<WindowState>,
    /// Last cursor position, so a button press can start a drag there.
    cursor: Option<(f64, f64)>,
    last_frame: Instant,
    /// Redraws handled, whether or not a frame could be presented.
    ticks: u32,
    presented: u32,
    /// The last edit outcome, kept because the title bar is updated from it long
    /// after [`Play::take_status`] consumed it.
    last_status: Option<EditStatus>,
    /// What the title bar shows, so it is only rewritten when it changes.
    title: Title,
    /// The first failure that ended the run.
    ///
    /// The event loop stops by exiting, which reports success, so the failure is
    /// kept here and returned by [`run_window`] once the loop has returned.
    failure: Option<anyhow::Error>,
}

impl App {
    /// Advances the session, coalesces at most one mesh upload, and draws.
    ///
    /// Any failure — a surface validation error, a draw that cannot complete, a
    /// capped run that presented nothing — ends the run through [`App::fail`], so
    /// the process exits nonzero rather than reporting success.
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

    /// One redraw: advance, upload at most once, draw, and decide whether to run on.
    fn step(&mut self) -> Result<Step> {
        // A redraw before the window exists yet does nothing, but it must not end
        // the run: `resumed` is what creates the window.
        if self.state.is_none() {
            return Ok(Step::Continue);
        }
        let frames = self.options.frames;
        if frames > 0 && self.ticks >= frames {
            return Ok(Step::Stop);
        }
        self.ticks += 1;

        let now = Instant::now();
        let delta = now.duration_since(self.last_frame).as_secs_f32();
        self.last_frame = now;
        self.play.advance(delta);
        take_status(&mut self.play, &mut self.last_status);
        {
            let state = self.state.as_ref().expect("checked above");
            publish_title(
                &mut self.title,
                state,
                &self.play,
                self.last_status.as_ref(),
            );
        }

        let state = self.state.as_mut().expect("checked above");
        // One upload per committed revision or highlight change; a still frame
        // re-uses the buffers it already has.
        let key = self.play.mesh_key();
        if state.uploaded != Some(key) {
            state.renderer.set_mesh(&state.gpu, &self.play.draw_mesh());
            state.uploaded = Some(key);
        }
        let aspect = state.config.width as f32 / state.config.height.max(1) as f32;
        state
            .renderer
            .set_view_proj(&state.gpu.queue, self.play.camera().view_proj(aspect));

        if state.draw().context("drawing a frame")? {
            self.presented += 1;
        }

        match frame_limit(frames, self.ticks, self.presented) {
            FrameLimit::Running => {
                state.window.request_redraw();
                Ok(Step::Continue)
            }
            FrameLimit::Reached => {
                println!(
                    "hill: {} redraw(s), {} frame(s) presented at {}x{} on {} ({:?})",
                    self.ticks,
                    self.presented,
                    state.config.width,
                    state.config.height,
                    state.gpu.adapter_info.name,
                    state.gpu.adapter_info.backend
                );
                Ok(Step::Stop)
            }
            FrameLimit::ReachedWithoutFrame => {
                println!(
                    "hill: {} redraw(s), 0 frame(s) presented at {}x{} on {} ({:?})",
                    self.ticks,
                    state.config.width,
                    state.config.height,
                    state.gpu.adapter_info.name,
                    state.gpu.adapter_info.backend
                );
                anyhow::bail!(
                    "--frames {frames} handled {} redraw(s) but presented no frame: the window \
                     is occluded or this session has no desktop; pass --out PATH for the \
                     authoritative offscreen capture, or drop --frames for an interactive run",
                    self.ticks
                )
            }
        }
    }
}

/// Prints the recorded outcome and keeps it for the window title, if there was one.
fn take_status(play: &mut Play, last: &mut Option<EditStatus>) {
    if let Some(status) = play.take_status() {
        println!("hill: {}", status.describe(play.hill().solid_count()));
        *last = Some(status);
    }
}

/// Puts the held block and the last result in the window title.
///
/// The window is only touched when that text changed, so a still frame makes no
/// window call. The printed line is what an occluded or desktopless run can be
/// checked against, since its title bar cannot be seen.
fn publish_title(title: &mut Title, state: &WindowState, play: &Play, last: Option<&EditStatus>) {
    let text = Title::text(play.hill().pending(), last, play.hill().solid_count());
    if let Some(text) = title.update(text) {
        state.window.set_title(&text);
        println!("hill: title: {text}");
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

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        let attributes = Window::default_attributes()
            .with_title("Lithicraft editable hill")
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
        let created = WindowState::new(
            &self.instance,
            window.clone(),
            &self.play,
            self.options.size,
        );
        match created {
            Ok(state) => {
                println!(
                    "hill: {}x{} surface on {} ({:?})",
                    state.config.width,
                    state.config.height,
                    state.gpu.adapter_info.name,
                    state.gpu.adapter_info.backend
                );
                println!(
                    "hill: standing at {:?} beside the marker {:?}; R removes, P places, U undoes, T \
                     respawns",
                    self.play.feet(),
                    self.play.marker()
                );
                self.state = Some(state);
                self.last_frame = Instant::now();
                // The title bar carries the held block and the last result from
                // the first frame on, before any redraw can present.
                if let Some(state) = self.state.as_ref() {
                    publish_title(
                        &mut self.title,
                        state,
                        &self.play,
                        self.last_status.as_ref(),
                    );
                }
                window.request_redraw();
            }
            Err(error) => {
                self.fail(event_loop, error.context("initializing the hill window"));
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            // A resize the gate refuses leaves the surface at its last accepted
            // extent and is not retried; a resize that fits reconfigures here.
            WindowEvent::Resized(size) => {
                if state.resize(size) {
                    state.window.request_redraw();
                }
            }
            WindowEvent::Focused(false) => {
                // No key is held and no drag survives the window losing focus.
                self.play.lose_focus();
            }
            WindowEvent::CursorLeft { .. } => self.play.drag_end(),
            WindowEvent::CursorMoved { position, .. } => {
                let (x, y) = (position.x, position.y);
                self.cursor = Some((x, y));
                self.play.drag_move(x, y);
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                if let Some((x, y)) = self.cursor {
                    self.play.drag_start(x, y);
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => self.play.drag_end(),
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed
                    && event.logical_key == Key::Named(NamedKey::Escape)
                {
                    event_loop.exit();
                    return;
                }
                if let Some(action) = action_for(&event.logical_key) {
                    let pressed = event.state == ElementState::Pressed;
                    self.play.on_key(action, pressed);
                    take_status(&mut self.play, &mut self.last_status);
                    publish_title(
                        &mut self.title,
                        state,
                        &self.play,
                        self.last_status.as_ref(),
                    );
                }
                state.window.request_redraw();
            }
            WindowEvent::RedrawRequested => self.frame(event_loop),
            _ => {}
        }
    }

    /// A `--frames` run drives its own frames here, so it terminates even when
    /// the compositor never asks for a redraw (an occluded or headless session).
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.failure.is_some() {
            return;
        }
        if self.options.frames > 0 && self.ticks < self.options.frames {
            self.frame(event_loop);
        }
    }
}

/// Why a lost surface ends the run.
///
/// A reconfigure cannot repair it: wgpu 30 answers `Lost` by asking for a new
/// surface created from the window, and this example does not recreate one. The
/// message says so instead of leaving a loop of failed draws behind.
fn lost_surface_error() -> anyhow::Error {
    anyhow::anyhow!(
        "the hill window surface was lost; wgpu 30 needs a new surface created from the window \
         before it can be drawn into again, which this example does not do — close the window and \
         start the example again."
    )
}

/// Whether an `Outdated` surface may be reconfigured at its current extent.
///
/// Fail closed: `config` is only ever an extent the gate accepted, so this cannot
/// configure past a limit, and a config that somehow could not be replayed is an
/// error rather than a silent reconfigure.
fn replayable(gate: &ExtentGate, width: u32, height: u32) -> Result<()> {
    gate.check(width, height).map_err(|why| {
        anyhow::anyhow!(
            "the surface is configured at {width}x{height}, which cannot be replayed: {}",
            why.describe()
        )
    })
}

/// Picks an sRGB surface format when one is available, the same choice the
/// other windows make, so the window and the PNGs use one colour space.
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
    use crate::voxel_fixture::AIR;

    /// The bundled hill as a session, or a failure with the reason.
    fn play() -> Play {
        Play::new().expect("the bundled hill is playable")
    }

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1.0e-4,
            "expected {expected}, got {actual}"
        );
    }
    /// What [`App::publish_title`] would hand the window for this state.
    fn publish(title: &mut Title, play: &Play, last: Option<&EditStatus>) -> Option<String> {
        title.update(Title::text(
            play.hill().pending(),
            last,
            play.hill().solid_count(),
        ))
    }

    /// Whether two colours are the same hue, ignoring the renderer's shading.
    fn same_hue(actual: [f32; 4], expected: [f32; 4]) -> bool {
        let scale = actual[0] / expected[0];
        scale > 0.0
            && (0..4).all(|channel| (actual[channel] - expected[channel] * scale).abs() < 1.0e-4)
    }

    fn gpu_required() -> bool {
        matches!(std::env::var("LITHICRAFT_REQUIRE_GPU").as_deref(), Ok("1"))
    }

    #[test]
    fn the_initial_pose_is_supported_and_grounded_beside_the_marker() {
        let play = play();
        let (feet, view) = play.start_pose();
        let marker = play.marker();
        let grid = play.hill().grid();

        assert!(
            fits(grid, feet, PLAYER),
            "the player box has to fit at {feet:?}"
        );
        assert!(
            grounded(grid, feet, PLAYER),
            "{feet:?} has to stand on a cell"
        );
        assert_eq!(play.feet(), feet);
        assert_eq!(play.view(), view);
        assert_eq!(play.eye(), feet + Vec3::Y * EYE_HEIGHT);

        // Adjacent to the marker and level with it, not on top of it.
        let centre = Vec3::new(
            marker[0] as f32 + 0.5,
            marker[1] as f32 + 0.5,
            marker[2] as f32 + 0.5,
        );
        assert_close(feet.y, marker[1] as f32);
        let flat = Vec3::new(centre.x - feet.x, 0.0, centre.z - feet.z).length();
        assert!(
            (1.0..1.5).contains(&flat),
            "the start pose is one cell from the marker, got {flat}"
        );

        // The view really does point at the marker's centre.
        let aim = (centre - play.eye()).normalize();
        assert!(
            view.forward().dot(aim) > 0.999,
            "the start view has to look at the marker: {}",
            view.forward().dot(aim)
        );
    }

    #[test]
    fn the_first_remove_key_empties_the_marker_cell() {
        let mut play = play();
        let marker = play.marker();
        let hit = play
            .hill()
            .pick_from(play.eye(), play.view().forward())
            .expect("a usable ray")
            .expect("the marker is in reach");
        assert_eq!(
            hit.cell,
            [marker[0] as i32, marker[1] as i32, marker[2] as i32]
        );
        assert!(hit.face.is_some(), "the ray enters the cell through a face");
        assert!(hit.distance > 0.0 && hit.distance <= REACH);

        assert_eq!(play.hill().solid_count(), 948);
        play.on_key(Action::Remove, true);
        assert_eq!(play.hill().solid_count(), 947);
        assert_eq!(
            play.hill().pending().map(|pending| pending.cell),
            Some(marker)
        );
        assert_eq!(
            play.take_status(),
            Some(EditStatus::Removed {
                cell: marker,
                index: 4
            })
        );
        // The emptied cell is authoritative for collision straight away.
        assert!(!play.hill().grid().is_solid(marker));
    }

    #[test]
    fn the_draw_mesh_is_the_committed_terrain_plus_one_highlighted_face() {
        let play = play();
        let base = play.terrain_mesh();
        let target = play
            .highlight()
            .expect("the start aim highlights the marker");
        let marker = play.marker();
        assert_eq!(
            target.cell,
            [marker[0] as i32, marker[1] as i32, marker[2] as i32]
        );

        let draw = play.draw_mesh();
        assert_eq!(draw.vertices.len(), base.vertices.len() + 4);
        assert_eq!(draw.indices.len(), base.indices.len() + 6);
        assert_eq!(draw.vertices[..base.vertices.len()], base.vertices[..]);
        assert_eq!(draw.indices[..base.indices.len()], base.indices[..]);

        // The appended indices are rebased past the terrain's own vertices.
        let first = base.vertices.len() as u32;
        assert!(
            draw.indices[base.indices.len()..]
                .iter()
                .all(|index| (first..first + 4).contains(index)),
            "the quad's indices have to be rebased onto the terrain's range"
        );

        // The quad carries the highlight colour, shaded, and lies on the face
        // plane pushed out along the face normal.
        let quad = &draw.vertices[base.vertices.len()..];
        assert!(
            quad.iter()
                .all(|vertex| same_hue(vertex.color, HIGHLIGHT_COLOR))
        );
        let [dx, dy, dz] = target.face.normal();
        let plane = [
            target.cell[0] as f32 + dx * (if dx > 0.0 { 1.0 } else { 0.0 }) + dx * HIGHLIGHT_OFFSET,
            target.cell[1] as f32 + dy * (if dy > 0.0 { 1.0 } else { 0.0 }) + dy * HIGHLIGHT_OFFSET,
            target.cell[2] as f32 + dz * (if dz > 0.0 { 1.0 } else { 0.0 }) + dz * HIGHLIGHT_OFFSET,
        ];
        let axis = if dx != 0.0 {
            0
        } else if dy != 0.0 {
            1
        } else {
            2
        };
        for vertex in quad {
            assert_close(vertex.position[axis], plane[axis]);
        }
    }

    #[test]
    fn looking_at_the_sky_draws_the_bare_terrain() {
        let mut play = play();
        assert!(play.set_view(0.0, 1.4));
        assert!(play.highlight().is_none(), "nothing is in reach looking up");
        let draw = play.draw_mesh();
        let base = play.terrain_mesh();
        assert_eq!(draw.vertices, base.vertices);
        assert_eq!(draw.indices, base.indices);
    }

    #[test]
    fn an_undo_returns_the_draw_mesh_to_the_pristine_one() {
        let mut play = play();
        let pristine = play.draw_mesh();

        play.on_key(Action::Remove, true);
        let removed = play.draw_mesh();
        assert_ne!(removed.vertices.len(), pristine.vertices.len());
        assert_eq!(play.hill().solid_count(), 947);

        play.on_key(Action::Remove, false);
        play.on_key(Action::Undo, true);
        assert_eq!(
            play.take_status(),
            Some(EditStatus::Restored {
                cell: play.marker(),
                index: 4
            })
        );

        // Exactly the bytes the first frame had: the same terrain, the same
        // highlighted marker face.
        let undone = play.draw_mesh();
        assert_eq!(undone.vertices, pristine.vertices);
        assert_eq!(undone.indices, pristine.indices);
        assert_eq!(play.hill().solid_count(), 948);
        assert!(play.hill().pending().is_none());
    }

    #[test]
    fn the_mesh_key_moves_only_on_a_committed_edit_or_a_new_face() {
        let mut play = play();
        let start = play.mesh_key();
        assert_eq!(play.mesh_key(), start);

        // Standing still and settling under gravity changes no geometry.
        play.advance(0.05);
        assert_eq!(play.mesh_key(), start);

        play.on_key(Action::Remove, true);
        let removed = play.mesh_key();
        assert_ne!(removed, start, "a removal has to invalidate the upload");
        play.advance(0.05);
        assert_eq!(play.mesh_key(), removed);

        // The undo brings the world back to the very same geometry, but the
        // revision counter still moves: the renderer re-uploads and lands on
        // bytes identical to the first upload.
        play.on_key(Action::Remove, false);
        play.on_key(Action::Undo, true);
        let undone = play.mesh_key();
        assert_ne!(undone, removed);
        assert_eq!(undone.highlight, start.highlight);

        // The re-uploaded bytes are the terrain plus one face again, and the
        // terrain part is bit-identical to the pristine one.
        let terrain = play.terrain_mesh();
        let draw = play.draw_mesh();
        assert_eq!(
            draw.vertices[..terrain.vertices.len()],
            terrain.vertices[..]
        );
        assert_eq!(draw.indices[..terrain.indices.len()], terrain.indices[..]);
        assert_eq!(draw.vertices.len(), terrain.vertices.len() + 4);
    }

    #[test]
    fn a_held_key_acts_once_and_a_fresh_press_is_refused_while_pending() {
        let mut play = play();
        play.on_key(Action::Remove, true);
        let first = play.hill().pending();
        assert!(first.is_some());
        assert_eq!(play.hill().solid_count(), 947);
        // Reported once, when the press happened.
        assert!(matches!(
            play.take_status(),
            Some(EditStatus::Removed { .. })
        ));

        // An operating system repeat is another `pressed` with no release: it is
        // not a new press and does nothing at all.
        play.on_key(Action::Remove, true);
        assert_eq!(play.hill().pending(), first);
        assert_eq!(play.hill().solid_count(), 947);
        assert!(play.take_status().is_none(), "a repeat records no outcome");

        // A real release and press is a fresh attempt, which the core refuses.
        play.on_key(Action::Remove, false);
        play.on_key(Action::Remove, true);
        assert_eq!(
            play.take_status(),
            Some(EditStatus::Refused(EditError::AlreadyPending))
        );
        assert_eq!(play.hill().pending(), first);
        assert_eq!(play.hill().solid_count(), 947);
    }

    #[test]
    fn the_undo_is_refused_while_the_player_stands_in_the_cell() {
        let mut play = play();
        let marker = play.marker();
        play.on_key(Action::Remove, true);
        play.on_key(Action::Remove, false);

        // Standing in the emptied cell is a supported pose and it overlaps the
        // block the undo would write back.
        let inside = Vec3::new(
            marker[0] as f32 + 0.5,
            marker[1] as f32,
            marker[2] as f32 + 0.5,
        );
        assert!(fits(play.hill().grid(), inside, PLAYER));
        assert!(play.place(inside));
        assert!(play.is_grounded());

        play.on_key(Action::Undo, true);
        assert_eq!(
            play.take_status(),
            Some(EditStatus::Refused(EditError::PlayerOverlap))
        );
        assert_eq!(play.hill().solid_count(), 947);
        assert!(play.hill().pending().is_some());
        assert!(!play.hill().grid().is_solid(marker));

        // Move clear and the same pending undo goes through.
        play.on_key(Action::Undo, false);
        assert!(play.place(play.start_pose().0));
        play.on_key(Action::Undo, true);
        assert_eq!(
            play.take_status(),
            Some(EditStatus::Restored {
                cell: marker,
                index: 4
            })
        );
        assert_eq!(play.hill().solid_count(), 948);
        assert!(play.hill().grid().is_solid(marker));
    }

    #[test]
    fn the_place_key_moves_the_held_block_to_the_aimed_face() {
        let mut play = play();
        let marker = play.marker();
        let target = [marker[0] + 1, marker[1], marker[2]];

        // Nothing is held yet: P refuses and says why.
        play.on_key(Action::Place, true);
        assert_eq!(
            play.take_status(),
            Some(EditStatus::Refused(EditError::NothingPending))
        );
        play.on_key(Action::Place, false);
        assert_eq!(play.hill().solid_count(), 948);

        // R holds the marker's exact palette index.
        play.on_key(Action::Remove, true);
        play.on_key(Action::Remove, false);
        assert_eq!(
            play.take_status(),
            Some(EditStatus::Removed {
                cell: marker,
                index: 4,
            })
        );
        assert_eq!(play.hill().solid_count(), 947);

        // The start aim looks into the cell the removal emptied, so the entered
        // face is that cell's own floor: P puts the block back where it came from.
        play.on_key(Action::Place, true);
        assert_eq!(
            play.take_status(),
            Some(EditStatus::Placed {
                cell: marker,
                index: 4,
                from: marker,
            })
        );
        assert_eq!(play.hill().solid_count(), 948);
        assert_eq!(play.hill().index(marker), Some(4));
        assert!(play.hill().pending().is_none());

        // Remove it again, then aim at the top face of the platform cell one step
        // east: P puts the held block in the empty cell above it instead.
        play.on_key(Action::Place, false);
        play.on_key(Action::Remove, true);
        play.on_key(Action::Remove, false);
        assert_eq!(
            play.take_status(),
            Some(EditStatus::Removed {
                cell: marker,
                index: 4,
            })
        );
        let aim = Vec3::new(
            target[0] as f32 + 0.5,
            marker[1] as f32,
            target[2] as f32 + 0.5,
        );
        let view = look_towards(play.eye(), aim).expect("the aim is not degenerate");
        assert!(play.set_view(view.yaw(), view.pitch()));
        play.on_key(Action::Place, true);
        assert_eq!(
            play.take_status(),
            Some(EditStatus::Placed {
                cell: target,
                index: 4,
                from: marker,
            })
        );
        assert_eq!(play.hill().solid_count(), 948);
        assert_eq!(play.hill().index(target), Some(4));
        assert_eq!(
            play.hill().index(marker),
            Some(AIR),
            "the old cell stays empty"
        );
        assert!(
            play.hill().pending().is_none(),
            "the placement uses the held block up"
        );

        // A placement is final: a repeat is not a new press, and neither a fresh
        // press nor the undo puts the block back — there is no undo stack.
        play.on_key(Action::Place, true);
        assert!(play.take_status().is_none(), "a repeat records no outcome");
        play.on_key(Action::Place, false);
        play.on_key(Action::Place, true);
        assert_eq!(
            play.take_status(),
            Some(EditStatus::Refused(EditError::NothingPending))
        );
        play.on_key(Action::Place, false);
        play.on_key(Action::Undo, true);
        assert_eq!(
            play.take_status(),
            Some(EditStatus::Refused(EditError::NothingPending))
        );
        assert_eq!(play.hill().solid_count(), 948);
        assert_eq!(play.hill().index(marker), Some(AIR));
        assert_eq!(play.hill().index(target), Some(4));

        // The renderer follows the committed revision: the terrain holds the moved
        // block and the draw mesh is that terrain plus one highlighted face.
        let terrain = play.terrain_mesh();
        let draw = play.draw_mesh();
        assert_eq!(draw.vertices.len(), terrain.vertices.len() + 4);
        assert_eq!(
            draw.vertices[..terrain.vertices.len()],
            terrain.vertices[..]
        );
        assert_eq!(draw.indices[..terrain.indices.len()], terrain.indices[..]);

        // The same presses replay to the same pose, count and geometry.
        // `self::play()` because the local session above shadows the helper.
        fn moved() -> Play {
            let mut play = self::play();
            play.on_key(Action::Remove, true);
            play.on_key(Action::Remove, false);
            let marker = play.marker();
            let aim = Vec3::new(
                marker[0] as f32 + 1.5,
                marker[1] as f32,
                marker[2] as f32 + 0.5,
            );
            let view = look_towards(play.eye(), aim).expect("the aim is not degenerate");
            assert!(play.set_view(view.yaw(), view.pitch()));
            play.on_key(Action::Place, true);
            play
        }
        let first = moved();
        let second = moved();
        assert_eq!(first.feet(), second.feet());
        assert_eq!(first.view(), second.view());
        assert_eq!(first.hill().solid_count(), second.hill().solid_count());
        assert_eq!(first.hill().index(target), second.hill().index(target));
        assert_eq!(
            first.terrain_mesh().vertices,
            second.terrain_mesh().vertices
        );
        assert_eq!(first.terrain_mesh().indices, second.terrain_mesh().indices);
    }

    #[test]
    fn a_place_needs_a_held_block_and_a_cell_the_player_is_not_in() {
        let mut play = play();
        let marker = play.marker();
        play.on_key(Action::Remove, true);
        play.on_key(Action::Remove, false);
        assert_eq!(play.hill().solid_count(), 947);

        // Looking at the sky picks nothing to place against.
        assert!(play.set_view(0.0, 1.4));
        play.on_key(Action::Place, true);
        play.on_key(Action::Place, false);
        assert_eq!(
            play.take_status(),
            Some(EditStatus::Refused(EditError::Miss))
        );

        // Straight down is the cell under your own feet: the block would be inside
        // the player box, so nothing is written and the block stays held.
        assert!(play.set_view(0.0, -1.5));
        play.on_key(Action::Place, true);
        play.on_key(Action::Place, false);
        assert_eq!(
            play.take_status(),
            Some(EditStatus::Refused(EditError::PlayerOverlap))
        );
        assert_eq!(play.hill().solid_count(), 947);
        assert_eq!(
            play.hill().pending().map(|pending| pending.cell),
            Some(marker),
            "the refused placements changed nothing"
        );

        // One cell further out the very same press lands, and the marker cell is
        // left empty.
        let ahead = Vec3::new(play.feet().x, marker[1] as f32, play.feet().z - 1.0);
        let view = look_towards(play.eye(), ahead).expect("the aim is not degenerate");
        assert!(play.set_view(view.yaw(), view.pitch()));
        let placed = [marker[0] - 1, marker[1], marker[2] - 1];
        play.on_key(Action::Place, true);
        assert_eq!(
            play.take_status(),
            Some(EditStatus::Placed {
                cell: placed,
                index: 4,
                from: marker,
            })
        );
        assert_eq!(play.hill().index(placed), Some(4));
        assert_eq!(play.hill().index(marker), Some(AIR));
        assert_eq!(play.hill().solid_count(), 948);
    }

    #[test]
    fn the_title_bar_says_what_is_held_and_what_last_happened() {
        let mut play = play();
        let mut title = Title::default();

        // Before anything happens the title says so, and it is set once.
        let first = publish(&mut title, &play, None).expect("the first title is new");
        assert!(first.contains("nothing held"), "{first}");
        assert!(first.contains("last: no action yet"), "{first}");
        assert!(first.contains("948 solid cells"), "{first}");
        assert!(
            publish(&mut title, &play, None).is_none(),
            "the same text is never given to the window twice"
        );

        // R records what it took, and the title names the cell and index.
        play.on_key(Action::Remove, true);
        let removed = play.take_status().expect("R records its outcome");
        let holding = publish(&mut title, &play, Some(&removed)).expect("holding is a change");
        assert!(
            holding.contains("holding palette index 4 from [8, 6, 8]"),
            "{holding}"
        );
        assert!(
            holding.contains("last: removed palette index 4 from [8, 6, 8]"),
            "{holding}"
        );
        assert!(holding.contains("947 solid cells"), "{holding}");

        // A refused press keeps the held block visible and carries the reason.
        play.on_key(Action::Remove, false);
        play.on_key(Action::Remove, true);
        let refused = play.take_status().expect("a fresh R is refused");
        let shown = publish(&mut title, &play, Some(&refused)).expect("a refusal is a change");
        assert!(
            shown.contains("holding palette index 4 from [8, 6, 8]"),
            "{shown}"
        );
        assert!(shown.contains("last: refused: "), "{shown}");
        assert!(
            shown.contains(&EditError::AlreadyPending.to_string()),
            "{shown}"
        );

        // P uses the block up: the title goes back to nothing held, and names
        // where it went.
        play.on_key(Action::Remove, false);
        play.on_key(Action::Place, true);
        let placed = play.take_status().expect("P records its outcome");
        let settled = publish(&mut title, &play, Some(&placed)).expect("placing is a change");
        assert!(settled.contains("nothing held"), "{settled}");
        assert!(
            settled.contains("last: placed palette index 4 at [8, 6, 8]"),
            "{settled}"
        );
        assert!(settled.contains("948 solid cells"), "{settled}");
    }

    #[test]
    fn a_key_repeat_does_not_retitle_the_window() {
        let mut play = play();
        let mut title = Title::default();
        let mut last: Option<EditStatus> = None;
        assert!(publish(&mut title, &play, last.as_ref()).is_some());

        play.on_key(Action::Remove, true);
        last = play.take_status();
        assert!(publish(&mut title, &play, last.as_ref()).is_some());
        assert!(
            publish(&mut title, &play, last.as_ref()).is_none(),
            "a still frame leaves the title alone"
        );

        // The OS repeat of a held key is not a press: no outcome is recorded, so
        // there is nothing new to show.
        play.on_key(Action::Remove, true);
        assert!(play.take_status().is_none(), "a repeat records nothing");
        assert!(
            publish(&mut title, &play, last.as_ref()).is_none(),
            "a key repeat must not rewrite the title"
        );

        // A fresh press (release, then press) is refused, and that is a change.
        play.on_key(Action::Remove, false);
        play.on_key(Action::Remove, true);
        last = play.take_status();
        assert!(last.is_some(), "a fresh press records its refusal");
        assert!(
            publish(&mut title, &play, last.as_ref()).is_some(),
            "a new outcome retitles the window once"
        );
        assert!(publish(&mut title, &play, last.as_ref()).is_none());
    }

    #[test]
    fn every_outcome_has_a_short_single_line_headline() {
        assert_eq!(
            EditStatus::Removed {
                cell: [1, 2, 3],
                index: 4
            }
            .headline(),
            "removed palette index 4 from [1, 2, 3]"
        );
        assert_eq!(
            EditStatus::Placed {
                cell: [1, 2, 3],
                index: 4,
                from: [0, 0, 0]
            }
            .headline(),
            "placed palette index 4 at [1, 2, 3]"
        );
        assert_eq!(
            EditStatus::Restored {
                cell: [1, 2, 3],
                index: 4
            }
            .headline(),
            "restored palette index 4 at [1, 2, 3]"
        );
        assert_eq!(
            EditStatus::Respawned {
                feet: Vec3::new(7.5, 6.0, 7.5)
            }
            .headline(),
            "respawned at (7.5, 6.0, 7.5)"
        );

        // Every refusal names its own reason, and every headline is one bounded
        // line so a title bar cannot be filled with a paragraph.
        for error in [
            EditError::NothingPending,
            EditError::Miss,
            EditError::NoFace,
            EditError::OutsideWorld,
            EditError::Occupied,
            EditError::PlayerOverlap,
        ] {
            let line = EditStatus::Refused(error).headline();
            assert!(line.contains(&error.to_string()), "{line}");
            assert!(!line.contains('\n'), "{line}");
            assert!(line.len() < 120, "{line}");
        }
        let title = Title::text(
            Some(PendingRemoval {
                cell: [8, 6, 8],
                index: 4,
            }),
            Some(&EditStatus::Refused(EditError::Miss)),
            947,
        );
        assert!(!title.contains('\n'));
        assert!(title.len() < 200, "{title}");
    }

    #[test]
    fn focus_loss_drops_every_held_key_and_the_drag() {
        let mut play = play();
        play.on_key(Action::Forward, true);
        play.on_key(Action::LookLeft, true);
        play.drag_start(10.0, 10.0);
        play.drag_move(60.0, 10.0);
        let turned = play.view();
        assert_ne!(turned, play.start_pose().1);

        play.lose_focus();
        assert!(!play.is_held(Action::Forward));
        assert!(!play.is_held(Action::LookLeft));

        let feet = play.feet();
        play.advance(0.1);
        assert!(
            (play.feet() - feet).length() < 1.0e-4,
            "a released walk cannot move the player: {:?} -> {:?}",
            feet,
            play.feet()
        );
        assert_eq!(play.view(), turned, "a released look key cannot turn");

        // Cursor motion without a button turns nothing.
        play.drag_move(400.0, 300.0);
        assert_eq!(play.view(), turned);
        play.drag_start(400.0, 300.0);
        play.drag_move(500.0, 300.0);
        assert_ne!(play.view(), turned, "a fresh drag turns the view again");
    }

    #[test]
    fn the_player_walks_into_the_marker_then_through_the_emptied_cell() {
        let mut play = play();
        let marker = play.marker();
        let start = play.feet();
        let centre = Vec3::new(
            marker[0] as f32 + 0.5,
            marker[1] as f32 + 0.5,
            marker[2] as f32 + 0.5,
        );
        let aim = Vec3::new(centre.x - start.x, 0.0, centre.z - start.z).normalize();
        assert!(
            play.view().flat_forward().dot(aim) > 0.999,
            "the start view faces the marker, so forward is the way in"
        );

        play.on_key(Action::Forward, true);
        for _ in 0..6 {
            play.advance(0.1);
        }
        let blocked = (play.feet() - start).dot(aim);
        assert!(
            blocked < 0.5,
            "the marker has to stop the walk short, it reached {blocked}"
        );
        assert!(play.is_grounded());

        play.on_key(Action::Remove, true);
        play.on_key(Action::Remove, false);
        assert_eq!(play.hill().solid_count(), 947);

        let resumed = play.feet();
        for _ in 0..6 {
            play.advance(0.1);
        }
        let through = (play.feet() - resumed).dot(aim);
        assert!(
            through > 1.0,
            "the emptied cell has to let the walk through, it covered {through}"
        );
        assert!(play.is_grounded());
        assert!(
            (play.feet() - start).dot(aim) > 1.2,
            "the player ends up past the cell the marker was in"
        );
    }

    #[test]
    fn a_fall_lands_and_a_fall_out_of_the_world_respawns_supported() {
        let mut play = play();
        let ground = play.feet();
        assert!(play.place(ground + Vec3::Y * 3.0));
        for _ in 0..80 {
            play.advance(0.05);
        }
        assert!(play.is_grounded(), "the fall has to end on a cell");
        assert_close(play.feet().y, ground.y);
        assert_close(play.feet().x, ground.x);
        assert_close(play.feet().z, ground.z);

        // Past the world: the session puts the player on the hill's own spawn.
        assert!(play.place(Vec3::new(ground.x, -10.0, ground.z)));
        play.advance(0.05);
        assert_eq!(play.feet(), play.hill().respawn());
        assert!(matches!(
            play.take_status(),
            Some(EditStatus::Respawned { .. })
        ));
        assert!(play.is_grounded());
        assert!(fits(play.hill().grid(), play.feet(), PLAYER));
    }

    #[test]
    fn a_scripted_session_replays_to_the_same_pose_and_mesh() {
        fn script() -> (
            Vec3,
            ViewAngles,
            usize,
            Option<MeshKey>,
            Vec<[f32; 3]>,
            Vec<u32>,
        ) {
            let mut play = play();
            play.on_key(Action::Remove, true);
            play.on_key(Action::Remove, false);
            play.on_key(Action::Forward, true);
            for _ in 0..5 {
                play.advance(0.1);
            }
            play.on_key(Action::Forward, false);
            play.on_key(Action::LookRight, true);
            play.advance(0.1);
            play.on_key(Action::LookRight, false);
            play.on_key(Action::Undo, true);
            let mesh = play.draw_mesh();
            (
                play.feet(),
                play.view(),
                play.hill().solid_count(),
                play.hill().pending().map(|_| play.mesh_key()),
                mesh.vertices.iter().map(|vertex| vertex.position).collect(),
                mesh.indices,
            )
        }

        let first = script();
        let second = script();
        assert_eq!(first, second, "the same input has to replay identically");
        assert_eq!(first.2, 948, "the script ends with the marker restored");
        assert!(first.3.is_none(), "the script ends with nothing pending");
        assert!(!first.4.is_empty());
    }

    /// A gate whose device texture limit is `max_side`, at the example's budget.
    fn gate(max_side: u32) -> ExtentGate {
        ExtentGate::new(&wgpu::Limits {
            max_texture_dimension_2d: max_side,
            ..wgpu::Limits::default()
        })
    }

    #[test]
    fn the_extent_gate_accepts_a_normal_window_and_rejects_zeros() {
        let gate = gate(8192);
        assert_eq!(gate.max_side(), 8192);
        assert_eq!(gate.check(960, 540), Ok(()));
        assert_eq!(gate.check(1, 1), Ok(()));
        assert_eq!(gate.check(0, 540), Err(ExtentRejection::Empty));
        assert_eq!(gate.check(960, 0), Err(ExtentRejection::Empty));
    }

    #[test]
    fn the_extent_gate_names_the_device_limit_it_hits() {
        let gate = gate(512);
        assert_eq!(
            gate.check(513, 100),
            Err(ExtentRejection::TooWide {
                width: 513,
                max: 512
            })
        );
        assert_eq!(
            gate.check(100, 513),
            Err(ExtentRejection::TooTall {
                height: 513,
                max: 512
            })
        );
        assert_eq!(gate.check(512, 512), Ok(()), "the limit itself is allowed");

        let why = ExtentRejection::TooWide {
            width: 900,
            max: 512,
        }
        .describe();
        assert!(why.contains("900") && why.contains("512"), "{why}");
    }

    #[test]
    fn the_extent_gate_keeps_the_pixel_budget_under_the_device_limit() {
        // The budget has to bind below a default 8192-square texture limit, or
        // the device limit alone would be the only thing checked.
        assert!(
            MAX_SURFACE_PIXELS < 8192 * 8192,
            "the surface budget has to be tighter than a 8192x8192 extent"
        );

        let gate = gate(16384);
        // A 6K panel fits; 8K is past the example's own budget.
        assert_eq!(gate.check(6016, 3384), Ok(()));
        let refused = gate.check(7680, 4320).expect_err("8K is past the budget");
        assert_eq!(
            refused,
            ExtentRejection::TooManyPixels {
                pixels: 7680u64 * 4320,
                budget: MAX_SURFACE_PIXELS
            }
        );
        assert!(refused.describe().contains(&MAX_SURFACE_PIXELS.to_string()));
        // The budget is a pixel count, not a side, so a long thin strip fits.
        assert_eq!(gate.check(16384, 1), Ok(()));
    }

    #[test]
    fn a_refused_resize_keeps_the_last_accepted_extent_and_a_valid_one_recovers() {
        let gate = gate(512);
        // The surface starts at an extent the device accepted.
        let mut current = (512u32, 512u32);
        assert_eq!(gate.check(current.0, current.1), Ok(()));
        assert_eq!(gate.resize(current, current), ResizeDecision::Unchanged);

        let requests = [
            (900, 400),
            (400, 900),
            (0, 0),
            (1024, 768),
            (300, 200),
            (700, 700),
            (64, 64),
        ];
        let mut accepted = vec![current];
        for requested in requests {
            match gate.resize(current, requested) {
                ResizeDecision::Accept { width, height } => {
                    assert_eq!(
                        (width, height),
                        requested,
                        "an accept is the request itself"
                    );
                    current = (width, height);
                    accepted.push(current);
                }
                ResizeDecision::Unchanged => assert_eq!(requested, current),
                ResizeDecision::Refuse(why) => {
                    assert_eq!(why, gate.check(requested.0, requested.1).unwrap_err());
                }
            }
            // The invariant that keeps an `Outdated` replay honest: whatever the
            // window would configure now is an extent the gate accepts.
            assert_eq!(gate.check(current.0, current.1), Ok(()));
        }

        assert_eq!(current, (64, 64), "the last accepted resize wins");
        assert!(
            accepted.contains(&(300, 200)),
            "a resize that fits after a refusal has to be accepted: {accepted:?}"
        );
        assert_eq!(accepted.len(), 3, "only the two fitting requests moved it");
    }

    #[test]
    fn a_lost_surface_is_terminal_and_says_what_it_needs() {
        // `draw` returns this as its error, so a lost surface ends the run with a
        // reason instead of being replayed like an occluded or outdated one.
        let message = lost_surface_error().to_string();
        assert!(message.contains("lost"), "{message}");
        assert!(
            message.contains("new surface created from the window"),
            "the error says what wgpu 30 needs: {message}"
        );
        assert!(
            message.contains("does not do"),
            "the error says this run does not recreate it: {message}"
        );
        assert!(
            message.contains("start the example again") && !message.contains("occluded"),
            "a lost surface is not a skip that resolves itself: {message}"
        );
    }

    #[test]
    fn an_outdated_surface_replays_only_an_extent_the_gate_accepts() {
        let gate = gate(512);
        assert!(replayable(&gate, 300, 200).is_ok());
        assert!(
            replayable(&gate, 512, 512).is_ok(),
            "the limit itself replays"
        );

        let refused = replayable(&gate, 900, 200).expect_err("past the device limit");
        let message = format!("{refused:#}");
        assert!(
            message.contains("900x200") && message.contains("cannot be replayed"),
            "the error names the configured extent: {message}"
        );
        assert!(
            message.contains(
                &ExtentRejection::TooWide {
                    width: 900,
                    max: 512
                }
                .describe()
            ),
            "the error carries the limit that refused it: {message}"
        );
    }

    #[test]
    fn the_requested_size_is_gated_before_the_window_is_drawn() {
        let gate = gate(512);
        assert_eq!(gate.requested((300, 200)).unwrap(), (300, 200));
        assert_eq!(gate.requested((512, 512)).unwrap(), (512, 512));
        let zero = gate.requested((0, 200)).unwrap_err().to_string();
        assert!(
            zero.contains(&ExtentRejection::Empty.describe()),
            "a zero --size cannot be drawn: {zero}"
        );

        let error = gate
            .requested((900, 200))
            .expect_err("past the device limit");
        let message = format!("{error:#}");
        assert!(
            message.contains("--size 900x200"),
            "the error names the ask: {message}"
        );
        assert!(
            message.contains("512"),
            "the error names the limit: {message}"
        );
        assert!(
            message.contains("pass a smaller --size"),
            "the error names the way out: {message}"
        );
    }

    #[test]
    fn the_window_extent_is_gated_before_the_first_configure() {
        let gate = gate(512);
        assert_eq!(gate.initial((300, 200)).unwrap(), (300, 200));
        assert_eq!(
            gate.initial((0, 0)).unwrap(),
            (1, 1),
            "a window that reports no size yet starts at 1x1"
        );

        let error = gate.initial((900, 200)).expect_err("past the device limit");
        let message = format!("{error:#}");
        assert!(
            message.contains("900x200"),
            "the error names the window extent: {message}"
        );
        assert!(
            message.contains("512"),
            "the error names the limit: {message}"
        );
    }

    #[test]
    fn a_frame_capped_run_that_presented_nothing_is_a_failure() {
        // `--frames 0` is an interactive run: there is no cap to enforce.
        assert_eq!(frame_limit(0, 10_000, 0), FrameLimit::Running);
        // Inside the cap the run keeps going whether or not it presented yet.
        assert_eq!(frame_limit(3, 2, 1), FrameLimit::Running);
        assert_eq!(frame_limit(3, 2, 0), FrameLimit::Running);
        // At the cap, a run that presented stops cleanly; a run that never
        // presented is the failure the exit status has to reflect.
        assert_eq!(frame_limit(3, 3, 3), FrameLimit::Reached);
        assert_eq!(frame_limit(3, 3, 1), FrameLimit::Reached);
        assert_eq!(frame_limit(3, 3, 0), FrameLimit::ReachedWithoutFrame);
        assert_eq!(frame_limit(1, 1, 0), FrameLimit::ReachedWithoutFrame);
    }

    #[test]
    fn the_options_take_only_the_documented_arguments() {
        fn args(items: &[&str]) -> Result<Options> {
            Options::parse(items.iter().map(|item| item.to_string()))
        }
        assert_eq!(args(&[]).unwrap(), Options::default());
        assert_eq!(args(&["--frames", "3"]).unwrap().frames, 3);
        assert_eq!(
            args(&["--frames", "0"]).unwrap().frames,
            0,
            "--frames 0 is an interactive run, not an empty one"
        );
        assert_eq!(
            args(&["--out", "target/hill.png"]).unwrap().out,
            Some(PathBuf::from("target/hill.png"))
        );
        assert_eq!(args(&["--size", "320x200"]).unwrap().size, (320, 200));
        assert!(args(&["--out"]).is_err());
        assert!(args(&["--frames", "many"]).is_err());
        assert!(args(&["--size", "320"]).is_err());
        assert!(args(&["--size", "0x200"]).is_err());
        assert!(args(&["--window"]).is_err());
    }

    #[test]
    fn the_capture_paths_are_derived_beside_the_given_file() {
        assert_eq!(
            beside(Path::new("target/hill.png"), "removed"),
            PathBuf::from("target/hill-removed.png")
        );
        assert_eq!(
            beside(Path::new("/tmp/a.b.png"), "undone"),
            PathBuf::from("/tmp/a.b-undone.png")
        );
        assert_eq!(
            beside(Path::new("target/hill"), "removed"),
            PathBuf::from("target/hill-removed.png")
        );
    }

    /// Offscreen GPU evidence that a removal and its undo reach the pixels.
    ///
    /// Ignored by default because it needs an adapter. The base frames use the
    /// bare terrain at the fixed start camera, so the only difference between
    /// "before" and "removed" is the block that changed, and the undo has to
    /// reproduce the first image byte for byte. Highlight composition is its own
    /// check: the quad is drawn over the terrain, and the same ray may correctly
    /// highlight a newly exposed cell after the removal, so nothing asserts that
    /// the highlight disappears.
    #[test]
    #[ignore = "needs a GPU; run explicitly with --ignored"]
    fn metal_a_removal_and_its_undo_reach_the_pixels() -> Result<()> {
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
            return Ok(());
        };
        println!(
            "adapter: {} ({:?}, {:?})",
            gpu.adapter_info.name, gpu.adapter_info.backend, gpu.adapter_info.device_type
        );

        let mut play = play();
        let (width, height) = (960u32, 540u32);
        let aspect = width as f32 / height as f32;
        let camera = play.camera();
        let view_proj = camera.view_proj(aspect);
        let mut renderer =
            Renderer::new(&gpu, render::COLOR_FORMAT, play.terrain_mesh(), view_proj);

        let base = render::render_offscreen(&gpu, &mut renderer, width, height)?;
        renderer.set_mesh(&gpu, &play.draw_mesh());
        let highlighted_base = render::render_offscreen(&gpu, &mut renderer, width, height)?;

        let removal = play.remove().context("removing the marker")?;
        renderer.set_mesh(&gpu, play.terrain_mesh());
        let removed = render::render_offscreen(&gpu, &mut renderer, width, height)?;
        renderer.set_mesh(&gpu, &play.draw_mesh());
        let highlighted_removed = render::render_offscreen(&gpu, &mut renderer, width, height)?;

        let restore = play.undo().context("undoing the removal")?;
        renderer.set_mesh(&gpu, play.terrain_mesh());
        let undone = render::render_offscreen(&gpu, &mut renderer, width, height)?;
        renderer.set_mesh(&gpu, &play.draw_mesh());
        let highlighted_undone = render::render_offscreen(&gpu, &mut renderer, width, height)?;

        let changed = pixels_differing(&base, &removed);
        let highlight_only = pixels_differing(&base, &highlighted_base);
        let highlight_after = pixels_differing(&removed, &highlighted_removed);
        println!(
            "metal: removed {:?} (index {}), restored {:?} (index {})",
            removal.cell, removal.index, restore.cell, restore.index
        );
        println!(
            "metal: {changed} pixel(s) changed on removal, {highlight_only} highlight pixel(s) before, {highlight_after} after"
        );

        let box_ = projected_box(camera, aspect, removal.cell, width, height)
            .context("the marker cell projects in front of the camera")?;
        let outside = pixels_outside(&base, &removed, box_);
        println!(
            "metal: the marker projects into {:?}; {outside} changed pixel(s) outside that box",
            box_
        );
        assert!(changed > 500, "the removal has to change real pixels");
        assert_eq!(outside, 0, "only the marker may change between the frames");
        assert!(
            highlight_only > 0,
            "the highlighted face has to be drawn over the terrain"
        );
        assert_eq!(
            undone.rgba, base.rgba,
            "the undo has to reproduce the first frame byte for byte"
        );
        assert_eq!(
            highlighted_undone.rgba, highlighted_base.rgba,
            "the undo has to reproduce the highlighted frame byte for byte"
        );

        let dir = Path::new("target/lithicraft-hill-oracle");
        std::fs::create_dir_all(dir)?;
        pixels::write_png(&dir.join("base.png"), &base)?;
        pixels::write_png(&dir.join("removed.png"), &removed)?;
        pixels::write_png(&dir.join("undone.png"), &undone)?;
        pixels::write_png(&dir.join("highlighted-base.png"), &highlighted_base)?;
        println!(
            "metal: base digest {:08x}, removed digest {:08x}, box {:?}",
            digest(&base),
            digest(&removed),
            box_
        );
        Ok(())
    }

    /// Offscreen GPU evidence that a held block can be moved to another cell.
    ///
    /// Ignored by default because it needs an adapter. All three frames use one
    /// fixed framing camera over the pristine bounds, so each frame differs from
    /// the one before only at the cell that changed: the base frame is the bare
    /// terrain, the removal empties the marker cell, and the placement puts the
    /// held block down two cells west. Every changed pixel of the placement has
    /// to lie inside the new cell's projected box, none may lie inside the old
    /// cell's, and the solid count has to be the pristine one again.
    #[test]
    #[ignore = "needs a GPU; run explicitly with --ignored"]
    fn metal_a_moved_block_changes_only_the_new_cell() -> Result<()> {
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
            return Ok(());
        };
        println!(
            "adapter: {} ({:?}, {:?})",
            gpu.adapter_info.name, gpu.adapter_info.backend, gpu.adapter_info.device_type
        );

        let mut play = play();
        let marker = play.marker();
        let (width, height) = (960u32, 540u32);
        let aspect = width as f32 / height as f32;
        // One camera for every frame, taken from the pristine bounds so a
        // changed revision cannot move it.
        let camera = voxel_fixture::framing_camera(play.hill().bounds(), aspect);
        let view_proj = camera.view_proj(aspect);
        let mut renderer =
            Renderer::new(&gpu, render::COLOR_FORMAT, play.terrain_mesh(), view_proj);

        let base = render::render_offscreen(&gpu, &mut renderer, width, height)?;

        let removal = play.remove().context("removing the marker")?;
        renderer.set_mesh(&gpu, play.terrain_mesh());
        let removed = render::render_offscreen(&gpu, &mut renderer, width, height)?;

        // Aim at the top face of a terrace cell three steps west of the player:
        // solid at y=4, entered from the air at y=5, so the held block lands in
        // the empty cell above it. That cell is exposed on three sides and its
        // screen box is clear of the emptied marker's.
        let aim = Vec3::new(4.5, 4.0, 8.5);
        let view = look_towards(play.eye(), aim).expect("the aim is not degenerate");
        assert!(play.set_view(view.yaw(), view.pitch()));
        let placed = play.place_block().context("placing the held block")?;
        assert_eq!((placed.cell, placed.from), ([5, 5, 8], marker));
        renderer.set_mesh(&gpu, play.terrain_mesh());
        let moved = render::render_offscreen(&gpu, &mut renderer, width, height)?;

        let emptied = pixels_differing(&base, &removed);
        let added = pixels_differing(&removed, &moved);
        println!(
            "metal: removed {:?} (index {}), placed {:?} (index {})",
            removal.cell, removal.index, placed.cell, placed.index
        );
        println!("metal: {emptied} pixel(s) changed on the removal, {added} on the placement");

        let old_box = projected_box(camera, aspect, marker, width, height)
            .context("the marker cell projects in front of the camera")?;
        let new_box = projected_box(camera, aspect, placed.cell, width, height)
            .context("the new cell projects in front of the camera")?;
        let removed_outside = pixels_outside(&base, &removed, old_box);
        let emptied_inside = pixels_inside(&base, &removed, old_box);
        let moved_outside = pixels_outside(&removed, &moved, new_box);
        let old_still_blank = pixels_inside(&removed, &moved, old_box);
        println!(
            "metal: old cell box {old_box:?}, new cell box {new_box:?}; \
             {removed_outside} changed outside the old box and {emptied_inside} inside it, \
             {moved_outside} outside the new box, {old_still_blank} inside the old one"
        );
        assert!(emptied > 500, "the removal has to change real pixels");
        assert!(added > 500, "the placement has to change real pixels");
        assert_eq!(
            removed_outside, 0,
            "only the marker may change when it is removed"
        );
        assert!(
            emptied_inside > 0,
            "the removal is what changes the old cell's pixels"
        );
        assert_eq!(
            moved_outside, 0,
            "only the new cell may change when the block is placed"
        );
        assert_eq!(
            old_still_blank, 0,
            "the emptied cell has to stay empty pixels after the move"
        );
        assert_eq!(
            play.hill().solid_count(),
            948,
            "a move puts the same block back somewhere else"
        );

        let dir = Path::new("target/lithicraft-hill-oracle");
        std::fs::create_dir_all(dir)?;
        pixels::write_png(&dir.join("move-base.png"), &base)?;
        pixels::write_png(&dir.join("move-removed.png"), &removed)?;
        pixels::write_png(&dir.join("move-placed.png"), &moved)?;
        println!(
            "metal: base digest {:08x}, removed digest {:08x}, placed digest {:08x}",
            digest(&base),
            digest(&removed),
            digest(&moved)
        );
        Ok(())
    }

    /// The pixels two images of the same size differ at.
    fn pixels_differing(a: &render::OffscreenImage, b: &render::OffscreenImage) -> usize {
        assert_eq!((a.width, a.height), (b.width, b.height));
        a.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(b.rgba.as_chunks::<4>().0.iter())
            .filter(|(left, right)| left != right)
            .count()
    }

    /// The pixels two images differ at that lie outside `box_`.
    fn pixels_outside(
        a: &render::OffscreenImage,
        b: &render::OffscreenImage,
        box_: (u32, u32, u32, u32),
    ) -> usize {
        let mut outside = 0;
        for y in 0..a.height {
            for x in 0..a.width {
                if a.pixel(x, y) == b.pixel(x, y) {
                    continue;
                }
                let inside = x >= box_.0 && x <= box_.2 && y >= box_.1 && y <= box_.3;
                if !inside {
                    outside += 1;
                }
            }
        }
        outside
    }

    /// The pixels two images differ at that lie inside `box_`.
    fn pixels_inside(
        a: &render::OffscreenImage,
        b: &render::OffscreenImage,
        box_: (u32, u32, u32, u32),
    ) -> usize {
        let mut inside = 0;
        for y in box_.1..=box_.3 {
            for x in box_.0..=box_.2 {
                if a.pixel(x, y) != b.pixel(x, y) {
                    inside += 1;
                }
            }
        }
        inside
    }

    /// The screen-space box one cell covers, in the inclusive pixel range.
    ///
    /// The eight corners are projected through the same matrix the frame uses,
    /// then padded by two pixels for the highlight offset and for edge coverage.
    fn projected_box(
        camera: Camera,
        aspect: f32,
        cell: Cell,
        width: u32,
        height: u32,
    ) -> Option<(u32, u32, u32, u32)> {
        let matrix = glam::Mat4::from_cols_array_2d(&camera.view_proj(aspect));
        let pad = HIGHLIGHT_OFFSET + 0.5;
        let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
        let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        for corner in 0..8 {
            let point = Vec3::new(
                cell[0] as f32 + if corner & 1 == 0 { 0.0 } else { 1.0 },
                cell[1] as f32 + if corner & 2 == 0 { 0.0 } else { 1.0 },
                cell[2] as f32 + if corner & 4 == 0 { 0.0 } else { 1.0 },
            );
            let clip = matrix * point.extend(1.0);
            if clip.w <= 0.0 {
                return None;
            }
            let ndc = clip.truncate() / clip.w;
            let x = (ndc.x * 0.5 + 0.5) * width as f32;
            let y = (0.5 - ndc.y * 0.5) * height as f32;
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
        let clamp_x = |value: f32| value.clamp(0.0, width.saturating_sub(1) as f32) as u32;
        let clamp_y = |value: f32| value.clamp(0.0, height.saturating_sub(1) as f32) as u32;
        Some((
            clamp_x(min_x - pad),
            clamp_y(min_y - pad),
            clamp_x(max_x + pad),
            clamp_y(max_y + pad),
        ))
    }

    /// FNV-1a 32 over the image, printed so a run can be compared with another.
    fn digest(image: &render::OffscreenImage) -> u32 {
        let mut hash = 0x811c_9dc5u32;
        for byte in &image.rgba {
            hash ^= u32::from(*byte);
            hash = hash.wrapping_mul(0x0100_0193);
        }
        hash
    }
}
