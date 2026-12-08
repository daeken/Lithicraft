//! Offscreen PNG preview of the offline title and settings menus.
//!
//! **What this is.** A small artifact writer for [`lithicraft::ui`]: it drives
//! a [`Menu`] with the same input events a window host sends, paints the
//! resulting display list with the library's shared CPU rasteriser
//! ([`lithicraft::ui::paint`]), adds a provenance caption, and encodes two
//! PNGs, `title.png` and `settings.png`. The client window presents the very
//! same painted image, so these files show what the client draws: an original
//! palette and an original 5x7 capital-only bitmap font.
//!
//! **What this is not.** Not a screenshot of Minecraft, not Bedrock JSON UI,
//! and not a GPU capture. No game artwork, skin, font or layout constant is
//! used. Each PNG carries a comment chunk saying so and has a caption strip
//! for the same reason.
//!
//! Generate them with:
//!
//! ```text
//! cargo run --example menu_smoke -- --out-dir target/menu-smoke
//! ```
//!
//! The tests render the same two scenes in memory and check the published
//! bytes: expected labels, PNG size and provenance note, deterministic bytes,
//! title and settings differing, the caption fitting, and every decoded pixel
//! inside the declared palette.

use lithicraft::ui::paint::{self, Image};
use lithicraft::ui::{Align, InputEvent, Key, Menu, Rect, Scene, Size};

/// Preview surface width, in logical pixels.
const WIDTH: u32 = 960;
/// Preview surface height, in logical pixels.
const HEIGHT: u32 = 540;

/// Glyph scale for the caption strip.
const CAPTION_SCALE: u32 = 2;
/// Height of the caption strip at the bottom of the image, in pixels.
const CAPTION_HEIGHT: u32 = 26;

/// Caption drawn on every preview so the image explains itself when it is
/// looked at out of context.
const CAPTION: &str =
    "Lithicraft offline UI preview - CPU raster, original artwork, no game assets";

/// Provenance note stored in the PNG itself.
const NOTE: &str = "Lithicraft offline UI preview: original CPU rasterisation of the lithicraft::ui display list; no game assets; the window presents this same paint";

/// Draw the provenance caption strip at the bottom of the image.
fn paint_caption(image: &mut Image) {
    let strip = Rect::new(
        0.0,
        (HEIGHT - CAPTION_HEIGHT) as f32,
        WIDTH as f32,
        CAPTION_HEIGHT as f32,
    );
    image.fill_rect(strip, paint::CAPTION_FILL);
    paint::draw_text(
        image,
        strip,
        CAPTION,
        CAPTION_SCALE,
        Align::Start,
        paint::TEXT_INSET as f32,
        paint::CAPTION_INK,
    );
}

/// Encode an image as an 8-bit RGBA PNG, with `note` stored as a comment chunk.
fn encode_png(image: &Image, note: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, image.width, image.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .add_itxt_chunk("Comment".to_owned(), note.to_owned())
            .expect("comment chunk fits");
        let mut writer = encoder.write_header().expect("png header");
        writer
            .write_image_data(&image.pixels)
            .expect("png image data is complete");
    }
    bytes
}

/// Rasterise a scene into an image, caption included.
fn render(scene: &Scene) -> Image {
    let mut image = paint::render_scene(scene, WIDTH, HEIGHT);
    paint_caption(&mut image);
    image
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
        ("title", encode_png(&render(&title_scene()), NOTE)),
        ("settings", encode_png(&render(&settings_scene()), NOTE)),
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

    /// Decode a PNG back to RGBA8 pixels, so tests cover the bytes that would
    /// actually be published rather than only the in-memory image.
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
        let first = previews();
        let second = previews();
        assert_eq!(
            first, second,
            "preview bytes should be identical between runs"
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
    fn only_palette_colours_appear() {
        for (name, bytes) in previews() {
            for (index, pixel) in decode_rgba(&bytes).chunks_exact(4).enumerate() {
                assert_eq!(pixel[3], 0xff, "{name}: pixel {index} is translucent");
                let colour = paint::Rgb(pixel[0], pixel[1], pixel[2]);
                assert!(
                    paint::PALETTE.contains(&colour),
                    "{name}: pixel {index} has foreign colour {colour:?}"
                );
            }
        }
    }

    #[test]
    fn caption_fits_its_strip() {
        let width = paint::font::text_width(CAPTION, CAPTION_SCALE) + 2 * paint::TEXT_INSET;
        assert!(width <= WIDTH, "caption is {width}px wide in {WIDTH}px");
        assert!(paint::font::text_height(CAPTION_SCALE) <= CAPTION_HEIGHT);
    }
}
