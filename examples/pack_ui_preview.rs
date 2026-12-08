//! Offscreen PNG of one pack-defined JSON UI screen.
//!
//! **What this is.** The artifact writer for [`lithicraft::pack_ui`]: it opens a
//! directory-backed resource pack, reads that pack's `ui/_ui_defs.json`, screen
//! file, `texts/en_US.lang` and `textures/ui/` PNGs, and paints the static
//! screen it defines at 960x540 with the crate's own CPU rasteriser. The image
//! therefore contains the pack's own text and the pack's own images, laid out
//! by the pack's own screen file.
//!
//! **What this is not.** Not a screenshot of Minecraft, not a stock Bedrock
//! UI, and not a GPU capture. The bundled default pack is an original fixture
//! (see `fixtures/pack-ui/README.md`); no game artwork, font or layout constant
//! is used, and the entry point, font sizes and anchor defaults are Lithicraft
//! conventions documented in `src/pack_ui.rs`. Nothing is downloaded, no pack
//! is modified, and no window is opened.
//!
//! Generate the picture with:
//!
//! ```text
//! cargo run --example pack_ui_preview -- --pack fixtures/pack-ui \
//!     --out target/pack-ui-preview.png
//! ```
//!
//! The PNG carries a provenance note in an `iTXt` chunk. A failure names its
//! cause on stderr, exits 1 and writes no file.

use std::path::PathBuf;

use lithicraft::pack_ui::PackUi;
use lithicraft::ui::paint::Image;

/// The pack rendered when `--pack` is not given.
const DEFAULT_PACK: &str = "fixtures/pack-ui";
/// The file written when `--out` is not given.
const DEFAULT_OUT: &str = "target/pack-ui-preview.png";
/// Preview surface width, in pixels.
const DEFAULT_WIDTH: u32 = 960;
/// Preview surface height, in pixels.
const DEFAULT_HEIGHT: u32 = 540;
/// Provenance note stored in the PNG itself.
const NOTE: &str = "Lithicraft pack UI preview: original CPU rasterisation of one pack-defined screen from the directory-backed resource pack named on the command line; no game assets; not Minecraft";

/// What the command line asked for.
struct Request {
    pack: PathBuf,
    out: PathBuf,
    width: u32,
    height: u32,
}

fn main() {
    let request = match parse_args(std::env::args().skip(1)) {
        Ok(Some(request)) => request,
        Ok(None) => {
            usage();
            return;
        }
        Err(error) => {
            eprintln!("{error}");
            usage();
            std::process::exit(2);
        }
    };

    if let Err(error) = run(&request) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn usage() {
    println!(
        "usage: pack_ui_preview [--pack DIR] [--out FILE] [--width N] [--height N]\n\n\
         Renders one static pack-defined JSON UI screen offscreen.\n\n\
         Defaults: --pack {DEFAULT_PACK}, --out {DEFAULT_OUT},\n\
         --width {DEFAULT_WIDTH}, --height {DEFAULT_HEIGHT}."
    );
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Option<Request>, String> {
    let mut request = Request {
        pack: PathBuf::from(DEFAULT_PACK),
        out: PathBuf::from(DEFAULT_OUT),
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
    };
    let mut args = args.peekable();
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--help" | "-h" => return Ok(None),
            "--pack" => request.pack = PathBuf::from(value(&flag, &mut args)?),
            "--out" => request.out = PathBuf::from(value(&flag, &mut args)?),
            "--width" => request.width = number(&flag, &mut args)?,
            "--height" => request.height = number(&flag, &mut args)?,
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    Ok(Some(request))
}

fn value(flag: &str, args: &mut impl Iterator<Item = String>) -> Result<String, String> {
    args.next().ok_or_else(|| format!("{flag} needs a value"))
}

fn number(flag: &str, args: &mut impl Iterator<Item = String>) -> Result<u32, String> {
    let raw = value(flag, args)?;
    raw.parse()
        .map_err(|_| format!("{flag} needs a whole number of pixels, got {raw:?}"))
}

/// Render the requested pack and write the PNG.
fn run(request: &Request) -> Result<(), String> {
    let ui = PackUi::open_dir(&request.pack).map_err(|error| error.to_string())?;
    let image = ui
        .render(request.width, request.height)
        .map_err(|error| error.to_string())?;
    let bytes = encode_png(&image, NOTE);
    if let Some(parent) = request.out.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    std::fs::write(&request.out, bytes)
        .map_err(|error| format!("cannot write {}: {error}", request.out.display()))?;
    println!(
        "wrote {} ({}x{}, namespace {:?}, screen {:?})",
        request.out.display(),
        image.width,
        image.height,
        ui.namespace(),
        ui.screen_file()
    );
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::Path;

    use lithicraft::ui::Rect;
    use lithicraft::ui::paint::{self, Rgb};

    fn fixture_pack() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(DEFAULT_PACK)
    }

    fn render_fixture(width: u32, height: u32) -> Image {
        let ui = PackUi::open_dir(fixture_pack()).expect("the fixture pack opens");
        ui.render(width, height)
            .expect("the fixture screen renders")
    }

    /// A fresh directory under the system temp dir, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "lithicraft-pack-ui-preview-{}-{tag}-{serial}",
                std::process::id()
            ));
            std::fs::create_dir(&path).expect("create temporary output directory");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Decode a PNG back into tightly packed RGBA8 and its size.
    fn decode(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
        let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        let mut reader = decoder.read_info().expect("png header");
        let mut buffer = vec![0; reader.output_buffer_size().expect("bounded png")];
        let frame = reader.next_frame(&mut buffer).expect("png frame");
        assert_eq!(frame.color_type, png::ColorType::Rgba);
        buffer.truncate(frame.buffer_size());
        (frame.width, frame.height, buffer)
    }

    #[test]
    fn the_fixture_draws_the_documented_pixels() {
        let image = render_fixture(DEFAULT_WIDTH, DEFAULT_HEIGHT);
        assert_eq!((image.width, image.height), (DEFAULT_WIDTH, DEFAULT_HEIGHT));
        // Backdrop border colour in the top-left corner and the full-bleed
        // image's cell colours across the canvas.
        assert_eq!(image.pixel(0, 0), Rgb(0x20, 0x28, 0x33));
        assert_eq!(image.pixel(959, 539), Rgb(0x20, 0x28, 0x33));

        // The 48 px badge is an exact 3x of its 16 px source, at (456, 24).
        for (dx, dy, expected) in [
            (3, 3, Rgb(0xe0, 0x73, 0x2f)),
            (36, 3, Rgb(0x3f, 0x7f, 0xa6)),
            (3, 36, Rgb(0xf2, 0xe8, 0xd5)),
            (36, 36, Rgb(0x20, 0x28, 0x33)),
        ] {
            assert_eq!(
                image.pixel(456 + dx, 24 + dy),
                expected,
                "badge pixel +({dx}, {dy})"
            );
        }

        // Both labels put visible ink of their declared colour on the canvas.
        let title = Rect::new(240.0, 88.0, 480.0, 28.0);
        let subtitle = Rect::new(16.0, 508.0, 480.0, 16.0);
        assert!(image.count(title, Rgb(237, 242, 250)) >= 400, "title ink");
        assert!(
            image.count(subtitle, Rgb(163, 181, 209)) >= 100,
            "subtitle ink"
        );

        // The canvas is opaque: a pack image never leaves the PNG translucent.
        assert!(image.pixels.chunks_exact(4).all(|pixel| pixel[3] == 0xff));
    }

    #[test]
    fn the_preview_is_written_byte_for_byte_and_reads_back() {
        let dir = TempDir::new("written");
        let first = dir.path().join("first.png");
        let second = dir.path().join("second.png");
        for out in [&first, &second] {
            let request = Request {
                pack: fixture_pack(),
                out: out.clone(),
                width: DEFAULT_WIDTH,
                height: DEFAULT_HEIGHT,
            };
            run(&request).expect("the preview writes");
        }
        let first_bytes = std::fs::read(&first).expect("read the first preview");
        let second_bytes = std::fs::read(&second).expect("read the second preview");
        assert_eq!(first_bytes, second_bytes, "a rerun is byte-identical");

        let (width, height, rgba) = decode(&first_bytes);
        assert_eq!((width, height), (DEFAULT_WIDTH, DEFAULT_HEIGHT));
        let image = render_fixture(DEFAULT_WIDTH, DEFAULT_HEIGHT);
        assert_eq!(rgba, image.pixels, "the PNG holds the painted pixels");
        assert!(
            first_bytes
                .windows(NOTE.len())
                .any(|window| window == NOTE.as_bytes()),
            "the file explains its provenance"
        );
    }

    #[test]
    fn a_missing_pack_fails_without_writing_anything() {
        let dir = TempDir::new("missing");
        let out = dir.path().join("none.png");
        let request = Request {
            pack: dir.path().join("no-such-pack"),
            out: out.clone(),
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
        };
        let error = run(&request).expect_err("a missing pack is an error");
        assert!(error.contains("no-such-pack"), "{error}");
        assert!(!out.exists(), "no output file is left behind");
    }

    #[test]
    fn arguments_are_parsed_or_rejected() {
        let request = parse_args(
            [
                "--pack", "p", "--out", "o.png", "--width", "320", "--height", "200",
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .expect("valid arguments")
        .expect("a request");
        assert_eq!(request.pack, PathBuf::from("p"));
        assert_eq!(request.out, PathBuf::from("o.png"));
        assert_eq!((request.width, request.height), (320, 200));

        assert!(
            parse_args(["--help"].into_iter().map(str::to_owned))
                .expect("help is not an error")
                .is_none()
        );
        assert!(parse_args(["--width"].into_iter().map(str::to_owned)).is_err());
        assert!(parse_args(["--width", "wide"].into_iter().map(str::to_owned)).is_err());
        assert!(parse_args(["--verbose"].into_iter().map(str::to_owned)).is_err());
    }

    #[test]
    fn the_painted_picture_is_not_the_offline_menu() {
        // A guard against the example drifting into painting `ui::Menu`: the
        // pack screen has no button plates at all.
        let image = render_fixture(DEFAULT_WIDTH, DEFAULT_HEIGHT);
        let full = Rect::new(0.0, 0.0, DEFAULT_WIDTH as f32, DEFAULT_HEIGHT as f32);
        for plate in [
            paint::BUTTON_IDLE_FILL,
            paint::BUTTON_HOVER_FILL,
            paint::BUTTON_PRESSED_FILL,
        ] {
            assert_eq!(image.count(full, plate), 0, "no menu plate {plate:?}");
        }
    }
}
