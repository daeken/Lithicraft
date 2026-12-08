//! One bounded controller session per stdio host.
//!
//! A host is the MCP server process a controller launches on its own stdin and
//! stdout. Two controllers therefore mean two independent processes, each with
//! its own session slot: there is no registry, no hub, no shared world and no
//! network here. What one host's session does cannot reach another host's.
//!
//! The session is deliberately tiny. It holds an opaque id, which slab of the
//! fixed synthetic fixture carries the marker, the number of accepted inputs
//! and the number of completed frames. The target is a constant: callers cannot
//! name a server, address, path, command or credential.

use serde_json::{Value, json};

use crate::scene::Scene;

/// The only target this host can render. It is a fixed, in-process value, not a
/// caller argument.
pub const TARGET: &str = "synthetic-render-fixture";

/// Completed frames are numbered from one in evidence file names; the session
/// reports the count after the frame that just finished.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameContext {
    pub session_id: String,
    pub marker_slab: u8,
    pub revision: u64,
    /// Frames completed before this one. The next frame index is `frames + 1`.
    pub frames: u64,
}

#[derive(Clone, Debug)]
struct Live {
    id: String,
    marker_slab: u8,
    revision: u64,
    frames: u64,
}

#[derive(Clone, Debug)]
struct Closed {
    id: String,
    marker_slab: u8,
    revision: u64,
    frames: u64,
}

#[derive(Clone, Debug)]
enum Slot {
    Empty,
    Open(Live),
    Closed(Closed),
}

/// The session slot owned by one host process.
#[derive(Clone, Debug)]
pub struct HostSessions {
    launch_id: String,
    slot: Slot,
}

impl Default for HostSessions {
    fn default() -> Self {
        Self::new()
    }
}

impl HostSessions {
    /// Creates an empty slot with an opaque id for this process launch.
    pub fn new() -> Self {
        Self {
            launch_id: opaque_id("launch"),
            slot: Slot::Empty,
        }
    }

    /// Opaque per-launch id; stable for the life of the process.
    pub fn launch_id(&self) -> &str {
        &self.launch_id
    }

    /// Opens the one session this host allows.
    ///
    /// Fails without changing state when a session is already open. After a
    /// close, opening again creates a fresh session id in the same launch.
    pub fn open(&mut self) -> Result<Value, String> {
        if let Slot::Open(live) = &self.slot {
            return Err(format!(
                "session {} is already open; close it before opening another",
                live.id
            ));
        }
        let live = Live {
            id: opaque_id("session"),
            marker_slab: default_marker_slab(),
            revision: 0,
            frames: 0,
        };
        let document = document(
            &self.launch_id,
            "open",
            Some(&live.id),
            Some(live.marker_slab),
            live.revision,
            live.frames,
        );
        self.slot = Slot::Open(live);
        Ok(document)
    }

    /// The typed state document, whatever the slot currently holds.
    pub fn state_document(&self) -> Value {
        match &self.slot {
            Slot::Empty => document(&self.launch_id, "none", None, None, 0, 0),
            Slot::Open(live) => document(
                &self.launch_id,
                "open",
                Some(&live.id),
                Some(live.marker_slab),
                live.revision,
                live.frames,
            ),
            Slot::Closed(closed) => document(
                &self.launch_id,
                "closed",
                Some(&closed.id),
                Some(closed.marker_slab),
                closed.revision,
                closed.frames,
            ),
        }
    }

    /// Applies one bounded input to the open session. Any callers that pass an
    /// out-of-range slab are rejected before reaching this point.
    pub fn input(&mut self, marker_slab: u8) -> Result<Value, String> {
        if marker_slab >= marker_slab_count() {
            return Err(format!(
                "marker slab {marker_slab} is outside 0..={}",
                marker_slab_count().saturating_sub(1)
            ));
        }
        match &mut self.slot {
            Slot::Open(live) => {
                live.marker_slab = marker_slab;
                live.revision += 1;
                Ok(document(
                    &self.launch_id,
                    "open",
                    Some(&live.id),
                    Some(live.marker_slab),
                    live.revision,
                    live.frames,
                ))
            }
            Slot::Closed(closed) => Err(format!(
                "session {} is closed; call session_open to start a new one",
                closed.id
            )),
            Slot::Empty => Err("no session is open; call session_open first".to_owned()),
        }
    }

    /// Closes the open session. A close when nothing is open is an error rather
    /// than a silent no-op, so a controller can tell the difference.
    pub fn close(&mut self) -> Result<Value, String> {
        let closed = match &self.slot {
            Slot::Open(live) => Closed {
                id: live.id.clone(),
                marker_slab: live.marker_slab,
                revision: live.revision,
                frames: live.frames,
            },
            Slot::Closed(closed) => {
                return Err(format!("session {} is already closed", closed.id));
            }
            Slot::Empty => return Err("no open session to close".to_owned()),
        };
        let document = document(
            &self.launch_id,
            "closed",
            Some(&closed.id),
            Some(closed.marker_slab),
            closed.revision,
            closed.frames,
        );
        self.slot = Slot::Closed(closed);
        Ok(document)
    }

    /// Reads the state a frame must render from, without changing it.
    pub fn begin_frame(&self) -> Result<FrameContext, String> {
        match &self.slot {
            Slot::Open(live) => Ok(FrameContext {
                session_id: live.id.clone(),
                marker_slab: live.marker_slab,
                revision: live.revision,
                frames: live.frames,
            }),
            Slot::Closed(closed) => Err(format!(
                "session {} is closed; call session_open to start a new one",
                closed.id
            )),
            Slot::Empty => Err("no session is open; call session_open first".to_owned()),
        }
    }

    /// Records a completed frame and returns the updated state document. A
    /// failed or abandoned render never calls this, so the count stays honest.
    pub fn complete_frame(&mut self, session_id: &str) -> Result<Value, String> {
        match &mut self.slot {
            Slot::Open(live) if live.id == session_id => {
                live.frames += 1;
                Ok(document(
                    &self.launch_id,
                    "open",
                    Some(&live.id),
                    Some(live.marker_slab),
                    live.revision,
                    live.frames,
                ))
            }
            Slot::Open(live) => Err(format!(
                "session {} changed while the frame was rendering",
                live.id
            )),
            Slot::Closed(closed) => Err(format!(
                "session {} was closed while the frame was rendering",
                closed.id
            )),
            Slot::Empty => Err("the session disappeared while the frame was rendering".to_owned()),
        }
    }
}

/// The fixture scene for one bounded marker-slab input.
///
/// The marker keeps the default scene colour and is placed at the centre of the
/// chosen slab, so the renderer's own marker check stays meaningful. The default
/// slab returns the untouched `Scene::default_smoke()`, which is what keeps a
/// session frame byte-identical to `render_scene` with `scene: "default"`.
pub fn scene_for_marker_slab(marker_slab: u8) -> Scene {
    let mut scene = Scene::default_smoke();
    if marker_slab == default_marker_slab() {
        return scene;
    }
    if let Some(slab) = scene.slabs.get(usize::from(marker_slab)).copied() {
        let [x, z] = slab.center_xz();
        scene.place_marker_on_slab(x, z);
    }
    scene
}

/// Index of the slab the default scene puts its marker on (the tallest one).
pub fn default_marker_slab() -> u8 {
    let scene = Scene::default_smoke();
    scene
        .slabs
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.top_y.total_cmp(&b.top_y))
        .map(|(index, _)| index as u8)
        .unwrap_or(0)
}

/// Number of slabs the fixed fixture offers as marker positions.
pub fn marker_slab_count() -> u8 {
    Scene::default_smoke().slabs.len() as u8
}

fn document(
    launch_id: &str,
    state: &str,
    session_id: Option<&str>,
    marker_slab: Option<u8>,
    revision: u64,
    frames: u64,
) -> Value {
    json!({
        "launch_id": launch_id,
        "session_id": session_id,
        "state": state,
        "target": TARGET,
        "marker_slab": marker_slab,
        "revision": revision,
        "frames": frames,
    })
}

/// A 64-bit FNV-1a hash rendered as 16 hex characters. It is opaque: callers
/// must not parse an id, only compare it for identity. The inputs are this
/// process, the clock and a counter, so two hosts launched together still
/// differ.
fn opaque_id(kind: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in format!("{kind}:{}:{nanos}:{counter}", std::process::id()).bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marker_center(scene: &Scene, slab: u8) -> [f32; 2] {
        scene.slabs[usize::from(slab)].center_xz()
    }

    #[test]
    fn ids_are_opaque_unique_and_launch_scoped() {
        let first = HostSessions::new();
        let second = HostSessions::new();
        assert_ne!(first.launch_id(), second.launch_id());
        for id in [first.launch_id(), second.launch_id()] {
            assert_eq!(id.len(), 16, "{id} is not a 16 character opaque id");
            assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
        }

        let mut first = first;
        let opened = first.open().expect("open");
        let session = opened["session_id"]
            .as_str()
            .expect("session id")
            .to_owned();
        assert_ne!(session, first.launch_id());
        assert_eq!(session.len(), 16);
        first.close().expect("close");
        let reopened = first.open().expect("reopen");
        assert_ne!(reopened["session_id"].as_str().unwrap(), session);
        assert_eq!(reopened["launch_id"].as_str().unwrap(), first.launch_id());
    }

    #[test]
    fn lifecycle_is_typed_and_frames_count_only_when_completed() {
        let mut host = HostSessions::new();
        assert_eq!(host.state_document()["state"], "none");
        assert_eq!(host.state_document()["session_id"], Value::Null);
        assert!(host.begin_frame().is_err());
        assert!(host.input(0).is_err());
        assert!(host.close().is_err());

        let opened = host.open().expect("open");
        assert_eq!(opened["state"], "open");
        assert_eq!(opened["revision"], 0);
        assert_eq!(opened["frames"], 0);
        assert_eq!(
            opened["marker_slab"].as_u64(),
            Some(u64::from(default_marker_slab()))
        );
        assert!(host.open().is_err(), "a second session must not open");

        let frame = host.begin_frame().expect("frame context");
        assert_eq!(frame.frames, 0);
        assert_eq!(frame.marker_slab, default_marker_slab());
        assert!(host.complete_frame("not-the-session").is_err());
        let after = host.complete_frame(&frame.session_id).expect("complete");
        assert_eq!(after["frames"], 1);

        let input = host.input(0).expect("input");
        assert_eq!(input["marker_slab"], 0);
        assert_eq!(input["revision"], 1);
        assert_eq!(host.state_document()["marker_slab"], 0);
        assert!(host.input(marker_slab_count()).is_err());

        let closed = host.close().expect("close");
        assert_eq!(closed["state"], "closed");
        assert_eq!(closed["frames"], 1);
        assert_eq!(host.state_document()["state"], "closed");
        assert!(host.begin_frame().is_err());
        assert!(host.input(0).is_err());
        assert!(host.close().is_err());

        let reopened = host.open().expect("reopen");
        assert_ne!(reopened["session_id"], closed["session_id"]);
        assert_eq!(reopened["launch_id"], closed["launch_id"]);
        assert_eq!(reopened["revision"], 0);
        assert_eq!(reopened["frames"], 0);
    }

    /// The smallest advertised frame size must still satisfy the renderer's
    /// own marker check for every bounded input, or `session_frame` would
    /// advertise a size it cannot honestly return.
    #[test]
    fn every_slab_renders_at_the_minimum_frame_size() {
        for slab in 0..marker_slab_count() {
            let scene = scene_for_marker_slab(slab);
            let outcome = crate::render_slice::render_scene(
                &scene,
                &format!("fixture slab {slab}"),
                crate::render_slice::MIN_WIDTH,
                crate::render_slice::MIN_HEIGHT,
            )
            .unwrap_or_else(|error| panic!("slab {slab}: {error:#}"));
            assert!(
                outcome
                    .stats
                    .looks_like_marker(crate::render_slice::MIN_MARKER_PIXELS),
                "slab {slab} at the minimum size shows {} marker pixels",
                outcome.stats.count
            );
        }
    }

    #[test]
    fn every_slab_is_a_deterministic_marker_position() {
        let default = Scene::default_smoke();
        let count = marker_slab_count();
        assert!(count >= 2);
        for slab in 0..count {
            let scene = scene_for_marker_slab(slab);
            let [x, z] = marker_center(&default, slab);
            assert_eq!([scene.marker.x, scene.marker.z], [x, z], "slab {slab}");
            let expected_base = default.slabs[usize::from(slab)].top_y;
            assert_eq!(scene.marker.base_y, expected_base, "slab {slab}");
            assert_eq!(scene.marker.color, default.marker.color, "slab {slab}");
            assert_eq!(scene.slabs, default.slabs, "slab {slab} moved a slab");
        }
        assert_eq!(
            scene_for_marker_slab(default_marker_slab()),
            Scene::default_smoke(),
            "the default input must be exactly the default scene"
        );
        assert_eq!(default_marker_slab(), 3);
        assert_eq!(marker_slab_count(), 4);
    }
}
