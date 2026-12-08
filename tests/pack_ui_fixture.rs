//! End-to-end acceptance for the pack UI preview fixture.
//!
//! These tests drive the public [`lithicraft::pack_ui`] API over
//! `fixtures/pack-ui/`, never the module's internals, and they prove the
//! property the slice exists for: the picture is made of the *pack's* files.
//! Each marker run copies the fixture, edits one file, renders again, and
//! checks that the changed pixels are confined to the rectangle that file owns:
//!
//! * changing one `.lang` value moves ink only inside the `title` rectangle;
//! * replacing one `textures/ui/` PNG moves pixels only inside the `badge`
//!   rectangle, and every one of that rectangle's pixels moves.
//!
//! Negative runs cover a missing manifest, a wrong `format_version`, an entry
//! outside `ui/`, a screen the defs do not list, an unsupported element type or
//! property, a missing language key, a sentence used as a key, a missing or
//! non-PNG texture, an escaped path, an oversized screen, a label that does not
//! fit, and (on Unix) a symlinked texture. Each must fail with an error that
//! names the cause.
//!
//! Four more negatives bound what one pack may make this module hold or paint: a
//! canvas over the total pixel budget, a screen naming more distinct textures
//! than the budget allows, a pack whose decoded textures add up past the
//! cumulative byte budget, and a screen whose layers paint more destination
//! pixels than the paint-work budget. Each is checked before the allocation or
//! paint it guards.
//!
//! What this proves is this repository's own contract for one static screen.
//! No stock Bedrock client, asset, protocol or server is involved, and nothing
//! here says what Minecraft accepts.

use std::fs;
use std::path::{Path, PathBuf};

use lithicraft::pack_ui::{MAX_CANVAS_SIDE, MAX_PAINT_WORK_PIXELS, PackUi, PackUiError};
use lithicraft::ui::Rect;
use lithicraft::ui::paint::{Image, Rgb};

/// Preview surface width, in pixels.
const WIDTH: u32 = 960;
/// Preview surface height, in pixels.
const HEIGHT: u32 = 540;

/// The `title` label's rectangle at 960x540.
const TITLE: Rect = Rect::new(240.0, 88.0, 480.0, 28.0);
/// The `subtitle` label's rectangle at 960x540.
const SUBTITLE: Rect = Rect::new(16.0, 508.0, 480.0, 16.0);
/// The `badge` image's rectangle at 960x540.
const BADGE: Rect = Rect::new(456.0, 24.0, 48.0, 48.0);

/// The title's ink colour, `[0.93, 0.95, 0.98]` rounded to 8 bits.
const TITLE_INK: Rgb = Rgb(237, 242, 250);
/// The subtitle's ink colour, `[0.64, 0.71, 0.82]` rounded to 8 bits.
const SUBTITLE_INK: Rgb = Rgb(163, 181, 209);
/// The badge's top-left quadrant colour.
const BADGE_ORANGE: Rgb = Rgb(0xe0, 0x73, 0x2f);

fn fixture_pack() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pack-ui")
}

fn render_pack(pack: &Path) -> Result<Image, PackUiError> {
    PackUi::open_dir(pack)?.render(WIDTH, HEIGHT)
}

fn render_fixture() -> Image {
    render_pack(&fixture_pack()).expect("the fixture pack renders")
}

/// A fresh directory under the system temp dir, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "lithicraft-pack-ui-test-{}-{tag}-{serial}",
            std::process::id()
        ));
        fs::create_dir(&path).expect("create temporary pack directory");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("create directory");
    for entry in fs::read_dir(from).expect("read directory") {
        let entry = entry.expect("directory entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("file type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).expect("copy file");
        }
    }
}

/// A writable copy of the fixture pack.
fn copied_fixture(tag: &str) -> (TempDir, PathBuf) {
    let dir = TempDir::new(tag);
    let pack = dir.path().join("pack");
    copy_tree(&fixture_pack(), &pack);
    (dir, pack)
}

fn edit(pack: &Path, relative: &str, from: &str, to: &str) {
    let path = pack.join(relative);
    let text = fs::read_to_string(&path).expect("read file to edit");
    assert!(text.contains(from), "{relative} does not contain {from:?}");
    fs::write(&path, text.replacen(from, to, 1)).expect("write edited file");
}

/// Every pixel that differs between two frames of the same size.
fn changed_pixels(before: &Image, after: &Image) -> Vec<(u32, u32)> {
    assert_eq!((before.width, before.height), (after.width, after.height));
    let mut changed = Vec::new();
    for y in 0..before.height {
        for x in 0..before.width {
            if before.pixel(x, y) != after.pixel(x, y) {
                changed.push((x, y));
            }
        }
    }
    changed
}

fn inside(rect: Rect, (x, y): (u32, u32)) -> bool {
    let x = x as f32;
    let y = y as f32;
    x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom()
}

fn assert_confined(changed: &[(u32, u32)], rect: Rect, what: &str) {
    for pixel in changed {
        assert!(
            inside(rect, *pixel),
            "{what}: pixel {pixel:?} changed outside {rect:?}"
        );
    }
}

fn write_solid_png(path: &Path, colour: [u8; 4]) {
    write_solid_png_sized(path, 16, colour);
}

/// A solid `side` x `side` RGBA PNG; the size-based negatives need big ones.
fn write_solid_png_sized(path: &Path, side: u32, colour: [u8; 4]) {
    let pixels: Vec<u8> = std::iter::repeat_n(colour, (side as usize) * (side as usize))
        .flatten()
        .collect();
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, side, side);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(&pixels).expect("png data");
    }
    fs::write(path, bytes).expect("write png");
}

/// Replace the fixture screen with a `main` panel holding one image per path.
fn write_screen_with_images(pack: &Path, paths: &[String]) {
    let mut controls: Vec<String> = paths
        .iter()
        .enumerate()
        .map(|(index, path)| {
            format!(
                "{{ \"image{index}\": {{ \"type\": \"image\", \"size\": [4, 4], \"texture\": {path:?} }} }}"
            )
        })
        .collect();
    // `controls` holds at most 16 entries, so anything past the sixteenth is
    // nested one level deeper and the nested panel takes the sixteenth slot.
    if controls.len() > 15 {
        let nested = controls.split_off(15).join(", ");
        assert!(controls.len() < 16, "the nesting helper has one spare slot");
        controls.push(format!(
            "{{ \"nested\": {{ \"type\": \"panel\", \"size\": [8, 8], \"controls\": [{nested}] }} }}"
        ));
    }
    let screen = format!(
        "{{ \"namespace\": \"lithicraft\", \"main\": {{ \"type\": \"panel\", \"size\": [\"100%\", \"100%\"], \"controls\": [{}] }} }}",
        controls.join(", ")
    );
    fs::write(pack.join("ui/lithicraft_screen.json"), screen).expect("write the screen");
}

/// Replace the fixture screen with `main` holding `count` full-canvas images
/// of the fixture backdrop, nested in panels to respect `MAX_CHILDREN`.
fn write_screen_with_full_canvas_layers(pack: &Path, count: usize) {
    fn controls(count: usize) -> String {
        let mut entries: Vec<String> = (0..count.min(15))
            .map(|index| {
                format!(
                    "{{ \"layer{index}\": {{ \"type\": \"image\", \"size\": [\"100%\", \"100%\"], \"texture\": \"textures/ui/pack_fixture_backdrop\" }} }}"
                )
            })
            .collect();
        if count > 15 {
            entries.push(format!(
                "{{ \"nested\": {{ \"type\": \"panel\", \"size\": [\"100%\", \"100%\"], \"controls\": [ {} ] }} }}",
                controls(count - 15)
            ));
        }
        entries.join(", ")
    }

    let screen = format!(
        "{{ \"namespace\": \"lithicraft\", \"main\": {{ \"type\": \"panel\", \"size\": [\"100%\", \"100%\"], \"controls\": [ {} ] }} }}",
        controls(count)
    );
    fs::write(pack.join("ui/lithicraft_screen.json"), screen).expect("write the screen");
}

fn rewrite_manifest(pack: &Path, format_version: u32) {
    edit(
        pack,
        "manifest.json",
        "\"format_version\": 2",
        &format!("\"format_version\": {format_version}"),
    );
}

#[test]
fn the_fixture_renders_the_documented_picture() {
    let ui = PackUi::open_dir(fixture_pack()).expect("the fixture pack opens");
    assert_eq!(ui.namespace(), "lithicraft");
    assert_eq!(ui.screen_file(), "ui/lithicraft_screen.json");
    assert_eq!(ui.elements(), 5);
    let paths = [
        "textures/ui/pack_fixture_backdrop.png",
        "textures/ui/pack_fixture_badge.png",
    ];
    assert_eq!(ui.texture_paths().len(), paths.len());
    for (path, expected) in ui.texture_paths().iter().zip(paths) {
        assert_eq!(path, expected);
        // Each reference was decoded when the pack opened, 16x16 px here.
        let texture = ui.texture(path).expect("every referenced texture decodes");
        assert_eq!((texture.width(), texture.height()), (16, 16), "{path}");
    }
    assert_eq!(ui.strings().get("packui.title"), Some("Lithicraft Pack UI"));

    let image = ui.render(WIDTH, HEIGHT).expect("the fixture renders");
    assert_eq!((image.width, image.height), (WIDTH, HEIGHT));

    // The full-bleed backdrop image fills the canvas, border colour first.
    assert_eq!(image.pixel(0, 0), Rgb(0x20, 0x28, 0x33));
    assert_eq!(image.pixel(WIDTH - 1, HEIGHT - 1), Rgb(0x20, 0x28, 0x33));
    // The 16x16 source scales to 960x540, so its 4 px border becomes a 240 px
    // band across and a 135 px band down, and the 2x2 interior grid shows
    // through at x 240..720 and y 135..405. Sample each cell's centre.
    for (x, y, expected) in [
        (300, 250, Rgb(0x2a, 0x32, 0x42)),
        (600, 250, Rgb(0x31, 0x3b, 0x4e)),
        (300, 290, Rgb(0x31, 0x3b, 0x4e)),
        (600, 290, Rgb(0x2a, 0x32, 0x42)),
    ] {
        assert_eq!(image.pixel(x, y), expected, "backdrop cell at ({x}, {y})");
    }

    // The badge is an exact 3x of its 16 px source.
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

    // Both labels are drawn, in their declared colours, inside their rects.
    assert!(image.count(TITLE, TITLE_INK) >= 400, "title ink");
    assert!(image.count(SUBTITLE, SUBTITLE_INK) >= 100, "subtitle ink");

    // The canvas is opaque everywhere; a pack image cannot leave a hole.
    assert!(
        image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[3] == 0xff)
    );
}

#[test]
fn a_rerun_is_byte_identical() {
    let first = render_fixture();
    let second = render_fixture();
    assert_eq!(first.pixels, second.pixels, "rendering is deterministic");
}

#[test]
fn a_language_edit_moves_only_the_title_band() {
    let before = render_fixture();
    let (_dir, pack) = copied_fixture("title-edit");
    // Same length, different glyphs: PACK becomes PEAK.
    fs::write(
        pack.join("texts/en_US.lang"),
        "packui.title=Lithicraft Peak UI\npackui.subtitle=Original fixture pack, no game assets\n",
    )
    .expect("write the edited lang file");
    let after = render(&pack);

    let changed = changed_pixels(&before, &after);
    assert!(!changed.is_empty(), "the title edit changed nothing");
    assert_confined(&changed, TITLE, "title edit");
    // The picture is unchanged everywhere the title is not.
    assert_eq!(
        changed
            .iter()
            .filter(|pixel| inside(BADGE, **pixel))
            .count(),
        0,
        "the badge moved with a text edit"
    );
    assert_eq!(
        changed
            .iter()
            .filter(|pixel| inside(SUBTITLE, **pixel))
            .count(),
        0,
        "the subtitle moved with a title edit"
    );
    // The title band's ink changed: the old glyphs are gone, new ones drawn.
    let before_ink = before.count(TITLE, TITLE_INK);
    let after_ink = after.count(TITLE, TITLE_INK);
    assert!(before_ink >= 400, "the old title drew ink");
    assert_ne!(
        after_ink, before_ink,
        "the title band still paints the old text"
    );
}

#[test]
fn a_texture_edit_moves_only_the_badge_rectangle() {
    let before = render_fixture();
    let (_dir, pack) = copied_fixture("badge-edit");
    // A colour no quadrant of the fixture badge uses.
    write_solid_png(
        &pack.join("textures/ui/pack_fixture_badge.png"),
        [255, 0, 255, 255],
    );
    let after = render(&pack);

    let changed = changed_pixels(&before, &after);
    assert_eq!(
        changed.len(),
        (BADGE.width * BADGE.height) as usize,
        "every badge pixel should change"
    );
    assert_confined(&changed, BADGE, "badge edit");
    // Text bands are untouched: the ink counts are identical.
    assert_eq!(
        after.count(TITLE, TITLE_INK),
        before.count(TITLE, TITLE_INK)
    );
    assert_eq!(
        after.count(SUBTITLE, SUBTITLE_INK),
        before.count(SUBTITLE, SUBTITLE_INK)
    );
    assert_eq!(after.pixel(459, 27), Rgb(255, 0, 255));
}

#[test]
fn a_layer_can_put_the_badge_under_the_backdrop() {
    let before = render_fixture();
    assert!(
        before.count(BADGE, BADGE_ORANGE) > 0,
        "the badge is visible"
    );
    let (_dir, pack) = copied_fixture("badge-under");
    edit(
        &pack,
        "ui/lithicraft_screen.json",
        "\"texture\": \"textures/ui/pack_fixture_badge\"",
        "\"texture\": \"textures/ui/pack_fixture_badge\", \"layer\": -1",
    );
    let after = render(&pack);
    assert_eq!(
        after.count(BADGE, BADGE_ORANGE),
        0,
        "the badge painted before the backdrop should be covered by it"
    );
    // The backdrop now shows through the badge rectangle. At 960x540 the
    // backdrop's 4 px border scales to 240 px, so the badge's top corner sits
    // in its border colour.
    assert_eq!(after.pixel(459, 27), Rgb(0x20, 0x28, 0x33));
    assert_eq!(after.pixel(459, 27), before.pixel(0, 0));
}

#[test]
fn the_screen_file_is_whatever_the_defs_list() {
    let (_dir, pack) = copied_fixture("renamed-screen");
    fs::rename(
        pack.join("ui/lithicraft_screen.json"),
        pack.join("ui/renamed_screen.json"),
    )
    .expect("rename the screen");
    fs::write(
        pack.join("ui/_ui_defs.json"),
        "{\n  \"ui_defs\": [\"ui/renamed_screen.json\"]\n}\n",
    )
    .expect("write the defs");
    let ui = PackUi::open_dir(&pack).expect("the renamed pack opens");
    assert_eq!(ui.screen_file(), "ui/renamed_screen.json");
    assert_eq!(
        ui.render(WIDTH, HEIGHT).expect("the screen renders").pixels,
        render_fixture().pixels
    );
}

fn render(pack: &Path) -> Image {
    render_pack(pack).expect("the edited pack renders")
}

#[test]
fn a_canvas_over_the_pixel_budget_is_rejected_before_allocating() {
    let ui = PackUi::open_dir(fixture_pack()).expect("the fixture pack opens");

    // The golden size is unchanged and still renders.
    let golden = ui.render(WIDTH, HEIGHT).expect("the golden frame renders");
    assert_eq!((golden.width, golden.height), (WIDTH, HEIGHT));

    // 4096x4096 is 16,777,216 pixels, twice the budget; 16384x540 is 8.8M, just
    // over it; 16384x16384 is the worst case the per-side bound alone allowed.
    for (width, height) in [
        (4096, 4096),
        (MAX_CANVAS_SIDE, HEIGHT),
        (MAX_CANVAS_SIDE, MAX_CANVAS_SIDE),
    ] {
        let error = ui
            .render(width, height)
            .expect_err("the canvas is rejected");
        assert!(
            matches!(error, PackUiError::CanvasTooLarge { .. }),
            "{width}x{height}: {error}"
        );
    }
}

#[test]
fn more_textures_than_the_budget_allows_is_rejected_before_reading_any() {
    let (_dir, pack) = copied_fixture("too-many-textures");
    // Seventeen distinct references, none of which exists on disk: the count is
    // rejected before the first file is read, so the error must be about the
    // count and not about a missing texture.
    let paths: Vec<String> = (0..17)
        .map(|index| format!("textures/ui/absent_{index}"))
        .collect();
    write_screen_with_images(&pack, &paths);

    let error = render_pack(&pack).expect_err("17 textures are rejected");
    assert!(error.to_string().contains("texture count"), "{error}");
    assert!(error.to_string().contains("16"), "{error}");
}

#[test]
fn decoded_texture_bytes_over_the_budget_are_rejected() {
    let (_dir, pack) = copied_fixture("heavy-textures");
    // Three 2048x2048 images are 16 MiB of RGBA each. Every one of them passes
    // the per-image limit, but the third takes the pack past the 32 MiB total.
    let mut paths = Vec::new();
    for index in 0..3 {
        write_solid_png_sized(
            &pack.join(format!("textures/ui/heavy_{index}.png")),
            2048,
            [10, 20, 30, 255],
        );
        paths.push(format!("textures/ui/heavy_{index}"));
    }
    write_screen_with_images(&pack, &paths);

    let error = render_pack(&pack).expect_err("48 MiB of textures is rejected");
    assert!(
        error.to_string().contains("decoded UI texture bytes"),
        "{error}"
    );
}

#[test]
fn more_paint_work_than_the_budget_allows_is_rejected_before_painting() {
    // Thirty-three full-canvas layers stay inside every structural limit (36
    // elements, depth 4, at most 16 controls per array, one texture) yet paint
    // 33 x 960 x 540 = 17,107,200 destination pixels, over the budget.
    let (_dir, pack) = copied_fixture("too-much-paint");
    write_screen_with_full_canvas_layers(&pack, 33);
    let ui = PackUi::open_dir(&pack).expect("the pack opens");

    let error = ui
        .render(WIDTH, HEIGHT)
        .expect_err("33 full-canvas layers are rejected");
    let message = error.to_string();
    assert!(
        matches!(error, PackUiError::PaintWorkTooLarge { pixels, limit }
            if pixels == 33 * u64::from(WIDTH) * u64::from(HEIGHT)
                && limit == MAX_PAINT_WORK_PIXELS),
        "{message}"
    );
    assert!(message.contains("destination pixels"), "{message}");

    // The refusal comes from layout, which never allocates a canvas, so the
    // pack is rejected before a frame is allocated or painted. The ordinary
    // fixture still renders its documented 960x540 picture above.
    assert!(
        ui.layout(WIDTH, HEIGHT).is_err(),
        "layout rejects the same screen"
    );
}

#[test]
fn every_malformed_pack_is_rejected_with_a_named_error() {
    type Mutation = fn(&Path);
    let cases: &[(&str, &str, Mutation, &str)] = &[
        (
            "missing-manifest",
            "the manifest is gone",
            |pack| fs::remove_file(pack.join("manifest.json")).expect("remove manifest"),
            "manifest.json",
        ),
        (
            "format-3",
            "a preview manifest",
            |pack| rewrite_manifest(pack, 3),
            "format_version",
        ),
        (
            "defs-outside-ui",
            "a screen outside ui/",
            |pack| {
                fs::write(
                    pack.join("ui/_ui_defs.json"),
                    "{\"ui_defs\":[\"textures/ui/a.json\"]}",
                )
                .expect("write defs");
            },
            "`ui/`",
        ),
        (
            "defs-two-screens",
            "two screens",
            |pack| {
                fs::write(
                    pack.join("ui/_ui_defs.json"),
                    "{\"ui_defs\":[\"ui/a.json\",\"ui/b.json\"]}",
                )
                .expect("write defs");
            },
            "exactly one",
        ),
        (
            "screen-not-listed",
            "a screen file the pack does not have",
            |pack| {
                fs::write(
                    pack.join("ui/_ui_defs.json"),
                    "{\"ui_defs\":[\"ui/absent_screen.json\"]}",
                )
                .expect("write defs");
            },
            "absent_screen.json",
        ),
        (
            "defs-escape",
            "a `..` escape",
            |pack| {
                fs::write(
                    pack.join("ui/_ui_defs.json"),
                    "{\"ui_defs\":[\"ui/../ui/x.json\"]}",
                )
                .expect("write defs");
            },
            "`..`",
        ),
        (
            "unknown-type",
            "an unsupported element type",
            |pack| {
                edit(
                    pack,
                    "ui/lithicraft_screen.json",
                    "\"type\": \"image\"",
                    "\"type\": \"button\"",
                );
            },
            "button",
        ),
        (
            "unknown-property",
            "an unsupported property",
            |pack| {
                edit(
                    pack,
                    "ui/lithicraft_screen.json",
                    "\"type\": \"image\"",
                    "\"alpha\": 0.5, \"type\": \"image\"",
                );
            },
            "alpha",
        ),
        (
            "missing-key",
            "a language key the file does not define",
            |pack| {
                fs::write(
                    pack.join("texts/en_US.lang"),
                    "packui.subtitle=Original fixture pack, no game assets\n",
                )
                .expect("write the lang file");
            },
            "packui.title",
        ),
        (
            "literal-without-localize",
            "a sentence used as a key",
            |pack| {
                edit(
                    pack,
                    "ui/lithicraft_screen.json",
                    "\"text\": \"packui.title\"",
                    "\"text\": \"A plain sentence\"",
                );
            },
            "localize",
        ),
        (
            "missing-texture",
            "a texture file that is not there",
            |pack| {
                fs::remove_file(pack.join("textures/ui/pack_fixture_badge.png"))
                    .expect("remove the badge");
            },
            "pack_fixture_badge",
        ),
        (
            "non-png-texture",
            "a texture that is not a PNG",
            |pack| {
                edit(
                    pack,
                    "ui/lithicraft_screen.json",
                    "textures/ui/pack_fixture_badge\"",
                    "textures/ui/pack_fixture_badge.jpg\"",
                );
            },
            "non-PNG",
        ),
        (
            "oversized-screen",
            "a screen file over the limit",
            |pack| {
                let mut text = fs::read_to_string(pack.join("ui/lithicraft_screen.json"))
                    .expect("read screen");
                text.push_str(&" ".repeat(300 * 1024));
                fs::write(pack.join("ui/lithicraft_screen.json"), text).expect("write screen");
            },
            "exceeds the",
        ),
        (
            "label-overflow",
            "a label too narrow for its text",
            |pack| {
                edit(
                    pack,
                    "ui/lithicraft_screen.json",
                    "\"size\": [480, 28]",
                    "\"size\": [40, 28]",
                );
            },
            "does not fit",
        ),
    ];

    for (tag, what, mutate, expected) in cases {
        let (_dir, pack) = copied_fixture(tag);
        mutate(&pack);
        let error = render_pack(&pack)
            .err()
            .unwrap_or_else(|| panic!("{what} should be rejected"));
        assert!(
            error.to_string().contains(expected),
            "{what}: {error} does not name {expected:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_symlinked_texture_is_rejected() {
    use std::os::unix::fs::symlink;

    let (_dir, pack) = copied_fixture("badge-symlink");
    let outside = _dir.path().join("outside.png");
    fs::copy(
        fixture_pack().join("textures/ui/pack_fixture_badge.png"),
        &outside,
    )
    .expect("copy the badge outside the pack");
    let target = pack.join("textures/ui/pack_fixture_badge.png");
    fs::remove_file(&target).expect("remove the badge");
    symlink(&outside, &target).expect("point the badge at a file outside the pack");
    let error = render_pack(&pack).expect_err("a symlinked texture is rejected");
    assert!(error.to_string().contains("not a symlink"), "{error}");
}

#[cfg(unix)]
#[test]
fn a_symlinked_screen_file_is_rejected() {
    use std::os::unix::fs::symlink;

    let (_dir, pack) = copied_fixture("screen-symlink");
    let outside = _dir.path().join("outside.json");
    fs::copy(fixture_pack().join("ui/lithicraft_screen.json"), &outside)
        .expect("copy the screen outside the pack");
    let target = pack.join("ui/lithicraft_screen.json");
    fs::remove_file(&target).expect("remove the screen");
    symlink(&outside, &target).expect("point the screen at a file outside the pack");
    let error = render_pack(&pack).expect_err("a symlinked screen is rejected");
    assert!(error.to_string().contains("not a symlink"), "{error}");
}
