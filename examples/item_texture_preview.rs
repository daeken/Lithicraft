//! Offline PNG swatch preview of one item texture from a local pack directory.
//!
//! **What this is.** A small host adapter for the bounded
//! [`lithicraft::pack_texture`] reader. It opens a directory-backed pack, looks
//! up one short name, decodes that one PNG, upscales it by an integer factor
//! with nearest-neighbour sampling, composites it over a generated checkerboard
//! so transparency is visible, and writes a single PNG swatch. With no
//! arguments it previews the committed synthetic fixture
//! (`fixtures/pack-texture`, short name `lithicraft:slate`), so the example is
//! runnable as checked in.
//!
//! ```text
//! cargo run --example item_texture_preview
//! cargo run --example item_texture_preview -- --pack fixtures/pack-texture \
//!     --name lithicraft:slate --scale 8 --out target/slate.png
//! ```
//!
//! **What this is not.** It is not a pack loader, an atlas stitcher, a texture
//! array, or a client feature, and it does not reach the wgpu/Metal renderer,
//! the window host, or any menu. It previews exactly one texture at a time: no
//! multi-entry sheets, no animation frames beyond the first, no tinting or
//! `overlay_color`, no mipmaps, and no merge or override order. Every size,
//! count and path limit it enforces comes from [`lithicraft::pack_texture`];
//! the extra limits here only bound the preview image itself, so a texture the
//! reader would accept can still be refused for being too large to preview at
//! the requested scale.
//!
//! The checkerboard is generated, not loaded, and the composited output is
//! fully opaque: alpha is used to blend, not preserved. The image is therefore
//! a review aid for what the reader decodes, not a claim about how any Bedrock
//! client draws an item. Assets come only from the pack the operator names; the
//! project bundles none.

use std::path::{Path, PathBuf};

use lithicraft::pack_texture::{ItemTextureTable, TextureImage};

/// Target size, in output pixels, for the longest side when `--scale` is not
/// given. The automatic scale is the largest integer that stays at or under it,
/// so a 16x16 item texture previews at 16x (256 px) and an 8x8 one at 32x.
const TARGET_SIDE: u32 = 256;

/// Largest automatic upscale factor.
const AUTO_MAX_SCALE: u32 = 32;

/// Largest accepted `--scale` value.
const MAX_SCALE: u32 = 64;

/// Largest accepted border width around the texture, in output pixels.
const MAX_MARGIN: u32 = 64;

/// Largest accepted checkerboard cell edge, in output pixels.
const MAX_CHECKER_CELL: u32 = 64;

/// Largest accepted output width or height.
const MAX_OUTPUT_SIDE: u32 = 4096;

/// Default border width around the texture, in output pixels.
const DEFAULT_MARGIN: u32 = 8;

/// Default checkerboard cell edge, in output pixels.
const DEFAULT_CHECKER_CELL: u32 = 8;

/// First checkerboard tone, a dark slate grey.
const CHECKER_DARK: [u8; 3] = [0x22, 0x26, 0x2d];

/// Second checkerboard tone, one step lighter than [`CHECKER_DARK`].
const CHECKER_LIGHT: [u8; 3] = [0x33, 0x39, 0x42];

/// Default short name, present in the committed synthetic fixture.
const DEFAULT_NAME: &str = "lithicraft:slate";

/// Provenance note stored inside the PNG, so the image explains itself when it
/// is looked at out of context.
const NOTE: &str = "Lithicraft offline item texture preview: CPU nearest-neighbour upscale of one local texture over a generated checkerboard; texture supplied by the operator, not bundled with the project; not the wgpu renderer";

/// A plain, owned view of one decoded texture.
///
/// The reader hands back [`TextureImage`], whose fields are private, so the
/// preview keeps its own copy. Tests build one directly, without files.
struct Swatch {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Swatch {
    fn from_texture(image: &TextureImage) -> Self {
        Self {
            width: image.width(),
            height: image.height(),
            rgba: image.rgba().to_vec(),
        }
    }

    /// One RGBA pixel. Callers stay in bounds; the index is checked anyway.
    fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let offset = (y as usize * self.width as usize + x as usize) * 4;
        let slice = &self.rgba[offset..offset + 4];
        [slice[0], slice[1], slice[2], slice[3]]
    }
}

/// How to lay out the swatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Options {
    /// Integer nearest-neighbour upscale factor, at least 1.
    scale: u32,
    /// Border of checkerboard around the texture, in output pixels.
    margin: u32,
    /// Checkerboard cell edge, in output pixels.
    checker: u32,
}

impl Options {
    /// The default layout: pick the largest integer scale that keeps the
    /// longest texture side at or under [`TARGET_SIDE`], capped at
    /// [`AUTO_MAX_SCALE`], with a small border and an 8-pixel checker.
    fn for_texture(width: u32, height: u32) -> Self {
        let longest = width.max(height);
        // `checked_div` leaves a zero-sized texture (refused later) at 1x.
        let scale = TARGET_SIDE
            .checked_div(longest)
            .map_or(1, |scale| scale.clamp(1, AUTO_MAX_SCALE));
        Self {
            scale,
            margin: DEFAULT_MARGIN,
            checker: DEFAULT_CHECKER_CELL,
        }
    }
}

/// An RGBA8 output image, fully opaque once painted.
struct Canvas {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Canvas {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            rgba: vec![0; width as usize * height as usize * 4],
        }
    }

    fn set(&mut self, x: u32, y: u32, colour: [u8; 3]) {
        let offset = ((y as usize * self.width as usize) + x as usize) * 4;
        self.rgba[offset] = colour[0];
        self.rgba[offset + 1] = colour[1];
        self.rgba[offset + 2] = colour[2];
        self.rgba[offset + 3] = 0xff;
    }

    /// The three colour channels already painted at `(x, y)`.
    fn rgb(&self, x: u32, y: u32) -> [u8; 3] {
        let offset = ((y as usize * self.width as usize) + x as usize) * 4;
        let slice = &self.rgba[offset..offset + 3];
        [slice[0], slice[1], slice[2]]
    }

    #[cfg(test)]
    fn sample(&self, x: u32, y: u32) -> [u8; 4] {
        let offset = ((y as usize * self.width as usize) + x as usize) * 4;
        let slice = &self.rgba[offset..offset + 4];
        [slice[0], slice[1], slice[2], slice[3]]
    }

    /// Encode as an 8-bit RGBA PNG with `note` stored in an iTXt chunk.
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
                .write_image_data(&self.rgba)
                .expect("png image data is complete");
        }
        bytes
    }
}

/// Straight-alpha source-over of one texture pixel onto an opaque background.
///
/// Rounds to nearest, so a fully transparent pixel reproduces the background
/// exactly and a fully opaque one reproduces the source exactly.
fn over(source: [u8; 4], background: [u8; 3]) -> [u8; 3] {
    let alpha = u32::from(source[3]);
    let inverse = 255 - alpha;
    let mix = |channel: u8, under: u8| -> u8 {
        let blended = u32::from(channel) * alpha + u32::from(under) * inverse + 127;
        (blended / 255) as u8
    };
    [
        mix(source[0], background[0]),
        mix(source[1], background[1]),
        mix(source[2], background[2]),
    ]
}

/// Checkerboard tone for output pixel `(x, y)`.
fn checker_at(x: u32, y: u32, cell: u32) -> [u8; 3] {
    if (x / cell + y / cell).is_multiple_of(2) {
        CHECKER_DARK
    } else {
        CHECKER_LIGHT
    }
}

/// Validate the swatch and layout, returning the output size.
fn canvas_size(swatch: &Swatch, options: Options) -> Result<(u32, u32), String> {
    if swatch.width == 0 || swatch.height == 0 {
        return Err(format!(
            "texture is {}x{}; both sides must be at least 1 pixel",
            swatch.width, swatch.height
        ));
    }
    let expected = swatch.width as usize * swatch.height as usize * 4;
    if swatch.rgba.len() != expected {
        return Err(format!(
            "texture is {}x{} ({} RGBA bytes expected) but carries {} bytes",
            swatch.width,
            swatch.height,
            expected,
            swatch.rgba.len()
        ));
    }
    if options.scale == 0 || options.scale > MAX_SCALE {
        return Err(format!(
            "scale {} is outside 1..={MAX_SCALE}",
            options.scale
        ));
    }
    if options.margin > MAX_MARGIN {
        return Err(format!(
            "margin {} is outside 0..={MAX_MARGIN}",
            options.margin
        ));
    }
    if options.checker == 0 || options.checker > MAX_CHECKER_CELL {
        return Err(format!(
            "checker cell {} is outside 1..={MAX_CHECKER_CELL}",
            options.checker
        ));
    }
    let border = options.margin.checked_mul(2).ok_or("margin is too large")?;
    let width = swatch
        .width
        .checked_mul(options.scale)
        .and_then(|inner| inner.checked_add(border))
        .filter(|side| *side <= MAX_OUTPUT_SIDE)
        .ok_or_else(|| {
            format!(
                "{}x{} at scale {} plus a {}px border exceeds the {MAX_OUTPUT_SIDE}-pixel output limit",
                swatch.width, swatch.height, options.scale, options.margin
            )
        })?;
    let height = swatch
        .height
        .checked_mul(options.scale)
        .and_then(|inner| inner.checked_add(border))
        .filter(|side| *side <= MAX_OUTPUT_SIDE)
        .ok_or_else(|| {
            format!(
                "{}x{} at scale {} plus a {}px border exceeds the {MAX_OUTPUT_SIDE}-pixel output limit",
                swatch.width, swatch.height, options.scale, options.margin
            )
        })?;
    Ok((width, height))
}

/// Paint `swatch` over a generated checkerboard at an integer upscale.
fn render(swatch: &Swatch, options: Options) -> Result<Canvas, String> {
    let (width, height) = canvas_size(swatch, options)?;
    let mut canvas = Canvas::new(width, height);

    for y in 0..height {
        for x in 0..width {
            canvas.set(x, y, checker_at(x, y, options.checker));
        }
    }

    for source_y in 0..swatch.height {
        for source_x in 0..swatch.width {
            let source = swatch.pixel(source_x, source_y);
            for step_y in 0..options.scale {
                let y = options.margin + source_y * options.scale + step_y;
                for step_x in 0..options.scale {
                    let x = options.margin + source_x * options.scale + step_x;
                    canvas.set(x, y, over(source, canvas.rgb(x, y)));
                }
            }
        }
    }

    Ok(canvas)
}

fn usage() {
    println!(
        "usage: item_texture_preview [--pack DIR] [--name SHORT_NAME] [--scale N] [--out FILE]\n\n\
         Reads DIR/textures/item_texture.json, decodes the PNG for SHORT_NAME, and\n\
         writes one nearest-neighbour upscaled PNG swatch over a checkerboard.\n\n\
         Defaults: --pack fixtures/pack-texture, --name {DEFAULT_NAME},\n\
         --scale chosen to make the longest side {TARGET_SIDE}px,\n\
         --out target/item-texture-preview.png"
    );
}

/// What the operator asked for.
struct Request {
    pack: PathBuf,
    name: String,
    scale: Option<u32>,
    out: PathBuf,
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Option<Request>, String> {
    let default_pack = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pack-texture");
    let mut request = Request {
        pack: default_pack,
        name: DEFAULT_NAME.to_owned(),
        scale: None,
        out: PathBuf::from("target/item-texture-preview.png"),
    };

    while let Some(arg) = args.next() {
        let mut value = |flag: &str| -> Result<String, String> {
            args.next().ok_or_else(|| format!("{flag} needs a value"))
        };
        match arg.as_str() {
            "--pack" => request.pack = PathBuf::from(value("--pack")?),
            "--name" => request.name = value("--name")?,
            "--out" => request.out = PathBuf::from(value("--out")?),
            "--scale" => {
                let raw = value("--scale")?;
                let scale = raw
                    .parse::<u32>()
                    .map_err(|_| format!("--scale expects a whole number, got {raw:?}"))?;
                request.scale = Some(scale);
            }
            "-h" | "--help" => return Ok(None),
            other => return Err(format!("unknown argument {other:?}")),
        }
    }

    Ok(Some(request))
}

fn run(request: Request) -> Result<(), String> {
    let table = ItemTextureTable::open_pack_dir(&request.pack)
        .map_err(|error| format!("cannot open pack: {error}"))?;
    let known = table
        .entries()
        .map(|(name, _)| name.to_owned())
        .collect::<Vec<_>>();
    if table.get(&request.name).is_none() {
        let mut message = format!(
            "no short name {:?} in {} ({} entries)",
            request.name,
            request.pack.display(),
            table.len()
        );
        if !known.is_empty() {
            message.push_str("; known names: ");
            message.push_str(&known.join(", "));
        }
        return Err(message);
    }
    let path = table
        .get(&request.name)
        .expect("presence checked above")
        .texture()
        .as_str()
        .to_owned();

    let image = table
        .load_texture(&request.pack, &request.name)
        .map_err(|error| format!("cannot load texture: {error}"))?;
    let swatch = Swatch::from_texture(&image);
    let options = match request.scale {
        Some(scale) => Options {
            scale,
            ..Options::for_texture(swatch.width, swatch.height)
        },
        None => Options::for_texture(swatch.width, swatch.height),
    };
    let canvas = render(&swatch, options)?;
    let bytes = canvas.encode(NOTE);

    if let Some(parent) = request.out.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    std::fs::write(&request.out, &bytes)
        .map_err(|error| format!("cannot write {}: {error}", request.out.display()))?;

    println!(
        "pack: {}",
        table.resource_pack_name().unwrap_or("(unnamed)")
    );
    println!("short name: {}", request.name);
    println!("texture: {path} ({}x{})", swatch.width, swatch.height);
    println!(
        "scale: {}x, checker: {}px, margin: {}px",
        options.scale, options.checker, options.margin
    );
    println!(
        "wrote {} ({}x{}, {} bytes)",
        request.out.display(),
        canvas.width,
        canvas.height,
        bytes.len()
    );
    Ok(())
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

    if let Err(error) = run(request) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn swatch(width: u32, height: u32, pixels: &[[u8; 4]]) -> Swatch {
        assert_eq!(pixels.len(), width as usize * height as usize);
        let mut rgba = Vec::with_capacity(pixels.len() * 4);
        for pixel in pixels {
            rgba.extend_from_slice(pixel);
        }
        Swatch {
            width,
            height,
            rgba,
        }
    }

    fn fixture_pack() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pack-texture")
    }

    /// An independent floating-point source-over, used to check the integer
    /// compositor rather than to repeat it.
    fn reference_over(source: [u8; 4], background: [u8; 3]) -> [u8; 3] {
        let alpha = f32::from(source[3]) / 255.0;
        let mut out = [0u8; 3];
        for channel in 0..3 {
            let blended =
                f32::from(source[channel]) * alpha + f32::from(background[channel]) * (1.0 - alpha);
            out[channel] = blended.round() as u8;
        }
        out
    }

    fn opaque(colour: [u8; 3]) -> [u8; 4] {
        [colour[0], colour[1], colour[2], 0xff]
    }

    #[test]
    fn transparent_pixels_show_the_generated_checkerboard() {
        let source = swatch(2, 2, &[[0, 0, 0, 0]; 4]);
        let options = Options {
            scale: 1,
            margin: 0,
            checker: 1,
        };
        let canvas = render(&source, options).expect("a 2x2 preview fits");
        assert_eq!((canvas.width, canvas.height), (2, 2));
        assert_eq!(canvas.sample(0, 0), opaque(CHECKER_DARK));
        assert_eq!(canvas.sample(1, 0), opaque(CHECKER_LIGHT));
        assert_eq!(canvas.sample(0, 1), opaque(CHECKER_LIGHT));
        assert_eq!(canvas.sample(1, 1), opaque(CHECKER_DARK));
    }

    #[test]
    fn opaque_pixels_pass_through_unaltered() {
        let source = swatch(2, 1, &[[255, 0, 0, 255], [0, 0, 255, 255]]);
        let options = Options {
            scale: 3,
            margin: 2,
            checker: 1,
        };
        let canvas = render(&source, options).expect("a 2x1 preview fits");
        assert_eq!((canvas.width, canvas.height), (2 * 3 + 4, 3 + 4));

        for step_y in 0..3 {
            for step_x in 0..3 {
                assert_eq!(canvas.rgb(2 + step_x, 2 + step_y), [255, 0, 0]);
                assert_eq!(canvas.rgb(2 + 3 + step_x, 2 + step_y), [0, 0, 255]);
            }
        }

        // The border is still checkerboard, so the swatch has a visible frame.
        assert_eq!(canvas.rgb(0, 0), CHECKER_DARK);
        assert_eq!(canvas.rgb(1, 0), CHECKER_LIGHT);
        assert_eq!(canvas.rgb(9, 6), checker_at(9, 6, 1));
    }

    #[test]
    fn upscaling_is_integer_nearest_neighbour() {
        let source = swatch(2, 1, &[[0, 0, 0, 255], [255, 255, 255, 255]]);
        let options = Options {
            scale: 5,
            margin: 0,
            checker: 1,
        };
        let canvas = render(&source, options).expect("a 2x1 preview fits");
        assert_eq!((canvas.width, canvas.height), (10, 5));

        for y in 0..5 {
            for x in 0..10 {
                let expected = if x < 5 { [0, 0, 0] } else { [255, 255, 255] };
                assert_eq!(canvas.rgb(x, y), expected, "pixel ({x}, {y})");
            }
        }

        // Nearest neighbour means exactly two distinct colours: no blended
        // grey column at the seam.
        let mut colours = canvas
            .rgba
            .chunks_exact(4)
            .map(|pixel| [pixel[0], pixel[1], pixel[2]])
            .collect::<Vec<_>>();
        colours.sort_unstable();
        colours.dedup();
        assert_eq!(colours.len(), 2, "unexpected colours: {colours:?}");
    }

    #[test]
    fn semi_transparent_pixels_blend_over_the_checkerboard() {
        let options = Options {
            scale: 1,
            margin: 0,
            checker: 1,
        };

        let half = [0, 0, 255, 128];
        let canvas = render(&swatch(1, 1, &[half]), options).expect("a 1x1 preview fits");
        let got = canvas.rgb(0, 0);
        let want = reference_over(half, CHECKER_DARK);
        for channel in 0..3 {
            let difference = got[channel].abs_diff(want[channel]);
            assert!(
                difference <= 1,
                "channel {channel}: got {got:?}, want {want:?} (off by {difference})"
            );
        }
        // The result is strictly between the source and the background.
        assert!(got[0] < CHECKER_DARK[0], "red should darken: {got:?}");
        assert!(got[1] < CHECKER_DARK[1], "green should darken: {got:?}");
        assert!(got[2] > CHECKER_DARK[2], "blue should lighten: {got:?}");

        // Alpha 0 and 255 are the exact endpoints.
        let transparent = render(&swatch(1, 1, &[[9, 9, 9, 0]]), options).expect("1x1 fits");
        assert_eq!(transparent.rgb(0, 0), CHECKER_DARK);
        let solid = render(&swatch(1, 1, &[[9, 9, 9, 255]]), options).expect("1x1 fits");
        assert_eq!(solid.rgb(0, 0), [9, 9, 9]);

        // One step in from each end stays within one unit of that end.
        let faint = render(&swatch(1, 1, &[[255, 255, 255, 1]]), options).expect("1x1 fits");
        assert!(faint.rgb(0, 0)[0].abs_diff(CHECKER_DARK[0]) <= 2);
        let nearly = render(&swatch(1, 1, &[[255, 255, 255, 254]]), options).expect("1x1 fits");
        assert!(nearly.rgb(0, 0)[0] >= 254);
    }

    #[test]
    fn the_output_is_fully_opaque() {
        let source = swatch(
            2,
            2,
            &[[0, 0, 0, 0], [1, 2, 3, 40], [4, 5, 6, 200], [7, 8, 9, 255]],
        );
        let options = Options {
            scale: 2,
            margin: 1,
            checker: 1,
        };
        let canvas = render(&source, options).expect("a 2x2 preview fits");
        assert!(
            canvas.rgba.chunks_exact(4).all(|pixel| pixel[3] == 0xff),
            "every preview pixel should be opaque"
        );
    }

    #[test]
    fn malformed_swatches_and_out_of_range_layouts_are_refused() {
        let source = swatch(2, 2, &[[1, 2, 3, 255]; 4]);
        let baseline = Options {
            scale: 1,
            margin: 0,
            checker: 1,
        };
        assert!(render(&source, baseline).is_ok());

        let refused = [
            Options {
                scale: 0,
                ..baseline
            },
            Options {
                scale: MAX_SCALE + 1,
                ..baseline
            },
            Options {
                margin: MAX_MARGIN + 1,
                ..baseline
            },
            Options {
                checker: 0,
                ..baseline
            },
            Options {
                checker: MAX_CHECKER_CELL + 1,
                ..baseline
            },
        ];
        for options in refused {
            assert!(
                render(&source, options).is_err(),
                "{options:?} should be refused"
            );
        }

        let empty = Swatch {
            width: 0,
            height: 0,
            rgba: Vec::new(),
        };
        assert!(
            render(&empty, baseline).is_err(),
            "a 0x0 texture is refused"
        );

        let short = Swatch {
            width: 2,
            height: 2,
            rgba: vec![0; 15],
        };
        assert!(
            render(&short, baseline).is_err(),
            "a short buffer is refused"
        );

        // A texture the reader accepts can still be too large to preview.
        let wide = Swatch {
            width: 2048,
            height: 1,
            rgba: vec![0; 2048 * 4],
        };
        let oversized = Options {
            scale: 2,
            margin: 8,
            checker: 8,
        };
        assert!(render(&wide, oversized).is_err(), "4112 > MAX_OUTPUT_SIDE");
        assert!(
            render(&wide, baseline).is_ok(),
            "2048x1 at 1x plus no border is inside the limit"
        );
    }

    #[test]
    fn rendering_and_encoding_are_deterministic() {
        let source = swatch(
            2,
            2,
            &[
                [10, 20, 30, 255],
                [40, 50, 60, 128],
                [70, 80, 90, 0],
                [100, 110, 120, 255],
            ],
        );
        let options = Options {
            scale: 4,
            margin: 3,
            checker: 2,
        };
        let first = render(&source, options).expect("a 2x2 preview fits");
        let second = render(&source, options).expect("a 2x2 preview fits");
        assert_eq!(first.rgba, second.rgba, "renders should match");
        assert_eq!(
            first.encode(NOTE),
            second.encode(NOTE),
            "encoded PNGs should match"
        );
    }

    #[test]
    fn the_png_round_trips_and_carries_its_provenance_note() {
        let source = swatch(
            3,
            2,
            &[
                [1, 2, 3, 255],
                [4, 5, 6, 0],
                [7, 8, 9, 128],
                [10, 11, 12, 255],
                [13, 14, 15, 200],
                [16, 17, 18, 60],
            ],
        );
        let options = Options {
            scale: 2,
            margin: 2,
            checker: 3,
        };
        let canvas = render(&source, options).expect("a 3x2 preview fits");
        let bytes = canvas.encode(NOTE);

        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(
            bytes
                .windows(NOTE.len())
                .any(|window| window == NOTE.as_bytes()),
            "the PNG should carry its provenance note"
        );

        let decoder = png::Decoder::new(std::io::Cursor::new(&bytes[..]));
        let mut reader = decoder.read_info().expect("png info");
        assert_eq!(
            (reader.info().width, reader.info().height),
            (canvas.width, canvas.height)
        );
        let size = reader.output_buffer_size().expect("known output size");
        let mut buffer = vec![0; size];
        let frame = reader.next_frame(&mut buffer).expect("png frame");
        assert_eq!(frame.color_type, png::ColorType::Rgba);
        buffer.truncate(frame.buffer_size());
        assert_eq!(
            buffer, canvas.rgba,
            "decoded pixels should match the canvas"
        );
        assert!(buffer.chunks_exact(4).all(|pixel| pixel[3] == 0xff));
    }

    #[test]
    fn the_default_request_targets_the_committed_fixture() {
        let request = parse_args(std::iter::empty())
            .expect("defaults parse")
            .expect("no help flag");
        assert_eq!(request.pack, fixture_pack());
        assert_eq!(request.name, DEFAULT_NAME);
        assert_eq!(request.scale, None);
        assert_eq!(
            request.out,
            PathBuf::from("target/item-texture-preview.png")
        );

        let scaled = parse_args(
            [
                "--pack",
                "/tmp/pack",
                "--name",
                "demo:goo",
                "--scale",
                "7",
                "--out",
                "x.png",
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .expect("explicit arguments parse")
        .expect("no help flag");
        assert_eq!(scaled.pack, PathBuf::from("/tmp/pack"));
        assert_eq!(scaled.name, "demo:goo");
        assert_eq!(scaled.scale, Some(7));
        assert_eq!(scaled.out, PathBuf::from("x.png"));

        assert!(parse_args(["--scale", "wide"].into_iter().map(str::to_owned)).is_err());
        assert!(parse_args(["--name"].into_iter().map(str::to_owned)).is_err());
        assert!(parse_args(["--frobnicate"].into_iter().map(str::to_owned)).is_err());
        assert!(
            parse_args(["--help"].into_iter().map(str::to_owned))
                .expect("help is not an error")
                .is_none()
        );
    }

    #[test]
    fn the_committed_fixture_renders_with_defaults() {
        let table = ItemTextureTable::open_pack_dir(fixture_pack()).expect("fixture pack opens");
        assert_eq!(
            table.resource_pack_name(),
            Some("Lithicraft Synthetic Item Textures")
        );
        assert_eq!(
            table.entries().map(|(name, _)| name).collect::<Vec<_>>(),
            ["lithicraft:slate", "lithicraft:slate_explicit"]
        );
        let entry = table.get(DEFAULT_NAME).expect("default short name exists");
        assert_eq!(
            entry.texture().as_str(),
            "textures/items/lithicraft_slate.png"
        );

        let image = table
            .load_texture(fixture_pack(), DEFAULT_NAME)
            .expect("fixture texture decodes");
        let source = Swatch::from_texture(&image);
        assert_eq!((source.width, source.height), (16, 16));

        let options = Options::for_texture(source.width, source.height);
        assert_eq!(options.scale, 16, "16x should reach the 256px target");
        let canvas = render(&source, options).expect("the fixture preview fits");
        assert_eq!((canvas.width, canvas.height), (16 * 16 + 16, 16 * 16 + 16));

        // Opaque quadrants come through exactly, in each corner.
        let at = |x: u32, y: u32| canvas.rgb(8 + x * 16 + 5, 8 + y * 16 + 5);
        assert_eq!(at(3, 2), [32, 40, 56]);
        assert_eq!(at(12, 4), [72, 88, 112]);
        assert_eq!(at(4, 12), [72, 88, 112]);

        // The translucent quadrant is blended, not passed through.
        let want = reference_over(
            [16, 20, 28, 128],
            checker_at(8 + 12 * 16 + 5, 8 + 12 * 16 + 5, options.checker),
        );
        let got = at(12, 12);
        for channel in 0..3 {
            assert!(
                got[channel].abs_diff(want[channel]) <= 1,
                "channel {channel}: got {got:?}, want {want:?}"
            );
        }
        assert!(got[2] > 28, "the checkerboard should show through: {got:?}");

        // The preview is more than a bare checkerboard.
        let mut foreign = 0usize;
        for y in 0..canvas.height {
            for x in 0..canvas.width {
                if canvas.rgb(x, y) != checker_at(x, y, options.checker) {
                    foreign += 1;
                }
            }
        }
        assert!(foreign > 0, "the texture never reached the output");
    }

    #[test]
    fn the_second_fixture_entry_resolves_an_explicit_png_path() {
        let table = ItemTextureTable::open_pack_dir(fixture_pack()).expect("fixture pack opens");
        let name = "lithicraft:slate_explicit";
        let entry = table.get(name).expect("second fixture entry exists");
        assert_eq!(
            entry.texture().as_str(),
            "textures/items/lithicraft_tile.png"
        );

        let image = table
            .load_texture(fixture_pack(), name)
            .expect("8x8 fixture decodes");
        let source = Swatch::from_texture(&image);
        let options = Options::for_texture(source.width, source.height);
        assert_eq!(options.scale, 32, "8x8 needs 32x to reach 256px");
        let canvas = render(&source, options).expect("the 8x8 preview fits");
        assert_eq!((canvas.width, canvas.height), (8 * 32 + 16, 8 * 32 + 16));
        assert_eq!(canvas.rgb(8 + 5, 8 + 5), [0, 0, 64]);
        assert_eq!(canvas.rgb(8 + 31 * 1 + 5, 8 + 5), [16, 0, 64]);
    }

    #[test]
    fn the_default_run_writes_a_png_for_the_fixture() {
        let out = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/item-texture-preview/fixture-slate.png");
        let request = Request {
            pack: fixture_pack(),
            name: DEFAULT_NAME.to_owned(),
            scale: None,
            out: out.clone(),
        };
        run(request).expect("the default run succeeds");

        let bytes = std::fs::read(&out).expect("the PNG was written");
        let decoder = png::Decoder::new(std::io::Cursor::new(&bytes[..]));
        let reader = decoder.read_info().expect("png info");
        assert_eq!((reader.info().width, reader.info().height), (272, 272));
    }
}
