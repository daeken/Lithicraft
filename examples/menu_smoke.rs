//! Offscreen PNG preview of the offline title and settings menus.
//!
//! **What this is.** A tiny host adapter for [`lithicraft::ui`]: it drives a
//! [`Menu`] with the same input events a window host would send, takes the
//! resulting display list, and paints it with a small CPU rasteriser into two
//! PNGs, `title.png` and `settings.png`. The labels use an original 5x7
//! capital-only bitmap font defined in this file.
//!
//! **What this is not.** It is not the wgpu/Metal renderer, not a window, and
//! not a reproduction of Minecraft's menus. Every colour, size and glyph here
//! is original; no game artwork, skin, font or layout constant is used and no
//! Bedrock JSON UI is parsed. Each PNG carries a comment chunk saying so, and
//! the images have a caption strip for the same reason. Real wgpu/window
//! wiring stays a separate change, so treat these as review aids for the UI
//! slice's own display list rather than screenshots of the game.
//!
//! Generate them with:
//!
//! ```text
//! cargo run --example menu_smoke -- --out-dir target/menu-smoke
//! ```
//!
//! The tests at the bottom of this file render the same two scenes in memory
//! and assert the visible properties: expected labels, inked glyphs, focused
//! row highlighted, every pixel inside the original palette, deterministic
//! bytes, and a PNG that decodes at the expected size.

use lithicraft::ui::{Align, InputEvent, Key, Menu, Rect, Scene, Size, Style};

/// Preview surface width, in logical pixels.
const WIDTH: u32 = 960;
/// Preview surface height, in logical pixels.
const HEIGHT: u32 = 540;

/// Thickness of a plate border, in pixels.
const BORDER: u32 = 3;
/// Horizontal inset for left and right aligned text, in pixels.
const TEXT_INSET: u32 = 16;
/// Glyph scale for screen headings.
const HEADING_SCALE: u32 = 4;
/// Glyph scale for row labels, button labels and values.
const BODY_SCALE: u32 = 3;
/// Glyph scale for the caption strip.
const CAPTION_SCALE: u32 = 2;
/// Height of the caption strip at the bottom of the image, in pixels.
const CAPTION_HEIGHT: u32 = 26;

/// Caption drawn on every preview so the image explains itself when it is
/// looked at out of context.
const CAPTION: &str =
    "Lithicraft offline UI preview - CPU raster, original artwork, no game assets";

/// Provenance note stored in the PNG itself.
const NOTE: &str = "Lithicraft offline UI preview: original CPU rasterisation of the lithicraft::ui display list; no game assets; not the wgpu renderer";

/// An opaque 8-bit RGB colour. The preview palette is small and explicit so a
/// test can prove no foreign imagery reached the image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rgb(u8, u8, u8);

const BACKDROP: Rgb = Rgb(0x10, 0x14, 0x1d);
const PANEL_FILL: Rgb = Rgb(0x1d, 0x24, 0x31);
const PANEL_BORDER: Rgb = Rgb(0x3a, 0x46, 0x5c);
const BUTTON_IDLE_FILL: Rgb = Rgb(0x2a, 0x33, 0x42);
const BUTTON_IDLE_BORDER: Rgb = Rgb(0x45, 0x51, 0x67);
const BUTTON_HOVER_FILL: Rgb = Rgb(0x3b, 0x4b, 0x66);
const BUTTON_HOVER_BORDER: Rgb = Rgb(0x8c, 0xa6, 0xd0);
const BUTTON_PRESSED_FILL: Rgb = Rgb(0x22, 0x29, 0x35);
const BUTTON_PRESSED_BORDER: Rgb = Rgb(0xb9, 0xc9, 0xe0);
const HEADING_INK: Rgb = Rgb(0xee, 0xf3, 0xfb);
const LABEL_INK: Rgb = Rgb(0xc4, 0xd0, 0xe0);
const VALUE_INK: Rgb = Rgb(0xa2, 0xb6, 0xd2);
const BUTTON_INK: Rgb = Rgb(0xe4, 0xeb, 0xf5);
const ACCENT: Rgb = Rgb(0x6f, 0x9a, 0xd8);
const CAPTION_FILL: Rgb = Rgb(0x08, 0x0a, 0x0e);
const CAPTION_INK: Rgb = Rgb(0x7d, 0x8b, 0xa3);

/// Every colour the rasteriser may write.
#[cfg(test)]
fn palette() -> &'static [Rgb] {
    &[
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
    ]
}

/// An original 5x7 capital-only pixel font.
///
/// Lowercase input is drawn with the capital glyph, and the set is limited to
/// the characters the menus need plus a little punctuation. Writing the glyphs
/// as art keeps them reviewable in the source, and none of them come from a
/// game or a third-party font.
mod font {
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

/// An RGBA8 image the preview rasteriser paints into.
struct Canvas {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl Canvas {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; (width * height * 4) as usize],
        }
    }

    /// Cell bounds of `rect`, clamped to the canvas, as `(left, top, right,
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

    fn fill_rect(&mut self, rect: Rect, colour: Rgb) {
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
    fn stroke_rect(&mut self, rect: Rect, colour: Rgb, thickness: u32) {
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

    fn put(&mut self, x: u32, y: u32, colour: Rgb) {
        if x >= self.width || y >= self.height {
            return;
        }
        let index = ((y * self.width + x) * 4) as usize;
        self.pixels[index] = colour.0;
        self.pixels[index + 1] = colour.1;
        self.pixels[index + 2] = colour.2;
        self.pixels[index + 3] = 0xff;
    }

    #[cfg(test)]
    fn sample(&self, x: u32, y: u32) -> Rgb {
        let index = ((y * self.width + x) * 4) as usize;
        Rgb(
            self.pixels[index],
            self.pixels[index + 1],
            self.pixels[index + 2],
        )
    }

    /// How many pixels inside `rect` are exactly `colour`.
    #[cfg(test)]
    fn count(&self, rect: Rect, colour: Rgb) -> usize {
        let Some((left, top, right, bottom)) = self.cells(rect) else {
            return 0;
        };
        let mut total = 0;
        for y in top..bottom {
            for x in left..right {
                if self.sample(x, y) == colour {
                    total += 1;
                }
            }
        }
        total
    }

    /// Encode as an 8-bit RGBA PNG, with `note` stored as a comment chunk.
    fn encode(&self, note: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, self.width, self.height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .add_itxt_chunk("Comment".to_owned(), note.to_owned())
                .expect("comment chunk fits");
            let mut writer = encoder.write_header().expect("png header");
            writer
                .write_image_data(&self.pixels)
                .expect("png image data is complete");
        }
        bytes
    }
}

/// Plate colours `(fill, border)` for a style, or `None` for glyph-only styles.
fn plate_for(style: Style) -> Option<(Rgb, Rgb)> {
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
fn ink_for(style: Style) -> Option<Rgb> {
    match style {
        Style::Heading => Some(HEADING_INK),
        Style::Label => Some(LABEL_INK),
        Style::Value => Some(VALUE_INK),
        Style::ButtonIdle | Style::ButtonHover | Style::ButtonPressed => Some(BUTTON_INK),
        Style::Backdrop | Style::Panel => None,
    }
}

/// Glyph scale for a style.
fn scale_for(style: Style) -> u32 {
    match style {
        Style::Heading => HEADING_SCALE,
        _ => BODY_SCALE,
    }
}

/// Draw `text` inside `rect`, centred vertically and aligned as asked.
fn draw_text(canvas: &mut Canvas, rect: Rect, text: &str, scale: u32, align: Align, ink: Rgb) {
    let width = font::text_width(text, scale) as f32;
    let height = font::text_height(scale) as f32;
    let inset = TEXT_INSET as f32;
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
                    canvas.fill_rect(
                        Rect::new(
                            origin + (column * scale) as f32,
                            y + (row as u32 * scale) as f32,
                            scale as f32,
                            scale as f32,
                        ),
                        ink,
                    );
                }
            }
        }
    }
}

/// Paint one display-list item.
fn paint_item(item: &lithicraft::ui::Item, canvas: &mut Canvas) {
    if item.style == Style::Backdrop {
        canvas.fill_rect(item.rect, BACKDROP);
        return;
    }
    if let Some((fill, border)) = plate_for(item.style) {
        canvas.fill_rect(item.rect, fill);
        canvas.stroke_rect(item.rect, border, BORDER);
    }
    let Some(text) = item.text.as_deref() else {
        return;
    };
    let ink = ink_for(item.style).expect("a style that carries text has an ink colour");
    draw_text(
        canvas,
        item.rect,
        text,
        scale_for(item.style),
        item.align,
        ink,
    );

    // A short accent rule under the heading; a host-side decoration, not part
    // of the display list.
    if item.style == Style::Heading {
        let width = font::text_width(text, HEADING_SCALE) as f32;
        let x = item.rect.x + (item.rect.width - width) * 0.5;
        let y =
            item.rect.y + (item.rect.height + font::text_height(HEADING_SCALE) as f32) * 0.5 + 4.0;
        canvas.fill_rect(Rect::new(x, y, width, BORDER as f32), ACCENT);
    }
}

/// Draw the provenance caption strip at the bottom of the image.
fn paint_caption(canvas: &mut Canvas) {
    let strip = Rect::new(
        0.0,
        (HEIGHT - CAPTION_HEIGHT) as f32,
        WIDTH as f32,
        CAPTION_HEIGHT as f32,
    );
    canvas.fill_rect(strip, CAPTION_FILL);
    draw_text(
        canvas,
        strip,
        CAPTION,
        CAPTION_SCALE,
        Align::Start,
        CAPTION_INK,
    );
}

/// Rasterise a scene into a canvas, caption included.
fn render(scene: &Scene) -> Canvas {
    let mut canvas = Canvas::new(WIDTH, HEIGHT);
    for item in &scene.items {
        paint_item(item, &mut canvas);
    }
    paint_caption(&mut canvas);
    canvas
}

/// The size the preview host pretends its window is.
fn preview_size() -> Size {
    Size {
        width: WIDTH as f32,
        height: HEIGHT as f32,
    }
}

fn key(key: Key) -> InputEvent {
    InputEvent::Key { key, pressed: true }
}

/// A fresh host on the title screen: keyboard focus on Play, no pointer.
fn title_menu() -> Menu {
    Menu::new(preview_size())
}

/// A host that reached Settings with the keyboard, focus left on the Field of
/// View row so the preview shows a highlighted row next to an idle one.
fn settings_menu() -> Menu {
    let mut menu = Menu::new(preview_size());
    for event in [key(Key::Down), key(Key::Enter), key(Key::Down)] {
        assert_eq!(menu.handle(event), None, "navigation stays in the menu");
    }
    assert_eq!(menu.screen(), lithicraft::ui::Screen::Settings);
    menu
}

fn title_scene() -> Scene {
    title_menu().scene()
}

fn settings_scene() -> Scene {
    settings_menu().scene()
}

/// `(file stem, PNG bytes)` for the two previews, in review order.
fn previews() -> [(&'static str, Vec<u8>); 2] {
    [
        ("title", render(&title_scene()).encode(NOTE)),
        ("settings", render(&settings_scene()).encode(NOTE)),
    ]
}

fn usage() {
    println!(
        "usage: menu_smoke [--out-dir DIR]\n\n\
         Writes title.png and settings.png under DIR (default target/menu-smoke)."
    );
}

fn write_previews(out_dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(out_dir)?;
    for (name, bytes) in previews() {
        let path = out_dir.join(format!("{name}.png"));
        std::fs::write(&path, &bytes)?;
        println!("wrote {} ({} bytes)", path.display(), bytes.len());
    }
    Ok(())
}

fn main() {
    let mut out_dir = std::path::PathBuf::from("target/menu-smoke");
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--out-dir" => match args.next() {
                Some(dir) => out_dir = std::path::PathBuf::from(dir),
                None => {
                    eprintln!("--out-dir needs a directory");
                    std::process::exit(2);
                }
            },
            "-h" | "--help" => {
                usage();
                return;
            }
            other => {
                eprintln!("unknown argument {other:?}");
                usage();
                std::process::exit(2);
            }
        }
    }

    if let Err(error) = write_previews(&out_dir) {
        eprintln!("could not write previews to {}: {error}", out_dir.display());
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithicraft::ui::{Button, OptionId, Target};

    /// Decode a PNG back to RGBA8 pixels, so tests cover the bytes that would
    /// actually be published rather than only the in-memory canvas.
    fn decode_rgba(bytes: &[u8]) -> Vec<u8> {
        let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        let mut reader = decoder.read_info().expect("png info");
        let size = reader.output_buffer_size().expect("known output size");
        let mut buffer = vec![0; size];
        let output = reader.next_frame(&mut buffer).expect("png frame");
        assert_eq!(output.color_type, png::ColorType::Rgba);
        buffer.truncate(output.buffer_size());
        buffer
    }

    fn output_dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/menu-smoke")
    }

    /// Colour of a plate's top border, sampled halfway along it.
    fn edge_colour(canvas: &Canvas, rect: Rect) -> Rgb {
        canvas.sample(rect.x as u32 + rect.width as u32 / 2, rect.y as u32 + 1)
    }

    /// Colour of a plate's fill just inside the top-left corner.
    fn fill_colour(canvas: &Canvas, rect: Rect) -> Rgb {
        canvas.sample(rect.x as u32 + 8, rect.y as u32 + BORDER + 4)
    }

    #[test]
    fn scenes_carry_the_expected_labels() {
        assert_eq!(
            title_scene().texts().collect::<Vec<_>>(),
            ["Lithicraft", "Play", "Settings", "Quit"]
        );
        assert_eq!(
            settings_scene().texts().collect::<Vec<_>>(),
            [
                "Settings",
                "Fullscreen",
                "Off",
                "Field of View",
                "70",
                "Back"
            ]
        );
    }

    #[test]
    fn previews_encode_as_pngs_of_the_expected_size() {
        std::fs::create_dir_all(output_dir()).expect("preview output directory");
        for (name, bytes) in previews() {
            assert!(
                bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                "{name} is not a PNG"
            );
            assert!(bytes.len() > 2_000, "{name} is suspiciously small");
            assert!(
                bytes
                    .windows(NOTE.len())
                    .any(|window| window == NOTE.as_bytes()),
                "{name} should carry its provenance note"
            );

            let size = {
                let decoder = png::Decoder::new(std::io::Cursor::new(&bytes[..]));
                let reader = decoder.read_info().expect("png info");
                (reader.info().width, reader.info().height)
            };
            assert_eq!(size, (WIDTH, HEIGHT), "{name} has the wrong size");

            let pixels = decode_rgba(&bytes);
            assert_eq!(pixels.len(), (WIDTH * HEIGHT * 4) as usize);

            let path = output_dir().join(format!("{name}.png"));
            std::fs::write(&path, &bytes).expect("write preview");
            println!("preview: {} ({} bytes)", path.display(), bytes.len());
        }
    }

    #[test]
    fn rendering_is_deterministic() {
        assert_eq!(
            render(&title_scene()).encode(NOTE),
            render(&title_scene()).encode(NOTE),
            "title preview should be byte identical between runs"
        );
        assert_eq!(
            render(&settings_scene()).encode(NOTE),
            render(&settings_scene()).encode(NOTE),
            "settings preview should be byte identical between runs"
        );
    }

    #[test]
    fn title_and_settings_differ() {
        assert_ne!(
            render(&title_scene()).pixels,
            render(&settings_scene()).pixels
        );
    }

    #[test]
    fn every_label_has_glyphs_and_fits_its_row() {
        for scene in [title_scene(), settings_scene()] {
            for item in &scene.items {
                let Some(text) = item.text.as_deref() else {
                    continue;
                };
                for character in text.chars() {
                    assert!(
                        font::glyph(character).is_some(),
                        "{text:?}: no glyph for {character:?}"
                    );
                }
                let scale = scale_for(item.style);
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

    #[test]
    fn every_text_item_has_visible_ink() {
        for scene in [title_scene(), settings_scene()] {
            let canvas = render(&scene);
            for item in &scene.items {
                let Some(text) = item.text.as_deref() else {
                    continue;
                };
                let ink = ink_for(item.style).expect("a text style has ink");
                let inked = canvas.count(item.rect, ink);
                assert!(inked >= 40, "{text:?}: only {inked} ink pixels");
            }
        }
    }

    #[test]
    fn focused_row_is_highlighted_and_idle_rows_are_not() {
        let title = render(&title_scene());
        let layout = title_menu().layout();
        let play = layout
            .rect_of(Target::Button(Button::Play))
            .expect("play is laid out");
        let settings = layout
            .rect_of(Target::Button(Button::Settings))
            .expect("settings is laid out");
        assert_eq!(edge_colour(&title, play), BUTTON_HOVER_BORDER);
        assert_eq!(fill_colour(&title, play), BUTTON_HOVER_FILL);
        assert_eq!(edge_colour(&title, settings), BUTTON_IDLE_BORDER);
        assert_eq!(fill_colour(&title, settings), BUTTON_IDLE_FILL);

        let settings_canvas = render(&settings_scene());
        let layout = settings_menu().layout();
        let fov = layout
            .rect_of(Target::Option(OptionId::FieldOfView))
            .expect("field of view is laid out");
        let fullscreen = layout
            .rect_of(Target::Option(OptionId::Fullscreen))
            .expect("fullscreen is laid out");
        assert_eq!(edge_colour(&settings_canvas, fov), BUTTON_HOVER_BORDER);
        assert_eq!(
            edge_colour(&settings_canvas, fullscreen),
            BUTTON_IDLE_BORDER
        );
    }

    #[test]
    fn only_palette_colours_appear() {
        let allowed = palette();
        for (name, bytes) in previews() {
            for (index, pixel) in decode_rgba(&bytes).chunks_exact(4).enumerate() {
                assert_eq!(pixel[3], 0xff, "{name}: pixel {index} is translucent");
                let colour = Rgb(pixel[0], pixel[1], pixel[2]);
                assert!(
                    allowed.contains(&colour),
                    "{name}: pixel {index} has foreign colour {colour:?}"
                );
            }
        }
    }

    #[test]
    fn caption_fits_its_strip() {
        let width = font::text_width(CAPTION, CAPTION_SCALE) + 2 * TEXT_INSET;
        assert!(width <= WIDTH, "caption is {width}px wide in {WIDTH}px");
        assert!(font::text_height(CAPTION_SCALE) <= CAPTION_HEIGHT);
    }

    #[test]
    fn font_is_case_insensitive_for_its_capital_set() {
        assert_eq!(font::glyph('p'), font::glyph('P'));
        assert_eq!(
            font::text_width("Play", BODY_SCALE),
            font::text_width("PLAY", BODY_SCALE)
        );
        assert_eq!(font::glyph(' '), Some([0; 7]));
        assert_eq!(font::glyph('~'), None);
    }
}
