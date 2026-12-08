//! Screen-space layout for the offline menus.
//!
//! Layout is a pure function of [`Screen`] and [`Size`], recomputed by
//! [`super::Menu`] on demand rather than stored. Hit-testing and the display
//! list both read the same [`Layout`], so a row can never be drawn somewhere it
//! cannot be clicked.
//!
//! Coordinates are logical pixels with the origin at the top-left corner and y
//! growing downward, the same convention winit reports.

use super::Screen;

/// A position in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

/// A drawable area in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    pub width: f32,
    pub height: f32,
}

/// An axis-aligned rectangle in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    pub fn center(&self) -> Point {
        Point {
            x: self.x + self.width * 0.5,
            y: self.y + self.height * 0.5,
        }
    }

    /// Whether `p` lies inside, half-open on the right and bottom edges.
    ///
    /// A zero-width or zero-height rectangle contains nothing, so degenerate
    /// layouts cannot be clicked.
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }

    /// The rectangle scaled about the origin, used by the mock rasteriser.
    pub fn scaled(&self, sx: f32, sy: f32) -> Rect {
        Rect::new(self.x * sx, self.y * sy, self.width * sx, self.height * sy)
    }
}

/// A pressable menu button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Play,
    Settings,
    Back,
    Quit,
}

/// A settings row whose value Left/Right (or activation) adjusts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionId {
    Fullscreen,
    FieldOfView,
}

/// Anything pointer or keyboard focus can select.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Button(Button),
    Option(OptionId),
}

/// One laid-out row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    /// A non-focusable heading.
    Heading(&'static str),
    /// A focusable button.
    Button { target: Button, label: &'static str },
    /// A focusable settings row.
    Option { id: OptionId, label: &'static str },
}

/// A row together with the rectangle it occupies.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub rect: Rect,
    pub row: Row,
}

impl Slot {
    /// The focusable target this row exposes, if it is focusable.
    pub fn target(&self) -> Option<Target> {
        match self.row {
            Row::Heading(_) => None,
            Row::Button { target, .. } => Some(Target::Button(target)),
            Row::Option { id, .. } => Some(Target::Option(id)),
        }
    }
}

/// A whole screen laid out for one size.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub screen: Screen,
    pub size: Size,
    /// Rows in draw order, top to bottom.
    pub slots: Vec<Slot>,
    /// Focusable targets in focus order (the order Up/Down walks).
    pub targets: Vec<Target>,
    /// Plate behind the rows, for the scene's panel item.
    pub panel: Rect,
}

impl Layout {
    /// The focusable target under `p`, if any.
    pub fn target_at(&self, p: Point) -> Option<Target> {
        self.slots
            .iter()
            .rev()
            .find(|slot| slot.rect.contains(p))
            .and_then(Slot::target)
    }

    /// The rectangle of a focusable target.
    pub fn rect_of(&self, target: Target) -> Option<Rect> {
        self.slots
            .iter()
            .find(|slot| slot.target() == Some(target))
            .map(|slot| slot.rect)
    }

    /// The target at focus position `index`.
    pub fn target(&self, index: usize) -> Option<Target> {
        self.targets.get(index).copied()
    }

    /// The focus position of `target`.
    pub fn index_of(&self, target: Target) -> Option<usize> {
        self.targets.iter().position(|t| *t == target)
    }
}

/// Width of the menu column, before it is squeezed to fit the window.
pub const MENU_WIDTH: f32 = 400.0;
/// Height of a button or option row.
pub const ROW_HEIGHT: f32 = 40.0;
/// Height of a screen heading.
pub const HEADING_HEIGHT: f32 = 48.0;
/// Vertical gap between ordinary rows.
pub const ROW_GAP: f32 = 12.0;
/// Vertical gap between a heading and the first row.
pub const HEADING_GAP: f32 = 24.0;
/// Minimum distance from the menu column to the window edge.
pub const EDGE_MARGIN: f32 = 32.0;
/// Padding between the menu column and its panel plate.
pub const PANEL_PADDING: f32 = 24.0;

/// The rows of a screen, with their heights.
fn rows(screen: Screen) -> &'static [(Row, f32)] {
    match screen {
        Screen::Title => &[
            (Row::Heading("Lithicraft"), HEADING_HEIGHT),
            (
                Row::Button {
                    target: Button::Play,
                    label: "Play",
                },
                ROW_HEIGHT,
            ),
            (
                Row::Button {
                    target: Button::Settings,
                    label: "Settings",
                },
                ROW_HEIGHT,
            ),
            (
                Row::Button {
                    target: Button::Quit,
                    label: "Quit",
                },
                ROW_HEIGHT,
            ),
        ],
        Screen::Settings => &[
            (Row::Heading("Settings"), HEADING_HEIGHT),
            (
                Row::Option {
                    id: OptionId::Fullscreen,
                    label: "Fullscreen",
                },
                ROW_HEIGHT,
            ),
            (
                Row::Option {
                    id: OptionId::FieldOfView,
                    label: "Field of View",
                },
                ROW_HEIGHT,
            ),
            (
                Row::Button {
                    target: Button::Back,
                    label: "Back",
                },
                ROW_HEIGHT,
            ),
        ],
    }
}

/// The gap that follows row `index`.
fn gap_after(row: Row) -> f32 {
    match row {
        Row::Heading(_) => HEADING_GAP,
        _ => ROW_GAP,
    }
}

/// Lay `screen` out for `size`.
///
/// The column is centred when it fits and pinned to the top-left as far as
/// possible when it does not; rows keep their natural heights even in a window
/// shorter than the menu, so a tiny window overflows instead of collapsing into
/// unclickable slivers. Non-finite or negative sizes are treated as zero.
pub fn layout(screen: Screen, size: Size) -> Layout {
    let sanitise = |value: f32| {
        if value.is_finite() {
            value.max(0.0)
        } else {
            0.0
        }
    };
    let size = Size {
        width: sanitise(size.width),
        height: sanitise(size.height),
    };

    let rows = rows(screen);
    let width = MENU_WIDTH.min((size.width - 2.0 * EDGE_MARGIN).max(0.0));

    let mut total = 0.0;
    for (index, (_, height)) in rows.iter().enumerate() {
        if index > 0 {
            total += gap_after(rows[index - 1].0);
        }
        total += height;
    }

    let x = ((size.width - width) * 0.5).max(0.0);
    let top = ((size.height - total) * 0.5).max(0.0);

    let mut slots = Vec::with_capacity(rows.len());
    let mut targets = Vec::new();
    let mut y = top;
    for (index, (row, height)) in rows.iter().enumerate() {
        if index > 0 {
            y += gap_after(rows[index - 1].0);
        }
        let rect = Rect::new(x, y, width, *height);
        let slot = Slot { rect, row: *row };
        if let Some(target) = slot.target() {
            targets.push(target);
        }
        slots.push(slot);
        y += height;
    }

    let panel_left = (x - PANEL_PADDING).max(0.0);
    let panel_top = (top - PANEL_PADDING).max(0.0);
    let panel = Rect::new(
        panel_left,
        panel_top,
        (width + 2.0 * PANEL_PADDING)
            .min(size.width - panel_left)
            .max(0.0),
        (total + 2.0 * PANEL_PADDING)
            .min(size.height - panel_top)
            .max(0.0),
    );

    Layout {
        screen,
        size,
        slots,
        targets,
        panel,
    }
}
