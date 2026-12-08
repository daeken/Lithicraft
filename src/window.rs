//! Interactive window smoke test.
//!
//! Together with [`crate::menu_window`] and [`crate::pack_ui_window`] this is one
//! of the modules that own an event loop and a swapchain. It reuses exactly the
//! same [`Renderer`] as the offline path, so a window that looks right is the
//! same draw call the PNG comes from.
//!
//! # Limits and exit status
//!
//! The surface is only ever configured at an extent [`SurfaceBounds`] accepted:
//! the device's own `max_texture_dimension_2d` and this client's
//! [`crate::window_limits::MAX_SURFACE_PIXELS`] budget are checked before every
//! `configure` — the
//! requested `--size`, the extent the window actually got, every resize, and the
//! replay after an `Outdated` surface. So:
//!
//! * a `--size` that cannot be drawn is an error naming the limit and the way
//!   out, before anything is configured, rather than playing at whatever extent
//!   the compositor clamped the window to;
//! * a minimized window, or a resize past a limit, changes nothing: the last
//!   accepted extent — and the `Outdated` replay that uses it — stays, the
//!   refusal is reported once, and a later resize that fits recovers;
//! * a `Lost` surface is a terminal error. wgpu 30 answers `Lost` by asking for a
//!   new `Instance::create_surface` over the window, which this run does not do,
//!   so pretending a `configure` replayed it would loop instead of failing.
//!
//! `--frames N` caps the redraws *handled*, not the frames presented, so a run
//! with no desktop still terminates; but a capped run that presented no frame is
//! a failure, as is any window, initialization or draw error. The event loop
//! reports success when it exits, so the run keeps its first failure and returns
//! it from [`run`] for the process exit status. An interactive close (the window
//! button or Escape) stays a clean exit.

use std::sync::Arc;

use anyhow::{Context, Result};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

use crate::mesh::Mesh;
use crate::render::{self, Camera, Gpu, Renderer};
use crate::window_limits::{FrameLimit, ResizeDecision, SurfaceBounds, frame_limit};

/// Options for the window smoke test.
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
}

impl Default for Options {
    fn default() -> Self {
        Self {
            title: "Lithicraft render smoke".to_string(),
            size: (960, 540),
            max_frames: 0,
        }
    }
}

/// Opens a window and renders the mesh until it is closed (or `max_frames`
/// redraws have been handled). Blocks the calling thread.
pub fn run(mesh: &Mesh, options: Options) -> Result<()> {
    let event_loop = EventLoop::new().context("creating the event loop")?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let instance = render::create_instance();
    let mut app = App {
        instance,
        options,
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
    renderer: Renderer,
}

impl WindowState {
    fn new(
        instance: &wgpu::Instance,
        window: Arc<Window>,
        mesh: &Mesh,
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

        let view_proj = Camera::smoke().view_proj(aspect(&config));
        let renderer = Renderer::new(&gpu, format, mesh, view_proj);

        Ok(Self {
            window,
            surface,
            config,
            bounds,
            refused: None,
            gpu,
            renderer,
        })
    }

    /// Applies a resize only when the bounds accept it.
    ///
    /// A minimized (zero) or over-limit request changes nothing: `config` — and
    /// therefore the surface and the replay after an `Outdated` surface — stays
    /// at the last accepted extent, the refusal is reported once, and a later
    /// resize that fits reconfigures and recovers. An unchanged extent is not
    /// reconfigured. Returns whether the surface was reconfigured.
    fn resize(&mut self, size: PhysicalSize<u32>) -> bool {
        let current = (self.config.width, self.config.height);
        match self.bounds.resize(current, (size.width, size.height)) {
            ResizeDecision::Accept { width, height } => {
                self.config.width = width;
                self.config.height = height;
                self.surface.configure(&self.gpu.device, &self.config);
                self.renderer.set_view_proj(
                    &self.gpu.queue,
                    Camera::smoke().view_proj(aspect(&self.config)),
                );
                self.refused = None;
                true
            }
            ResizeDecision::Unchanged => false,
            ResizeDecision::Refuse(why) => {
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

    /// Draws one frame. Returns whether a frame was actually presented; an
    /// occluded or stale surface is a skip, not an error.
    ///
    /// `Outdated` replays `config`, which only ever holds an extent the bounds
    /// accepted, so a stale surface cannot resurrect a refused size. `Lost` is
    /// terminal instead: wgpu 30 wants a new surface created over the window
    /// before anything can be drawn again, and reconfiguring the old one would
    /// turn a lost surface into a loop of failed draws.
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
                label: Some("window-encoder"),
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

struct App<'a> {
    instance: wgpu::Instance,
    options: Options,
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
        let created =
            WindowState::new(&self.instance, window.clone(), self.mesh, self.options.size);
        match created {
            Ok(state) => {
                println!(
                    "window: {}x{} surface on {} ({:?})",
                    state.config.width,
                    state.config.height,
                    state.gpu.adapter_info.name,
                    state.gpu.adapter_info.backend
                );
                self.state = Some(state);
                window.request_redraw();
            }
            Err(error) => self.fail(event_loop, error.context("initializing the window")),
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
            // A resize the bounds refuse leaves the surface at its last
            // accepted extent and asks for no redraw of its own; one that fits
            // reconfigures here.
            WindowEvent::Resized(size) => {
                if state.resize(size) {
                    state.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => self.frame(event_loop),
            _ => {}
        }
    }

    /// A `--frames` run is a smoke test: it drives its own frames from
    /// [`Self::about_to_wait`] so it terminates even in a headless session where
    /// the compositor never asks for a redraw.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.failure.is_some() {
            return;
        }
        if self.options.max_frames > 0 && self.ticks < self.options.max_frames {
            self.frame(event_loop);
        }
    }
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

    /// One redraw: draw, count the attempt, and decide whether to run on.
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

        if state.draw().context("drawing a frame")? {
            *presented += 1;
        }
        if *presented == 1 {
            state.window.set_title(&format!(
                "Lithicraft render smoke - {}",
                state.gpu.adapter_info.name
            ));
            println!(
                "window: presented frame 1 at {}x{} ({})",
                state.config.width, state.config.height, state.gpu.adapter_info.name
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
                     is occluded or this session has no desktop; the offscreen PNG is the \
                     authoritative check, and dropping --frames runs the window interactively"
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

fn aspect(config: &wgpu::SurfaceConfiguration) -> f32 {
    config.width as f32 / config.height.max(1) as f32
}

/// Picks an sRGB surface format when one is available, so every window here and
/// the offline PNG use the same colour space (the menu and pack preview windows
/// share this choice).
pub(crate) fn preferred_format(capabilities: &wgpu::SurfaceCapabilities) -> wgpu::TextureFormat {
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

    fn capabilities(formats: Vec<wgpu::TextureFormat>) -> wgpu::SurfaceCapabilities {
        wgpu::SurfaceCapabilities {
            formats,
            ..Default::default()
        }
    }

    #[test]
    fn srgb_surface_formats_are_preferred() {
        assert_eq!(
            preferred_format(&capabilities(vec![
                wgpu::TextureFormat::Bgra8UnormSrgb,
                wgpu::TextureFormat::Bgra8Unorm,
            ])),
            wgpu::TextureFormat::Bgra8UnormSrgb
        );
        assert_eq!(
            preferred_format(&capabilities(vec![
                wgpu::TextureFormat::Rgba8UnormSrgb,
                wgpu::TextureFormat::Bgra8UnormSrgb,
            ])),
            wgpu::TextureFormat::Rgba8UnormSrgb
        );
        assert_eq!(
            preferred_format(&capabilities(vec![wgpu::TextureFormat::Rgba16Float])),
            wgpu::TextureFormat::Rgba16Float
        );
    }
}
