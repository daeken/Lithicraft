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
//! is inside [`PackUi`]'s canvas budget ([`MAX_CANVAS_SIDE`] per side and
//! [`MAX_CANVAS_PIXELS`] in total). An unchanged size is not repainted or
//! re-uploaded. A window that grows past the budget keeps the last image, says so
//! once, and recovers on the next resize that fits; it never allocates an
//! over-budget canvas and never logs one line per resize event. A transient
//! zero-size resize (the window is minimized or briefly collapsed) is ignored
//! outright.
//!
//! The starting window must fit the budget; if it does not, the run fails before
//! rendering and names the limit and the size to pass to `--size`.

use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

use lithicraft::pack_ui::{MAX_CANVAS_PIXELS, MAX_CANVAS_SIDE, PackUi};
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
        start_error((width, height))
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
    /// The window still has the painted size: no paint and no upload.
    Unchanged,
    /// The window is past the canvas budget: keep the current image.
    OverBudget,
    /// Paint at this size and upload it.
    Paint((u32, u32)),
}

/// Decides what to do for a window of `window` when the presenter holds an
/// image painted at `painted`.
fn plan(painted: (u32, u32), window: (u32, u32)) -> Plan {
    if window == painted {
        Plan::Unchanged
    } else if canvas_fits(window.0, window.1) {
        Plan::Paint(window)
    } else {
        Plan::OverBudget
    }
}

/// The message for a window size the canvas budget refuses.
fn over_budget_message(window: (u32, u32), painted: (u32, u32)) -> String {
    format!(
        "pack-ui: window {}x{} is {} pixels, past the {} pixel preview canvas; \
         keeping the {}x{} image and waiting for a smaller window",
        window.0,
        window.1,
        u64::from(window.0) * u64::from(window.1),
        MAX_CANVAS_PIXELS,
        painted.0,
        painted.1
    )
}

/// The message for a starting window the canvas budget refuses.
fn start_error(window: (u32, u32)) -> String {
    let pixels = u64::from(window.0) * u64::from(window.1);
    format!(
        "the pack preview window would be {}x{} ({} pixels), past the {MAX_CANVAS_PIXELS} pixel \
         (and {MAX_CANVAS_SIDE} pixels per side) canvas this preview paints; pass --size with a \
         smaller window, or render the same screen offscreen with examples/pack_ui_preview",
        window.0, window.1, pixels
    )
}

/// Everything that exists only while the window does.
struct WindowState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    gpu: Gpu,
    presenter: MenuRenderer,
    /// Size of the image the presenter currently holds.
    painted: (u32, u32),
    /// Whether the window is currently past the canvas budget, so the skip is
    /// reported once rather than on every resize event.
    over_budget: bool,
    /// Whether the last paint attempt failed, so the failure is reported once.
    paint_failed: bool,
    /// Paints and uploads done so far.
    paints: u32,
}

impl WindowState {
    fn new(instance: &wgpu::Instance, window: Arc<Window>, pack: &PackUi) -> Result<Self> {
        let surface = instance
            .create_surface(window.clone())
            .context("creating the window surface")?;
        let gpu = pollster::block_on(Gpu::init(instance, Some(&surface)))?;

        let capabilities = surface.get_capabilities(&gpu.adapter);
        let format = preferred_format(&capabilities);
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            alpha_mode: capabilities.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&gpu.device, &config);

        let painted = (config.width, config.height);
        check_canvas(painted.0, painted.1)?;
        let image = paint(pack, painted)?;
        let presenter = MenuRenderer::new(&gpu, format, &image);

        Ok(Self {
            window,
            surface,
            config,
            gpu,
            presenter,
            painted,
            over_budget: false,
            paint_failed: false,
            paints: 1,
        })
    }

    fn resize(&mut self, size: PhysicalSize<u32>, pack: &PackUi) {
        // A minimized or momentarily collapsed window has nothing to paint and
        // must not disturb the image that is already uploaded.
        if size.width == 0 || size.height == 0 {
            return;
        }
        self.config.width = size.width;
        self.config.height = size.height;
        self.surface.configure(&self.gpu.device, &self.config);
        self.repaint(pack);
    }

    /// Paints at the window's new size when that is a change the budget allows.
    fn repaint(&mut self, pack: &PackUi) {
        let window = (self.config.width, self.config.height);
        match plan(self.painted, window) {
            Plan::Unchanged => {}
            Plan::OverBudget => {
                if !self.over_budget {
                    self.over_budget = true;
                    println!("{}", over_budget_message(window, self.painted));
                }
            }
            Plan::Paint(canvas) => match paint(pack, canvas) {
                Ok(image) => {
                    self.presenter.upload(&self.gpu, &image);
                    self.painted = canvas;
                    self.paints += 1;
                    self.paint_failed = false;
                    if self.over_budget {
                        self.over_budget = false;
                        println!(
                            "pack-ui: window is back inside the preview canvas; painted {}x{}",
                            canvas.0, canvas.1
                        );
                    }
                }
                Err(error) => {
                    if !self.paint_failed {
                        self.paint_failed = true;
                        println!(
                            "pack-ui: cannot paint {}x{} ({error:#}); keeping the {}x{} image",
                            canvas.0, canvas.1, self.painted.0, self.painted.1
                        );
                    }
                }
            },
        }
    }

    /// Draws one frame. Returns whether a frame was actually presented; an
    /// occluded or stale surface is a skip, not an error.
    fn draw(&mut self) -> Result<bool> {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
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
fn paint(pack: &PackUi, size: (u32, u32)) -> Result<Image> {
    pack.render(size.0, size.1)
        .with_context(|| format!("painting the pack screen at {}x{}", size.0, size.1))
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
            if self.presented == 0 {
                println!(
                    "window: no frames were presented (window occluded or no physical display); \
                     examples/pack_ui_preview renders the same screen offscreen"
                );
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
    fn an_unchanged_window_is_not_repainted() {
        assert_eq!(plan((960, 540), (960, 540)), Plan::Unchanged);
        assert_eq!(plan((1, 1), (1, 1)), Plan::Unchanged);
    }

    #[test]
    fn a_changed_window_inside_the_budget_is_painted_at_its_own_size() {
        assert_eq!(plan((960, 540), (1280, 720)), Plan::Paint((1280, 720)));
        assert_eq!(plan((1280, 720), (960, 540)), Plan::Paint((960, 540)));
        assert_eq!(plan((960, 540), (4096, 2048)), Plan::Paint((4096, 2048)));
    }

    #[test]
    fn a_window_past_the_budget_keeps_the_last_image() {
        // A 5K window is 14.7M pixels, nearly twice the canvas budget.
        assert_eq!(plan((960, 540), (5120, 2880)), Plan::OverBudget);
        // Still over budget at a different oversize: no paint, no allocation.
        assert_eq!(plan((960, 540), (5000, 2800)), Plan::OverBudget);
        // Recovering after an oversize window paints again.
        assert_eq!(plan((960, 540), (1920, 1080)), Plan::Paint((1920, 1080)));
        assert_eq!(plan((960, 540), (MAX_CANVAS_SIDE + 1, 1)), Plan::OverBudget);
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
        let message = start_error((5120, 2880));
        assert!(message.contains("5120x2880"), "{message}");
        assert!(message.contains("--size"), "{message}");
        assert!(message.contains("pack_ui_preview"), "{message}");

        check_canvas(960, 540).expect("a 960x540 canvas fits");
        check_canvas(4096, 2048).expect("the budget boundary fits");
        assert!(check_canvas(5120, 2880).is_err());
    }
}
