//! Pure limits shared by the two desktop windows.
//!
//! [`window`](crate::window) and [`menu_window`](crate::menu_window) each own
//! their own event loop and swapchain, but their surfaces have to make the same
//! two decisions, and both of them have to be checkable without a GPU:
//!
//! * which extent a surface may be configured at ([`SurfaceBounds`]). A
//!   `configure` past the device's texture limit panics inside wgpu, and the
//!   replay after a stale (`Outdated`/`Lost`) surface must only ever name an
//!   extent the device already accepted, so the decision is made before every
//!   `configure` rather than by the driver.
//! * whether a capped `--frames` run may stop cleanly or has to stop as a
//!   failure ([`frame_limit`]). A cap exists so a run with no desktop still ends;
//!   it must not let such a run pass for one that drew.
//!
//! Nothing here touches wgpu, winit or a device: extents and counts are plain
//! numbers, so every decision is unit-tested on a machine with no adapter.

/// The largest window surface these windows will configure, in pixels.
///
/// A 6K display is 6016x3384 = 20.4 Mpx and fits; 8K (7680x4320 = 33.2 Mpx) and
/// the extents a mistyped `--size` or a confused compositor can ask for do not.
/// The device's own `max_texture_dimension_2d` (8192 with wgpu's default limits)
/// applies on top of this, but it bounds each side rather than the area, so on its
/// own it would still allow an 8192x8192 = 67 Mpx surface. The area has to be
/// bounded as well because a surface of that size is not free: the swapchain
/// holds several images of it, and the menu likewise paints and uploads a
/// full-canvas RGBA image at the surface extent on every layout change (96 MB at
/// this cap).
pub const MAX_SURFACE_PIXELS: u64 = 24_000_000;

// The budget has to bind below a default 8192-square texture limit, or the device
// limit alone would be the only thing the area check ever catches.
const _: () = assert!(MAX_SURFACE_PIXELS < 8192 * 8192);

/// Why a surface extent cannot be configured.
///
/// Produced before every `configure`, so an extent the device would reject never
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
                format!("{pixels} px is past this client's {budget} px surface budget")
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
/// Everything the window does with an extent — the size it asks for, the size it
/// actually gets, every resize, and the replay after an `Outdated` surface — goes
/// through this gate, so the surface is only ever configured at a size the device
/// accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceBounds {
    /// The device's `max_texture_dimension_2d`.
    max_side: u32,
    /// This client's own budget, in pixels.
    max_pixels: u64,
}

impl SurfaceBounds {
    /// Bounds for a device whose texture limit is `max_side` px per side.
    pub fn new(max_side: u32) -> Self {
        Self {
            max_side,
            max_pixels: MAX_SURFACE_PIXELS,
        }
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
    pub fn requested(&self, size: (u32, u32)) -> anyhow::Result<(u32, u32)> {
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
    /// This is the size the window *actually* got, which is not necessarily the
    /// one it asked for: the compositor clamps a request to the display. A window
    /// that reports no size yet is configured at 1x1 rather than skipped; an
    /// actual extent past a limit is an error naming the limit.
    pub fn initial(&self, size: (u32, u32)) -> anyhow::Result<(u32, u32)> {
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
/// `frames` is a cap on redraws *handled* — attempts, whether or not a frame could
/// be presented — so a run whose window is occluded, or whose session has no
/// desktop, always terminates. `0` is an interactive run with no cap. A capped
/// run that never presented a frame is a failure, not a quiet success: the cap
/// exists so such a run ends, not so it can pass for a run that drew something.
pub fn frame_limit(frames: u32, ticks: u32, presented: u32) -> FrameLimit {
    if frames == 0 || ticks < frames {
        FrameLimit::Running
    } else if presented == 0 {
        FrameLimit::ReachedWithoutFrame
    } else {
        FrameLimit::Reached
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bounds whose device texture limit is `max_side`, at this client's budget.
    fn bounds(max_side: u32) -> SurfaceBounds {
        SurfaceBounds::new(max_side)
    }

    #[test]
    fn a_normal_window_is_accepted_and_a_zero_extent_is_not() {
        let bounds = bounds(8192);
        assert_eq!(bounds.max_side, 8192);
        assert_eq!(bounds.max_pixels, MAX_SURFACE_PIXELS);
        assert_eq!(bounds.check(960, 540), Ok(()));
        assert_eq!(bounds.check(1, 1), Ok(()));
        assert_eq!(bounds.check(0, 540), Err(ExtentRejection::Empty));
        assert_eq!(bounds.check(960, 0), Err(ExtentRejection::Empty));
    }

    #[test]
    fn the_device_limit_that_was_hit_is_named() {
        let bounds = bounds(512);
        assert_eq!(
            bounds.check(513, 100),
            Err(ExtentRejection::TooWide {
                width: 513,
                max: 512
            })
        );
        assert_eq!(
            bounds.check(100, 513),
            Err(ExtentRejection::TooTall {
                height: 513,
                max: 512
            })
        );
        assert_eq!(
            bounds.check(512, 512),
            Ok(()),
            "the limit itself is allowed"
        );

        let why = ExtentRejection::TooWide {
            width: 900,
            max: 512,
        }
        .describe();
        assert!(why.contains("900") && why.contains("512"), "{why}");
    }

    #[test]
    fn the_pixel_budget_binds_under_a_default_device_limit() {
        let bounds = bounds(16384);
        // A 6K panel fits; 8K is past the client's own budget.
        assert_eq!(bounds.check(6016, 3384), Ok(()));
        let refused = bounds.check(7680, 4320).expect_err("8K is past the budget");
        assert_eq!(
            refused,
            ExtentRejection::TooManyPixels {
                pixels: 7680u64 * 4320,
                budget: MAX_SURFACE_PIXELS
            }
        );
        assert!(refused.describe().contains(&MAX_SURFACE_PIXELS.to_string()));
        // The budget is an area, not a side, so a long thin strip fits.
        assert_eq!(bounds.check(16384, 1), Ok(()));
    }

    #[test]
    fn a_refused_resize_keeps_the_last_accepted_extent_and_a_valid_one_recovers() {
        let bounds = bounds(512);
        // The surface starts at an extent the device accepted.
        let mut current = (512u32, 512u32);
        assert_eq!(bounds.check(current.0, current.1), Ok(()));
        assert_eq!(bounds.resize(current, current), ResizeDecision::Unchanged);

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
            match bounds.resize(current, requested) {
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
                    assert_eq!(why, bounds.check(requested.0, requested.1).unwrap_err());
                }
            }
            // The invariant that keeps an `Outdated` replay honest: whatever the
            // window would configure now is an extent the bounds accept.
            assert_eq!(bounds.check(current.0, current.1), Ok(()));
        }

        assert_eq!(current, (64, 64), "the last accepted resize wins");
        assert!(
            accepted.contains(&(300, 200)),
            "a resize that fits after a refusal has to be accepted: {accepted:?}"
        );
        assert_eq!(accepted.len(), 3, "only the two fitting requests moved it");
    }

    #[test]
    fn the_requested_size_is_gated_before_the_window_is_drawn() {
        let bounds = bounds(512);
        assert_eq!(bounds.requested((300, 200)).unwrap(), (300, 200));
        assert_eq!(bounds.requested((512, 512)).unwrap(), (512, 512));
        let zero = bounds.requested((0, 200)).unwrap_err().to_string();
        assert!(
            zero.contains(&ExtentRejection::Empty.describe()),
            "a zero --size cannot be drawn: {zero}"
        );

        let error = bounds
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
    fn the_actual_window_extent_is_gated_before_the_first_configure() {
        let bounds = bounds(512);
        assert_eq!(bounds.initial((300, 200)).unwrap(), (300, 200));
        assert_eq!(
            bounds.initial((0, 0)).unwrap(),
            (1, 1),
            "a window that reports no size yet starts at 1x1"
        );

        let error = bounds
            .initial((900, 200))
            .expect_err("past the device limit");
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
}
