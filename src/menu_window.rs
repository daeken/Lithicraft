//! The offline title/settings menu in a real window.
//!
//! Opt-in through `--menu`, so the existing smoke window keeps its behaviour.
//! This module is the first client-side presenter: it owns the event loop, the
//! window and the swapchain, turns winit events into [`InputEvent`]s, and draws
//! whichever view the menu asked for:
//!
//! * [`View::Menu`] is the painted display list from [`lithicraft::ui::paint`],
//!   uploaded as a texture by [`crate::menu_renderer`]. The offscreen preview
//!   PNGs use that same paint, so they show what this window shows.
//! * [`View::Scene`] is the local synthetic smoke scene drawn through the same
//!   [`Renderer`] as the existing window and PNG paths. It is not a world from
//!   a server and not a Bedrock session.
//!
//! Play enters the scene, Escape (or Back) returns to the menu, and Escape on
//! the title screen quits. Settings are applied to the things they name: the
//! field of view becomes the scene camera's vertical FOV and fullscreen asks
//! the window for borderless fullscreen, so the labels only claim what the
//! host has actually done. Nothing here opens a socket, reads game assets or
//! imitates Bedrock JSON UI.

use std::sync::Arc;

use anyhow::{Context, Result};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Fullscreen, Window, WindowId};

use lithicraft::ui::paint;
use lithicraft::ui::{
    Action, InputEvent, Key as UiKey, Menu, MouseButton as UiMouseButton, Options as UiOptions,
    Scene, Size,
};

use crate::menu_renderer::MenuRenderer;
use crate::mesh::Mesh;
use crate::render::{self, Camera, Gpu, Renderer};

/// Options for the menu window.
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
            title: view_title(View::Menu).to_string(),
            size: (960, 540),
            max_frames: 0,
        }
    }
}

/// Opens a window showing the offline menu and blocks the calling thread until
/// it is closed (or `max_frames` frames have been presented).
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

/// The client's own state: the menu, which view is showing, and the preferences
/// the host has applied.
///
/// Pure state and input routing, no winit and no GPU, so the whole flow is
/// testable without opening a window.
#[derive(Clone, Debug)]
pub struct Client {
    menu: Menu,
    view: View,
    applied: UiOptions,
}

impl Client {
    /// A client on the title screen for a drawable area of `size`.
    pub fn new(size: Size) -> Self {
        Self {
            menu: Menu::new(size),
            view: View::Menu,
            applied: UiOptions::default(),
        }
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
                if let InputEvent::Key {
                    key: UiKey::Escape,
                    pressed: true,
                } = event
                {
                    self.view = View::Menu;
                }
                // Resizes still reach the menu so it comes back laid out for
                // the window's current size; everything else is inert here.
                if let InputEvent::Resize { .. } = event {
                    self.menu.handle(event);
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

/// The scene camera for the applied field of view.
fn scene_camera(options: UiOptions) -> Camera {
    Camera {
        fov_y_degrees: f32::from(options.field_of_view),
        ..Camera::smoke()
    }
}

/// The menu key a winit key means, if the menu routes it.
fn menu_key(key: &Key) -> Option<UiKey> {
    match key {
        Key::Named(NamedKey::ArrowUp) => Some(UiKey::Up),
        Key::Named(NamedKey::ArrowDown) => Some(UiKey::Down),
        Key::Named(NamedKey::ArrowLeft) => Some(UiKey::Left),
        Key::Named(NamedKey::ArrowRight) => Some(UiKey::Right),
        Key::Named(NamedKey::Enter) => Some(UiKey::Enter),
        Key::Named(NamedKey::Space) => Some(UiKey::Space),
        Key::Named(NamedKey::Escape) => Some(UiKey::Escape),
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
    gpu: Gpu,
    client: Client,
    menu: MenuRenderer,
    scene: Renderer,
    /// Whether borderless fullscreen is currently requested.
    fullscreen: bool,
    /// Menu images painted and uploaded so far.
    paints: u32,
    /// Size and display list of the image in the menu texture, so a pointer
    /// move that changes nothing costs no paint and no upload.
    painted: Option<((u32, u32), Scene)>,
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

        let logical = size.to_logical::<f32>(window.scale_factor());
        let client = Client::new(Size {
            width: logical.width,
            height: logical.height,
        });
        let painted = client.menu().scene();
        let image = paint::render_scene(&painted, config.width, config.height);
        let menu = MenuRenderer::new(&gpu, format, &image);
        let view_proj = scene_camera(client.applied()).view_proj(aspect(&config));
        let scene = Renderer::new(&gpu, format, mesh, view_proj);

        let painted_size = (config.width, config.height);
        Ok(Self {
            window,
            surface,
            config,
            gpu,
            client,
            menu,
            scene,
            fullscreen: false,
            // `new` painted and uploaded the first image above.
            paints: 1,
            painted: Some((painted_size, painted)),
        })
    }

    fn resize(&mut self, size: PhysicalSize<u32>) {
        if size.width == 0 || size.height == 0 {
            return;
        }
        self.config.width = size.width;
        self.config.height = size.height;
        self.surface.configure(&self.gpu.device, &self.config);

        let logical = size.to_logical::<f32>(self.window.scale_factor());
        self.client.handle(InputEvent::Resize {
            width: logical.width,
            height: logical.height,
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
        let view_proj = scene_camera(self.client.applied()).view_proj(aspect(&self.config));
        self.scene.set_view_proj(&self.gpu.queue, view_proj);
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

struct App<'a> {
    instance: wgpu::Instance,
    options: Options,
    mesh: &'a Mesh,
    state: Option<WindowState>,
    /// Redraw requests handled, whether or not a frame could be presented.
    ticks: u32,
    presented: u32,
}

/// Routes one input event to the client and acts on whatever it asks for.
fn route(event_loop: &ActiveEventLoop, state: &mut WindowState, event: InputEvent) {
    let before = state.client.view();
    let command = state.client.handle(event);
    let after = state.client.view();
    if after != before {
        state.window.set_title(view_title(after));
        match after {
            View::Scene => println!(
                "scene: local synthetic scene; drawn from built-in geometry, no network session"
            ),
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
            println!(
                "window: presented {} at {}x{} ({} menu paint(s), {})",
                view_title(state.client.view()),
                state.config.width,
                state.config.height,
                state.paints,
                state.gpu.adapter_info.name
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
                     `--menu --out` renders the same menu offscreen"
                );
            }
            event_loop.exit();
        } else if self.options.max_frames == 0 {
            state.window.request_redraw();
        }
    }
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
            WindowEvent::Resized(size) => state.resize(size),
            WindowEvent::ScaleFactorChanged { .. } => {
                let size = state.window.inner_size();
                state.resize(size);
            }
            WindowEvent::RedrawRequested => self.frame(event_loop),
            WindowEvent::KeyboardInput { event, .. } => {
                let Some(key) = menu_key(&event.logical_key) else {
                    return;
                };
                let pressed = event.state == ElementState::Pressed;
                route(event_loop, state, InputEvent::Key { key, pressed });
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

    fn client() -> Client {
        Client::new(Size {
            width: 960.0,
            height: 540.0,
        })
    }

    fn press(client: &mut Client, key: UiKey) -> Option<Command> {
        client.handle(InputEvent::Key { key, pressed: true })
    }

    #[test]
    fn menu_keys_map_and_other_keys_do_not() {
        assert_eq!(menu_key(&Key::Named(NamedKey::ArrowUp)), Some(UiKey::Up));
        assert_eq!(
            menu_key(&Key::Named(NamedKey::ArrowDown)),
            Some(UiKey::Down)
        );
        assert_eq!(
            menu_key(&Key::Named(NamedKey::ArrowLeft)),
            Some(UiKey::Left)
        );
        assert_eq!(
            menu_key(&Key::Named(NamedKey::ArrowRight)),
            Some(UiKey::Right)
        );
        assert_eq!(menu_key(&Key::Named(NamedKey::Enter)), Some(UiKey::Enter));
        assert_eq!(menu_key(&Key::Named(NamedKey::Space)), Some(UiKey::Space));
        assert_eq!(menu_key(&Key::Named(NamedKey::Escape)), Some(UiKey::Escape));
        assert_eq!(menu_key(&Key::Named(NamedKey::Tab)), None);
        assert_eq!(menu_key(&Key::Character("a".into())), None);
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
    fn pointer_events_in_the_scene_do_nothing() {
        let mut client = client();
        press(&mut client, UiKey::Enter);
        assert_eq!(
            client.handle(InputEvent::PointerMoved { x: 10.0, y: 10.0 }),
            None
        );
        assert_eq!(
            client.handle(InputEvent::PointerButton {
                button: UiMouseButton::Primary,
                pressed: true,
            }),
            None
        );
        assert_eq!(client.view(), View::Scene);
    }

    #[test]
    fn the_camera_uses_the_applied_field_of_view() {
        let camera = scene_camera(UiOptions::default());
        assert_eq!(camera.fov_y_degrees, 70.0);
        let camera = scene_camera(UiOptions {
            fullscreen: false,
            field_of_view: 110,
        });
        assert_eq!(camera.fov_y_degrees, 110.0);
        assert_eq!(camera.eye, Camera::smoke().eye);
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
}
