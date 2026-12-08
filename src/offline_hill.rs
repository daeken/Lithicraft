//! Pure offline world model for a future, opt-in playable `LXVB` hill.
//!
//! This module owns the state a playable fixture needs and nothing that draws,
//! listens or talks. It is deliberately independent of the window, the GPU, the
//! clock and the network:
//!
//! * the bundled `LXVB` hill's **decoded palette indices**, which are the one
//!   source of truth;
//! * the collision [`CellGrid`] and the triangle [`Mesh`] derived from those
//!   indices, committed together as one revision;
//! * at most **one** ray-picked removal at a time, which holds that cell's exact
//!   palette index: **U** puts the block back where it came from and **P**
//!   places it against the face the ray enters, either way with one held block;
//! * a deterministic, supported **spawn** pose, and the same pose for respawn.
//!
//! A later, separate, opt-in example will path-include this file and drive the
//! existing `offline_motion`, `offline_collision`, `offline_grounding` and
//! renderer helpers with it. Until then the client binary only compiles it:
//! nothing here changes `--menu`, `--voxel-fixture`, `--pack-ui`, the default
//! render path or the command line.
//!
//! # One source, one revision
//!
//! [`OfflineHill::load`] decodes the committed `HILL_WITH_MARKER` fixture. Every
//! cell's palette index is then read from that [`Subchunk`], never from a byte
//! offset in the file, and a revision is derived in one step:
//!
//! 1. the decoded indices become a [`CellGrid`] with one solid cell per non-air
//!    index;
//! 2. the same indices go through [`Subchunk::exposed_faces`] and
//!    [`Mesh::from_voxel_faces`] to make the triangle mesh;
//! 3. the decoded chunk, the grid and the mesh are stored together and are only
//!    ever replaced together. There is no moment where the geometry drawn and
//!    the geometry collided disagree.
//!
//! A staged edit is the same operation on a candidate chunk, and the model
//! commits it only after every check passes; a refusal leaves the current
//! revision, the pending removal and every derived value exactly as they were.
//!
//! # Staging without owning the file format
//!
//! [`Subchunk`] is decode-only, so an edit cannot mutate it in place. The model
//! therefore re-encodes a candidate in memory: it copies the committed header
//! and palette once and writes one decoded palette index per cell in the
//! documented X-fastest order, with the one target cell replaced. That is the
//! same `LXVB` v1 layout the fixture already uses, not a new format, and it
//! never reads or writes a fixture file. Because the cell bytes come from the
//! decoded indices, every other cell is reproduced exactly: an edit that writes
//! the index already there reproduces the committed chunk, and the undo of a
//! removal reproduces it everywhere but the cell it restores.
//!
//! # Removal, reach and undo
//!
//! * [`OfflineHill::remove_from`] builds the pick [`Ray`] itself from an eye and
//!   a direction, with an inclusive [`REACH`] of six fixture units. A caller
//!   cannot hand in a cell coordinate, so there is no free placement, and a ray
//!   that misses or reaches past [`REACH`] removes nothing.
//! * Only one removal may be outstanding: while it is pending, another removal
//!   is refused with [`EditError::AlreadyPending`]. [`OfflineHill::restore`]
//!   writes the recorded original index back and requires the rest of the chunk
//!   to be untouched, so the undo is exact rather than merely solid.
//! * Restoring a block where the player box would overlap it is refused with
//!   [`EditError::PlayerOverlap`]. The check uses the existing [`fits`] against
//!   the candidate revision's grid and [`PlayerBox::DEFAULT`], so touching a
//!   face is allowed and overlapping is not. The refusal changes nothing, which
//!   is what lets a host move the player clear and retry the same pending undo.
//!
//! # Move: pick up, put down
//!
//! A removal does not destroy the block, it holds it. [`OfflineHill::place_from`]
//! casts the same bounded ray and fills the one empty cell across the entered
//! face of whatever it hits, writing the held palette index and consuming the
//! slot:
//!
//! * **U** only ever cancels a removal that still holds its block. Once a
//!   placement has committed there is nothing pending, so the undo is
//!   [`EditError::NothingPending`] and the moved block stays where it was put.
//! * A placement is refused, with no change to the revision or the held slot,
//!   when nothing is held ([`EditError::NothingPending`]), when the ray misses
//!   ([`EditError::Miss`]), when it started inside a solid cell so there is no
//!   entered face ([`EditError::NoFace`]), when the cell across that face is
//!   outside the hill ([`EditError::OutsideWorld`]) or not empty
//!   ([`EditError::Occupied`]), and when the new block would overlap the player
//!   box ([`EditError::PlayerOverlap`]); touching its face is allowed.
//! * The destination is always the neighbour of a picked cell, so there is no
//!   free placement, no supply of blocks and no block registry: a move leaves the
//!   world's solid count exactly as it was.
//! * The exactness invariant is per edit, not against the pristine fixture. Every
//!   staged chunk must differ from the current one at the edited cell only, so an
//!   undo after an earlier completed move leaves that move alone.
//!
//! # Spawn and respawn
//!
//! [`OfflineHill::spawn`] scans the current revision in a fixed order and picks
//! the highest cell top whose feet pose passes both [`fits`] and [`grounded`].
//! It is deterministic for a given revision, always rests on a solid cell, and
//! is recomputed after a successful edit, so removing the block under the spawn
//! moves the respawn to another supported top instead of leaving it in the air.
//! [`OfflineHill::respawn`] returns exactly that pose.
//!
//! # Explicitly not implemented
//!
//! * No window, input, command line, clock, renderer, persistence or network.
//! * No block registry, block shapes or free placement: the only block that can
//!   be placed is the one a removal holds, and only into the empty cell across a
//!   picked face. No undo stack, no undo of a placement and no saved world; at
//!   most one removal exists at a time and closing the process discards it.
//! * No gravity, jumping or movement model: the host drives the existing walk
//!   and sweep helpers with [`OfflineHill::grid`]. The test module uses them to
//!   prove the emptied cell stops blocking a walk and a fall passes through it.
//! * No compatibility claim. `LXVB`, the reach, the player box and the spawn
//!   rule are Lithicraft prototype conventions, not Bedrock behaviour.

#![forbid(unsafe_code)]
// Only a later, separate example uses this model; the binary compiles it so its
// tests run, and the example will path-include the same file.
#![allow(dead_code)]

use std::fmt;

use glam::Vec3;

use lithicraft::offline_collision::{CellGrid, PlayerBox, fits};
use lithicraft::offline_grounding::grounded;

use crate::mesh::Mesh;
use crate::voxel_fixture::{AIR, Cell, HEADER_LEN, HILL_WITH_MARKER, PALETTE_ENTRY_LEN, Subchunk};
use crate::voxel_pick::{Hit, Ray, pick};

/// How far, in fixture world units, one removal ray reaches.
///
/// Six is the same prototype bound the opt-in Play selection uses, and it is
/// inclusive: a face exactly this far from the eye can still be picked. It is
/// not a claim about Bedrock's reach or interaction range.
pub const REACH: f32 = 6.0;

// The picker's range bound must be able to express this one.
const _: () = assert!(REACH > 0.0 && REACH <= crate::voxel_pick::MAX_RANGE);

/// The player box the model supports for spawn and undo checks.
///
/// The default box is also what [`lithicraft::offline_collision::walk`] and
/// [`lithicraft::offline_grounding::sweep`] use when a host calls them without
/// an explicit box, so a playable example stays consistent by construction.
const PLAYER: PlayerBox = PlayerBox::DEFAULT;

/// The one removal that is currently outstanding, and the block it holds.
///
/// The held index is exactly what a placement writes and what an undo puts
/// back, so there is one block in flight, never a copy of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingRemoval {
    /// The cell the removal emptied.
    pub cell: Cell,
    /// The palette index that cell carried before the removal.
    pub index: u8,
}

/// The result of a successful removal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Removal {
    /// The cell that became air.
    pub cell: Cell,
    /// The palette index the cell carried before the removal.
    pub index: u8,
    /// The ray hit that selected the cell.
    pub hit: Hit,
}

/// The result of a successful placement.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// The cell that became solid.
    pub cell: Cell,
    /// The palette index written: exactly the one the held removal recorded.
    pub index: u8,
    /// The cell the held removal emptied, which stays air.
    pub from: Cell,
    /// The ray hit whose entered face chose the neighbouring cell.
    pub hit: Hit,
}

/// The result of a successful undo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Restore {
    /// The cell that became solid again.
    pub cell: Cell,
    /// The palette index written back, exactly the one recorded at removal.
    pub index: u8,
}

/// Why an edit or a ray query was refused.
///
/// A refusal never changes the model: the current revision, the pending removal
/// and every derived value stay exactly as they were.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditError {
    /// The eye and direction did not make a usable pick ray.
    Ray(crate::voxel_pick::RayError),
    /// A removal is already outstanding; undo it before removing another cell.
    AlreadyPending,
    /// There is no outstanding removal to undo.
    NothingPending,
    /// No solid cell lies within [`REACH`] along the ray.
    Miss,
    /// The ray started inside a solid cell, so there is no entered face to place
    /// against.
    NoFace,
    /// The hit cell is not a cell of the loaded hill.
    OutsideWorld,
    /// The cell across the entered face already holds a block.
    Occupied,
    /// Filling the cell would overlap the player box at the supplied feet.
    PlayerOverlap,
    /// The committed fixture did not decode to a usable world.
    ///
    /// This is an invariant of the bundled fixture, not user input; it is a
    /// named error rather than a partially constructed model.
    InvalidFixture,
    /// A staged revision could not be derived. This is an internal invariant
    /// failure, never a rejection of user input.
    Staging,
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ray(error) => write!(f, "invalid removal ray: {error}"),
            Self::AlreadyPending => f.write_str("a removal is already outstanding; undo it first"),
            Self::NothingPending => f.write_str("there is no outstanding removal to undo"),
            Self::Miss => write!(
                f,
                "no solid cell within {REACH} fixture units along the ray"
            ),
            Self::NoFace => f.write_str(
                "the ray started inside a solid cell, so there is no entered face to place \
                 against",
            ),
            Self::OutsideWorld => f.write_str("the ray hit a cell outside the loaded hill"),
            Self::Occupied => f.write_str("the cell across the entered face is not empty"),
            Self::PlayerOverlap => f.write_str("the player box overlaps the cell to fill"),
            Self::InvalidFixture => f.write_str("the bundled LXVB fixture did not decode"),
            Self::Staging => f.write_str("the staged LXVB revision could not be derived"),
        }
    }
}

impl std::error::Error for EditError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Ray(error) => Some(error),
            _ => None,
        }
    }
}

/// Whether two decoded chunks share dims, palette and every index but `cell`.
///
/// [`OfflineHill::encoded_with`] re-encodes the current indices cell by cell, so
/// this is the invariant that an edit touched exactly the cell it meant to — and
/// that an undo of one removal left every other cell, including a block placed
/// by an earlier move, alone.
fn same_except(left: &Subchunk, right: &Subchunk, cell: Cell) -> bool {
    if left.dims() != right.dims() || left.palette() != right.palette() {
        return false;
    }
    let dims = left.dims();
    for y in 0..dims[1] {
        for z in 0..dims[2] {
            for x in 0..dims[0] {
                let at = [x, y, z];
                if at != cell && left.index(at) != right.index(at) {
                    return false;
                }
            }
        }
    }
    true
}

/// A decoded chunk and the two things derived from it.
///
/// The fields are private and only [`Revision::derive`] builds one, so the
/// chunk, the collision grid and the mesh cannot be assembled from different
/// states.
#[derive(Clone, Debug)]
struct Revision {
    chunk: Subchunk,
    grid: CellGrid,
    mesh: Mesh,
}

impl Revision {
    /// Derives the collision grid and the mesh from one decoded chunk.
    fn derive(chunk: Subchunk) -> Result<Self, EditError> {
        let dims = chunk.dims();
        let mut grid = CellGrid::new(dims).ok_or(EditError::InvalidFixture)?;
        for y in 0..dims[1] {
            for z in 0..dims[2] {
                for x in 0..dims[0] {
                    let cell = [x, y, z];
                    if chunk.is_solid(cell) {
                        let inside = grid.set_solid(cell, true);
                        debug_assert!(inside, "cell {cell:?} is inside the derived grid");
                    }
                }
            }
        }
        debug_assert_eq!(
            grid.solid_count(),
            chunk.solid_count(),
            "the collision grid and the decoded indices disagree"
        );
        let mesh = Mesh::from_voxel_faces(&chunk.exposed_faces());
        Ok(Self { chunk, grid, mesh })
    }
}

/// The model of one opt-in playable hill: indices, geometry, one held block, spawn.
pub struct OfflineHill {
    /// The committed header and palette, copied once so a staged chunk can be
    /// encoded from decoded indices without reading the fixture again.
    header: Vec<u8>,
    /// The current decoded indices and the grid and mesh derived from them.
    revision: Revision,
    /// The one outstanding removal, if any. It also holds the one block a
    /// placement can put down.
    pending: Option<PendingRemoval>,
}

impl OfflineHill {
    /// Loads the committed `HILL_WITH_MARKER` fixture and derives its revision.
    ///
    /// The bundled file is the only world source: no path, asset directory,
    /// network or command-line argument is consulted. A failure to decode the
    /// committed bytes is reported as [`EditError::InvalidFixture`] rather than
    /// falling back to a synthetic scene.
    pub fn load() -> Result<Self, EditError> {
        let decoded = Subchunk::decode(HILL_WITH_MARKER).map_err(|_| EditError::InvalidFixture)?;
        let palette_len = decoded.palette().len();
        let header_len = HEADER_LEN + palette_len * PALETTE_ENTRY_LEN;
        let header = HILL_WITH_MARKER
            .get(..header_len)
            .ok_or(EditError::InvalidFixture)?
            .to_vec();
        let revision = Revision::derive(decoded)?;
        Ok(Self {
            header,
            revision,
            pending: None,
        })
    }

    /// Cell dimensions of the current revision.
    pub fn dims(&self) -> [usize; 3] {
        self.revision.chunk.dims()
    }

    /// Normalized world bounds of the solid cells in the current revision.
    pub fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        self.revision.chunk.bounds()
    }

    /// The current collision grid, for the existing walk and sweep helpers.
    pub fn grid(&self) -> &CellGrid {
        &self.revision.grid
    }

    /// The current triangle mesh, for the existing renderer or an offscreen run.
    pub fn mesh(&self) -> &Mesh {
        &self.revision.mesh
    }

    /// Number of solid cells in the current revision.
    pub fn solid_count(&self) -> usize {
        self.revision.chunk.solid_count()
    }

    /// Palette index at `cell` in the current revision, or `None` outside it.
    pub fn index(&self, cell: Cell) -> Option<u8> {
        self.revision.chunk.index(cell)
    }

    /// The outstanding removal, if there is one.
    pub fn pending(&self) -> Option<PendingRemoval> {
        self.pending
    }

    /// A deterministic, supported feet pose in the current revision.
    ///
    /// The scan visits columns in a fixed X-then-Z order, takes the topmost
    /// solid cell of each column, and keeps the highest cell top whose feet pose
    /// passes both [`fits`] and [`grounded`] for [`PlayerBox::DEFAULT`]. When
    /// several tops are equally high the first in scan order wins, so the same
    /// revision always gives the same pose.
    ///
    /// The bundled hill always has at least one such top, including after its
    /// one removable cell is emptied, so this returns a pose rather than making
    /// every caller handle an impossible empty world.
    pub fn spawn(&self) -> Vec3 {
        self.find_supported_spawn()
            .expect("the bundled hill always has a supported spawn")
    }

    /// The same deterministic pose as [`OfflineHill::spawn`].
    ///
    /// A host that resets a fallen walker uses this; the model does not own the
    /// live pose or apply the reset itself.
    pub fn respawn(&self) -> Vec3 {
        self.spawn()
    }

    /// Casts a bounded removal ray into the current revision.
    ///
    /// This is the read-only half of [`OfflineHill::remove_from`]; a later
    /// example can use it to draw a selected face without editing. The ray uses
    /// [`REACH`] as its inclusive maximum distance, exactly as removal does.
    pub fn pick_from(&self, eye: Vec3, direction: Vec3) -> Result<Option<Hit>, EditError> {
        let ray = Ray::new(eye.to_array(), direction.to_array(), REACH).map_err(EditError::Ray)?;
        Ok(pick(&self.revision.chunk, &ray))
    }

    /// Removes the one cell the bounded ray picks.
    ///
    /// The ray is built and cast here, so the caller supplies only an eye and a
    /// direction: there is no way to name a cell or choose a destination. The
    /// removed block is held, not destroyed: [`OfflineHill::place_from`] is what
    /// puts it down again. The whole staged revision is derived before anything
    /// is committed, and this returns
    /// [`EditError::AlreadyPending`], [`EditError::Miss`] or a ray error without
    /// changing any state when the request is not a fresh, in-reach, solid hit.
    pub fn remove_from(&mut self, eye: Vec3, direction: Vec3) -> Result<Removal, EditError> {
        if self.pending.is_some() {
            return Err(EditError::AlreadyPending);
        }
        let hit = self.pick_from(eye, direction)?.ok_or(EditError::Miss)?;
        let cell = self.cell_of(hit.cell)?;
        let index = self
            .revision
            .chunk
            .index(cell)
            .ok_or(EditError::OutsideWorld)?;
        if index == AIR {
            return Err(EditError::Miss);
        }

        // Stage the whole next revision, then commit it in one assignment.
        let staged = Revision::derive(self.encoded_with(cell, AIR)?)?;
        if !same_except(&staged.chunk, &self.revision.chunk, cell)
            || staged.chunk.solid_count() + 1 != self.revision.chunk.solid_count()
            || staged.chunk.index(cell) != Some(AIR)
            || staged.grid.is_solid(cell)
        {
            return Err(EditError::Staging);
        }
        self.revision = staged;
        self.pending = Some(PendingRemoval { cell, index });
        Ok(Removal { cell, index, hit })
    }

    /// Undoes the outstanding removal, exactly, if the player is clear of it.
    ///
    /// The candidate revision is derived first. It must differ from the current
    /// chunk at the emptied cell only, and it must put the recorded palette
    /// index, not merely any solid one, back there: that is the exact-index
    /// guarantee. It is checked against the current revision rather than a
    /// pristine one, so an undo of a later removal leaves any earlier completed
    /// move exactly where it was put. It must also pass [`fits`] for
    /// [`PlayerBox::DEFAULT`] at `player_feet`; touching a cell face is allowed,
    /// overlapping it is not. A refused undo returns [`EditError::PlayerOverlap`]
    /// and leaves the pending removal and the whole current revision untouched,
    /// so the same undo can be retried after the player moves clear.
    pub fn restore(&mut self, player_feet: Vec3) -> Result<Restore, EditError> {
        let pending = self.pending.ok_or(EditError::NothingPending)?;
        let staged = Revision::derive(self.encoded_with(pending.cell, pending.index)?)?;
        if !same_except(&staged.chunk, &self.revision.chunk, pending.cell)
            || staged.chunk.index(pending.cell) != Some(pending.index)
            || staged.chunk.solid_count() != self.revision.chunk.solid_count() + 1
            || !staged.grid.is_solid(pending.cell)
        {
            return Err(EditError::Staging);
        }
        if !fits(&staged.grid, player_feet, PLAYER) {
            return Err(EditError::PlayerOverlap);
        }
        self.revision = staged;
        self.pending = None;
        Ok(Restore {
            cell: pending.cell,
            index: pending.index,
        })
    }

    /// Places the block the outstanding removal holds against the face the ray
    /// enters, using up the held slot.
    ///
    /// The ray is built and cast here, exactly as [`OfflineHill::remove_from`]
    /// does, so a caller cannot name a cell: the destination is the one empty
    /// cell across the entered face of whatever the ray hits within [`REACH`].
    /// The whole candidate revision is derived and checked before anything is
    /// committed, and a successful placement consumes the slot, so the removal
    /// can no longer be undone and the block stays where it was put.
    ///
    /// Every refusal leaves the revision and the held slot exactly as they were;
    /// the reasons are listed with the move in the module documentation.
    pub fn place_from(
        &mut self,
        eye: Vec3,
        direction: Vec3,
        player_feet: Vec3,
    ) -> Result<Placement, EditError> {
        let pending = self.pending.ok_or(EditError::NothingPending)?;
        let hit = self.pick_from(eye, direction)?.ok_or(EditError::Miss)?;
        let cell = self.placeable(&hit)?;

        // Stage the whole next revision, then commit it in one assignment.
        let staged = Revision::derive(self.encoded_with(cell, pending.index)?)?;
        if !same_except(&staged.chunk, &self.revision.chunk, cell)
            || staged.chunk.index(cell) != Some(pending.index)
            || staged.chunk.solid_count() != self.revision.chunk.solid_count() + 1
            || !staged.grid.is_solid(cell)
        {
            return Err(EditError::Staging);
        }
        if !fits(&staged.grid, player_feet, PLAYER) {
            return Err(EditError::PlayerOverlap);
        }
        self.revision = staged;
        self.pending = None;
        Ok(Placement {
            cell,
            index: pending.index,
            from: pending.cell,
            hit,
        })
    }

    /// The cell a placement against `hit` would fill.
    ///
    /// The destination is one step out along the entered face's normal. The
    /// picker only reports a face for a cell it entered from outside the world,
    /// and the cell it came from is empty by construction — the ray passed
    /// through it — so [`EditError::OutsideWorld`] and [`EditError::Occupied`]
    /// cannot be provoked through [`OfflineHill::place_from`]. They are guards
    /// against a hit the picker cannot produce, pinned by their own tests.
    fn placeable(&self, hit: &Hit) -> Result<Cell, EditError> {
        let face = hit.face.ok_or(EditError::NoFace)?;
        let cell = self.cell_of(hit.cell)?;
        let step = face.step();
        let dims = self.dims();
        let mut neighbour = [0usize; 3];
        for (axis, &value) in cell.iter().enumerate() {
            let moved = value as i64 + i64::from(step[axis]);
            if moved < 0 || moved >= dims[axis] as i64 {
                return Err(EditError::OutsideWorld);
            }
            neighbour[axis] = moved as usize;
        }
        match self.revision.chunk.index(neighbour) {
            Some(AIR) => Ok(neighbour),
            _ => Err(EditError::Occupied),
        }
    }

    /// Highest supported spawn pose in the current revision.
    fn find_supported_spawn(&self) -> Option<Vec3> {
        let dims = self.dims();
        let mut best: Option<(usize, Vec3)> = None;
        for z in 0..dims[2] {
            for x in 0..dims[0] {
                for y in (0..dims[1]).rev() {
                    let cell = [x, y, z];
                    if !self.revision.chunk.is_solid(cell) {
                        continue;
                    }
                    let feet = Vec3::new(x as f32 + 0.5, y as f32 + 1.0, z as f32 + 0.5);
                    if !fits(&self.revision.grid, feet, PLAYER)
                        || !grounded(&self.revision.grid, feet, PLAYER)
                    {
                        continue;
                    }
                    if best.is_none_or(|(top, _)| y + 1 > top) {
                        best = Some((y + 1, feet));
                    }
                    break;
                }
            }
        }
        best.map(|(_, feet)| feet)
    }

    /// Converts a picker hit to a cell of the current chunk.
    fn cell_of(&self, hit: [i32; 3]) -> Result<Cell, EditError> {
        let dims = self.dims();
        let mut cell = [0usize; 3];
        for (axis, &value) in hit.iter().enumerate() {
            let value = usize::try_from(value).map_err(|_| EditError::OutsideWorld)?;
            if value >= dims[axis] {
                return Err(EditError::OutsideWorld);
            }
            cell[axis] = value;
        }
        Ok(cell)
    }

    /// Encodes the current revision with one cell's palette index replaced.
    ///
    /// The cell bytes are read one by one from the decoded chunk, so the source
    /// of truth is the indices, not a file offset. The header and palette are
    /// the committed ones, copied at load; the result is a normal `LXVB` v1
    /// chunk, decoded through the same [`Subchunk::decode`] every other chunk
    /// uses. Nothing is written to disk.
    fn encoded_with(&self, cell: Cell, index: u8) -> Result<Subchunk, EditError> {
        let dims = self.revision.chunk.dims();
        if cell.iter().zip(dims).any(|(&value, dim)| value >= dim) {
            return Err(EditError::OutsideWorld);
        }
        if usize::from(index) >= self.revision.chunk.palette().len() {
            return Err(EditError::Staging);
        }

        let mut bytes = Vec::with_capacity(self.header.len() + dims[0] * dims[1] * dims[2]);
        bytes.extend_from_slice(&self.header);
        for y in 0..dims[1] {
            for z in 0..dims[2] {
                for x in 0..dims[0] {
                    let at = [x, y, z];
                    let stored = self
                        .revision
                        .chunk
                        .index(at)
                        .ok_or(EditError::OutsideWorld)?;
                    bytes.push(if at == cell { index } else { stored });
                }
            }
        }
        Subchunk::decode(&bytes).map_err(|_| EditError::Staging)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use glam::Vec3;

    use lithicraft::offline_collision::{PlayerBox, fits, walk};
    use lithicraft::offline_grounding::{grounded, sweep};

    use crate::mesh::{FaceDir, Mesh};
    use crate::voxel_fixture::FixturePair;
    use crate::voxel_pick::RayError;

    /// The cell the bundled pair differs in and the index it carries there.
    const MARKER: Cell = [8, 6, 8];
    const MARKER_INDEX: u8 = 4;

    fn hill() -> OfflineHill {
        OfflineHill::load().expect("the bundled hill decodes")
    }

    fn pair() -> FixturePair {
        FixturePair::load().expect("the bundled pair decodes")
    }

    /// The eye and direction that pick the marker from the +Z side.
    fn marker_eye() -> Vec3 {
        Vec3::new(8.5, 6.5, 14.5)
    }

    fn marker_look() -> Vec3 {
        Vec3::new(0.0, 0.0, -1.0)
    }

    /// An independent grid oracle built directly from a decoded chunk.
    fn grid_of(chunk: &Subchunk) -> CellGrid {
        let dims = chunk.dims();
        let mut grid = CellGrid::new(dims).expect("fixture dims fit a collision grid");
        for y in 0..dims[1] {
            for z in 0..dims[2] {
                for x in 0..dims[0] {
                    if chunk.is_solid([x, y, z]) {
                        assert!(grid.set_solid([x, y, z], true));
                    }
                }
            }
        }
        grid
    }

    fn assert_same_mesh(actual: &Mesh, expected: &Mesh) {
        assert_eq!(actual.vertices, expected.vertices);
        assert_eq!(actual.indices, expected.indices);
        assert_eq!(actual.marker_vertices, expected.marker_vertices);
    }

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() <= 1.0e-4,
            "{actual} != {expected}"
        );
    }

    #[test]
    fn the_pristine_hill_matches_the_bundled_fixture() {
        let pair = pair();
        let hill = hill();

        assert_eq!(hill.dims(), pair.with_marker.dims());
        assert_eq!(hill.bounds(), pair.with_marker.bounds());
        assert_eq!(hill.solid_count(), 948);
        assert_eq!(hill.solid_count(), pair.with_marker.solid_count());
        assert_eq!(hill.grid(), &grid_of(&pair.with_marker));
        assert_eq!(hill.grid().solid_count(), hill.solid_count());
        assert_same_mesh(
            hill.mesh(),
            &Mesh::from_voxel_faces(&pair.with_marker.exposed_faces()),
        );
        assert_eq!(hill.index(MARKER), Some(MARKER_INDEX));
        assert!(hill.pending().is_none());
    }

    #[test]
    fn the_spawn_is_supported_and_deterministic() {
        let hill = hill();
        let spawn = hill.spawn();

        assert_eq!(spawn, Vec3::new(8.5, 7.0, 8.5));
        assert_eq!(hill.spawn(), spawn);
        assert_eq!(hill.respawn(), spawn);
        assert!(fits(hill.grid(), spawn, PlayerBox::DEFAULT));
        assert!(grounded(hill.grid(), spawn, PlayerBox::DEFAULT));
        // The feet rest exactly on the top face of the summit block.
        assert_eq!(spawn.y, 7.0);
        assert!(hill.grid().is_solid(MARKER));
    }

    #[test]
    fn the_spawn_stays_supported_after_a_removal() {
        let mut hill = hill();
        hill.remove_from(marker_eye(), marker_look())
            .expect("the marker ray hits within reach");

        let spawn = hill.spawn();
        assert_eq!(spawn, Vec3::new(7.5, 6.0, 7.5));
        assert_eq!(hill.respawn(), spawn);
        assert!(fits(hill.grid(), spawn, PlayerBox::DEFAULT));
        assert!(grounded(hill.grid(), spawn, PlayerBox::DEFAULT));
    }

    #[test]
    fn a_removal_and_its_restore_keep_the_world_coherent() {
        let pair = pair();
        let mut hill = hill();
        let original_grid = hill.grid().clone();
        let original_mesh = hill.mesh().clone();
        assert_eq!(hill.solid_count(), 948);

        let removal = hill
            .remove_from(marker_eye(), marker_look())
            .expect("the marker ray hits within reach");
        assert_eq!(removal.cell, MARKER);
        assert_eq!(removal.index, MARKER_INDEX);
        assert_eq!(removal.hit.face, Some(FaceDir::PosZ));
        assert_close(removal.hit.distance, 5.5);

        assert_eq!(hill.solid_count(), 947);
        assert_eq!(hill.grid().solid_count(), 947);
        assert_eq!(hill.index(MARKER), Some(AIR));
        assert!(!hill.grid().is_solid(MARKER));
        assert_eq!(
            hill.pending(),
            Some(PendingRemoval {
                cell: MARKER,
                index: MARKER_INDEX,
            })
        );
        // The revised grid and mesh are exactly the committed plain fixture,
        // which differs from the marker fixture only in this one cell.
        assert_eq!(hill.grid(), &grid_of(&pair.without_marker));
        assert_same_mesh(
            hill.mesh(),
            &Mesh::from_voxel_faces(&pair.without_marker.exposed_faces()),
        );

        let restored = hill
            .restore(Vec3::new(8.5, 7.0, 8.5))
            .expect("standing on the top face is not an overlap");
        assert_eq!(
            restored,
            Restore {
                cell: MARKER,
                index: MARKER_INDEX,
            }
        );
        assert_eq!(hill.solid_count(), 948);
        assert_eq!(hill.grid().solid_count(), 948);
        assert_eq!(hill.index(MARKER), Some(MARKER_INDEX));
        assert!(hill.grid().is_solid(MARKER));
        assert!(hill.pending().is_none());
        assert_eq!(hill.grid(), &original_grid);
        assert_same_mesh(hill.mesh(), &original_mesh);
        assert_eq!(hill.bounds(), pair.with_marker.bounds());
    }

    #[test]
    fn a_removal_hits_only_within_the_bounded_reach() {
        let mut hill = hill();
        let grid = hill.grid().clone();
        let mesh = hill.mesh().clone();

        // A normal in-reach ray picks the marker.
        let hit = hill
            .pick_from(marker_eye(), marker_look())
            .expect("a valid ray")
            .expect("the marker is within reach");
        assert_eq!(hit.cell, [8, 6, 8]);

        // Looking away is a miss and changes nothing.
        assert!(
            hill.pick_from(marker_eye(), Vec3::new(0.0, 0.0, 1.0))
                .expect("a valid ray")
                .is_none()
        );
        assert_eq!(
            hill.remove_from(marker_eye(), Vec3::new(0.0, 0.0, 1.0)),
            Err(EditError::Miss)
        );

        // The inclusive boundary: the entry face is exactly REACH away at
        // z = 15.0 and one hundredth past it at z = 15.01.
        let at_reach = Vec3::new(8.5, 6.5, 15.0);
        let hit = hill
            .pick_from(at_reach, marker_look())
            .expect("a valid ray")
            .expect("a face exactly REACH away is inside the range");
        assert_eq!(hit.cell, [8, 6, 8]);
        assert_close(hit.distance, REACH);

        let past_reach = Vec3::new(8.5, 6.5, 15.01);
        assert!(
            hill.pick_from(past_reach, marker_look())
                .expect("a valid ray")
                .is_none()
        );
        assert_eq!(
            hill.remove_from(past_reach, marker_look()),
            Err(EditError::Miss)
        );

        // A zero direction is refused as a ray error, not as a miss.
        assert_eq!(
            hill.remove_from(marker_eye(), Vec3::ZERO),
            Err(EditError::Ray(RayError::ZeroDirection))
        );

        // Every refusal above left the revision and the pending slot untouched.
        assert!(hill.pending().is_none());
        assert_eq!(hill.solid_count(), 948);
        assert_eq!(hill.grid(), &grid);
        assert_same_mesh(hill.mesh(), &mesh);
    }

    #[test]
    fn the_emptied_cell_stops_blocking_movement() {
        let mut hill = hill();
        let stand = Vec3::new(7.5, 6.0, 8.5);
        let step = Vec3::new(0.6, 0.0, 0.0);
        let fall_from = Vec3::new(8.5, 7.0, 8.5);

        // The marker blocks both walking through its cell and falling through
        // it: the walk stops on the -X face, the fall stops on the top face.
        let blocked = walk(hill.grid(), stand, step).expect("finite walk input");
        assert!(blocked.blocked_x);
        assert_close(blocked.position.x, 7.7);
        let landed = sweep(hill.grid(), fall_from, -1.0).expect("finite sweep input");
        assert!(landed.landed);
        assert_close(landed.position.y, 7.0);

        hill.remove_from(marker_eye(), marker_look())
            .expect("the marker ray hits within reach");

        // With the cell empty, the same walk passes through it and the same
        // fall continues to the grass top one cell lower.
        let through = walk(hill.grid(), stand, step).expect("finite walk input");
        assert!(!through.blocked_x);
        assert_close(through.position.x, 8.1);
        // One sweep travels at most its sub-step budget, so it descends the
        // freed cell and comes to rest on the grass top exactly one cell lower.
        // The rest is asserted with `grounded`, then a second sweep from there
        // has nowhere to go and reports the landing itself.
        let fell = sweep(hill.grid(), fall_from, -1.0).expect("finite sweep input");
        assert_close(fell.position.y, 6.0);
        assert!(grounded(hill.grid(), fell.position, PlayerBox::DEFAULT));
        let stopped = sweep(hill.grid(), fell.position, -1.0).expect("finite sweep input");
        assert!(stopped.landed);
        assert_close(stopped.position.y, 6.0);
    }

    #[test]
    fn a_restore_overlapping_the_player_is_refused_until_it_clears() {
        let mut hill = hill();
        let original_grid = hill.grid().clone();
        let original_mesh = hill.mesh().clone();

        hill.remove_from(marker_eye(), marker_look())
            .expect("the marker ray hits within reach");
        let removed_grid = hill.grid().clone();
        let removed_mesh = hill.mesh().clone();

        // Standing in the cell's own volume overlaps the block to restore.
        let overlap = Vec3::new(8.5, 6.0, 8.5);
        assert_eq!(hill.restore(overlap), Err(EditError::PlayerOverlap));

        // The refusal changed nothing: same pending cell and index, same
        // revision, same derived geometry, the cell still air.
        assert_eq!(
            hill.pending(),
            Some(PendingRemoval {
                cell: MARKER,
                index: MARKER_INDEX,
            })
        );
        assert_eq!(hill.solid_count(), 947);
        assert_eq!(hill.index(MARKER), Some(AIR));
        assert_eq!(hill.grid(), &removed_grid);
        assert_same_mesh(hill.mesh(), &removed_mesh);

        // Moving clear onto the cell's top face allows the retry: face contact
        // is not an overlap.
        let clear = Vec3::new(8.5, 7.0, 8.5);
        assert!(fits(hill.grid(), clear, PlayerBox::DEFAULT));
        let restored = hill
            .restore(clear)
            .expect("the player box only touches the restored cell");
        assert_eq!(
            restored,
            Restore {
                cell: MARKER,
                index: MARKER_INDEX,
            }
        );
        assert!(hill.pending().is_none());
        assert_eq!(hill.solid_count(), 948);
        assert_eq!(hill.index(MARKER), Some(MARKER_INDEX));
        assert_eq!(hill.grid(), &original_grid);
        assert_same_mesh(hill.mesh(), &original_mesh);
    }

    #[test]
    fn only_one_removal_is_outstanding_and_a_later_one_is_fresh() {
        let mut hill = hill();
        let clear = Vec3::new(8.5, 7.0, 8.5);

        assert_eq!(hill.restore(clear), Err(EditError::NothingPending));

        let first = hill
            .remove_from(marker_eye(), marker_look())
            .expect("the marker ray hits within reach");
        assert_eq!(first.cell, MARKER);
        let pending_grid = hill.grid().clone();
        let pending_mesh = hill.mesh().clone();

        // A second removal is refused before it is even cast, leaving the first
        // pending removal and the revision untouched.
        let under = Vec3::new(7.5, 8.0, 7.5);
        let down = Vec3::new(0.0, -1.0, 0.0);
        assert_eq!(
            hill.remove_from(under, down),
            Err(EditError::AlreadyPending)
        );
        assert_eq!(
            hill.pending(),
            Some(PendingRemoval {
                cell: MARKER,
                index: MARKER_INDEX,
            })
        );
        assert_eq!(hill.grid(), &pending_grid);
        assert_same_mesh(hill.mesh(), &pending_mesh);

        // Undo the first, then the same ray is a fresh removal of the grass
        // cell below the summit, and the exact index comes back again.
        hill.restore(clear).expect("the marker undo");
        let original_grid = hill.grid().clone();
        let original_mesh = hill.mesh().clone();

        let second = hill
            .remove_from(under, down)
            .expect("a fresh ray after the undo");
        assert_eq!(second.cell, [7, 5, 7]);
        assert_eq!(second.index, 3);
        assert_eq!(second.hit.face, Some(FaceDir::PosY));
        assert_close(second.hit.distance, 2.0);
        assert_eq!(hill.solid_count(), 947);
        assert_eq!(hill.index([7, 5, 7]), Some(AIR));
        assert!(!hill.grid().is_solid([7, 5, 7]));

        let restored = hill
            .restore(Vec3::new(7.5, 6.0, 7.5))
            .expect("the grass top face holds the player clear");
        assert_eq!(
            restored,
            Restore {
                cell: [7, 5, 7],
                index: 3,
            }
        );
        assert_eq!(hill.solid_count(), 948);
        assert_eq!(hill.index([7, 5, 7]), Some(3));
        assert!(hill.pending().is_none());
        assert_eq!(hill.grid(), &original_grid);
        assert_same_mesh(hill.mesh(), &original_mesh);
    }

    /// The platform cell west of the marker, and the ray that fills it.
    ///
    /// The eye is above the summit and the direction drops two and a half cells
    /// for every cell it travels west, so the ray enters the top face of the slab
    /// cell below `WEST` and leaves the one empty cell above it as the target.
    const WEST: Cell = [7, 6, 8];

    fn west_eye() -> Vec3 {
        Vec3::new(8.5, 8.5, 8.5)
    }

    fn west_look() -> Vec3 {
        Vec3::new(-1.0, -2.5, 0.0)
    }

    /// A feet pose clear of both the marker cell and `WEST`.
    fn clear_feet() -> Vec3 {
        Vec3::new(9.5, 6.0, 8.5)
    }

    fn hit_at(cell: [i32; 3], face: Option<FaceDir>) -> Hit {
        Hit {
            cell,
            face,
            distance: 1.0,
        }
    }

    #[test]
    fn a_move_places_the_held_index_across_the_entered_face() {
        let paired = pair();
        let mut hill = hill();
        let removal = hill
            .remove_from(marker_eye(), marker_look())
            .expect("the marker ray hits within reach");
        assert_eq!(removal.cell, MARKER);
        assert_eq!(hill.solid_count(), 947);

        let placement = hill
            .place_from(west_eye(), west_look(), clear_feet())
            .expect("the held block goes on the slab cell's far side");
        assert_eq!(placement.cell, WEST);
        assert_eq!(placement.index, MARKER_INDEX);
        assert_eq!(placement.from, MARKER);
        assert_eq!(placement.hit.cell, [7, 5, 8]);
        assert_eq!(placement.hit.face, Some(FaceDir::PosY));
        assert!(
            (2.6..=REACH).contains(&placement.hit.distance),
            "the entered face is two and a half cells down: {}",
            placement.hit.distance
        );

        // The block moved, it was not copied: the world has the same count, the
        // source cell stays air and the slot is used up.
        assert_eq!(hill.solid_count(), 948);
        assert_eq!(hill.index(MARKER), Some(AIR));
        assert_eq!(hill.index(WEST), Some(MARKER_INDEX));
        assert!(hill.pending().is_none());
        assert!(hill.grid().is_solid(WEST));
        assert!(!hill.grid().is_solid(MARKER));

        // An independent oracle: the plain fixture, minus the restorable marker
        // cell, plus the one cell the placement filled.
        let mut expected = grid_of(&paired.without_marker);
        assert!(expected.set_solid(WEST, true));
        assert_eq!(hill.grid(), &expected);
    }

    #[test]
    fn placing_against_the_face_the_removal_exposed_puts_the_block_back() {
        let paired = pair();
        let mut hill = hill();
        hill.remove_from(marker_eye(), marker_look())
            .expect("the marker ray hits within reach");

        // Straight down into the emptied cell: the entered face is its own floor,
        // so the held block goes back exactly where it came from. Standing on the
        // cell's top face is a contact, not an overlap.
        let placement = hill
            .place_from(
                Vec3::new(8.5, 7.2, 8.5),
                Vec3::new(0.0, -1.0, 0.0),
                Vec3::new(8.5, 7.0, 8.5),
            )
            .expect("the emptied cell's floor is in reach");
        assert_eq!(placement.cell, MARKER);
        assert_eq!(placement.from, MARKER);
        assert_eq!(placement.index, MARKER_INDEX);
        assert!(hill.pending().is_none());
        assert_eq!(hill.solid_count(), 948);
        assert_eq!(hill.index(MARKER), Some(MARKER_INDEX));
        assert_eq!(hill.grid(), &grid_of(&paired.with_marker));
    }

    #[test]
    fn every_placement_refusal_leaves_the_held_block_and_the_revision_alone() {
        let mut hill = hill();

        // Nothing is held before a removal.
        assert_eq!(
            hill.place_from(west_eye(), west_look(), clear_feet()),
            Err(EditError::NothingPending)
        );

        // The guards a picked hit cannot reach: no entered face, a neighbour that
        // already holds a block, and a neighbour outside the chunk.
        assert_eq!(
            hill.placeable(&hit_at([8, 5, 8], None)),
            Err(EditError::NoFace)
        );
        assert_eq!(
            hill.placeable(&hit_at([8, 5, 8], Some(FaceDir::PosY))),
            Err(EditError::Occupied),
            "the marker sits on that cell's top face"
        );
        assert_eq!(
            hill.placeable(&hit_at([0, 0, 0], Some(FaceDir::NegX))),
            Err(EditError::OutsideWorld)
        );
        assert_eq!(
            hill.placeable(&hit_at([15, 15, 15], Some(FaceDir::PosY))),
            Err(EditError::OutsideWorld)
        );

        hill.remove_from(marker_eye(), marker_look())
            .expect("the marker ray hits within reach");
        let pending = hill.pending();
        let grid = hill.grid().clone();
        let mesh = hill.mesh().clone();

        // No solid cell that way.
        assert_eq!(
            hill.place_from(marker_eye(), Vec3::new(0.0, 0.0, 1.0), clear_feet()),
            Err(EditError::Miss)
        );
        // The eye is inside a solid cell, so the ray enters no face.
        assert_eq!(
            hill.place_from(
                Vec3::new(8.5, 5.5, 8.5),
                Vec3::new(0.0, -1.0, 0.0),
                clear_feet()
            ),
            Err(EditError::NoFace)
        );
        // A zero direction is a ray error, not a miss.
        assert_eq!(
            hill.place_from(marker_eye(), Vec3::ZERO, clear_feet()),
            Err(EditError::Ray(RayError::ZeroDirection))
        );
        // The player box stands in the destination cell.
        assert_eq!(
            hill.place_from(west_eye(), west_look(), Vec3::new(7.5, 6.0, 8.5)),
            Err(EditError::PlayerOverlap)
        );

        // Every refusal above changed nothing: the same held block, the same
        // revision and the same derived geometry.
        assert_eq!(hill.pending(), pending);
        assert_eq!(hill.solid_count(), 947);
        assert_eq!(hill.index(WEST), Some(AIR));
        assert_eq!(hill.grid(), &grid);
        assert_same_mesh(hill.mesh(), &mesh);

        // The player clear of the cell makes the very same placement succeed, so
        // the refusals were retryable rather than final.
        let placement = hill
            .place_from(west_eye(), west_look(), clear_feet())
            .expect("a clear player box accepts the same placement");
        assert_eq!(placement.cell, WEST);
        assert_eq!(hill.index(WEST), Some(MARKER_INDEX));
    }

    #[test]
    fn an_undo_after_a_move_restores_only_the_later_removal() {
        let paired = pair();
        let mut hill = hill();
        hill.remove_from(marker_eye(), marker_look())
            .expect("the marker ray hits within reach");
        let placement = hill
            .place_from(west_eye(), west_look(), clear_feet())
            .expect("the held block goes on the slab cell's far side");
        assert_eq!(placement.cell, WEST);
        assert_eq!(hill.solid_count(), 948);

        // A second, independent removal: the grass cell under the summit.
        let second = hill
            .remove_from(Vec3::new(7.5, 8.0, 7.5), Vec3::new(0.0, -1.0, 0.0))
            .expect("the grass top is in reach from above");
        assert_eq!(second.cell, [7, 5, 7]);
        assert_eq!(second.index, 3);
        assert_eq!(hill.solid_count(), 947);

        // The undo puts that one block back and nothing else. This was refused
        // as a staging failure while the check compared the whole chunk with the
        // pristine fixture, because the chunk no longer equals it.
        let restored = hill
            .restore(Vec3::new(7.5, 6.0, 7.5))
            .expect("the grass top face holds the player clear");
        assert_eq!(
            restored,
            Restore {
                cell: [7, 5, 7],
                index: 3,
            }
        );
        assert_eq!(hill.solid_count(), 948);
        assert_eq!(hill.index([7, 5, 7]), Some(3));
        assert_eq!(
            hill.index(WEST),
            Some(MARKER_INDEX),
            "the completed move is untouched by the undo"
        );
        assert_eq!(hill.index(MARKER), Some(AIR), "the block did not come back");
        assert!(hill.pending().is_none());

        let mut expected = grid_of(&paired.with_marker);
        assert!(expected.set_solid(MARKER, false));
        assert!(expected.set_solid(WEST, true));
        assert_eq!(hill.grid(), &expected);
    }
}
