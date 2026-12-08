//! Offline title and menu UI: layout, state and input routing.
//!
//! This is the offline UI slice of the client. It is renderer-agnostic and
//! independent of the transport and protocol work: it never opens a socket,
//! never builds a queue submission, and compiles on its own with std only.
//!
//! # Boundary
//!
//! * **In:** the host turns window events into [`InputEvent`]s and calls
//!   [`Menu::handle`].
//! * **Out, actions:** `handle` returns at most one [`Action`] per event for
//!   things only the host can do: start its offline session, apply
//!   preferences, shut down. Navigation between screens stays inside this
//!   module, so the host never mirrors menu state.
//! * **Out, scene:** [`Menu::scene`] returns a [`Scene`], a flat list of
//!   rectangles tagged with semantic [`Style`] tokens. The renderer decides
//!   what a token looks like; a later user-supplied resource pack can map the
//!   same tokens to its own textures and fonts without this module learning
//!   about files, zip archives or pack formats.
//! * **Out, pixels:** [`paint`] is a reference CPU rasteriser for a [`Scene`].
//!   The client window presents its output, and the offscreen previews are the
//!   same image, so review sees exactly what the window shows. It is original
//!   artwork (palette and bitmap font) and takes no part in the semantic
//!   boundary above.
//!
//! # Explicitly not implemented
//!
//! * No Bedrock JSON UI parsing, and no compatibility claim with it. This is
//!   original geometry with a Minecraft-shaped flow (Play / Settings / Back).
//! * No skins, game artwork, fonts, or layout constants lifted from the game.
//! * No server list, discovery, session, identity or credential handling.
//!   [`Action::StartOffline`] means "the host enters its own offline session";
//!   nothing here joins a network or pretends one is reachable.
//! * No text entry, gamepad, touch or scrolling yet.
//!
//! # Keys
//!
//! Up/Down move focus one row and wrap; Tab and Shift+Tab
//! ([`Key::Tab`], [`Key::BackTab`]) do the same, because a single column of
//! rows is the only thing Tab could cycle through here. Home/End jump to the
//! first/last row of the current screen without wrapping. Left/Right change
//! the focused option, Enter/Space activate it, Escape goes back (or quits
//! from the title). Every row stays reachable with the arrows alone.
//!
//! Reachability is up to the host's mapping: this module only sees the
//! semantic [`Key`] values a host sends, so a host that never translates a
//! physical key to [`Key::Tab`], [`Key::BackTab`], [`Key::Home`] or [`Key::End`]
//! leaves those keys inert in its window even though the menu routes them.
//!
//! # Coordinates
//!
//! Logical pixels, origin at the top-left corner, y downward — the convention
//! winit reports, so no conversion is needed at the seam.
//!
//! # Testing
//!
//! The module is self-contained, so it can be tested without the rest of the
//! client:
//!
//! ```text
//! rustc --edition 2024 --test src/ui/mod.rs -o target/ui-tests
//! target/ui-tests
//! ```

#![forbid(unsafe_code)]

pub mod input;
pub mod layout;
pub mod mock;
pub mod paint;
pub mod scene;

pub use input::{InputEvent, Key, MouseButton};
pub use layout::{Button, Layout, OptionId, Point, Rect, Row, Size, Slot, Target};
pub use scene::{Align, Item, Scene, Style};

fn sanitise(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// A screen the menu can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    /// Title: Play, Settings, Quit.
    Title,
    /// Settings: the option rows plus Back.
    Settings,
}

impl Screen {
    /// Number of screens; sizes the per-screen focus memory.
    pub const COUNT: usize = 2;

    /// Position of this screen in the focus memory.
    pub fn index(self) -> usize {
        match self {
            Screen::Title => 0,
            Screen::Settings => 1,
        }
    }
}

/// Preferences the settings screen edits.
///
/// The menu only edits and reports these; it never applies them. [`Action::OptionsChanged`]
/// carries the new values and the host decides what they mean.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    pub fullscreen: bool,
    /// Vertical field of view in whole degrees.
    pub field_of_view: u16,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            fullscreen: false,
            field_of_view: 70,
        }
    }
}

impl Options {
    pub const MIN_FOV: u16 = 30;
    pub const MAX_FOV: u16 = 110;
    pub const FOV_STEP: u16 = 10;

    /// Apply `direction` (-1 or +1) to `id`, returning whether it changed.
    fn step(&mut self, id: OptionId, direction: i8) -> bool {
        match id {
            OptionId::Fullscreen => {
                if direction == 0 {
                    return false;
                }
                self.fullscreen = !self.fullscreen;
                true
            }
            OptionId::FieldOfView => {
                let delta = i32::from(Self::FOV_STEP) * i32::from(direction.signum());
                let next = (i32::from(self.field_of_view) + delta)
                    .clamp(i32::from(Self::MIN_FOV), i32::from(Self::MAX_FOV));
                let next = next as u16;
                let changed = next != self.field_of_view;
                self.field_of_view = next;
                changed
            }
        }
    }

    /// How this option's value is labelled in the scene.
    fn value_text(&self, id: OptionId) -> String {
        match id {
            OptionId::Fullscreen => if self.fullscreen { "On" } else { "Off" }.to_owned(),
            OptionId::FieldOfView => self.field_of_view.to_string(),
        }
    }
}

/// Something only the host can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Enter the host's own offline session.
    ///
    /// This is not a network join: this module knows no servers, addresses,
    /// sessions or identities, and the host decides what "offline session"
    /// means.
    StartOffline,
    /// Apply (and, if the host persists anything, store) these preferences.
    OptionsChanged(Options),
    /// Shut the client down.
    Quit,
}

/// The offline menu: screen, focus, pointer interaction and option values.
///
/// One `Menu` drives one window's menus. It owns no assets, allocates only the
/// display list, and is cheap to clone for tests.
#[derive(Clone, Debug)]
pub struct Menu {
    screen: Screen,
    /// Focus index per screen, so returning to a screen restores its row.
    focus: [usize; Screen::COUNT],
    size: Size,
    pointer: Option<Point>,
    hover: Option<Target>,
    pressed: Option<Target>,
    options: Options,
}

impl Menu {
    /// A menu for a drawable area of `size`.
    ///
    /// Starts on the title screen with keyboard focus on Play and no pointer.
    /// Non-finite or negative dimensions are treated as zero until the host
    /// sends a [`InputEvent::Resize`].
    pub fn new(size: Size) -> Self {
        Self {
            screen: Screen::Title,
            focus: [0; Screen::COUNT],
            size: Size {
                width: sanitise(size.width),
                height: sanitise(size.height),
            },
            pointer: None,
            hover: None,
            pressed: None,
            options: Options::default(),
        }
    }

    pub fn screen(&self) -> Screen {
        self.screen
    }

    pub fn size(&self) -> Size {
        self.size
    }

    pub fn options(&self) -> Options {
        self.options
    }

    /// The last reported pointer position, if the pointer is inside.
    pub fn pointer(&self) -> Option<Point> {
        self.pointer
    }

    /// The row under the pointer, if any.
    pub fn hovered(&self) -> Option<Target> {
        self.hover
    }

    /// The focused row of the current screen, if any.
    pub fn focused(&self) -> Option<Target> {
        let layout = self.layout();
        self.focus_index(&layout).map(|index| layout.targets[index])
    }

    /// The current screen laid out for the current size.
    ///
    /// Layout is derived on demand and never cached, so it cannot go stale
    /// against the state that the scene and hit-testing read.
    pub fn layout(&self) -> Layout {
        layout::layout(self.screen, self.size)
    }

    /// Clamp the stored focus of the current screen to the rows that exist.
    fn focus_index(&self, layout: &Layout) -> Option<usize> {
        if layout.targets.is_empty() {
            None
        } else {
            Some(self.focus[self.screen.index()].min(layout.targets.len() - 1))
        }
    }

    /// Route one input event, returning the host-level action it triggered.
    pub fn handle(&mut self, event: InputEvent) -> Option<Action> {
        match event {
            InputEvent::Resize { width, height } => {
                self.size = Size {
                    width: sanitise(width),
                    height: sanitise(height),
                };
                self.refresh_hover();
                None
            }
            InputEvent::PointerMoved { x, y } => {
                self.pointer = Some(Point { x, y });
                self.refresh_hover();
                None
            }
            InputEvent::PointerLeft => {
                self.pointer = None;
                self.hover = None;
                None
            }
            InputEvent::PointerButton { button, pressed } => self.pointer_button(button, pressed),
            InputEvent::Key { key, pressed } => {
                if pressed {
                    self.key(key)
                } else {
                    None
                }
            }
        }
    }

    fn pointer_button(&mut self, button: MouseButton, pressed: bool) -> Option<Action> {
        if button != MouseButton::Primary {
            return None;
        }
        if pressed {
            // Only rows arm; pressing the panel or empty space arms nothing.
            self.pressed = self.hover;
            return None;
        }
        // A click counts only when press and release land on the same row, so
        // dragging off a button cancels it.
        match self.pressed.take() {
            Some(target) if self.hover == Some(target) => self.activate(target),
            _ => None,
        }
    }

    fn key(&mut self, key: Key) -> Option<Action> {
        let layout = self.layout();
        match key {
            // A single column of rows is all this menu has, so Tab cycles
            // exactly what the arrows walk: same order, same wrap-around.
            Key::Up | Key::BackTab => {
                self.move_focus(&layout, -1);
                None
            }
            Key::Down | Key::Tab => {
                self.move_focus(&layout, 1);
                None
            }
            Key::Home => {
                self.focus_to(&layout, 0);
                None
            }
            Key::End => {
                self.focus_to(&layout, usize::MAX);
                None
            }
            Key::Left => self.step_focused(&layout, -1),
            Key::Right => self.step_focused(&layout, 1),
            Key::Enter | Key::Space => {
                let target = self.focus_index(&layout).map(|index| layout.targets[index]);
                target.and_then(|target| self.activate(target))
            }
            Key::Escape => self.back(),
        }
    }

    /// Move keyboard focus by `delta`, wrapping at both ends.
    fn move_focus(&mut self, layout: &Layout, delta: isize) {
        let count = layout.targets.len();
        if count == 0 {
            return;
        }
        let screen = self.screen.index();
        let current = self.focus[screen].min(count - 1) as isize;
        self.focus[screen] = (current + delta).rem_euclid(count as isize) as usize;
    }

    /// Put keyboard focus on `index` of the current screen, clamped to the
    /// rows that exist.
    ///
    /// Home and End jump without wrapping: asking for a row past either edge
    /// lands on the edge and leaves the other rows alone.
    fn focus_to(&mut self, layout: &Layout, index: usize) {
        let count = layout.targets.len();
        if count == 0 {
            return;
        }
        self.focus[self.screen.index()] = index.min(count - 1);
    }

    /// Adjust the focused row if it is an option row.
    fn step_focused(&mut self, layout: &Layout, direction: i8) -> Option<Action> {
        match self.focus_index(layout).map(|index| layout.targets[index]) {
            Some(Target::Option(id)) => self.step_option(id, direction),
            _ => None,
        }
    }

    fn activate(&mut self, target: Target) -> Option<Action> {
        match target {
            Target::Button(Button::Play) => Some(Action::StartOffline),
            Target::Button(Button::Quit) => Some(Action::Quit),
            Target::Button(Button::Settings) => {
                self.show(Screen::Settings);
                None
            }
            Target::Button(Button::Back) => {
                self.show(Screen::Title);
                None
            }
            Target::Option(id) => self.step_option(id, 1),
        }
    }

    fn step_option(&mut self, id: OptionId, direction: i8) -> Option<Action> {
        self.options
            .step(id, direction)
            .then_some(Action::OptionsChanged(self.options))
    }

    /// Escape and Back: leave the settings screen, or quit from the title.
    fn back(&mut self) -> Option<Action> {
        match self.screen {
            Screen::Title => Some(Action::Quit),
            Screen::Settings => {
                self.show(Screen::Title);
                None
            }
        }
    }

    fn show(&mut self, screen: Screen) {
        if self.screen == screen {
            return;
        }
        self.screen = screen;
        self.refresh_hover();
    }

    /// Re-hit-test the stored pointer against the layout that now applies.
    fn refresh_hover(&mut self) {
        let hovered = self
            .pointer
            .and_then(|point| self.layout().target_at(point));
        self.hover = hovered;
    }

    /// Build the display list for the current state.
    ///
    /// Items are in draw order: backdrop, panel, then each row. A row is one
    /// item when it carries its own glyphs (buttons) and three items when the
    /// label and value align independently (options).
    pub fn scene(&self) -> Scene {
        let layout = self.layout();
        let focused = self.focused();
        let mut items = Vec::with_capacity(layout.slots.len() * 2 + 2);
        items.push(Item::plate(
            Rect::new(0.0, 0.0, self.size.width, self.size.height),
            Style::Backdrop,
        ));
        items.push(Item::plate(layout.panel, Style::Panel));

        for slot in &layout.slots {
            match slot.row {
                Row::Heading(label) => {
                    items.push(Item::text(slot.rect, Style::Heading, label, Align::Center))
                }
                Row::Button { target, label } => {
                    let target = Target::Button(target);
                    items.push(Item::text(
                        slot.rect,
                        self.row_style(target, focused),
                        label,
                        Align::Center,
                    ));
                }
                Row::Option { id, label } => {
                    items.push(Item::plate(
                        slot.rect,
                        self.row_style(Target::Option(id), focused),
                    ));
                    items.push(Item::text(slot.rect, Style::Label, label, Align::Start));
                    let value = self.options.value_text(id);
                    items.push(Item::text(slot.rect, Style::Value, &value, Align::End));
                }
            }
        }

        Scene {
            screen: self.screen,
            size: self.size,
            items,
        }
    }

    /// Plate style for a row: held beats highlighted beats idle.
    fn row_style(&self, target: Target, focused: Option<Target>) -> Style {
        if self.pressed == Some(target) {
            Style::ButtonPressed
        } else if self.hover == Some(target) || focused == Some(target) {
            Style::ButtonHover
        } else {
            Style::ButtonIdle
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu() -> Menu {
        Menu::new(Size {
            width: 1280.0,
            height: 720.0,
        })
    }

    fn point_of(menu: &Menu, target: Target) -> Point {
        menu.layout()
            .rect_of(target)
            .expect("target is laid out")
            .center()
    }

    fn hover(menu: &mut Menu, target: Target) -> Point {
        let point = point_of(menu, target);
        assert_eq!(
            menu.handle(InputEvent::PointerMoved {
                x: point.x,
                y: point.y
            }),
            None
        );
        assert_eq!(menu.hovered(), Some(target));
        point
    }

    fn press(menu: &mut Menu, key: Key) -> Option<Action> {
        menu.handle(InputEvent::Key { key, pressed: true })
    }

    fn release(menu: &mut Menu, key: Key) -> Option<Action> {
        menu.handle(InputEvent::Key {
            key,
            pressed: false,
        })
    }

    fn primary(menu: &mut Menu, pressed: bool) -> Option<Action> {
        menu.handle(InputEvent::PointerButton {
            button: MouseButton::Primary,
            pressed,
        })
    }

    fn click(menu: &mut Menu, target: Target) -> Option<Action> {
        hover(menu, target);
        assert_eq!(primary(menu, true), None);
        primary(menu, false)
    }

    fn style_of(scene: &Scene, text: &str) -> Style {
        scene
            .items
            .iter()
            .find(|item| item.text.as_deref() == Some(text))
            .map(|item| item.style)
            .unwrap_or_else(|| panic!("{text:?} is not drawn"))
    }

    /// Open Settings with the keyboard, from a freshly started title screen.
    fn open_settings(menu: &mut Menu) {
        assert_eq!(press(menu, Key::Down), None);
        assert_eq!(menu.focused(), Some(Target::Button(Button::Settings)));
        assert_eq!(press(menu, Key::Enter), None);
        assert_eq!(menu.screen(), Screen::Settings);
    }

    #[test]
    fn title_screen_starts_on_play() {
        let menu = menu();
        assert_eq!(menu.screen(), Screen::Title);
        assert_eq!(menu.focused(), Some(Target::Button(Button::Play)));
        assert_eq!(menu.hovered(), None);
        assert_eq!(menu.pointer(), None);
        assert_eq!(menu.options(), Options::default());

        let scene = menu.scene();
        assert_eq!(scene.screen, Screen::Title);
        assert_eq!(scene.size, menu.size());
        assert_eq!(scene.items[0].style, Style::Backdrop);
        assert_eq!(scene.items[1].style, Style::Panel);
        for label in ["Lithicraft", "Play", "Settings", "Quit"] {
            assert!(
                scene.texts().any(|text| text == label),
                "title screen is missing {label:?}"
            );
        }
        assert_eq!(style_of(&scene, "Play"), Style::ButtonHover);
        assert_eq!(style_of(&scene, "Settings"), Style::ButtonIdle);
        assert_eq!(style_of(&scene, "Quit"), Style::ButtonIdle);
    }

    #[test]
    fn arrows_wrap_focus_in_both_directions() {
        let mut menu = menu();
        for expected in [Button::Settings, Button::Quit, Button::Play] {
            assert_eq!(press(&mut menu, Key::Down), None);
            assert_eq!(menu.focused(), Some(Target::Button(expected)));
        }
        assert_eq!(press(&mut menu, Key::Up), None);
        assert_eq!(menu.focused(), Some(Target::Button(Button::Quit)));
    }

    #[test]
    fn tab_and_shift_tab_cycle_focus_and_wrap() {
        let mut menu = menu();
        for expected in [Button::Settings, Button::Quit, Button::Play] {
            assert_eq!(press(&mut menu, Key::Tab), None);
            assert_eq!(menu.focused(), Some(Target::Button(expected)));
        }
        for expected in [Button::Quit, Button::Settings, Button::Play] {
            assert_eq!(press(&mut menu, Key::BackTab), None);
            assert_eq!(menu.focused(), Some(Target::Button(expected)));
        }

        // The settings rows cycle the same way, and cycling never edits an
        // option: only Left/Right and activation do.
        open_settings(&mut menu);
        assert_eq!(menu.focused(), Some(Target::Option(OptionId::Fullscreen)));
        for expected in [
            Target::Option(OptionId::FieldOfView),
            Target::Button(Button::Back),
            Target::Option(OptionId::Fullscreen),
        ] {
            assert_eq!(press(&mut menu, Key::Tab), None);
            assert_eq!(menu.focused(), Some(expected));
        }
        assert_eq!(menu.options(), Options::default());
        assert_eq!(press(&mut menu, Key::BackTab), None);
        assert_eq!(menu.focused(), Some(Target::Button(Button::Back)));

        // Releases are inert, like every other key.
        assert_eq!(release(&mut menu, Key::Tab), None);
        assert_eq!(release(&mut menu, Key::BackTab), None);
        assert_eq!(menu.focused(), Some(Target::Button(Button::Back)));
        assert_eq!(menu.screen(), Screen::Settings);
    }

    #[test]
    fn home_and_end_jump_to_the_first_and_last_row() {
        let mut menu = menu();
        // End lands on the last row, and that row is what Enter activates.
        assert_eq!(press(&mut menu, Key::End), None);
        assert_eq!(menu.focused(), Some(Target::Button(Button::Quit)));
        assert_eq!(press(&mut menu, Key::Enter), Some(Action::Quit));
        // Jumping past either edge stays on the edge instead of wrapping.
        assert_eq!(press(&mut menu, Key::End), None);
        assert_eq!(menu.focused(), Some(Target::Button(Button::Quit)));
        assert_eq!(press(&mut menu, Key::Home), None);
        assert_eq!(menu.focused(), Some(Target::Button(Button::Play)));
        assert_eq!(press(&mut menu, Key::Home), None);
        assert_eq!(menu.focused(), Some(Target::Button(Button::Play)));

        // The same jumps on the settings screen, without touching an option.
        open_settings(&mut menu);
        assert_eq!(menu.focused(), Some(Target::Option(OptionId::Fullscreen)));
        assert_eq!(press(&mut menu, Key::End), None);
        assert_eq!(menu.focused(), Some(Target::Button(Button::Back)));
        assert_eq!(press(&mut menu, Key::Home), None);
        assert_eq!(menu.focused(), Some(Target::Option(OptionId::Fullscreen)));
        assert_eq!(menu.options(), Options::default());
        assert_eq!(menu.screen(), Screen::Settings);
    }

    #[test]
    fn key_release_and_secondary_button_do_nothing() {
        let mut menu = menu();
        assert_eq!(release(&mut menu, Key::Enter), None);
        assert_eq!(menu.screen(), Screen::Title);

        hover(&mut menu, Target::Button(Button::Play));
        assert_eq!(
            menu.handle(InputEvent::PointerButton {
                button: MouseButton::Secondary,
                pressed: true
            }),
            None
        );
        assert_eq!(
            menu.handle(InputEvent::PointerButton {
                button: MouseButton::Secondary,
                pressed: false
            }),
            None
        );
        // A stale primary release has nothing armed, so it cannot activate.
        assert_eq!(primary(&mut menu, false), None);
        assert_eq!(menu.screen(), Screen::Title);
    }

    #[test]
    fn activating_play_asks_the_host_for_its_offline_session() {
        let mut menu = menu();
        assert_eq!(press(&mut menu, Key::Enter), Some(Action::StartOffline));
        assert_eq!(press(&mut menu, Key::Space), Some(Action::StartOffline));
        assert_eq!(menu.screen(), Screen::Title);
    }

    #[test]
    fn settings_round_trip_restores_focus() {
        let mut menu = menu();
        open_settings(&mut menu);
        assert_eq!(menu.focused(), Some(Target::Option(OptionId::Fullscreen)));

        assert_eq!(press(&mut menu, Key::Down), None);
        assert_eq!(press(&mut menu, Key::Down), None);
        assert_eq!(menu.focused(), Some(Target::Button(Button::Back)));

        assert_eq!(press(&mut menu, Key::Escape), None);
        assert_eq!(menu.screen(), Screen::Title);
        assert_eq!(menu.focused(), Some(Target::Button(Button::Settings)));

        // Focus memory reopens Settings on the row it was left on, and Back
        // leaves exactly the way Escape does.
        assert_eq!(press(&mut menu, Key::Enter), None);
        assert_eq!(menu.screen(), Screen::Settings);
        assert_eq!(menu.focused(), Some(Target::Button(Button::Back)));
        assert_eq!(press(&mut menu, Key::Enter), None);
        assert_eq!(menu.screen(), Screen::Title);
    }

    #[test]
    fn escape_on_the_title_screen_quits() {
        let mut menu = menu();
        assert_eq!(press(&mut menu, Key::Escape), Some(Action::Quit));
    }

    #[test]
    fn hover_and_keyboard_focus_highlight_independently() {
        let mut menu = menu();
        hover(&mut menu, Target::Button(Button::Play));
        press(&mut menu, Key::Down);
        press(&mut menu, Key::Down);
        assert_eq!(menu.focused(), Some(Target::Button(Button::Quit)));

        let scene = menu.scene();
        assert_eq!(style_of(&scene, "Play"), Style::ButtonHover);
        assert_eq!(style_of(&scene, "Quit"), Style::ButtonHover);
        assert_eq!(style_of(&scene, "Settings"), Style::ButtonIdle);
    }

    #[test]
    fn mouse_clicks_activate_and_press_drags_cancel() {
        let mut menu = menu();
        hover(&mut menu, Target::Button(Button::Settings));
        assert_eq!(primary(&mut menu, true), None);
        // Drag off the button before releasing: no activation.
        hover(&mut menu, Target::Button(Button::Play));
        assert_eq!(primary(&mut menu, false), None);
        assert_eq!(menu.screen(), Screen::Title);

        assert_eq!(click(&mut menu, Target::Button(Button::Settings)), None);
        assert_eq!(menu.screen(), Screen::Settings);
        assert_eq!(click(&mut menu, Target::Button(Button::Back)), None);
        assert_eq!(menu.screen(), Screen::Title);
        // Mouse clicks never move keyboard focus: it is still on Play.
        assert_eq!(menu.focused(), Some(Target::Button(Button::Play)));

        assert_eq!(
            click(&mut menu, Target::Button(Button::Quit)),
            Some(Action::Quit)
        );
    }

    #[test]
    fn clicks_on_empty_space_and_the_panel_do_nothing() {
        let mut menu = menu();
        for point in [
            Point { x: 1.0, y: 1.0 },
            Point { x: 640.0, y: 719.0 },
            Point { x: 641.0, y: 260.0 }, // inside the panel, above the rows
        ] {
            assert_eq!(
                menu.handle(InputEvent::PointerMoved {
                    x: point.x,
                    y: point.y
                }),
                None
            );
            assert_eq!(menu.hovered(), None, "{point:?} should hit nothing");
            assert_eq!(primary(&mut menu, true), None);
            assert_eq!(primary(&mut menu, false), None);
            assert_eq!(menu.screen(), Screen::Title);
        }
    }

    #[test]
    fn pointer_leaving_cancels_hover_and_press() {
        let mut menu = menu();
        hover(&mut menu, Target::Button(Button::Play));
        assert_eq!(primary(&mut menu, true), None);
        assert_eq!(menu.handle(InputEvent::PointerLeft), None);
        assert_eq!(menu.hovered(), None);
        assert_eq!(menu.pointer(), None);
        assert_eq!(primary(&mut menu, false), None);
        assert_eq!(menu.screen(), Screen::Title);
    }

    #[test]
    fn resize_moves_the_rows_and_re_hit_tests_the_pointer() {
        let mut menu = menu();
        hover(&mut menu, Target::Button(Button::Quit));
        assert_eq!(menu.hovered(), Some(Target::Button(Button::Quit)));

        assert_eq!(
            menu.handle(InputEvent::Resize {
                width: 400.0,
                height: 300.0
            }),
            None
        );
        assert_eq!(
            menu.size(),
            Size {
                width: 400.0,
                height: 300.0
            }
        );
        // The pointer did not move, but the layout did, so it now hovers
        // nothing rather than a stale row.
        assert_eq!(menu.hovered(), None);

        let quit = point_of(&menu, Target::Button(Button::Quit));
        assert!(quit.x < 400.0 && quit.y < 300.0);
        assert_eq!(
            menu.handle(InputEvent::PointerMoved {
                x: quit.x,
                y: quit.y
            }),
            None
        );
        assert_eq!(menu.hovered(), Some(Target::Button(Button::Quit)));
        assert_eq!(primary(&mut menu, true), None);
        assert_eq!(primary(&mut menu, false), Some(Action::Quit));
    }

    #[test]
    fn options_toggle_and_step_with_bounds() {
        let mut menu = menu();
        open_settings(&mut menu);

        assert_eq!(
            press(&mut menu, Key::Enter),
            Some(Action::OptionsChanged(Options {
                fullscreen: true,
                ..Options::default()
            }))
        );
        assert_eq!(
            press(&mut menu, Key::Left),
            Some(Action::OptionsChanged(Options::default()))
        );
        assert!(!menu.options().fullscreen);

        assert_eq!(press(&mut menu, Key::Down), None);
        assert_eq!(menu.focused(), Some(Target::Option(OptionId::FieldOfView)));
        let mut seen = Vec::new();
        for _ in 0..6 {
            if let Some(Action::OptionsChanged(options)) = press(&mut menu, Key::Right) {
                seen.push(options.field_of_view);
            }
        }
        assert_eq!(seen, vec![80, 90, 100, 110]);
        assert_eq!(menu.options().field_of_view, Options::MAX_FOV);
        // Already clamped: no further action.
        assert_eq!(press(&mut menu, Key::Right), None);
        assert_eq!(
            press(&mut menu, Key::Left),
            Some(Action::OptionsChanged(Options {
                field_of_view: 100,
                ..Options::default()
            }))
        );

        // Left and Right on a button row change nothing.
        assert_eq!(press(&mut menu, Key::Down), None);
        assert_eq!(menu.focused(), Some(Target::Button(Button::Back)));
        assert_eq!(press(&mut menu, Key::Right), None);
        assert_eq!(press(&mut menu, Key::Left), None);
    }

    #[test]
    fn options_scene_shows_labels_and_values() {
        let mut menu = menu();
        open_settings(&mut menu);
        let scene = menu.scene();
        assert_eq!(style_of(&scene, "Fullscreen"), Style::Label);
        assert_eq!(style_of(&scene, "Off"), Style::Value);
        assert_eq!(style_of(&scene, "Field of View"), Style::Label);
        assert_eq!(style_of(&scene, "70"), Style::Value);
        assert_eq!(style_of(&scene, "Back"), Style::ButtonIdle);
        // The focused option row is highlighted as a row plate, not as text.
        let fullscreen = menu
            .layout()
            .rect_of(Target::Option(OptionId::Fullscreen))
            .expect("laid out");
        assert!(scene.items.iter().any(|item| item.rect == fullscreen
            && item.style == Style::ButtonHover
            && item.text.is_none()));
    }

    #[test]
    fn degenerate_sizes_stay_finite_and_hit_test_safely() {
        for size in [
            Size {
                width: 0.0,
                height: 0.0,
            },
            Size {
                width: 1.0,
                height: 1.0,
            },
            Size {
                width: 64.0,
                height: 48.0,
            },
            Size {
                width: 400.0,
                height: 300.0,
            },
            Size {
                width: 3840.0,
                height: 2160.0,
            },
            Size {
                width: f32::NAN,
                height: f32::INFINITY,
            },
        ] {
            let mut menu = Menu::new(size);
            assert!(menu.size().width.is_finite() && menu.size().width >= 0.0);
            assert!(menu.size().height.is_finite() && menu.size().height >= 0.0);

            let scene = menu.scene();
            for item in &scene.items {
                assert!(item.rect.x.is_finite() && item.rect.y.is_finite());
                assert!(item.rect.width >= 0.0 && item.rect.height >= 0.0);
                assert!(item.rect.width.is_finite() && item.rect.height.is_finite());
            }

            // Rows overflow a window shorter than the menu rather than
            // collapsing, so every label is still drawn.
            assert!(scene.texts().any(|text| text == "Play"));
            assert!(scene.texts().any(|text| text == "Quit"));

            // Forwards, then each screen, so the layout is exercised too.
            assert_eq!(
                menu.handle(InputEvent::PointerMoved { x: 0.0, y: 0.0 }),
                None
            );
            open_settings(&mut menu);
            assert_eq!(menu.scene().screen, Screen::Settings);
            assert_eq!(press(&mut menu, Key::Escape), None);
        }
    }

    #[test]
    fn every_row_is_reachable_and_inside_the_panel() {
        for size in [
            Size {
                width: 1280.0,
                height: 720.0,
            },
            Size {
                width: 800.0,
                height: 600.0,
            },
        ] {
            let mut menu = Menu::new(size);
            for screen in [Screen::Title, Screen::Settings] {
                if menu.screen() != screen {
                    open_settings(&mut menu);
                }
                let layout = menu.layout();
                let panel = layout.panel;
                assert_eq!(layout.targets.len(), 3);
                for target in layout.targets.clone() {
                    let rect = layout.rect_of(target).expect("target has a rect");
                    assert!(panel.x <= rect.x && rect.right() <= panel.right());
                    assert!(panel.y <= rect.y && rect.bottom() <= panel.bottom());
                    // The centre of every row hits itself.
                    assert_eq!(layout.target_at(rect.center()), Some(target));
                }
            }
        }
    }
}
