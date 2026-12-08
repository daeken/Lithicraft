//! The renderer-agnostic display list for the offline menus.
//!
//! A [`Scene`] is a flat, ordered list of [`Item`]s in logical pixels; later
//! items draw over earlier ones. Each item names a semantic [`Style`] token
//! instead of a texture, font or colour, so the host renderer owns appearance
//! and a later user-supplied resource pack can map the same tokens to its own
//! images and fonts without this module learning about assets.
//!
//! This is not Bedrock JSON UI: nothing here parses, mirrors or claims
//! compatibility with Minecraft's UI definitions, and no game artwork, skin or
//! font is bundled or reproduced.

use super::Screen;
use super::layout::{Rect, Size};

/// What an [`Item`] is for.
///
/// `Backdrop`, `Panel` and the `Button*` tokens carry a plate (fill or
/// texture); `Heading`, `Label` and `Value` only place glyphs and their
/// rectangle is the box to lay text out in. A `Button*` item carries both a
/// plate and its own centred glyphs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// Full-screen background wash, always the first item.
    Backdrop,
    /// Plate behind the menu column.
    Panel,
    /// Screen heading glyphs.
    Heading,
    /// Row label glyphs, left-aligned.
    Label,
    /// Row value glyphs, right-aligned.
    Value,
    /// Button plate, unselected.
    ButtonIdle,
    /// Button plate, hovered by the pointer or selected by keyboard focus.
    ButtonHover,
    /// Button plate, held down.
    ButtonPressed,
}

impl Style {
    /// Whether this style draws a plate as well as (or instead of) glyphs.
    pub fn has_plate(self) -> bool {
        matches!(
            self,
            Style::Backdrop
                | Style::Panel
                | Style::ButtonIdle
                | Style::ButtonHover
                | Style::ButtonPressed
        )
    }
}

/// Horizontal placement of an item's text inside its rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    End,
}

/// One drawable item.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Where to draw, in logical pixels.
    pub rect: Rect,
    /// Semantic style token.
    pub style: Style,
    /// Glyphs to place, if any.
    pub text: Option<String>,
    /// How to place `text` inside `rect`.
    pub align: Align,
}

impl Item {
    /// A plate with no text.
    pub fn plate(rect: Rect, style: Style) -> Self {
        Self {
            rect,
            style,
            text: None,
            align: Align::Center,
        }
    }

    /// Text in the given style, placed inside `rect`.
    pub fn text(rect: Rect, style: Style, text: &str, align: Align) -> Self {
        Self {
            rect,
            style,
            text: Some(text.to_owned()),
            align,
        }
    }
}

/// A whole screen ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    /// The screen this scene shows.
    pub screen: Screen,
    /// The size it was laid out for, in logical pixels.
    pub size: Size,
    /// Items in draw order.
    pub items: Vec<Item>,
}

impl Scene {
    /// All text drawn, in draw order; handy for tests and debug dumps.
    pub fn texts(&self) -> impl Iterator<Item = &str> {
        self.items.iter().filter_map(|item| item.text.as_deref())
    }
}
