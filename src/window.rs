//! Interactive window smoke test.
//!
//! This is the only module that owns an event loop or a swapchain. It reuses
//! exactly the same [`Renderer`] as the offline path, so a window that looks
//! right is the same draw call the PNG comes from.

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

/// Options for the window smoke test.
#[derive(Clone, Debug)]
pub struct Options {
    pub title: String,
    pub size: (u32, u32),
    /// Exit after this many presented frames; `0` keeps the window open.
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
/// frames have been presented). Blocks the calling thread.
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
    };
    event_loop
        .run_app(&mut app)
        .context("running the event loop")
}

/// Everything that exists only while the window does.
struct WindowState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    gpu: Gpu,
    renderer: Renderer,
}

impl WindowState {
    fn new(instance: &wgpu::Instance, window: Arc<Window>, mesh: &Mesh) -> Result<Self> {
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

        let view_proj = Camera::smoke().view_proj(aspect(&config));
        let renderer = Renderer::new(&gpu, format, mesh, view_proj);

        Ok(Self {
            window,
            surface,
            config,
            gpu,
            renderer,
        })
    }

    fn resize(&mut self, size: PhysicalSize<u32>) {
        if size.width == 0 || size.height == 0 {
            return;
        }
        self.config.width = size.width;
        self.config.height = size.height;
        self.surface.configure(&self.gpu.device, &self.config);
        self.renderer.set_view_proj(
            &self.gpu.queue,
            Camera::smoke().view_proj(aspect(&self.config)),
        );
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
                log::error!("failed to create a window: {error}");
                event_loop.exit();
                return;
            }
        };
        match WindowState::new(&self.instance, window.clone(), self.mesh) {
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
            Err(error) => {
                log::error!("failed to initialize rendering: {error:#}");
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
            WindowEvent::Resized(size) => state.resize(size),
            WindowEvent::RedrawRequested => self.frame(event_loop),
            _ => {}
        }
    }

    /// A `--frames` run is a smoke test: it drives its own frames from
    /// [`Self::about_to_wait`] so it terminates even in a headless session where
    /// the compositor never asks for a redraw.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.options.max_frames > 0 && self.ticks < self.options.max_frames {
            self.frame(event_loop);
        }
    }
}

impl App<'_> {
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
                event_loop.exit();
                return;
            }
        }
        if self.presented == 1 {
            state.window.set_title(&format!(
                "Lithicraft render smoke - {}",
                state.gpu.adapter_info.name
            ));
            println!(
                "window: presented frame 1 at {}x{} ({})",
                state.config.width, state.config.height, state.gpu.adapter_info.name
            );
        }
        if self.options.max_frames > 0 && self.ticks >= self.options.max_frames {
            println!(
                "window: {} redraw(s), {} frame(s) presented, exiting",
                self.ticks, self.presented
            );
            if self.presented == 0 {
                println!(
                    "window: no frames were presented (window occluded or headless session); \
                     the offscreen PNG is the authoritative check"
                );
            }
            event_loop.exit();
        } else if self.options.max_frames == 0 {
            state.window.request_redraw();
        }
    }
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
