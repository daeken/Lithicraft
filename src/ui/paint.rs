//! CPU paint of the offline menu display list into RGBA8 pixels.
//!
//! [`super::Scene`] is the renderer-agnostic display list; this module is the
//! reference rasteriser that turns it into pixels. The window presents the
//! image this module paints, and the offscreen preview PNGs are the same
//! picture, so a reviewer looking at a preview is looking at what the window
//! shows rather than at a second interpretation of the tokens.
//!
//! Everything here is original: a small explicit palette and a 5x7
//! capital-only bitmap font written as ASCII art in this file. No game
//! artwork, skin, font or layout constant is used and no Bedrock JSON UI is
//! parsed. This is not Minecraft's menu renderer and claims no compatibility
//! with it.
//!
//! Painting is pure CPU work with no GPU, window or event loop involved, so
//! the result is deterministic and testable. It is tuned for a 960x540 frame
//! and scales by the ratio between the scene's logical size and the requested
//! pixel size, which is how a high-DPI window keeps its glyphs crisp without
//! changing the layout.
//!
//! Text is drawn at the largest whole glyph scale, at most its style's, that
//! fits the box the item owns, and clipped to that box. A window too narrow for
//! a row therefore shrinks its label rather than printing it over the value.

use super::layout::{Rect, Size};
use super::scene::{Align, Item, Scene, Style};

/// Thickness of a plate border at unit scale, in pixels.
pub const BORDER: u32 = 3;
/// Horizontal inset for left and right aligned text at unit scale, in pixels.
pub const TEXT_INSET: u32 = 16;
/// Glyph scale for screen headings at unit scale.
pub const HEADING_GLYPH_SCALE: u32 = 4;
/// Glyph scale for row labels, button labels and values at unit scale.
pub const BODY_GLYPH_SCALE: u32 = 3;
/// Minimum clear space at unit scale between the ink of a row label and the
/// ink of the value that shares its row.
pub const LABEL_VALUE_GUTTER: u32 = 12;
/// An opaque 8-bit RGB colour. The menu palette is small and explicit so a
/// test can prove no foreign imagery reached the image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// The three channels, in order.
    pub fn components(self) -> [u8; 3] {
        [self.0, self.1, self.2]
    }
}

pub const BACKDROP: Rgb = Rgb(0x10, 0x14, 0x1d);
pub const PANEL_FILL: Rgb = Rgb(0x1d, 0x24, 0x31);
pub const PANEL_BORDER: Rgb = Rgb(0x3a, 0x46, 0x5c);
pub const BUTTON_IDLE_FILL: Rgb = Rgb(0x2a, 0x33, 0x42);
pub const BUTTON_IDLE_BORDER: Rgb = Rgb(0x45, 0x51, 0x67);
pub const BUTTON_HOVER_FILL: Rgb = Rgb(0x3b, 0x4b, 0x66);
pub const BUTTON_HOVER_BORDER: Rgb = Rgb(0x8c, 0xa6, 0xd0);
pub const BUTTON_PRESSED_FILL: Rgb = Rgb(0x22, 0x29, 0x35);
pub const BUTTON_PRESSED_BORDER: Rgb = Rgb(0xb9, 0xc9, 0xe0);
pub const HEADING_INK: Rgb = Rgb(0xee, 0xf3, 0xfb);
pub const LABEL_INK: Rgb = Rgb(0xc4, 0xd0, 0xe0);
pub const VALUE_INK: Rgb = Rgb(0xa2, 0xb6, 0xd2);
pub const BUTTON_INK: Rgb = Rgb(0xe4, 0xeb, 0xf5);
pub const ACCENT: Rgb = Rgb(0x6f, 0x9a, 0xd8);
pub const CAPTION_FILL: Rgb = Rgb(0x08, 0x0a, 0x0e);
pub const CAPTION_INK: Rgb = Rgb(0x7d, 0x8b, 0xa3);

/// Every colour the rasteriser may write, in one place so a test can prove no
/// foreign imagery reached an image.
pub const PALETTE: [Rgb; 16] = [
    BACKDROP,
    PANEL_FILL,
    PANEL_BORDER,
    BUTTON_IDLE_FILL,
    BUTTON_IDLE_BORDER,
    BUTTON_HOVER_FILL,
    BUTTON_HOVER_BORDER,
    BUTTON_PRESSED_FILL,
    BUTTON_PRESSED_BORDER,
    HEADING_INK,
    LABEL_INK,
    VALUE_INK,
    BUTTON_INK,
    ACCENT,
    CAPTION_FILL,
    CAPTION_INK,
];
/// An original 5x7 capital-only pixel font.
///
/// Lowercase input is drawn with the capital glyph, and the set is limited to
/// the characters the menus need plus a little punctuation. Writing the glyphs
/// as art keeps them reviewable in the source, and none of them come from a
/// game or a third-party font.
pub mod font {
    /// Five columns by seven rows per glyph, `#` inked.
    const ART: &[(char, [&str; 7])] = &[
        (
            'A',
            [
                ".###.", "#...#", "#...#", "#####", "#...#", "#...#", "#...#",
            ],
        ),
        (
            'B',
            [
                "####.", "#...#", "#...#", "####.", "#...#", "#...#", "####.",
            ],
        ),
        (
            'C',
            [
                ".###.", "#...#", "#....", "#....", "#....", "#...#", ".###.",
            ],
        ),
        (
            'D',
            [
                "####.", "#...#", "#...#", "#...#", "#...#", "#...#", "####.",
            ],
        ),
        (
            'E',
            [
                "#####", "#....", "#....", "####.", "#....", "#....", "#####",
            ],
        ),
        (
            'F',
            [
                "#####", "#....", "#....", "####.", "#....", "#....", "#....",
            ],
        ),
        (
            'G',
            [
                ".###.", "#...#", "#....", "#.###", "#...#", "#...#", ".###.",
            ],
        ),
        (
            'H',
            [
                "#...#", "#...#", "#...#", "#####", "#...#", "#...#", "#...#",
            ],
        ),
        (
            'I',
            [
                "#####", "..#..", "..#..", "..#..", "..#..", "..#..", "#####",
            ],
        ),
        (
            'J',
            [
                "..###", "...#.", "...#.", "...#.", "...#.", "#..#.", ".##..",
            ],
        ),
        (
            'K',
            [
                "#...#", "#..#.", "#.#..", "##...", "#.#..", "#..#.", "#...#",
            ],
        ),
        (
            'L',
            [
                "#....", "#....", "#....", "#....", "#....", "#....", "#####",
            ],
        ),
        (
            'M',
            [
                "#...#", "##.##", "#.#.#", "#.#.#", "#...#", "#...#", "#...#",
            ],
        ),
        (
            'N',
            [
                "#...#", "##..#", "#.#.#", "#..##", "#...#", "#...#", "#...#",
            ],
        ),
        (
            'O',
            [
                ".###.", "#...#", "#...#", "#...#", "#...#", "#...#", ".###.",
            ],
        ),
        (
            'P',
            [
                "####.", "#...#", "#...#", "####.", "#....", "#....", "#....",
            ],
        ),
        (
            'Q',
            [
                ".###.", "#...#", "#...#", "#...#", "#.#.#", "#..#.", ".##.#",
            ],
        ),
        (
            'R',
            [
                "####.", "#...#", "#...#", "####.", "#.#..", "#..#.", "#...#",
            ],
        ),
        (
            'S',
            [
                ".####", "#....", "#....", ".###.", "....#", "....#", "####.",
            ],
        ),
        (
            'T',
            [
                "#####", "..#..", "..#..", "..#..", "..#..", "..#..", "..#..",
            ],
        ),
        (
            'U',
            [
                "#...#", "#...#", "#...#", "#...#", "#...#", "#...#", ".###.",
            ],
        ),
        (
            'V',
            [
                "#...#", "#...#", "#...#", "#...#", "#...#", ".#.#.", "..#..",
            ],
        ),
        (
            'W',
            [
                "#...#", "#...#", "#...#", "#.#.#", "#.#.#", "##.##", "#...#",
            ],
        ),
        (
            'X',
            [
                "#...#", "#...#", ".#.#.", "..#..", ".#.#.", "#...#", "#...#",
            ],
        ),
        (
            'Y',
            [
                "#...#", "#...#", ".#.#.", "..#..", "..#..", "..#..", "..#..",
            ],
        ),
        (
            'Z',
            [
                "#####", "....#", "...#.", "..#..", ".#...", "#....", "#####",
            ],
        ),
        (
            '0',
            [
                ".###.", "#...#", "#..##", "#.#.#", "##..#", "#...#", ".###.",
            ],
        ),
        (
            '1',
            [
                "..#..", ".##..", "..#..", "..#..", "..#..", "..#..", ".###.",
            ],
        ),
        (
            '2',
            [
                ".###.", "#...#", "....#", "...#.", "..#..", ".#...", "#####",
            ],
        ),
        (
            '3',
            [
                "#####", "...#.", "..#..", "...#.", "....#", "#...#", ".###.",
            ],
        ),
        (
            '4',
            [
                "...#.", "..##.", ".#.#.", "#..#.", "#####", "...#.", "...#.",
            ],
        ),
        (
            '5',
            [
                "#####", "#....", "####.", "....#", "....#", "#...#", ".###.",
            ],
        ),
        (
            '6',
            [
                "..##.", ".#...", "#....", "####.", "#...#", "#...#", ".###.",
            ],
        ),
        (
            '7',
            [
                "#####", "....#", "...#.", "..#..", ".#...", ".#...", ".#...",
            ],
        ),
        (
            '8',
            [
                ".###.", "#...#", "#...#", ".###.", "#...#", "#...#", ".###.",
            ],
        ),
        (
            '9',
            [
                ".###.", "#...#", "#...#", ".####", "....#", "...#.", ".##..",
            ],
        ),
        (
            ' ',
            [
                ".....", ".....", ".....", ".....", ".....", ".....", ".....",
            ],
        ),
        (
            '.',
            [
                ".....", ".....", ".....", ".....", ".....", ".##..", ".##..",
            ],
        ),
        (
            ',',
            [
                ".....", ".....", ".....", ".....", ".##..", ".##..", ".#...",
            ],
        ),
        (
            '-',
            [
                ".....", ".....", ".....", "#####", ".....", ".....", ".....",
            ],
        ),
        (
            ':',
            [
                ".....", ".##..", ".##..", ".....", ".##..", ".##..", ".....",
            ],
        ),
        (
            '/',
            [
                "....#", "....#", "...#.", "..#..", ".#...", "#....", "#....",
            ],
        ),
    ];

    /// Glyph columns.
    pub const WIDTH: u32 = 5;
    /// Glyph rows.
    pub const HEIGHT: u32 = 7;
    /// Columns from one glyph's left edge to the next, including the gap.
    pub const ADVANCE: u32 = 6;

    /// The glyph for `c`, as one bitmask per row, most significant bit leftmost.
    ///
    /// Lowercase letters fall back to their capital.
    pub fn glyph(c: char) -> Option<[u8; 7]> {
        let wanted = c.to_ascii_uppercase();
        ART.iter()
            .find(|(known, _)| *known == wanted)
            .map(|(_, rows)| {
                let mut bits = [0u8; 7];
                for (row, art) in rows.iter().enumerate() {
                    for (column, cell) in art.chars().enumerate() {
                        if cell == '#' {
                            bits[row] |= 1 << (WIDTH as usize - 1 - column);
                        }
                    }
                }
                bits
            })
    }

    /// Pixel width of `text` at `scale`.
    pub fn text_width(text: &str, scale: u32) -> u32 {
        let glyphs = text.chars().count() as u32;
        if glyphs == 0 {
            return 0;
        }
        (glyphs * ADVANCE - 1) * scale
    }

    /// Pixel height of a glyph at `scale`.
    pub fn text_height(scale: u32) -> u32 {
        HEIGHT * scale
    }
}

/// An RGBA8 image the rasteriser paints into, row-major from the top-left.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA, four bytes per pixel, alpha always `0xff`.
    pub pixels: Vec<u8>,
}

impl Image {
    /// A transparent-black image of `width` x `height` pixels.
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; (width * height * 4) as usize],
        }
    }

    /// Cell bounds of `rect`, clamped to the image, as `(left, top, right,
    /// bottom)` with the right and bottom edges exclusive. `None` when empty.
    fn cells(&self, rect: Rect) -> Option<(u32, u32, u32, u32)> {
        let clamp = |value: f32, limit: u32| -> u32 {
            if value.is_finite() {
                value.round().clamp(0.0, limit as f32) as u32
            } else {
                0
            }
        };
        let left = clamp(rect.x, self.width);
        let top = clamp(rect.y, self.height);
        let right = clamp(rect.right(), self.width);
        let bottom = clamp(rect.bottom(), self.height);
        (right > left && bottom > top).then_some((left, top, right, bottom))
    }

    pub fn fill_rect(&mut self, rect: Rect, colour: Rgb) {
        let Some((left, top, right, bottom)) = self.cells(rect) else {
            return;
        };
        for y in top..bottom {
            for x in left..right {
                self.put(x, y, colour);
            }
        }
    }

    /// Draw a border of `thickness` pixels just inside `rect`.
    pub fn stroke_rect(&mut self, rect: Rect, colour: Rgb, thickness: u32) {
        let Some((left, top, right, bottom)) = self.cells(rect) else {
            return;
        };
        for band in 0..thickness {
            let x0 = left + band;
            let y0 = top + band;
            let x1 = right.saturating_sub(band + 1);
            let y1 = bottom.saturating_sub(band + 1);
            if x0 > x1 || y0 > y1 {
                break;
            }
            for x in x0..=x1 {
                self.put(x, y0, colour);
                self.put(x, y1, colour);
            }
            for y in y0..=y1 {
                self.put(x0, y, colour);
                self.put(x1, y, colour);
            }
        }
    }

    /// Set one pixel; out-of-bounds writes are dropped.
    pub fn put(&mut self, x: u32, y: u32, colour: Rgb) {
        if x >= self.width || y >= self.height {
            return;
        }
        let index = ((y * self.width + x) * 4) as usize;
        self.pixels[index] = colour.0;
        self.pixels[index + 1] = colour.1;
        self.pixels[index + 2] = colour.2;
        self.pixels[index + 3] = 0xff;
    }

    /// The colour of one pixel; panics outside the image.
    pub fn pixel(&self, x: u32, y: u32) -> Rgb {
        assert!(
            x < self.width && y < self.height,
            "pixel ({x}, {y}) is outside {}x{}",
            self.width,
            self.height
        );
        let index = ((y * self.width + x) * 4) as usize;
        Rgb(
            self.pixels[index],
            self.pixels[index + 1],
            self.pixels[index + 2],
        )
    }

    /// How many pixels inside `rect` are exactly `colour`.
    pub fn count(&self, rect: Rect, colour: Rgb) -> usize {
        let Some((left, top, right, bottom)) = self.cells(rect) else {
            return 0;
        };
        let mut total = 0;
        for y in top..bottom {
            for x in left..right {
                if self.pixel(x, y) == colour {
                    total += 1;
                }
            }
        }
        total
    }
}

/// Scene-to-pixel mapping: one scale per axis plus a unit for stroke widths and
/// glyph sizes.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Scale {
    x: f32,
    y: f32,
    /// Uniform factor for lengths that must stay whole pixels.
    unit: f32,
}

impl Scale {
    fn new(scene: Size, width: u32, height: u32) -> Self {
        let axis = |pixels: u32, logical: f32| -> f32 {
            if logical.is_finite() && logical > 0.0 {
                pixels as f32 / logical
            } else {
                1.0
            }
        };
        let x = axis(width, scene.width);
        let y = axis(height, scene.height);
        Self {
            x,
            y,
            unit: x.min(y),
        }
    }

    fn rect(&self, rect: Rect) -> Rect {
        rect.scaled(self.x, self.y)
    }

    /// `base` pixels at unit scale, as a whole number of pixels at this scale.
    fn length(&self, base: u32) -> u32 {
        ((base as f32) * self.unit).round().max(1.0) as u32
    }
}

/// Plate colours `(fill, border)` for a style, or `None` for glyph-only styles.
pub fn plate_for(style: Style) -> Option<(Rgb, Rgb)> {
    match style {
        Style::Backdrop => None,
        Style::Panel => Some((PANEL_FILL, PANEL_BORDER)),
        Style::ButtonIdle => Some((BUTTON_IDLE_FILL, BUTTON_IDLE_BORDER)),
        Style::ButtonHover => Some((BUTTON_HOVER_FILL, BUTTON_HOVER_BORDER)),
        Style::ButtonPressed => Some((BUTTON_PRESSED_FILL, BUTTON_PRESSED_BORDER)),
        Style::Heading | Style::Label | Style::Value => None,
    }
}

/// Ink colour for a style's glyphs, or `None` for styles that carry no text.
pub fn ink_for(style: Style) -> Option<Rgb> {
    match style {
        Style::Heading => Some(HEADING_INK),
        Style::Label => Some(LABEL_INK),
        Style::Value => Some(VALUE_INK),
        Style::ButtonIdle | Style::ButtonHover | Style::ButtonPressed => Some(BUTTON_INK),
        Style::Backdrop | Style::Panel => None,
    }
}

/// Glyph scale for a style at unit scale.
pub fn base_glyph_scale(style: Style) -> u32 {
    match style {
        Style::Heading => HEADING_GLYPH_SCALE,
        _ => BODY_GLYPH_SCALE,
    }
}

/// Draw `text` inside `rect`, centred vertically and aligned as asked.
///
/// `rect`, `scale` and `inset` are in pixels; [`paint_scene`] is what maps a
/// scene's logical rectangles onto them. `inset` is how far start- and
/// end-aligned text sits from the rectangle's edges; centre alignment ignores
/// it. Glyphs are clipped to `rect`, so text wider than the box it was given
/// loses its edge pixels instead of painting over whatever sits beside it.
pub fn draw_text(
    canvas: &mut Image,
    rect: Rect,
    text: &str,
    scale: u32,
    align: Align,
    inset: f32,
    ink: Rgb,
) {
    let Some(clip) = canvas.cells(rect) else {
        return;
    };
    let width = font::text_width(text, scale) as f32;
    let height = font::text_height(scale) as f32;
    let x = match align {
        Align::Start => rect.x + inset,
        Align::Center => rect.x + (rect.width - width) * 0.5,
        Align::End => rect.right() - inset - width,
    };
    let y = rect.y + (rect.height - height) * 0.5;

    for (index, character) in text.chars().enumerate() {
        let Some(rows) = font::glyph(character) else {
            continue;
        };
        let origin = x + (index as u32 * font::ADVANCE * scale) as f32;
        for (row, bits) in rows.iter().enumerate() {
            for column in 0..font::WIDTH {
                if bits & (1 << (font::WIDTH - 1 - column)) != 0 {
                    let cell = Rect::new(
                        origin + (column * scale) as f32,
                        y + (row as u32 * scale) as f32,
                        scale as f32,
                        scale as f32,
                    );
                    if let Some(visible) = clip_to_cells(cell, clip) {
                        canvas.fill_rect(visible, ink);
                    }
                }
            }
        }
    }
}

/// Intersect a pixel rectangle with cells `(left, top, right, bottom)`,
/// rounding the way [`Image::cells`] does. `None` when nothing survives.
fn clip_to_cells(rect: Rect, cells: (u32, u32, u32, u32)) -> Option<Rect> {
    let round = |value: f32| -> i64 {
        if value.is_finite() {
            value.round() as i64
        } else {
            0
        }
    };
    let left = round(rect.x).max(i64::from(cells.0));
    let top = round(rect.y).max(i64::from(cells.1));
    let right = round(rect.right()).min(i64::from(cells.2));
    let bottom = round(rect.bottom()).min(i64::from(cells.3));
    (right > left && bottom > top).then(|| {
        Rect::new(
            left as f32,
            top as f32,
            (right - left) as f32,
            (bottom - top) as f32,
        )
    })
}

/// The pixel box a text item may paint into.
///
/// An option row carries its label and its value as two items over one
/// rectangle. The label's box therefore ends a gutter before the value's ink
/// starts, so a narrow window squeezes the label instead of overprinting the
/// value with it.
fn text_box(item: &Item, scene: &Scene, rect: Rect, scale: Scale) -> Rect {
    if item.style != Style::Label {
        return rect;
    }
    let Some(value) = scene.items.iter().find(|other| {
        other.style == Style::Value && other.rect == item.rect && other.text.is_some()
    }) else {
        return rect;
    };
    let value_text = value.text.as_deref().unwrap_or_default();
    let value_glyph = scale.length(base_glyph_scale(Style::Value));
    let inset = TEXT_INSET as f32 * scale.unit;
    let limit = rect.right()
        - inset
        - font::text_width(value_text, value_glyph) as f32
        - scale.length(LABEL_VALUE_GUTTER) as f32;
    Rect::new(rect.x, rect.y, (limit - rect.x).max(0.0), rect.height)
}

/// The largest whole glyph scale at most `base` whose glyphs fit across `box`
/// once the alignment's inset is taken out.
fn fitted_glyph_scale(text: &str, box_rect: Rect, base: u32, align: Align, inset: f32) -> u32 {
    let room = match align {
        Align::Start | Align::End => (box_rect.width - inset).max(0.0),
        Align::Center => box_rect.width.max(0.0),
    };
    let mut glyph = base.max(1);
    while glyph > 1 && font::text_width(text, glyph) as f32 > room {
        glyph -= 1;
    }
    glyph
}

/// Paint one display-list item.
fn paint_item(item: &Item, scene: &Scene, canvas: &mut Image, scale: Scale) {
    if item.style == Style::Backdrop {
        // The backdrop is the one item that must always cover the target, even
        // when the scene was laid out for a stale or degenerate size.
        canvas.fill_rect(
            Rect::new(0.0, 0.0, canvas.width as f32, canvas.height as f32),
            BACKDROP,
        );
        return;
    }
    let rect = scale.rect(item.rect);
    if let Some((fill, border)) = plate_for(item.style) {
        canvas.fill_rect(rect, fill);
        canvas.stroke_rect(rect, border, scale.length(BORDER));
    }
    let Some(text) = item.text.as_deref() else {
        return;
    };
    let ink = ink_for(item.style).expect("a style that carries text has an ink colour");
    let inset = TEXT_INSET as f32 * scale.unit;
    let box_rect = text_box(item, scene, rect, scale);
    let glyph = fitted_glyph_scale(
        text,
        box_rect,
        scale.length(base_glyph_scale(item.style)),
        item.align,
        inset,
    );
    draw_text(canvas, box_rect, text, glyph, item.align, inset, ink);

    // A short accent rule under the heading; a paint-side decoration, not part
    // of the display list.
    if item.style == Style::Heading {
        let width = font::text_width(text, glyph) as f32;
        let x = box_rect.x + (box_rect.width - width) * 0.5;
        let y = box_rect.y
            + (box_rect.height + font::text_height(glyph) as f32) * 0.5
            + 4.0 * scale.unit;
        canvas.fill_rect(Rect::new(x, y, width, scale.length(BORDER) as f32), ACCENT);
    }
}

/// Paint every item of `scene` into `canvas`, in draw order.
///
/// The canvas need not match the scene's logical size: the difference is the
/// device pixel ratio, and lengths that must stay whole pixels (borders, insets,
/// glyph sizes) are scaled with it.
pub fn paint_scene(scene: &Scene, canvas: &mut Image) {
    let scale = Scale::new(scene.size, canvas.width, canvas.height);
    for item in &scene.items {
        paint_item(item, scene, canvas, scale);
    }
}

/// Paint `scene` at a pixel size, returning the image.
pub fn render_scene(scene: &Scene, width: u32, height: u32) -> Image {
    let mut canvas = Image::new(width, height);
    paint_scene(scene, &mut canvas);
    canvas
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::layout::Size;
    use crate::ui::{Button, InputEvent, Key, Menu, OptionId, Options, Screen, Target};

    fn title_menu() -> Menu {
        Menu::new(Size {
            width: 960.0,
            height: 540.0,
        })
    }

    /// A host that reached Settings with the keyboard, focus left on the Field
    /// of View row so a highlighted row sits next to an idle one.
    fn settings_menu() -> Menu {
        let mut menu = title_menu();
        for key in [Key::Down, Key::Enter, Key::Down] {
            assert_eq!(
                menu.handle(InputEvent::Key { key, pressed: true }),
                None,
                "navigation stays in the menu"
            );
        }
        assert_eq!(menu.screen(), Screen::Settings);
        menu
    }

    /// Colour of a plate's top border, sampled halfway along it.
    fn edge_colour(canvas: &Image, rect: Rect) -> Rgb {
        canvas.pixel(rect.x as u32 + rect.width as u32 / 2, rect.y as u32 + 1)
    }

    /// Colour of a plate's fill just inside the top-left corner.
    fn fill_colour(canvas: &Image, rect: Rect) -> Rgb {
        canvas.pixel(rect.x as u32 + 8, rect.y as u32 + BORDER + 4)
    }

    #[test]
    fn painted_frame_is_opaque_and_palette_closed() {
        for menu in [title_menu(), settings_menu()] {
            let image = render_scene(&menu.scene(), 960, 540);
            assert_eq!((image.width, image.height), (960, 540));
            for (index, pixel) in image.pixels.as_chunks::<4>().0.iter().enumerate() {
                assert_eq!(pixel[3], 0xff, "pixel {index} is translucent");
                let colour = Rgb(pixel[0], pixel[1], pixel[2]);
                assert!(
                    PALETTE.contains(&colour),
                    "pixel {index} has foreign colour {colour:?}"
                );
            }
        }
    }

    #[test]
    fn focused_row_uses_hover_colours_and_idle_rows_do_not() {
        let menu = title_menu();
        let image = render_scene(&menu.scene(), 960, 540);
        let layout = menu.layout();
        let play = layout
            .rect_of(Target::Button(Button::Play))
            .expect("play is laid out");
        let settings = layout
            .rect_of(Target::Button(Button::Settings))
            .expect("settings is laid out");
        assert_eq!(edge_colour(&image, play), BUTTON_HOVER_BORDER);
        assert_eq!(fill_colour(&image, play), BUTTON_HOVER_FILL);
        assert_eq!(edge_colour(&image, settings), BUTTON_IDLE_BORDER);
        assert_eq!(fill_colour(&image, settings), BUTTON_IDLE_FILL);

        let menu = settings_menu();
        let image = render_scene(&menu.scene(), 960, 540);
        let layout = menu.layout();
        let fov = layout
            .rect_of(Target::Option(OptionId::FieldOfView))
            .expect("field of view is laid out");
        let fullscreen = layout
            .rect_of(Target::Option(OptionId::Fullscreen))
            .expect("fullscreen is laid out");
        assert_eq!(edge_colour(&image, fov), BUTTON_HOVER_BORDER);
        assert_eq!(edge_colour(&image, fullscreen), BUTTON_IDLE_BORDER);
    }

    #[test]
    fn every_text_item_has_visible_ink() {
        for menu in [title_menu(), settings_menu()] {
            let scene = menu.scene();
            let image = render_scene(&scene, 960, 540);
            for item in &scene.items {
                let Some(text) = item.text.as_deref() else {
                    continue;
                };
                let ink = ink_for(item.style).expect("a text style has ink");
                let inked = image.count(item.rect, ink);
                assert!(inked >= 40, "{text:?}: only {inked} ink pixels");
            }
        }
    }

    #[test]
    fn headings_get_an_accent_rule_and_body_rows_do_not() {
        let menu = title_menu();
        let scene = menu.scene();
        let image = render_scene(&scene, 960, 540);
        let heading = scene
            .items
            .iter()
            .find(|item| item.style == Style::Heading)
            .expect("the title screen has a heading");
        assert!(image.count(heading.rect, ACCENT) >= 100);
        // Rows only: the panel and backdrop rectangles contain the heading,
        // so counting inside them would also count the rule itself.
        for item in scene.items.iter().filter(|item| {
            matches!(
                item.style,
                Style::ButtonIdle
                    | Style::ButtonHover
                    | Style::ButtonPressed
                    | Style::Label
                    | Style::Value
            )
        }) {
            assert_eq!(
                image.count(item.rect, ACCENT),
                0,
                "{:?} got an accent",
                item.style
            );
        }
    }

    #[test]
    fn labels_fit_their_rows_and_have_glyphs() {
        for menu in [title_menu(), settings_menu()] {
            for item in menu.scene().items {
                let Some(text) = item.text.as_deref() else {
                    continue;
                };
                for character in text.chars() {
                    assert!(
                        font::glyph(character).is_some(),
                        "{text:?}: no glyph for {character:?}"
                    );
                }
                let scale = base_glyph_scale(item.style);
                let width = font::text_width(text, scale);
                let height = font::text_height(scale);
                assert!(
                    width <= (item.rect.width as u32).saturating_sub(2 * TEXT_INSET),
                    "{text:?} ({width}px) does not fit its row ({:?})",
                    item.rect
                );
                assert!(
                    height <= item.rect.height as u32,
                    "{text:?} ({height}px) is taller than its row"
                );
            }
        }
    }

    /// A high-DPI frame is the same layout, painted with proportionally larger
    /// borders and glyphs: the unit scale must not move plates around.
    #[test]
    fn painting_at_double_scale_keeps_the_layout() {
        let menu = title_menu();
        let scene = menu.scene();
        let one = render_scene(&scene, 960, 540);
        let two = render_scene(&scene, 1920, 1080);
        let play = menu
            .layout()
            .rect_of(Target::Button(Button::Play))
            .expect("play is laid out");
        let doubled = play.scaled(2.0, 2.0);
        assert_eq!(edge_colour(&one, play), edge_colour(&two, doubled));
        assert_eq!(fill_colour(&one, play), fill_colour(&two, doubled));
        assert_eq!(one.pixel(0, 0), two.pixel(0, 0));
        assert_eq!(one.pixel(959, 539), two.pixel(1919, 1077));
    }

    /// Ink bounds of one colour inside `rect`, as `(left, right)`, inclusive.
    fn ink_span(image: &Image, rect: Rect, ink: Rgb) -> Option<(u32, u32)> {
        let (left, top, right, bottom) = image.cells(rect)?;
        let mut span: Option<(u32, u32)> = None;
        for y in top..bottom {
            for x in left..right {
                if image.pixel(x, y) == ink {
                    span = Some(match span {
                        Some((lo, hi)) => (lo.min(x), hi.max(x)),
                        None => (x, x),
                    });
                }
            }
        }
        span
    }

    /// A settings menu at `size`, with the Field of View row focused and its
    /// value stepped to `fov`.
    fn settings_at(size: Size, fov: u16) -> Menu {
        let mut menu = Menu::new(size);
        for key in [Key::Down, Key::Enter, Key::Down] {
            assert_eq!(menu.handle(InputEvent::Key { key, pressed: true }), None);
        }
        let steps = i32::from(fov) - i32::from(Options::default().field_of_view);
        let key = if steps >= 0 { Key::Right } else { Key::Left };
        for _ in 0..steps.unsigned_abs() / u32::from(Options::FOV_STEP) {
            menu.handle(InputEvent::Key { key, pressed: true });
        }
        assert_eq!(menu.screen(), Screen::Settings);
        menu
    }

    #[test]
    fn text_is_clipped_to_the_box_it_is_given() {
        // A box far too small for the string: every glyph pixel lands inside it
        // and nothing spills into the surrounding pixels.
        let mut image = Image::new(200, 40);
        let box_rect = Rect::new(20.0, 10.0, 40.0, 20.0);
        draw_text(
            &mut image,
            box_rect,
            "Field of View",
            3,
            Align::Start,
            0.0,
            LABEL_INK,
        );
        assert!(image.count(box_rect, LABEL_INK) > 0, "nothing was drawn");
        let inked = image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| Rgb(pixel[0], pixel[1], pixel[2]) == LABEL_INK)
            .count();
        assert_eq!(
            inked,
            image.count(box_rect, LABEL_INK),
            "ink escaped the box"
        );
    }

    /// A row is squeezed by the window, not by the glyphs: the label yields to
    /// the value instead of painting over it. Before the label was given its
    /// own box, whole-pixel glyph rounding at 125% and 150% pushed its ink 21
    /// and 43 pixels into the value.
    #[test]
    fn a_narrow_row_keeps_the_label_clear_of_the_value() {
        for (size, width, height) in [
            (
                Size {
                    width: 288.0,
                    height: 512.0,
                },
                450,
                800,
            ),
            (
                Size {
                    width: 360.0,
                    height: 640.0,
                },
                360,
                640,
            ),
        ] {
            for fov in [Options::default().field_of_view, Options::MAX_FOV] {
                let menu = settings_at(size, fov);
                let layout = menu.layout();
                let scene = menu.scene();
                let row = layout
                    .rect_of(Target::Option(OptionId::FieldOfView))
                    .expect("the field of view row is laid out");
                let image = render_scene(&scene, width, height);
                let scale = Scale::new(scene.size, width, height);
                let painted = scale.rect(row);
                let label = ink_span(&image, painted, LABEL_INK).expect("label ink");
                let value = ink_span(&image, painted, VALUE_INK).expect("value ink");
                assert!(
                    label.1 < value.0,
                    "{}x{} at fov {fov}: label ink {label:?} reaches value ink {value:?}",
                    size.width,
                    size.height
                );
            }
        }
    }

    #[test]
    fn a_zero_sized_scene_still_paints_the_backdrop() {
        let menu = Menu::new(Size {
            width: 0.0,
            height: 0.0,
        });
        let image = render_scene(&menu.scene(), 64, 32);
        assert_eq!(image.pixel(0, 0), BACKDROP);
        assert_eq!(image.pixel(63, 31), BACKDROP);
    }
}
