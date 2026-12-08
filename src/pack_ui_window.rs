//! The pack-defined JSON UI screen in a real window.
//!
//! Opt-in through `--pack-ui DIR`; nothing else changes. This module is window
//! glue only: [`PackUi`] still does the reading, layout and painting, and
//! [`MenuRenderer`] does the upload and blit. The menu's blit is the presenter
//! here too, so there is no second shader, pipeline or presenter to drift.
//!
//! It is deliberately not part of [`crate::menu_window`]: that module is bound
//! to [`lithicraft::ui::Menu`], the offline Play scene and its walker, and this
//! preview has no menu, no input beyond Escape and no game. Nothing here reads
//! stock assets, connects to a server or changes `--menu`.
//!
//! # Bounds on resize
//!
//! The preview paints at the window's own physical size and only when that size
//! is inside both [`PackUi`]'s canvas budget ([`MAX_CANVAS_SIDE`] per side and
//! [`MAX_CANVAS_PIXELS`] in total) and the texture limit the device actually
//! negotiated (`max_texture_dimension_2d`, 8192 with wgpu's default limits even
//! when the adapter reports more). `plan` decides before the surface is
//! configured, so a refused size never allocates a swapchain or a presenter
//! texture; an unchanged size is not repainted or re-uploaded. A window that
//! grows past a limit keeps the last image, says so once, and recovers on the
//! next resize that fits; it never logs one line per resize event. A transient
//! zero-size resize (the window is minimized or briefly collapsed) is ignored
//! outright. `Outdated`/`Lost` replays only the last accepted size, never the
//! current window size.
//!
//! The starting window must fit both limits; if it does not, the run fails before
//! configuring the surface and names the limits and the size to pass to
//! `--size`.
//!
//! # Bounds on paint work
//!
//! [`PackUi::render`] also validates the layout's aggregate paint work
//! ([`MAX_PAINT_WORK_PIXELS`](lithicraft::pack_ui::MAX_PAINT_WORK_PIXELS)), which
//! depends on the canvas: the same screen can
//! be inside the budget at one window size and past it at another. So the
//! preview paints at a new size *before* it configures the surface or uploads
//! anything, and a refused paint leaves both the swapchain and the presenter
//! texture at the last size that painted. That size is remembered, so dragging
//! across it does not repaint or re-log it, and the next size that paints
//! recovers normally.
//!
//! A `--frames N` run with no presented frame exits non-zero: a window that is
//! occluded from the start must not look like a successful preview to a script.

use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

use lithicraft::pack_ui::{MAX_CANVAS_PIXELS, MAX_CANVAS_SIDE, PackUi, PackUiError};
use lithicraft::ui::paint::Image;

use crate::menu_renderer::MenuRenderer;
use crate::render::{self, Gpu};
use crate::window::preferred_format;

/// Options for the pack UI preview window.
#[derive(Clone, Debug)]
pub struct Options {
    pub title: String,
    pub size: (u32, u32),
    /// Exit after this many redraws (`--frames`); `0` keeps the window open.
    pub max_frames: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            title: "Lithicraft - pack UI preview (no server)".to_string(),
            size: (960, 540),
            max_frames: 0,
        }
    }
}

/// Whether `width` x `height` is a canvas this slice will paint.
///
/// This mirrors [`PackUi::render`]'s own canvas check, so the window can decide
/// before it asks for an allocation.
pub fn canvas_fits(width: u32, height: u32) -> bool {
    width > 0
        && height > 0
        && width <= MAX_CANVAS_SIDE
        && height <= MAX_CANVAS_SIDE
        && u64::from(width) * u64::from(height) <= u64::from(MAX_CANVAS_PIXELS)
}

/// Fails with the preview's own wording when a `width` x `height` canvas cannot
/// be painted.
pub fn check_canvas(width: u32, height: u32) -> Result<()> {
    ensure!(
        canvas_fits(width, height),
        "{}",
        start_error((width, height), MAX_CANVAS_SIDE)
    );
    Ok(())
}

/// The per-side limit a window has to respect: PackUi's canvas side capped by
/// the texture limit the device actually negotiated.
fn side_limit(device_max_side: u32) -> u32 {
    device_max_side.min(MAX_CANVAS_SIDE)
}

/// Whether a window of `width` x `height` can be configured, painted and
/// uploaded at `max_side` per side, where `max_side` already includes
/// [`MAX_CANVAS_SIDE`] and the device texture limit.
fn window_fits(width: u32, height: u32, max_side: u32) -> bool {
    canvas_fits(width, height) && width <= max_side && height <= max_side
}

/// Fails with the preview's own wording when a starting window cannot be
/// configured, painted or uploaded at this device's limits.
fn check_window_size(width: u32, height: u32, max_side: u32) -> Result<()> {
    ensure!(
        window_fits(width, height, max_side),
        "{}",
        start_error((width, height), max_side)
    );
    Ok(())
}

/// Opens a window showing `pack`'s static screen and blocks until it closes (or
/// `max_frames` frames have been presented).
///
pub fn run(pack: PackUi, options: Options) -> Result<()> {
    let event_loop = EventLoop::new().context(
        "creating the event loop (a physical display is required; \
         examples/pack_ui_preview renders the same screen offscreen)",
    )?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let instance = render::create_instance();
    let mut app = App {
        instance,
        pack,
        options,
        state: None,
        ticks: 0,
        presented: 0,
        failure: None,
    };
    event_loop
        .run_app(&mut app)
        .context("running the event loop")?;
    if let Some(message) = app.failure {
        bail!(message);
    }
    Ok(())
}

/// What a resize of the window should do to the image that was last painted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Plan {
    /// The window still has the painted size: no configure, paint or upload.
    Unchanged,
    /// The window is past a pixel or device side limit: keep the current image
    /// and leave the surface configured at its last accepted size.
    Refused,
    /// This exact size already failed to paint (the layout's paint work is
    /// size-dependent): keep the current image and skip the retry, the log and
    /// the configure until some other size paints.
    Skip,
    /// Configure at this size, paint and upload it.
    Paint((u32, u32)),
}

/// Decides what to do for a window of `window` when the presenter holds an
/// image painted at `painted`, the surface accepts `max_side` per side, and
/// `paint_refused_at` is the last size whose paint failed (if any).
fn plan(
    painted: (u32, u32),
    window: (u32, u32),
    max_side: u32,
    paint_refused_at: Option<(u32, u32)>,
) -> Plan {
    if window == painted {
        Plan::Unchanged
    } else if paint_refused_at == Some(window) {
        Plan::Skip
    } else if window_fits(window.0, window.1, max_side) {
        Plan::Paint(window)
    } else {
        Plan::Refused
    }
}

/// The message for a window size the preview refuses.
fn refusal_message(window: (u32, u32), painted: (u32, u32), max_side: u32) -> String {
    format!(
        "pack-ui: window {}x{} is {} pixels, past the preview's {} pixel canvas or {} \
         pixel-per-side limit; keeping the {}x{} image and waiting for a smaller window",
        window.0,
        window.1,
        u64::from(window.0) * u64::from(window.1),
        MAX_CANVAS_PIXELS,
        max_side,
        painted.0,
        painted.1
    )
}

/// The message for a starting window the preview refuses.
fn start_error(window: (u32, u32), max_side: u32) -> String {
    let pixels = u64::from(window.0) * u64::from(window.1);
    format!(
        "the pack preview window would be {}x{} ({} pixels), past the preview's \
         {MAX_CANVAS_PIXELS} pixel canvas or {max_side} pixel-per-side texture limit; pass \
         --size with a smaller window, or render the same screen offscreen with \
         examples/pack_ui_preview",
        window.0, window.1, pixels
    )
}

/// Why a `--frames N` run that presented nothing has to fail, if it did.
///
/// A limited run that never presents a frame is a failed preview, not a
/// finished one: the window was occluded or there is no physical display, so
/// exit non-zero instead of reporting success for no evidence.
fn zero_frame_failure(max_frames: u32, presented: u32) -> Option<&'static str> {
    if max_frames > 0 && presented == 0 {
        Some(
            "the --frames limit was reached without presenting a frame (the window was occluded \
             or there is no physical display); examples/pack_ui_preview renders the same screen \
             offscreen",
        )
    } else {
        None
    }
}

/// Everything that exists only while the window does.
struct WindowState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    gpu: Gpu,
    presenter: MenuRenderer,
    /// Per-side limit for a window's surface and texture: PackUi's canvas side
    /// capped by the device's negotiated `max_texture_dimension_2d`.
    max_side: u32,
    /// Size of the image the presenter currently holds.
    painted: (u32, u32),
    /// Whether the window is currently past a limit, so the skip is reported
    /// once rather than on every resize event.
    refused: bool,
    /// Whether the last paint attempt failed, so the failure is reported once.
    paint_failed: bool,
    /// The last size whose paint failed, so resizing across it again neither
    /// repaints it nor logs it again. Cleared by any successful paint.
    paint_refused_at: Option<(u32, u32)>,
    /// Paints and uploads done so far.
    paints: u32,
}

impl WindowState {
    fn new(instance: &wgpu::Instance, window: Arc<Window>, pack: &PackUi) -> Result<Self> {
        let surface = instance
            .create_surface(window.clone())
            .context("creating the window surface")?;
        let gpu = pollster::block_on(Gpu::init(instance, Some(&surface)))?;
        let max_side = side_limit(gpu.device.limits().max_texture_dimension_2d);

        let capabilities = surface.get_capabilities(&gpu.adapter);
        let format = preferred_format(&capabilities);
        let size = window.inner_size();
        let painted = (size.width.max(1), size.height.max(1));
        // Refuse before the swapchain, the presenter's texture or any upload
        // exists at a size the device would reject or the canvas cannot hold.
        check_window_size(painted.0, painted.1, max_side)?;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: painted.0,
            height: painted.1,
            present_mode: wgpu::PresentMode::AutoVsync,
            alpha_mode: capabilities.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        // Paint before the swapchain exists: the paint-work budget is only known
        // from laying the screen out at this size, and a layout over it must fail
        // the run without a surface configured at that size.
        let image = paint(pack, painted)?;
        surface.configure(&gpu.device, &config);
        let presenter = MenuRenderer::new(&gpu, format, &image);

        Ok(Self {
            window,
            surface,
            config,
            gpu,
            presenter,
            max_side,
            painted,
            refused: false,
            paint_failed: false,
            paint_refused_at: None,
            paints: 1,
        })
    }

    fn resize(&mut self, size: PhysicalSize<u32>, pack: &PackUi) {
        // A minimized or briefly collapsed window has nothing to paint. Leaving
        // the surface and image untouched also means a zero size cannot
        // configure or allocate anything.
        if size.width == 0 || size.height == 0 {
            return;
        }
        let step = plan(
            self.painted,
            (size.width, size.height),
            self.max_side,
            self.paint_refused_at,
        );
        match step {
            Plan::Unchanged | Plan::Skip => {}
            Plan::Refused => {
                if !self.refused {
                    self.refused = true;
                    println!(
                        "{}",
                        refusal_message((size.width, size.height), self.painted, self.max_side)
                    );
                }
            }
            Plan::Paint(canvas) => self.resize_to(canvas, pack),
        }
    }

    /// Paints `canvas` and only then sizes the surface and uploads it.
    ///
    /// The order is the contract: the paint-work budget depends on the canvas, so
    /// a size that is inside the pixel and device limits can still be refused by
    /// the layout. Painting first means such a refusal leaves `config`, the
    /// swapchain and the presenter texture untouched at the last size that
    /// painted; nothing is ever configured or allocated at a refused size. This
    /// is the only place a resize may allocate a swapchain or a texture, so
    /// `Outdated`/`Lost` replays an accepted size rather than the window's.
    fn resize_to(&mut self, canvas: (u32, u32), pack: &PackUi) {
        debug_assert!(window_fits(canvas.0, canvas.1, self.max_side));
        let image = match paint(pack, canvas) {
            Ok(image) => image,
            Err(error) => {
                self.paint_refused_at = Some(canvas);
                if !self.paint_failed {
                    self.paint_failed = true;
                    println!(
                        "pack-ui: cannot paint {}x{} ({error:#}); keeping the {}x{} image",
                        canvas.0, canvas.1, self.painted.0, self.painted.1
                    );
                }
                return;
            }
        };

        self.config.width = canvas.0;
        self.config.height = canvas.1;
        self.surface.configure(&self.gpu.device, &self.config);
        self.presenter.upload(&self.gpu, &image);
        self.painted = canvas;
        self.paints += 1;
        self.paint_refused_at = None;
        let recovered = self.paint_failed || self.refused;
        self.paint_failed = false;
        self.refused = false;
        if recovered {
            println!(
                "pack-ui: window {}x{} is inside the preview's limits again; painted the pack \
                 screen",
                canvas.0, canvas.1
            );
        }
    }

    /// Draws one frame. Returns whether a frame was actually presented; an
    /// occluded or stale surface is a skip, not an error.
    fn draw(&mut self) -> Result<bool> {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                // `config` is only ever set from a size `plan` accepted, so this
                // replays a valid size and never adopts a refused window size.
                let configured = (self.config.width, self.config.height);
                if !window_fits(configured.0, configured.1, self.max_side) {
                    return Err(anyhow::anyhow!(
                        "surface is configured at a refused size {}x{}",
                        configured.0,
                        configured.1
                    ));
                }
                self.surface.configure(&self.gpu.device, &self.config);
                println!("window: surface reconfigured");
                return Ok(false);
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
                label: Some("pack-ui-window-encoder"),
            });
        self.presenter.draw(&mut encoder, &view);
        self.gpu.queue.submit(Some(encoder.finish()));
        self.gpu.queue.present(frame);
        Ok(true)
    }
}

/// Paints `pack` at `size`, with the pack's own error named.
///
/// A layout over the paint-work budget is the one failure a smaller window can
/// fix, so it says so; the typed error stays in the chain for callers that want
/// to tell the two apart.
fn paint(pack: &PackUi, size: (u32, u32)) -> Result<Image> {
    match pack.render(size.0, size.1) {
        Ok(image) => Ok(image),
        Err(PackUiError::PaintWorkTooLarge { pixels, limit }) => {
            Err(anyhow::Error::from(PackUiError::PaintWorkTooLarge {
                pixels,
                limit,
            }))
            .with_context(|| {
                format!(
                    "painting the pack screen at {}x{} (the layout paints {pixels} \
                         destination pixels, past the {limit} paint budget; a smaller window may \
                         fit)",
                    size.0, size.1
                )
            })
        }
        Err(error) => Err(anyhow::Error::from(error))
            .with_context(|| format!("painting the pack screen at {}x{}", size.0, size.1)),
    }
}

struct App {
    instance: wgpu::Instance,
    pack: PackUi,
    options: Options,
    state: Option<WindowState>,
    /// Redraw requests handled, whether or not a frame could be presented.
    ticks: u32,
    presented: u32,
    /// Set when the run has to fail: a window could not be opened or drawn.
    failure: Option<String>,
}

impl App {
    fn frame(&mut self, event_loop: &ActiveEventLoop) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        if self.options.max_frames > 0 && self.ticks >= self.options.max_frames {
            return;
        }
        self.ticks += 1;

        match state.draw() {
            Ok(true) => self.presented += 1,
            Ok(false) => {}
            Err(error) => {
                log::error!("draw failed: {error:#}");
                self.failure = Some(format!("drawing the pack preview failed: {error:#}"));
                event_loop.exit();
                return;
            }
        }
        if self.presented == 1 {
            println!(
                "window: presented the pack screen at {}x{} ({} paint(s), {})",
                state.config.width, state.config.height, state.paints, state.gpu.adapter_info.name
            );
        }
        if self.options.max_frames > 0 && self.ticks >= self.options.max_frames {
            println!(
                "window: {} redraw(s), {} frame(s) presented, {} paint(s), exiting",
                self.ticks, self.presented, state.paints
            );
            if let Some(message) = zero_frame_failure(self.options.max_frames, self.presented) {
                self.failure = Some(message.to_owned());
            }
            event_loop.exit();
        } else if self.options.max_frames == 0 {
            state.window.request_redraw();
        }
    }
}

impl ApplicationHandler for App {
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
                self.failure = Some(format!(
                    "could not open a preview window: {error}; a physical display is required \
                     (examples/pack_ui_preview renders the same screen offscreen)"
                ));
                event_loop.exit();
                return;
            }
        };
        match WindowState::new(&self.instance, window.clone(), &self.pack) {
            Ok(state) => {
                println!(
                    "window: pack preview {}x{} on {} ({:?})",
                    state.config.width,
                    state.config.height,
                    state.gpu.adapter_info.name,
                    state.gpu.adapter_info.backend
                );
                println!(
                    "pack-ui: offline preview of {:?} (namespace {:?}, screen {:?}); \
                     no server, no stock assets, no input beyond Escape",
                    self.pack.root(),
                    self.pack.namespace(),
                    self.pack.screen_file()
                );
                self.state = Some(state);
                window.request_redraw();
            }
            Err(error) => {
                self.failure = Some(format!("{error:#}"));
                event_loop.exit();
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
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && event.logical_key == Key::Named(NamedKey::Escape) =>
            {
                event_loop.exit();
            }
            WindowEvent::Resized(size) => state.resize(size, &self.pack),
            WindowEvent::RedrawRequested => self.frame(event_loop),
            _ => {}
        }
    }

    /// A `--frames` run drives its own frames from here so it terminates even
    /// where the compositor never asks for a redraw.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_none() {
            // `resumed` either failed and already set `failure`, or never ran:
            // either way there is no window to present, and waiting would hang.
            if self.failure.is_none() {
                self.failure = Some(
                    "no preview window was created: a physical display is required \
                     (examples/pack_ui_preview renders the same screen offscreen)"
                        .to_owned(),
                );
            }
            event_loop.exit();
            return;
        }
        if self.options.max_frames > 0 && self.ticks < self.options.max_frames {
            self.frame(event_loop);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use lithicraft::pack_ui::MAX_PAINT_WORK_PIXELS;

    #[test]
    fn the_budget_matches_the_pack_ui_canvas() {
        assert!(canvas_fits(960, 540));
        assert!(canvas_fits(1, 1));
        assert!(canvas_fits(4096, 2048));
        assert!(!canvas_fits(0, 540));
        assert!(!canvas_fits(960, 0));
        assert!(!canvas_fits(MAX_CANVAS_SIDE + 1, 1));
        assert!(!canvas_fits(4096, 2049));
        assert!(!canvas_fits(16_384, 16_384));
    }

    #[test]
    fn the_side_limit_is_the_smaller_of_the_device_and_the_canvas() {
        assert_eq!(side_limit(16_384), MAX_CANVAS_SIDE);
        assert_eq!(side_limit(8192), 8192);
        assert_eq!(side_limit(MAX_CANVAS_SIDE), MAX_CANVAS_SIDE);
        assert_eq!(side_limit(0), 0);
    }

    /// `plan` with no paint refusal remembered.
    fn next(painted: (u32, u32), window: (u32, u32), max_side: u32) -> Plan {
        plan(painted, window, max_side, None)
    }

    #[test]
    fn an_unchanged_window_is_not_repainted() {
        assert_eq!(
            next((960, 540), (960, 540), MAX_CANVAS_SIDE),
            Plan::Unchanged
        );
        assert_eq!(next((1, 1), (1, 1), MAX_CANVAS_SIDE), Plan::Unchanged);
        // Equality wins first: an already-painted size is never re-planned,
        // even if it would be refused as a fresh window.
        assert_eq!(
            next((5120, 2880), (5120, 2880), MAX_CANVAS_SIDE),
            Plan::Unchanged
        );
    }

    #[test]
    fn a_changed_window_inside_the_budget_is_painted_at_its_own_size() {
        let max_side = MAX_CANVAS_SIDE;
        assert_eq!(
            next((960, 540), (1280, 720), max_side),
            Plan::Paint((1280, 720))
        );
        assert_eq!(
            next((1280, 720), (960, 540), max_side),
            Plan::Paint((960, 540))
        );
        assert_eq!(
            next((960, 540), (4096, 2048), max_side),
            Plan::Paint((4096, 2048))
        );
    }

    #[test]
    fn a_window_past_the_budget_keeps_the_last_image() {
        let max_side = MAX_CANVAS_SIDE;
        // A 5K window is 14.7M pixels, nearly twice the canvas budget.
        assert_eq!(next((960, 540), (5120, 2880), max_side), Plan::Refused);
        // Still refused at a different oversize: no paint, no allocation.
        assert_eq!(next((960, 540), (5000, 2800), max_side), Plan::Refused);
        // Recovering after an oversize window paints again.
        assert_eq!(
            next((960, 540), (1920, 1080), max_side),
            Plan::Paint((1920, 1080))
        );
        assert_eq!(
            next((960, 540), (MAX_CANVAS_SIDE + 1, 1), max_side),
            Plan::Refused
        );
    }

    #[test]
    fn a_size_whose_paint_the_budget_refused_is_skipped_not_retried() {
        let max_side = MAX_CANVAS_SIDE;
        let refused = (1280, 720);
        // The same window again: no repaint, no log, no configure.
        assert_eq!(
            plan((960, 540), refused, max_side, Some(refused)),
            Plan::Skip
        );
        // Any other size that fits is still attempted, so a refusal is not
        // sticky: the next valid resize recovers.
        assert_eq!(
            plan((960, 540), (1024, 576), max_side, Some(refused)),
            Plan::Paint((1024, 576))
        );
        // Back at the painted size there is nothing to do at all.
        assert_eq!(
            plan((960, 540), (960, 540), max_side, Some(refused)),
            Plan::Unchanged
        );
        // A remembered refusal does not make an oversize window paintable.
        assert_eq!(
            plan((960, 540), (5120, 2880), max_side, Some(refused)),
            Plan::Refused
        );
    }

    #[test]
    fn a_window_past_the_device_side_limit_is_refused() {
        // 9000x512 is only 4.6M pixels, so the canvas budget alone would paint
        // it; the device's 8192 texture limit is what refuses it here.
        assert_eq!(next((960, 540), (9000, 512), 8192), Plan::Refused);
        // The boundary and one past it.
        assert_eq!(
            next((960, 540), (8192, 512), 8192),
            Plan::Paint((8192, 512))
        );
        assert_eq!(next((960, 540), (512, 8193), 8192), Plan::Refused);
        // The same window paints when the device allows it.
        assert_eq!(
            next((960, 540), (9000, 512), MAX_CANVAS_SIDE),
            Plan::Paint((9000, 512))
        );
    }

    #[test]
    fn a_starting_window_past_the_device_limit_is_an_error() {
        let error = check_window_size(9000, 512, 8192).expect_err("9000 > 8192");
        let message = format!("{error:#}");
        assert!(message.contains("9000"), "{message}");
        assert!(message.contains("8192"), "{message}");

        check_window_size(8192, 512, 8192).expect("the device boundary fits");
        check_window_size(960, 540, MAX_CANVAS_SIDE).expect("the default window fits");
        check_window_size(MAX_CANVAS_SIDE + 1, 1, MAX_CANVAS_SIDE)
            .expect_err("past the canvas side, even with a huge device");
    }

    #[test]
    fn a_limited_run_that_presented_nothing_fails() {
        let message = zero_frame_failure(3, 0).expect("zero frames out of three must fail");
        assert!(message.contains("--frames"), "{message}");
        assert!(zero_frame_failure(3, 1).is_none(), "one frame is evidence");
        assert!(zero_frame_failure(1, 1).is_none());
        // `--frames 0` keeps the window open, so it never has to present.
        assert!(zero_frame_failure(0, 0).is_none());
    }

    /// Copies the fixture pack into a fresh temporary directory tagged `tag`.
    fn copied_fixture(tag: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "lithicraft-pack-ui-window-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        copy_tree(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pack-ui"),
            &root,
        );
        root
    }

    fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).expect("create the copy directory");
        for entry in std::fs::read_dir(from).expect("read the fixture directory") {
            let entry = entry.expect("read a fixture entry");
            let target = to.join(entry.file_name());
            if entry.file_type().expect("fixture file type").is_dir() {
                copy_tree(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), &target).expect("copy a fixture file");
            }
        }
    }

    /// Replaces the copied screen with `count` full-canvas backdrop layers,
    /// nested to stay inside the element-count and child-count limits.
    fn stack_full_canvas_layers(pack: &std::path::Path, count: usize) {
        fn controls(count: usize) -> String {
            let mut entries: Vec<String> = (0..count.min(15))
                .map(|index| {
                    format!(
                        "{{ \"layer{index}\": {{ \"type\": \"image\", \"size\": [\"100%\", \"100%\"], \"texture\": \"textures/ui/pack_fixture_backdrop\" }} }}"
                    )
                })
                .collect();
            if count > 15 {
                entries.push(format!(
                    "{{ \"nested\": {{ \"type\": \"panel\", \"size\": [\"100%\", \"100%\"], \"controls\": [ {} ] }} }}",
                    controls(count - 15)
                ));
            }
            entries.join(", ")
        }

        let screen = format!(
            "{{ \"namespace\": \"lithicraft\", \"main\": {{ \"type\": \"panel\", \"size\": [\"100%\", \"100%\"], \"controls\": [ {} ] }} }}",
            controls(count)
        );
        std::fs::write(pack.join("ui/lithicraft_screen.json"), screen).expect("write the screen");
    }

    /// The paint-work budget depends on the canvas, so this is exactly the
    /// refusal the window has to survive without configuring at that size.
    #[test]
    fn a_layout_over_the_paint_budget_is_refused_at_that_size_only() {
        // 33 full-canvas layers are 17,107,200 pixels at 960x540, past the
        // 16,777,216 paint budget, and 11,880,000 at 800x450, inside it.
        let dir = copied_fixture("paint-budget");
        stack_full_canvas_layers(&dir, 33);
        let pack = PackUi::open_dir(&dir).expect("the copied pack opens");

        assert!(
            33 * u64::from(960u32 * 540) > MAX_PAINT_WORK_PIXELS,
            "the fixture has to overrun the budget at 960x540"
        );
        let error = paint(&pack, (960, 540)).expect_err("33 canvases are past the budget");
        let message = format!("{error:#}");
        assert!(message.contains("960x540"), "{message}");
        assert!(message.contains("paint budget"), "{message}");
        assert!(message.contains("smaller window"), "{message}");
        assert!(
            error.chain().any(|cause| matches!(
                cause.downcast_ref::<PackUiError>(),
                Some(PackUiError::PaintWorkTooLarge { .. })
            )),
            "the typed refusal stays in the chain: {message}"
        );

        // The same pack paints at a smaller window, which is the recovery the
        // resize path relies on.
        paint(&pack, (800, 450)).expect("the same pack paints at 800x450");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The shared blit presents the pack's own pixels, not the menu's palette.
    /// Skipped (not failed) where no wgpu adapter exists.
    #[test]
    fn the_shared_blit_presents_the_fixture_pack_image() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pack-ui");
        let pack = PackUi::open_dir(&root).expect("the fixture pack opens");
        let image = pack.render(320, 180).expect("the fixture screen renders");

        let instance = render::create_instance();
        let Ok(gpu) = pollster::block_on(Gpu::init(&instance, None)) else {
            eprintln!("skipping: no wgpu adapter available");
            return;
        };
        let rendered = crate::menu_renderer::render_offscreen(&gpu, &image).expect("blit");
        assert_eq!((rendered.width, rendered.height), (320, 180));

        let mut worst = 0;
        for (painted, seen) in image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(rendered.rgba.as_chunks::<4>().0)
        {
            for channel in 0..3 {
                worst = worst.max(painted[channel].abs_diff(seen[channel]));
            }
        }
        assert!(
            worst <= crate::menu_renderer::PALETTE_TOLERANCE,
            "the blit moved a pack pixel by {worst} channel steps"
        );
    }

    /// A resize uploads the new pack image into the same presenter, and the
    /// presenter shows it at the new size. Skipped where no adapter exists.
    #[test]
    fn the_presenter_shows_a_resized_pack_image() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pack-ui");
        let pack = PackUi::open_dir(&root).expect("the fixture pack opens");
        let small = pack.render(240, 135).expect("the fixture renders small");
        let large = pack.render(320, 180).expect("the fixture renders large");

        let instance = render::create_instance();
        let Ok(gpu) = pollster::block_on(Gpu::init(&instance, None)) else {
            eprintln!("skipping: no wgpu adapter available");
            return;
        };
        let mut presenter = MenuRenderer::new(&gpu, render::COLOR_FORMAT, &small);
        assert_eq!(presenter.size(), (240, 135));
        presenter.upload(&gpu, &large);
        assert_eq!(presenter.size(), (320, 180));

        let rendered =
            render::render_to_image(&gpu, 320, 180, render::COLOR_FORMAT, |encoder, view| {
                presenter.draw(encoder, view);
            })
            .expect("blit after the upload");
        assert_eq!((rendered.width, rendered.height), (320, 180));
        for (painted, seen) in large
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(rendered.rgba.as_chunks::<4>().0)
        {
            for channel in 0..3 {
                assert!(
                    painted[channel].abs_diff(seen[channel])
                        <= crate::menu_renderer::PALETTE_TOLERANCE,
                    "the resized blit moved a pack pixel"
                );
            }
        }
    }

    #[test]
    fn the_start_error_names_the_size_and_the_way_out() {
        let message = start_error((5120, 2880), MAX_CANVAS_SIDE);
        assert!(message.contains("5120x2880"), "{message}");
        assert!(message.contains("--size"), "{message}");
        assert!(message.contains("pack_ui_preview"), "{message}");

        check_canvas(960, 540).expect("a 960x540 canvas fits");
        check_canvas(4096, 2048).expect("the budget boundary fits");
        assert!(check_canvas(5120, 2880).is_err());
    }
}
