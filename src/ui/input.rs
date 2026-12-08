//! Renderer-agnostic input events for the offline menus.
//!
//! The host owns the window and translates whatever backend events it gets
//! (winit, a scripted test, a replay file) into these values, so menu routing
//! can be tested without a window or a GPU.
//!
//! Coordinates are logical pixels with the origin at the top-left corner and y
//! growing downward, the same space as [`super::Rect`].

/// A key the menu routes.
///
/// These are semantic routing keys, not physical ones: the host maps whatever
/// its backend reports onto the value with the matching meaning. [`InputEvent`]
/// carries no modifier state, so the two directions of Tab are separate values
/// and a host maps Shift+Tab to [`Key::BackTab`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    /// Move focus to the next row, wrapping past the last one.
    Tab,
    /// Move focus to the previous row, wrapping past the first one.
    ///
    /// A host reports Shift+Tab as this key; the menu never sees modifiers.
    BackTab,
    /// Move focus to the first row of the current screen.
    Home,
    /// Move focus to the last row of the current screen.
    End,
    Enter,
    Space,
    Escape,
}

impl Key {
    /// Whether this key means "activate the focused row".
    pub fn is_activation(self) -> bool {
        matches!(self, Key::Enter | Key::Space)
    }
}

/// A mouse button the menu routes. Only [`MouseButton::Primary`] activates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Primary,
    Secondary,
}

/// One input event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InputEvent {
    /// The cursor moved, or the host re-sent its last known position.
    PointerMoved { x: f32, y: f32 },
    /// The cursor left the window; hover is dropped.
    PointerLeft,
    /// A mouse button changed state at the last reported pointer position.
    PointerButton { button: MouseButton, pressed: bool },
    /// A key changed state. Auto-repeat arrives as repeated `pressed: true`.
    Key { key: Key, pressed: bool },
    /// The drawable area changed size, in logical pixels.
    Resize { width: f32, height: f32 },
}
