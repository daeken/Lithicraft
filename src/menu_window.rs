//! The offline title/settings menu in a real window.
//!
//! Opt-in through `--menu`, so the existing smoke window keeps its behaviour.
//! This module is the first client-side presenter: it owns the event loop, the
//! window and the swapchain, turns menu events into [`InputEvent`]s, routes
//! scene keys to [`lithicraft::offline_motion`], and draws whichever view the
//! menu asked for. `--window`, `--out`, `--scene`, `--voxel-fixture` and
//! `--menu --out` keep their previous behaviour.
//!
//! * [`View::Menu`] is the painted display list from [`lithicraft::ui::paint`],
//!   uploaded as a texture by [`crate::menu_renderer`]. The offscreen preview
//!   PNGs use that same paint, so they show what this window shows.
//! * [`View::Scene`] is the local synthetic smoke scene drawn through the same
//!   [`Renderer`] as the existing window and PNG paths. It is not a world from
//!   a server and not a Bedrock session.
//!
//! Play enters the scene. There, physical W/A/S/D walk relative to the view and
//! the arrow keys turn it (left/right yaw, up/down pitch) through the offline
//! motion model. Escape returns to the menu and releases every held key, and
//! losing window focus does the same, so a dropped key-up cannot leave the
//! walker moving. The first time Play is pressed the camera starts at the smoke
//! camera's eye and direction, so the fixture is framed as it always was;
//! returning to the menu and playing again resumes the last pose.
//!
//! Settings are applied to the things they name: the field of view becomes the
//! scene camera's vertical FOV and fullscreen asks the window for borderless
//! fullscreen, so the labels only claim what the host has actually done. The
//! motion model has no collision, gravity, jumping or game physics behind it,
//! and the deterministic tests exercise key mapping, pose and camera math — not
//! the delivery of physical key events by the windowing system.
//!
//! Nothing here opens a socket, reads game assets or imitates Bedrock JSON UI.

use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result};
use glam::Vec3;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Fullscreen, Window, WindowId};

use lithicraft::offline_motion::{EYE_HEIGHT, MAX_STEP_SECONDS, Motion, MoveKey};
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

/// Keyboard look rate, in radians per second while an arrow key is held.
pub const KEYBOARD_LOOK_RATE: f32 = 1.8;

/// A physical key the offline scene reacts to.
///
/// Movement is W/A/S/D; looking is the arrow keys. The menu keeps its own use
/// of the arrows, so these actions only apply while [`View::Scene`] is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneKey {
    Forward,
    Back,
    Left,
    Right,
    LookLeft,
    LookRight,
    LookUp,
    LookDown,
}

/// The scene action a winit key means, if the scene routes it.
///
/// The mapping reads `logical_key`, so it follows the layout the user's system
/// reports: the key labelled W walks forward whether or not it sits where a US
/// keyboard puts it. Unmapped keys are ignored.
fn scene_key(key: &Key) -> Option<SceneKey> {
    match key {
        Key::Character(text) => {
            let text = text.as_str();
            if text.eq_ignore_ascii_case("w") {
                Some(SceneKey::Forward)
            } else if text.eq_ignore_ascii_case("s") {
                Some(SceneKey::Back)
            } else if text.eq_ignore_ascii_case("a") {
                Some(SceneKey::Left)
            } else if text.eq_ignore_ascii_case("d") {
                Some(SceneKey::Right)
            } else {
                None
            }
        }
        Key::Named(NamedKey::ArrowLeft) => Some(SceneKey::LookLeft),
        Key::Named(NamedKey::ArrowRight) => Some(SceneKey::LookRight),
        Key::Named(NamedKey::ArrowUp) => Some(SceneKey::LookUp),
        Key::Named(NamedKey::ArrowDown) => Some(SceneKey::LookDown),
        _ => None,
    }
}

/// The walker starts where `Camera::smoke` puts the eye, facing its target, so
/// entering the scene does not jump the fixture view.
fn initial_motion() -> Motion {
    let camera = Camera::smoke();
    let offset = camera.target - camera.eye;
    let yaw = (-offset.x).atan2(-offset.z);
    let pitch = offset.y.atan2(offset.x.hypot(offset.z));
    let mut motion = Motion::new(camera.eye - Vec3::Y * EYE_HEIGHT)
        .expect("the smoke camera has a finite eye position");
    motion
        .set_view(yaw, pitch)
        .then_some(motion)
        .expect("the smoke camera has finite view angles")
}

/// Arrow-key look state; positive yaw turns left and positive pitch looks up,
/// matching [`lithicraft::offline_motion::ViewAngles`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct LookKeys {
    left: bool,
    right: bool,
    up: bool,
    down: bool,
}

impl LookKeys {
    fn clear(&mut self) {
        *self = Self::default();
    }

    /// Yaw and pitch axes in -1..1, with opposing keys cancelled.
    fn axes(self) -> (f32, f32) {
        let axis = |positive: bool, negative: bool| {
            f32::from(u8::from(positive)) - f32::from(u8::from(negative))
        };
        (axis(self.left, self.right), axis(self.up, self.down))
    }
}

/// The client's own state: the menu, which view is showing, the preferences the
/// host has applied, and the offline walker the scene camera follows.
///
/// Pure state and input routing, no winit beyond the key mapping and no GPU, so
/// the whole flow is testable without opening a window.
#[derive(Clone, Debug)]
pub struct Client {
    menu: Menu,
    view: View,
    applied: UiOptions,
    motion: Motion,
    look: LookKeys,
}

impl Client {
    /// A client on the title screen for a drawable area of `size`.
    pub fn new(size: Size) -> Self {
        Self {
            menu: Menu::new(size),
            view: View::Menu,
            applied: UiOptions::default(),
            motion: initial_motion(),
            look: LookKeys::default(),
        }
    }

    /// The offline walker's pose and view; [`Self::camera`] is derived from it.
    pub fn motion(&self) -> &Motion {
        &self.motion
    }

    /// The scene camera: the walker's eye and view direction with the applied
    /// field of view. Clipping planes are the smoke camera's.
    pub fn camera(&self) -> Camera {
        let frame = self.motion().view_frame();
        Camera {
            eye: frame.eye,
            target: frame.target,
            up: frame.up,
            fov_y_degrees: f32::from(self.applied().field_of_view),
            ..Camera::smoke()
        }
    }

    /// Routes one physical scene key. Returns whether the scene consumed it;
    /// keys are ignored outside [`View::Scene`], so the menu keeps its own
    /// arrow-key navigation and the walker cannot move behind it.
    pub fn scene_key(&mut self, key: SceneKey, pressed: bool) -> bool {
        if self.view != View::Scene {
            return false;
        }
        match key {
            SceneKey::Forward => self.motion.set_held(MoveKey::Forward, pressed),
            SceneKey::Back => self.motion.set_held(MoveKey::Back, pressed),
            SceneKey::Left => self.motion.set_held(MoveKey::Left, pressed),
            SceneKey::Right => self.motion.set_held(MoveKey::Right, pressed),
            SceneKey::LookLeft => self.look.left = pressed,
            SceneKey::LookRight => self.look.right = pressed,
            SceneKey::LookUp => self.look.up = pressed,
            SceneKey::LookDown => self.look.down = pressed,
        }
        true
    }

    /// Releases every held movement and look key without moving or turning.
    ///
    /// Called on focus loss and whenever the scene is left, so a key-up the
    /// window never saw cannot leave the walker stuck in motion.
    pub fn clear_held(&mut self) {
        self.motion.clear_held();
        self.look.clear();
    }

    /// Advances the offline walker by `delta_seconds`, bounded by the motion
    /// model, and reports whether the pose or view changed.
    ///
    /// Outside [`View::Scene`], or for a non-finite or negative delta, nothing
    /// happens and this returns `false`.
    pub fn advance(&mut self, delta_seconds: f32) -> bool {
        if self.view != View::Scene || !delta_seconds.is_finite() || delta_seconds < 0.0 {
            return false;
        }
        let delta = delta_seconds.min(MAX_STEP_SECONDS);
        let (yaw_axis, pitch_axis) = self.look.axes();
        let view = self.motion.view();
        let position = self.motion.position();
        if yaw_axis != 0.0 || pitch_axis != 0.0 {
            self.motion.look(
                yaw_axis * KEYBOARD_LOOK_RATE * delta,
                pitch_axis * KEYBOARD_LOOK_RATE * delta,
            );
        }
        self.motion.step(delta);
        self.motion.view() != view || self.motion.position() != position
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
                    self.clear_held();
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
    /// When the previous frame advanced the walker; `None` until the first.
    last_tick: Option<Instant>,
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
        let view_proj = client.camera().view_proj(aspect(&config));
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
            last_tick: None,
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
        if self.client.view() != View::Scene {
            return;
        }
        let view_proj = self.client.camera().view_proj(aspect(&self.config));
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
            View::Scene => {
                println!(
                    "scene: local synthetic scene; W/A/S/D walk, arrow keys look, \
                     Escape returns to the menu. No network session, no collision."
                );
                state.update_scene_camera();
            }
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

        // Advance the offline walker from held keys and the real elapsed time.
        // The motion model bounds the delta, so a stalled frame cannot move the
        // camera by more than `MAX_STEP_SECONDS` worth of walking or turning.
        let now = Instant::now();
        let delta = state
            .last_tick
            .map_or(0.0, |last| now.duration_since(last).as_secs_f32());
        state.last_tick = Some(now);
        if state.client.advance(delta) {
            state.update_scene_camera();
        }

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
                let pressed = event.state == ElementState::Pressed;
                // While the scene is showing, physical movement and look keys
                // belong to the walker; the menu never sees them. Escape still
                // goes through the menu routing below so it backs out.
                if state.client.view() == View::Scene
                    && let Some(key) = scene_key(&event.logical_key)
                {
                    state.client.scene_key(key, pressed);
                    state.window.request_redraw();
                    return;
                }
                let Some(key) = menu_key(&event.logical_key) else {
                    return;
                };
                route(event_loop, state, InputEvent::Key { key, pressed });
            }
            WindowEvent::Focused(false) => {
                // Key-up can be lost when the window loses focus; release every
                // held key so the walker does not keep moving.
                state.client.clear_held();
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

    fn entering_scene() -> Client {
        let mut client = client();
        assert_eq!(press(&mut client, UiKey::Enter), None);
        assert_eq!(client.view(), View::Scene);
        client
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
    fn the_camera_starts_at_the_smoke_view_and_uses_the_applied_field_of_view() {
        let mut client = client();
        let camera = client.camera();
        assert_eq!(camera.fov_y_degrees, 70.0);
        assert!((camera.eye - Camera::smoke().eye).length() <= 1.0e-5);
        let smoke = Camera::smoke();
        let smoke_direction = (smoke.target - smoke.eye).normalize();
        assert!((camera.target - camera.eye - smoke_direction).length() <= 1.0e-5);
        assert_eq!(camera.up, Vec3::Y);

        // The field of view comes from the settings the host applied through
        // the same menu flow the window uses, and leaves the pose alone.
        press(&mut client, UiKey::Down);
        press(&mut client, UiKey::Enter);
        press(&mut client, UiKey::Down);
        press(&mut client, UiKey::Right);
        assert_eq!(client.camera().fov_y_degrees, 80.0);
        assert!((client.camera().eye - Camera::smoke().eye).length() <= 1.0e-5);
    }

    #[test]
    fn wasd_walks_and_arrows_look_only_while_playing() {
        assert_eq!(
            scene_key(&Key::Character("w".into())),
            Some(SceneKey::Forward)
        );
        assert_eq!(
            scene_key(&Key::Character("W".into())),
            Some(SceneKey::Forward)
        );
        assert_eq!(scene_key(&Key::Character("a".into())), Some(SceneKey::Left));
        assert_eq!(scene_key(&Key::Character("s".into())), Some(SceneKey::Back));
        assert_eq!(
            scene_key(&Key::Character("d".into())),
            Some(SceneKey::Right)
        );
        assert_eq!(
            scene_key(&Key::Named(NamedKey::ArrowLeft)),
            Some(SceneKey::LookLeft)
        );
        assert_eq!(
            scene_key(&Key::Named(NamedKey::ArrowRight)),
            Some(SceneKey::LookRight)
        );
        assert_eq!(
            scene_key(&Key::Named(NamedKey::ArrowUp)),
            Some(SceneKey::LookUp)
        );
        assert_eq!(
            scene_key(&Key::Named(NamedKey::ArrowDown)),
            Some(SceneKey::LookDown)
        );
        assert_eq!(scene_key(&Key::Character("q".into())), None);
        assert_eq!(scene_key(&Key::Named(NamedKey::Enter)), None);
        assert_eq!(scene_key(&Key::Named(NamedKey::Escape)), None);

        // The menu keeps the arrows to itself: scene keys are inert there.
        let mut client = client();
        assert!(!client.scene_key(SceneKey::Forward, true));
        assert!(!client.scene_key(SceneKey::LookLeft, true));
        assert!(client.motion().intent().is_idle());
        assert_eq!(press(&mut client, UiKey::Enter), None);

        // Once playing, presses and releases are tracked.
        assert!(client.scene_key(SceneKey::Forward, true));
        assert!(client.motion().is_held(MoveKey::Forward));
        assert!(client.scene_key(SceneKey::Forward, false));
        assert!(!client.motion().is_held(MoveKey::Forward));
    }

    #[test]
    fn walking_moves_the_camera_forward_at_the_walk_speed() {
        let mut client = entering_scene();
        let before = client.camera();
        let flat = client.motion().view().flat_forward();
        assert!(client.scene_key(SceneKey::Forward, true));
        assert!(client.advance(0.1));
        let after = client.camera();

        let moved = after.eye - before.eye;
        assert!((moved - flat * (lithicraft::offline_motion::WALK_SPEED * 0.1)).length() <= 1.0e-4);
        assert!(moved.y.abs() <= 1.0e-6, "walking stays horizontal");
        assert_eq!(after.fov_y_degrees, before.fov_y_degrees);
        let direction = |camera: Camera| (camera.target - camera.eye).normalize();
        assert!((direction(after) - direction(before)).length() <= 1.0e-5);
    }

    #[test]
    fn arrow_keys_turn_the_camera_and_clamp_the_pitch() {
        let mut client = entering_scene();
        let start = client.motion().view();
        assert!(client.scene_key(SceneKey::LookLeft, true));
        assert!(client.advance(0.1));
        let turned = client.motion().view();
        assert!((turned.yaw() - start.yaw() - KEYBOARD_LOOK_RATE * 0.1).abs() <= 1.0e-5);
        assert_eq!(turned.pitch(), start.pitch());
        assert!(client.scene_key(SceneKey::LookLeft, false));

        // Opposing look keys cancel instead of doubling the rate.
        let yaw = client.motion().view().yaw();
        assert!(client.scene_key(SceneKey::LookLeft, true));
        assert!(client.scene_key(SceneKey::LookRight, true));
        assert!(!client.advance(0.1));
        assert_eq!(client.motion().view().yaw(), yaw);
        client.clear_held();

        // Holding up long enough reaches the clamp; the camera stays defined.
        assert!(client.scene_key(SceneKey::LookUp, true));
        for _ in 0..8 {
            client.advance(MAX_STEP_SECONDS);
        }
        assert_eq!(
            client.motion().view().pitch(),
            lithicraft::offline_motion::PITCH_LIMIT
        );
        let camera = client.camera();
        assert!((camera.target - camera.eye).length() > 0.99);
    }

    #[test]
    fn advance_bounds_the_delta_and_rejects_bad_ones() {
        let mut client = entering_scene();
        assert!(client.scene_key(SceneKey::Forward, true));
        let start = client.camera().eye;
        assert!(client.advance(10.0));
        let moved = (client.camera().eye - start).length();
        assert!(
            (moved - lithicraft::offline_motion::WALK_SPEED * MAX_STEP_SECONDS).abs() <= 1.0e-4,
            "a huge delta moves at most one bounded step, got {moved}"
        );
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.5] {
            assert!(!client.advance(bad));
        }

        // Time does not advance the walker outside the scene.
        assert_eq!(press(&mut client, UiKey::Escape), None);
        assert_eq!(client.view(), View::Menu);
        assert!(!client.advance(0.1));
    }

    #[test]
    fn losing_focus_or_leaving_the_scene_releases_held_keys() {
        let mut client = entering_scene();
        client.scene_key(SceneKey::Forward, true);
        client.scene_key(SceneKey::LookLeft, true);
        assert!(client.advance(0.1));
        let pose = client.motion().position();
        let view = client.motion().view();

        // Focus loss: movement and look stop, pose and view stay put.
        client.clear_held();
        assert!(!client.motion().is_held(MoveKey::Forward));
        assert!(!client.advance(0.5));
        assert_eq!(client.motion().position(), pose);
        assert_eq!(client.motion().view(), view);

        // Escape leaves the scene and clears as well; re-entering is still.
        client.scene_key(SceneKey::Forward, true);
        assert_eq!(press(&mut client, UiKey::Escape), None);
        assert_eq!(client.view(), View::Menu);
        assert!(!client.motion().is_held(MoveKey::Forward));
        assert_eq!(press(&mut client, UiKey::Enter), None);
        assert_eq!(client.view(), View::Scene);
        assert!(!client.advance(0.5));
        assert_eq!(client.motion().position(), pose);
    }

    /// Offscreen Metal evidence that walking changes the rendered fixture.
    ///
    /// Ignored by default because it needs a GPU adapter. It drives the same
    /// [`Client`] and camera the window uses; it is evidence that the pose
    /// reaches pixels, not evidence that a physical key reached the window.
    /// Run with `cargo test --offline --bin lithicraft -- --ignored`.
    #[test]
    #[ignore = "needs a Metal device; run explicitly with --ignored"]
    fn metal_walking_changes_the_rendered_fixture() -> Result<()> {
        let instance = render::create_instance();
        let gpu = pollster::block_on(Gpu::init(&instance, None))?;
        let scene = crate::scene::Scene::default_smoke();
        let mesh = Mesh::from_scene(&scene);
        let mut client = entering_scene();
        let (width, height) = (960u32, 540u32);
        let aspect = width as f32 / height as f32;
        let mut renderer = Renderer::new(
            &gpu,
            render::COLOR_FORMAT,
            &mesh,
            client.camera().view_proj(aspect),
        );
        let before = render::render_offscreen(&gpu, &mut renderer, width, height)?;

        client.scene_key(SceneKey::Forward, true);
        assert!(client.advance(MAX_STEP_SECONDS));
        client.scene_key(SceneKey::Forward, false);
        renderer.set_view_proj(&gpu.queue, client.camera().view_proj(aspect));
        let after = render::render_offscreen(&gpu, &mut renderer, width, height)?;

        let changed = before
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(after.rgba.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a != b)
            .count();
        println!("metal: {changed} pixels changed after one bounded walk step");
        assert!(changed > 10_000, "walking should move the fixture image");
        Ok(())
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
