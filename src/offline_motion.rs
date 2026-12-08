//! Renderer-agnostic first-person view and walking model for offline play.
//!
//! This is the offline movement slice: yaw/pitch view angles, a held-key set,
//! a movement intent in the player's local frame, and a world-space pose that
//! a host can hand to the renderer. It is deliberately independent of the
//! window, the GPU, the protocol code and the clock:
//!
//! * **In:** the host calls [`Motion::look`] with a pointer delta, and
//!   [`Motion::press`] / [`Motion::release`] for movement keys. It calls
//!   [`Motion::clear_held`] when the window loses focus, so no key stays stuck
//!   down while the player is not driving the client.
//! * **Out, pose:** [`Motion::position`], [`Motion::eye`] and
//!   [`Motion::view_frame`] give a right-handed eye/target/up triple in the
//!   exact shape `render::Camera` expects. The host decides where that camera
//!   goes; this module never imports the renderer.
//! * **Out, intent:** [`Motion::intent`] is the same movement decision as a
//!   unit local-frame vector, so a host can drive animation, sound or a
//!   different collision system from the same input without re-deriving it.
//!
//! # Axis and angle convention
//!
//! The world is right-handed with +Y up, the same basis `render::Camera` uses
//! when it builds `Mat4::look_at_rh(eye, target, up)` with `up = +Y`.
//!
//! * At yaw = 0, pitch = 0 the view looks toward **-Z** (the camera's forward
//!   axis), with +X to the right and +Y up. That is the standard right-handed
//!   camera basis, so `forward x right` points down and `right x up` points
//!   backward.
//! * Yaw is measured in radians and grows **counter-clockwise seen from
//!   above** (+Y): +90 degrees looks toward -X. A rightward pointer motion is
//!   therefore a *negative* yaw delta; the sign lives in one documented place
//!   instead of being guessed at each call site.
//! * Pitch is in radians, positive **up** toward +Y, and clamped to
//!   `+-PITCH_LIMIT` (just under 90 degrees) so the forward axis never becomes
//!   parallel to `up` and `look_at_rh` stays well-defined.
//!
//! With those definitions the basis vectors are:
//!
//! ```text
//! forward      = (-sin(yaw) * cos(pitch),  sin(pitch), -cos(yaw) * cos(pitch))
//! flat forward = (-sin(yaw),               0,          -cos(yaw))
//! flat right   = ( cos(yaw),               0,          -sin(yaw))
//! ```
//!
//! # Input handling
//!
//! * Held keys are digital (pressed or not), so the local intent is built
//!   from -1/0/+1 axes. Opposing keys cancel; any non-idle combination is
//!   normalized to unit length, so moving diagonally is not faster than moving
//!   straight.
//! * A view delta with a non-finite component is rejected and leaves the view
//!   untouched. So is a non-finite or negative step delta, and a non-finite
//!   position. Inputs are never silently clamped into something plausible.
//! * A finite step delta is bounded by [`MAX_STEP_SECONDS`]. After a hitch or a
//!   suspended process the model advances by at most that much, instead of
//!   teleporting across the world; the host's clock is still the host's job.
//! * There is no time source here: [`Motion::step`] takes the delta explicitly,
//!   so a replay of the same calls produces the same pose.
//!
//! # Explicitly not implemented
//!
//! * No collision, gravity, jumping, sneaking, sprinting, swimming, flying,
//!   inertia or friction. Movement is horizontal-only, at a constant speed,
//!   through whatever geometry surrounds the player.
//! * No claim of compatibility with Bedrock movement physics, speeds, eye
//!   height or sensitivity settings. The constants are this slice's own and
//!   exist to make the model testable.
//! * No pointer capture, key mapping, gamepad, touch, or display of any kind,
//!   and no networking, world, chunk or entity awareness.
//!
//! # Testing
//!
//! The module needs only `glam` beyond std, so its tests are deterministic and
//! run without a window, a GPU or a server. Once wired into the crate:
//!
//! ```text
//! cargo test --offline offline_motion
//! ```

#![forbid(unsafe_code)]

use glam::{Vec2, Vec3};

/// Largest step, in seconds, that one [`Motion::step`] may apply.
///
/// Anything longer is clamped to this value, so a paused or stalled frame loop
/// cannot move the pose by an unbounded distance.
pub const MAX_STEP_SECONDS: f32 = 0.25;

/// Horizontal walking speed in world units per second.
///
/// This is a round number chosen for this offline slice; it is not a claim
/// about Bedrock movement speed.
pub const WALK_SPEED: f32 = 4.0;

/// Height of the eye above the feet, in world units.
///
/// Chosen for the slice; not a claim about Bedrock's player model.
pub const EYE_HEIGHT: f32 = 1.6;

/// Maximum absolute pitch in radians, just under 90 degrees.
///
/// Keeping the forward axis strictly off the `up` axis keeps `look_at_rh`
/// well-conditioned and the flat basis vectors defined.
pub const PITCH_LIMIT: f32 = std::f32::consts::FRAC_PI_2 - 1.0e-3;

const _: () = assert!(PITCH_LIMIT < std::f32::consts::FRAC_PI_2);

/// Wraps a yaw into `[-PI, PI)` so unbounded turning cannot lose precision or
/// leave the canonical range.
fn wrap_yaw(yaw: f32) -> f32 {
    let two_pi = std::f32::consts::TAU;
    let wrapped = (yaw + std::f32::consts::PI).rem_euclid(two_pi) - std::f32::consts::PI;
    if wrapped == std::f32::consts::PI {
        -std::f32::consts::PI
    } else {
        wrapped
    }
}

/// First-person yaw and pitch, in radians, with a documented fixed basis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewAngles {
    yaw: f32,
    pitch: f32,
}

impl Default for ViewAngles {
    /// Level, looking toward -Z.
    fn default() -> Self {
        Self {
            yaw: 0.0,
            pitch: 0.0,
        }
    }
}

impl ViewAngles {
    /// A view at `yaw` and `pitch` radians; pitch is clamped to
    /// `+-PITCH_LIMIT` and yaw is wrapped into `[-PI, PI)`.
    ///
    /// Returns `None` when either angle is not finite; no partially applied
    /// view is produced.
    pub fn new(yaw: f32, pitch: f32) -> Option<Self> {
        let mut view = Self::default();
        view.set(yaw, pitch).then_some(view)
    }

    /// The yaw in radians, in `[-PI, PI)`.
    pub fn yaw(self) -> f32 {
        self.yaw
    }

    /// The pitch in radians, in `[-PITCH_LIMIT, PITCH_LIMIT]`.
    pub fn pitch(self) -> f32 {
        self.pitch
    }

    /// Replaces both angles. Returns `false`, leaving the view untouched, if
    /// either angle is not finite.
    pub fn set(&mut self, yaw: f32, pitch: f32) -> bool {
        if !yaw.is_finite() || !pitch.is_finite() {
            return false;
        }
        self.yaw = wrap_yaw(yaw);
        self.pitch = pitch.clamp(-PITCH_LIMIT, PITCH_LIMIT);
        true
    }

    /// Applies a pointer delta, in radians.
    ///
    /// Positive yaw turns left (counter-clockwise from above), so a host maps
    /// pointer motion to the right to a negative yaw delta. Pitch is clamped
    /// after the addition. Returns `false`, leaving the view untouched, if
    /// either delta is not finite or the combined yaw would overflow.
    pub fn look(&mut self, delta_yaw: f32, delta_pitch: f32) -> bool {
        if !delta_yaw.is_finite() || !delta_pitch.is_finite() {
            return false;
        }
        let yaw = self.yaw + delta_yaw;
        let pitch = self.pitch + delta_pitch;
        if !yaw.is_finite() || !pitch.is_finite() {
            return false;
        }
        self.set(yaw, pitch)
    }

    /// Unit view direction: -Z at zero angles, +Y straight up.
    pub fn forward(self) -> Vec3 {
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        let (sin_pitch, cos_pitch) = self.pitch.sin_cos();
        Vec3::new(-sin_yaw * cos_pitch, sin_pitch, -cos_yaw * cos_pitch)
    }

    /// Unit horizontal view direction, ignoring pitch.
    pub fn flat_forward(self) -> Vec3 {
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        Vec3::new(-sin_yaw, 0.0, -cos_yaw)
    }

    /// Unit horizontal right-hand direction, ignoring pitch.
    pub fn flat_right(self) -> Vec3 {
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        Vec3::new(cos_yaw, 0.0, -sin_yaw)
    }
}

/// A movement key the offline session reacts to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveKey {
    Forward,
    Back,
    Left,
    Right,
}

impl MoveKey {
    /// Every key, in a fixed order.
    pub const ALL: [MoveKey; 4] = [
        MoveKey::Forward,
        MoveKey::Back,
        MoveKey::Left,
        MoveKey::Right,
    ];

    /// A stable index into the held-key bitmask.
    fn index(self) -> u8 {
        match self {
            MoveKey::Forward => 0,
            MoveKey::Back => 1,
            MoveKey::Left => 2,
            MoveKey::Right => 3,
        }
    }

    fn bit(self) -> u8 {
        1 << self.index()
    }
}

/// Movement as a local-frame axis pair: forward/back and right/left.
///
/// Each axis is -1, 0 or +1 for digital keys, but the type does not assume
/// that: [`MoveIntent::direction`] normalizes any non-zero pair.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MoveIntent {
    /// Forward (+) or backward (-).
    pub forward: f32,
    /// Right (+) or left (-).
    pub strafe: f32,
}

impl MoveIntent {
    /// Whether no movement key is held, or the held keys cancel out.
    pub fn is_idle(self) -> bool {
        self.forward == 0.0 && self.strafe == 0.0
    }

    /// The local-frame direction, `x` right and `y` forward, as a unit vector;
    /// `None` when idle or when the axes are not finite.
    pub fn direction(self) -> Option<Vec2> {
        let local = Vec2::new(self.strafe, self.forward);
        let length = local.length();
        if length.is_finite() && length > 0.0 {
            Some(local / length)
        } else {
            None
        }
    }

    /// The intent rotated into world space for `view`, horizontal and at most
    /// unit length; zero when idle.
    pub fn world_direction(self, view: ViewAngles) -> Vec3 {
        match self.direction() {
            Some(local) => {
                (view.flat_right() * local.x + view.flat_forward() * local.y).normalize_or_zero()
            }
            None => Vec3::ZERO,
        }
    }
}

/// Eye, target and up for a right-handed camera.
///
/// Same fields and basis as `render::Camera`; the target is one unit ahead of
/// the eye, so a host can use it directly or place it further away.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewFrame {
    pub eye: Vec3,
    pub target: Vec3,
    pub up: Vec3,
}

/// One player's view, held keys and world-space pose.
///
/// The model owns the held-key set so that focus loss has a single, testable
/// answer: [`Motion::clear_held`] drops every key without moving or turning the
/// player. It has no clock and no randomness, so replaying the same calls
/// produces the same pose.
#[derive(Clone, Debug, PartialEq)]
pub struct Motion {
    view: ViewAngles,
    /// Feet position in world units; eye is this plus [`EYE_HEIGHT`] on +Y.
    position: Vec3,
    /// Bitmask of held [`MoveKey`]s, indexed by [`MoveKey::index`].
    held: u8,
}

impl Default for Motion {
    /// Standing at the origin, level and looking toward -Z.
    fn default() -> Self {
        Self {
            view: ViewAngles::default(),
            position: Vec3::ZERO,
            held: 0,
        }
    }
}

impl Motion {
    /// A model standing at `position` (the feet), level and looking toward -Z.
    ///
    /// Returns `None` if any component of `position` is not finite.
    pub fn new(position: Vec3) -> Option<Self> {
        let mut motion = Self::default();
        motion.set_position(position).then_some(motion)
    }

    /// The current view angles.
    pub fn view(&self) -> ViewAngles {
        self.view
    }

    /// Feet position.
    pub fn position(&self) -> Vec3 {
        self.position
    }

    /// Eye position: feet plus [`EYE_HEIGHT`] on +Y.
    pub fn eye(&self) -> Vec3 {
        self.position + Vec3::Y * EYE_HEIGHT
    }

    /// Unit view direction.
    pub fn forward(&self) -> Vec3 {
        self.view.forward()
    }

    /// Eye, target and up for a right-handed camera in the render module's
    /// basis.
    pub fn view_frame(&self) -> ViewFrame {
        let eye = self.eye();
        ViewFrame {
            eye,
            target: eye + self.forward(),
            up: Vec3::Y,
        }
    }

    /// Moves the feet to `position`. Returns `false`, leaving the pose
    /// untouched, if any component is not finite.
    pub fn set_position(&mut self, position: Vec3) -> bool {
        if !(position.x.is_finite() && position.y.is_finite() && position.z.is_finite()) {
            return false;
        }
        self.position = position;
        true
    }

    /// Sets the view. See [`ViewAngles::set`].
    pub fn set_view(&mut self, yaw: f32, pitch: f32) -> bool {
        self.view.set(yaw, pitch)
    }

    /// Applies a pointer delta. See [`ViewAngles::look`].
    pub fn look(&mut self, delta_yaw: f32, delta_pitch: f32) -> bool {
        self.view.look(delta_yaw, delta_pitch)
    }

    /// Whether `key` is currently held.
    pub fn is_held(&self, key: MoveKey) -> bool {
        self.held & key.bit() != 0
    }

    /// Presses or releases `key`; repeated presses are idempotent.
    pub fn set_held(&mut self, key: MoveKey, held: bool) {
        if held {
            self.held |= key.bit();
        } else {
            self.held &= !key.bit();
        }
    }

    /// Presses `key`.
    pub fn press(&mut self, key: MoveKey) {
        self.set_held(key, true);
    }

    /// Releases `key`.
    pub fn release(&mut self, key: MoveKey) {
        self.set_held(key, false);
    }

    /// Releases every key without changing the view or the pose.
    ///
    /// The host calls this when the window loses focus or input is otherwise
    /// detached, so the player does not keep walking on a key-up it never saw.
    pub fn clear_held(&mut self) {
        self.held = 0;
    }

    /// The movement keys as a local-frame intent; opposing keys cancel and
    /// diagonals come out normalized.
    pub fn intent(&self) -> MoveIntent {
        let held = |key: MoveKey| f32::from(u8::from(self.is_held(key)));
        MoveIntent {
            forward: held(MoveKey::Forward) - held(MoveKey::Back),
            strafe: held(MoveKey::Right) - held(MoveKey::Left),
        }
    }

    /// Advances the pose by up to `delta_seconds` of horizontal walking.
    ///
    /// The delta is clamped to [`MAX_STEP_SECONDS`]. Returns `false`, leaving
    /// the pose untouched, when the delta is not finite or is negative; a zero
    /// delta is accepted and does nothing. The vertical position never changes:
    /// this model has no gravity, collision or jumping.
    pub fn step(&mut self, delta_seconds: f32) -> bool {
        if !delta_seconds.is_finite() || delta_seconds < 0.0 {
            return false;
        }
        let delta = delta_seconds.min(MAX_STEP_SECONDS);
        let world = self.intent().world_direction(self.view);
        self.position += world * (WALK_SPEED * delta);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI};

    fn assert_close(actual: Vec3, expected: Vec3) {
        assert!(
            (actual - expected).length() <= 1.0e-5,
            "{actual:?} != {expected:?}"
        );
    }

    fn turned(yaw: f32, pitch: f32) -> ViewAngles {
        ViewAngles::new(yaw, pitch).expect("finite angles")
    }

    #[test]
    fn default_view_looks_down_negative_z_with_y_up() {
        let view = ViewAngles::default();
        assert_eq!(view.yaw(), 0.0);
        assert_eq!(view.pitch(), 0.0);
        assert_close(view.forward(), Vec3::new(0.0, 0.0, -1.0));
        assert_close(view.flat_forward(), Vec3::new(0.0, 0.0, -1.0));
        assert_close(view.flat_right(), Vec3::X);

        // Right-handed basis: right x up is backward, forward x right is down.
        assert_close(view.flat_right().cross(Vec3::Y), Vec3::Z);
        assert_close(view.forward().cross(view.flat_right()), -Vec3::Y);
    }

    #[test]
    fn yaw_turns_left_and_pitch_turns_up() {
        let left = turned(FRAC_PI_2, 0.0);
        assert_close(left.forward(), Vec3::new(-1.0, 0.0, 0.0));
        assert_close(left.flat_right(), Vec3::new(0.0, 0.0, -1.0));

        let up = turned(0.0, FRAC_PI_4);
        assert!((up.forward().y - FRAC_PI_4.sin()).abs() <= 1.0e-6);
        assert!((up.forward().length() - 1.0).abs() <= 1.0e-6);
        // Pitch tilts the view but never the walking basis.
        assert_close(up.flat_forward(), Vec3::new(0.0, 0.0, -1.0));
    }

    #[test]
    fn pitch_is_clamped_and_forward_stays_defined() {
        let mut view = ViewAngles::default();
        assert!(view.look(0.0, 10.0));
        assert_eq!(view.pitch(), PITCH_LIMIT);
        assert!(view.forward().is_finite());
        assert!((view.forward().length() - 1.0).abs() <= 1.0e-6);
        assert!(view.forward().y > 0.99);

        assert!(view.look(0.0, -100.0));
        assert_eq!(view.pitch(), -PITCH_LIMIT);
        assert!(view.forward().y < -0.99);

        // Set clamps too, and pitch never reaches the up axis.
        assert!(view.set(0.0, 3.0));
        assert_eq!(view.pitch(), PITCH_LIMIT);
    }

    #[test]
    fn nonfinite_view_input_is_rejected_without_change() {
        let mut view = turned(0.5, -0.25);
        let before = view;
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(!view.look(bad, 0.1));
            assert!(!view.look(0.1, bad));
            assert!(!view.set(bad, 0.0));
            assert!(!view.set(0.0, bad));
            assert_eq!(view, before);
        }

        // A huge but finite delta is wrapped, not rejected and not left out
        // of the canonical range; only a non-finite angle is refused.
        let mut huge = ViewAngles::default();
        assert!(huge.look(f32::MAX, 0.0));
        assert!((-PI..PI).contains(&huge.yaw()));
        assert!(huge.forward().is_finite());
    }

    #[test]
    fn yaw_wraps_into_the_canonical_range() {
        let mut view = ViewAngles::default();
        assert!(view.set(3.0 * PI, 0.0));
        assert!((-PI..PI).contains(&view.yaw()));
        assert_close(view.forward(), Vec3::new(0.0, 0.0, 1.0));

        // Four quarter turns return to the start, without unbounded growth.
        let mut spun = ViewAngles::default();
        for _ in 0..4 {
            assert!(spun.look(FRAC_PI_2, 0.0));
        }
        assert!(spun.yaw().abs() <= 1.0e-5);
        assert_close(spun.forward(), ViewAngles::default().forward());
    }

    #[test]
    fn diagonal_intent_is_normalized() {
        let mut motion = Motion::default();
        motion.press(MoveKey::Forward);
        motion.press(MoveKey::Right);
        let intent = motion.intent();
        assert_eq!(intent.forward, 1.0);
        assert_eq!(intent.strafe, 1.0);
        let local = intent.direction().expect("non-idle intent");
        assert!((local.length() - 1.0).abs() <= 1.0e-6);

        let start = motion.position();
        assert!(motion.step(0.1));
        let diagonal = motion.position() - start;
        assert!((diagonal.length() - WALK_SPEED * 0.1).abs() <= 1.0e-5);
        assert!((diagonal.y).abs() <= 1.0e-6);

        // Straight ahead covers exactly the same distance as the diagonal.
        let mut straight = Motion::default();
        straight.press(MoveKey::Forward);
        assert!(straight.step(0.1));
        assert!((straight.position().length() - diagonal.length()).abs() <= 1.0e-5);
        assert!(diagonal.x > 0.0 && diagonal.z < 0.0);
    }

    #[test]
    fn opposing_keys_cancel_and_idle_intent_does_not_move() {
        let mut motion = Motion::default();
        motion.press(MoveKey::Forward);
        motion.press(MoveKey::Back);
        motion.press(MoveKey::Left);
        motion.press(MoveKey::Right);
        assert_eq!(motion.intent(), MoveIntent::default());
        assert!(motion.intent().is_idle());
        assert!(motion.step(0.2));
        assert_eq!(motion.position(), Vec3::ZERO);
    }

    #[test]
    fn strafing_follows_the_view_and_walking_is_horizontal() {
        let mut motion = Motion::default();
        assert!(motion.set_view(FRAC_PI_2, FRAC_PI_4));
        motion.press(MoveKey::Right);
        assert!(motion.step(MAX_STEP_SECONDS));
        assert_close(
            motion.position(),
            Vec3::new(0.0, 0.0, -WALK_SPEED * MAX_STEP_SECONDS),
        );
        assert_eq!(motion.eye().y, EYE_HEIGHT);

        // Backward at yaw 0 walks toward +Z, whatever the pitch.
        let mut back = Motion::default();
        back.press(MoveKey::Back);
        assert!(back.step(0.05));
        assert!(back.position().z > 0.0);
        assert_eq!(back.position().y, 0.0);
    }

    #[test]
    fn clearing_held_keys_stops_movement_and_keeps_the_pose() {
        let mut motion = Motion::new(Vec3::new(8.0, 2.0, -4.0)).expect("finite spawn");
        motion.press(MoveKey::Forward);
        motion.press(MoveKey::Left);
        assert!(motion.step(0.1));
        let pose = motion.position();
        let view = motion.view();
        assert!(pose != Vec3::new(8.0, 2.0, -4.0));

        // Focus loss: every key is released, nothing else changes.
        motion.clear_held();
        for key in MoveKey::ALL {
            assert!(!motion.is_held(key));
        }
        assert!(motion.intent().is_idle());
        assert!(motion.step(1.0));
        assert_eq!(motion.position(), pose);
        assert_eq!(motion.view(), view);

        // Input that arrives after focus returns works again.
        motion.press(MoveKey::Back);
        assert!(motion.step(0.1));
        assert_ne!(motion.position(), pose);
    }

    #[test]
    fn held_keys_are_idempotent() {
        let mut motion = Motion::default();
        motion.press(MoveKey::Forward);
        motion.press(MoveKey::Forward);
        motion.release(MoveKey::Forward);
        motion.release(MoveKey::Forward);
        assert!(motion.intent().is_idle());
        motion.set_held(MoveKey::Right, true);
        assert!(motion.is_held(MoveKey::Right));
        motion.set_held(MoveKey::Right, false);
        assert!(!motion.is_held(MoveKey::Right));
    }

    #[test]
    fn nonfinite_and_negative_steps_are_rejected() {
        let mut motion = Motion::default();
        motion.press(MoveKey::Forward);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.5] {
            assert!(!motion.step(bad), "delta {bad} must be rejected");
            assert_eq!(motion.position(), Vec3::ZERO);
        }
        assert!(motion.step(0.0));
        assert_eq!(motion.position(), Vec3::ZERO);
    }

    #[test]
    fn oversized_steps_are_bounded() {
        let mut motion = Motion::default();
        motion.press(MoveKey::Forward);
        assert!(motion.step(10.0));
        let moved = motion.position().length();
        assert!((moved - WALK_SPEED * MAX_STEP_SECONDS).abs() <= 1.0e-5);
        assert!(moved < WALK_SPEED);

        // Two bounded steps are exactly twice one, for the same total input.
        let mut twice = Motion::default();
        twice.press(MoveKey::Forward);
        assert!(twice.step(MAX_STEP_SECONDS));
        assert!(twice.step(MAX_STEP_SECONDS));
        assert!((twice.position().length() - 2.0 * moved).abs() <= 1.0e-5);
    }

    #[test]
    fn nonfinite_position_is_rejected() {
        let mut motion = Motion::default();
        for bad in [
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::new(0.0, f32::INFINITY, 0.0),
            Vec3::new(0.0, 0.0, f32::NEG_INFINITY),
        ] {
            assert!(!motion.set_position(bad));
            assert_eq!(motion.position(), Vec3::ZERO);
        }
        assert!(Motion::new(Vec3::new(f32::NAN, 0.0, 0.0)).is_none());
        assert!(motion.set_position(Vec3::new(1.0, 2.0, 3.0)));
        assert_eq!(motion.eye(), Vec3::new(1.0, 2.0 + EYE_HEIGHT, 3.0));
    }

    #[test]
    fn view_frame_matches_the_renders_right_handed_camera() {
        let mut motion = Motion::new(Vec3::new(2.0, 3.0, 4.0)).expect("finite spawn");
        assert!(motion.set_view(0.0, 0.0));
        let frame = motion.view_frame();
        assert_eq!(frame.eye, Vec3::new(2.0, 3.0 + EYE_HEIGHT, 4.0));
        assert_eq!(frame.up, Vec3::Y);
        assert_close(frame.target - frame.eye, Vec3::new(0.0, 0.0, -1.0));

        // Transforming the eye's forward point with look_at_rh puts it in
        // front of the camera (negative view-space z) and off-axis points
        // stay on their side, which is the basis render::Camera builds.
        let view = glam::Mat4::look_at_rh(frame.eye, frame.target, frame.up);
        let ahead = view * (frame.eye + Vec3::new(0.0, 0.0, -5.0)).extend(1.0);
        assert!(ahead.z < 0.0);
        let right = view * (frame.eye + Vec3::X).extend(1.0);
        assert!(right.x > 0.0);
        let up = view * (frame.eye + Vec3::Y).extend(1.0);
        assert!(up.y > 0.0);
    }

    #[test]
    fn replaying_a_script_is_deterministic() {
        fn script() -> Motion {
            let mut motion = Motion::new(Vec3::new(-1.5, 4.0, 6.25)).expect("finite spawn");
            assert!(motion.look(0.37, -0.11));
            motion.press(MoveKey::Forward);
            motion.press(MoveKey::Left);
            for _ in 0..5 {
                assert!(motion.step(1.0 / 60.0));
            }
            motion.release(MoveKey::Left);
            assert!(motion.look(-0.9, 0.2));
            for _ in 0..3 {
                assert!(motion.step(0.05));
            }
            motion
        }

        let a = script();
        let b = script();
        assert_eq!(a.view(), b.view());
        assert_eq!(a.position().to_array(), b.position().to_array());
        assert_eq!(a.intent(), b.intent());
        assert_eq!(a.view_frame(), b.view_frame());
    }
}
