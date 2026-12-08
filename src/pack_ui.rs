//! Offline preview of one static, pack-defined Bedrock JSON UI screen.
//!
//! This module turns a directory-backed resource pack into pixels: it reads
//! `ui/_ui_defs.json`, the one screen file that file lists, `texts/en_US.lang`
//! and the `textures/ui/` PNGs the screen references, lays the screen out, and
//! paints it with this crate's own CPU rasteriser
//! ([`crate::ui::paint`]). The result is a real pack customization applied
//! end to end, not a re-implementation of Lithicraft's own menu.
//!
//! **It is not a pack manager, a JSON UI engine, or Minecraft.** It does not
//! open `.mcpack` or zip archives, does not merge packs, subpacks or
//! dependencies, does not resolve `@` inheritance, bindings, variables or
//! animations, does not tint, tile, nine-slice or clip, has no buttons, focus,
//! input, animation or gameplay integration, and does not talk to a server. A
//! pack that uses any of those is rejected with a named error, never
//! approximated. Passing this module's fixture proves this repository's own
//! contract; it says nothing about what a stock Bedrock client accepts.
//!
//! # Schema basis
//!
//! The file locations and the property names follow Microsoft's creator
//! documentation for Bedrock JSON UI: `minecraft:ui_defs`
//! (<https://learn.microsoft.com/en-us/minecraft/creator/reference/content/jsonuireference/examples/jsonuicomponents/ui_defs>),
//! `minecraft:ui_screen` (…/ui_screen), `minecraft:ui_element` (…/ui_element),
//! and the pack layout on "Comprehensive List of Pack Contents"
//! (<https://learn.microsoft.com/en-us/minecraft/creator/documents/comprehensivepackcontents>).
//! Two gaps in that documentation shape this slice, and both are handled
//! exactly as the accompanying design note records
//! (`design/pack-ui-compat.md`):
//!
//! * Every enumeration table in the element reference renders the literal
//!   string `undefined`, so the element types and anchor names accepted here
//!   are the ones the MIT-licensed `microsoft/minecraft-samples` HUD fragment
//!   uses, not a quoted specification.
//! * The `texture` property is documented as "relative to the resource pack
//!   textures folder", while shipped packs (and that sample) write
//!   pack-root-relative, extensionless paths such as
//!   `textures/ui/hud_tip_text_background`. This slice follows the packs.
//!
//! # Input contract
//!
//! A pack is an existing directory. Every file read must be a regular,
//! non-symlink file that resolves inside the pack root; every read is bounded.
//!
//! ```text
//! manifest.json              required; read by crate::resource_pack
//! ui/_ui_defs.json           required; UTF-8, at most MAX_UI_DEFS_BYTES
//! ui/<screen>.json           exactly the one file _ui_defs.json lists
//! texts/en_US.lang           required; read by crate::pack_localization
//! textures/ui/<name>.png     only the ones the screen references
//! ```
//!
//! `_ui_defs.json` must be one object with only the key `ui_defs`, holding an
//! array of exactly one string: a portable relative path with a `ui/` prefix
//! and a `.json` suffix.
//!
//! # Accepted element subset
//!
//! Every element is an object. Any property not listed here is a named
//! [`PackUiError::Unsupported`], never silently ignored.
//!
//! | Property | Where | Accepted |
//! |---|---|---|
//! | `type` | all | `panel`, `image`, `label` |
//! | `size` | all | `[width, height]`, each an integer 0..=4096 px or a string `"0%"`..="1000%"`; a `panel` may omit it and then fills its parent |
//! | `offset` | all | `[x, y]` integers -4096..=4096; +x is right, +y is down |
//! | `anchor_from`, `anchor_to` | all | `top_left`, `top_middle`, `top_right`, `middle_left`, `center`, `middle_right`, `bottom_left`, `bottom_middle`, `bottom_right` |
//! | `layer` | all | integer -100..=100; paint order is ascending layer, ties in document order |
//! | `controls` | all | array of at most 16 objects, each with exactly one control |
//! | `texture` | image | pack-root path under `textures/ui/`, `.png` or extensionless |
//! | `text` | label | a localization key, or literal text with `"localize": false` |
//! | `localize` | label | boolean; `true` (the default) means a key |
//! | `color` | label | `[r, g, b]`, finite 0.0..=1.0, rounded to 8 bits |
//! | `font_size` | label | `small`, `medium`, `large`, `extra_large` |
//!
//! At most [`MAX_ELEMENTS`] elements, at most [`MAX_DEPTH`] levels (the root is
//! level 1), control names of at most [`MAX_NAME_BYTES`] printable non-space
//! ASCII bytes, and label text of at most [`MAX_TEXT_BYTES`] UTF-8 bytes.
//!
//! # Memory bounds
//!
//! Every limit below is a bound of this slice, not of Bedrock. The counts and
//! the canvas size are checked before the allocation they guard; the
//! decoded-byte total is checked after each decode, which is what keeps the peak
//! bounded:
//!
//! ```text
//! one encoded PNG          4 MiB      (pack_texture)
//! one PNG side             2048 px    (pack_texture)
//! one decoded PNG          16 MiB     (pack_texture)
//! distinct UI textures     16          MAX_TEXTURES
//! all decoded UI textures  32 MiB      MAX_DECODED_TEXTURE_BYTES_TOTAL
//! canvas                   32 MiB RGBA8, 8,388,608 px  MAX_CANVAS_PIXELS
//! one layout's paint work  16,777,216 destination px  MAX_PAINT_WORK_PIXELS
//! ```
//!
//! A screen may name at most [`MAX_TEXTURES`] distinct `textures/ui/` images,
//! checked before any of them is read, and the running total of their decoded
//! RGBA bytes may not pass [`MAX_DECODED_TEXTURE_BYTES_TOTAL`], checked after
//! each decode, so what a pack can make this module hold is bounded rather than
//! a multiple of the per-PNG maximum. Both rejections are
//! [`PackUiError::TooLarge`]: the count one happens before any file is read, and
//! the byte one drops whatever had already been decoded.
//!
//! The canvas is checked from `width` and `height` alone, before
//! [`Image::new`] runs, so a rejected canvas allocates nothing: at most
//! [`MAX_CANVAS_SIDE`] pixels per side *and* at most [`MAX_CANVAS_PIXELS`] in
//! total ([`PackUiError::CanvasTooLarge`]). The preview's 960x540 is 518,400
//! pixels, 2 MiB of RGBA8.
//!
//! Painting is bounded by work as well as memory. Each image contributes its
//! destination rectangle clipped to the canvas, each label its ink box
//! (`text_width * text_height`) rather than its whole rectangle, and a layout
//! whose total passes [`MAX_PAINT_WORK_PIXELS`] is rejected with
//! [`PackUiError::PaintWorkTooLarge`] during layout, before [`Image::new`] or
//! any pixel is written. The cap is absolute, not a multiple of the canvas: a
//! layer costs the pixels it actually writes, so a small preview keeps
//! accepting many tiny layers that together cover it several times, and a large
//! canvas does not inherit a proportional allowance. Sixteen Mi pixels is twice
//! the largest accepted canvas, so a full-canvas background plus one more
//! full-canvas overlay is accepted at the maximum canvas size, while the
//! 55-full-canvas screen the preview review measured at 960x540 (28.5M pixels,
//! 4.44 s in a debug build) is refused before anything is allocated or painted.
//!
//! Peak transient allocation while opening a pack is therefore the cumulative
//! texture limit plus at most one per-image maximum (32 MiB + 16 MiB = 48 MiB),
//! plus the encoded bytes of the file being decoded; painting a canvas adds the
//! canvas itself. There is no decoder scratch space beyond that, and nothing is
//! ever held for a canvas that was rejected.
//!
//! # Geometry
//!
//! For an element placed inside a parent rectangle:
//!
//! ```text
//! width  = size[0] resolved against the parent's width
//! height = size[1] resolved against the parent's height
//! x = parent.x + parent.width  * from_x - width  * to_x + offset.x
//! y = parent.y + parent.height * from_y - height * to_y + offset.y
//! ```
//!
//! where `from_*` is the `anchor_from` fraction (0, 0.5 or 1) and `to_*` the
//! `anchor_to` fraction. A percentage resolves against the parent's extent on
//! that axis. The `main` element's parent is the whole canvas.
//!
//! # Lithicraft conventions (not from any specification)
//!
//! No primary source states these, so they are this slice's own rules and a
//! real pack that disagrees is rejected rather than guessed at:
//!
//! * **Entry point.** The screen is the top-level element named `main` in the
//!   one file `_ui_defs.json` lists. Nothing opens or names a screen in the
//!   documentation.
//! * **`font_size` mapping.** `small` is glyph scale 2, `medium` (the default)
//!   is 3, `large` is 4 and `extra_large` is 5, against this crate's own 5x7
//!   bitmap font. There is no documented mapping.
//! * **Anchor defaults.** A missing `anchor_from` or `anchor_to` is `top_left`.
//! * **Literal text.** A `text` value is a localization key unless
//!   `"localize": false` is set. A key must look like one (printable non-space
//!   ASCII); anything else must be marked literal, so a sentence is never
//!   silently looked up as a key.
//! * **Panels paint nothing.** P1 has no `fill` property, so a `panel` is only
//!   a container: it establishes a rectangle for its children and writes no
//!   pixels.
//! * **Canvas.** The offscreen image is opaque: the backdrop colour
//!   ([`paint::BACKDROP`]) fills it before anything else paints, so transparent
//!   texture pixels show the backdrop rather than the PNG's own background.
//! * **Scaling and sampling.** An image is scaled to its rectangle with
//!   nearest-neighbour, floor sampling, and composited with straight-alpha
//!   source-over using the same integer rounding as
//!   `examples/item_texture_preview.rs` (an opaque source pixel reproduces the
//!   source exactly, a transparent one the pixel underneath).
//! * **Labels.** Text is centred in its rectangle, in `color` or
//!   [`paint::LABEL_INK`] when `color` is absent. Label text that is wider or
//!   taller than its own rectangle is an error ([`PackUiError::TextOverflow`]),
//!   never silently clipped. A rectangle that leaves the canvas is painted
//!   where it falls and clipped by the canvas edge.
//! * **Layers are global.** `layer` sorts the flattened element list, so a child
//!   can paint under an unrelated element that sits in another parent.
//!
//! # Non-claims
//!
//! [`PackUi::render`] produces an image and nothing else: this module opens no
//! window and has no DPI, focus, input or gameplay work. The opt-in `--pack-ui`
//! window (`src/pack_ui_window.rs`) presents the same image through the menu's
//! blit; nothing in [`crate::ui`] changes. `en_US` only, one screen, ASCII glyph
//! coverage (lowercase is drawn as capitals and non-ASCII glyphs are skipped by
//! the font), integer and percentage layout only. No pack stacking, override
//! order, dependencies, subpacks or archives.
//!
//! # Fixture
//!
//! `fixtures/pack-ui/` is an original pack written for this repository: its
//! manifest, `.lang`, screen and two 16x16 PNGs are generated from the formulas
//! in its own README, carry no game or third-party bytes, and are covered by
//! the project's MIT licence.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};

use crate::pack_localization::{LangError, LanguageFile, Locale};
use crate::pack_texture::{self, MAX_ENCODED_TEXTURE_BYTES, TextureError, TextureImage};
use crate::resource_pack::{self, PackError, ResourcePack};
use crate::ui::paint::{self, Image, Rgb};
use crate::ui::{Align, Rect};

/// Pack-relative directory that holds UI definition files.
pub const UI_DIR: &str = "ui";

/// Pack-relative path of the file that lists custom screens.
pub const UI_DEFS_FILE: &str = "ui/_ui_defs.json";

/// Name of the top-level element this slice treats as the screen.
pub const SCREEN_ELEMENT: &str = "main";

/// Prefix every `_ui_defs.json` entry must have.
pub const SCREEN_PATH_PREFIX: &str = "ui/";

/// Prefix every `texture` reference must have.
pub const TEXTURE_PATH_PREFIX: &str = "textures/ui/";

/// Largest accepted `ui/_ui_defs.json`, in bytes.
pub const MAX_UI_DEFS_BYTES: usize = 16 * 1024;

/// Largest accepted screen file, in bytes.
pub const MAX_SCREEN_BYTES: usize = 256 * 1024;

/// Largest accepted number of elements in one screen, root included.
pub const MAX_ELEMENTS: usize = 64;

/// Largest accepted number of controls in one `controls` array.
pub const MAX_CHILDREN: usize = 16;

/// Deepest accepted element level; the root element is level 1.
pub const MAX_DEPTH: usize = 8;

/// Largest accepted `size` component written as pixels.
pub const MAX_PIXELS: u32 = 4096;

/// Largest accepted `size` component written as a percentage.
pub const MAX_PERCENT: u32 = 1000;

/// Largest accepted magnitude of one `offset` component.
pub const MAX_OFFSET: i32 = 4096;

/// Smallest accepted `layer`.
pub const MIN_LAYER: i32 = -100;

/// Largest accepted `layer`.
pub const MAX_LAYER: i32 = 100;

/// Largest accepted control or namespace name, in UTF-8 bytes.
pub const MAX_NAME_BYTES: usize = 64;

/// Largest accepted label `text` value, in UTF-8 bytes.
pub const MAX_TEXT_BYTES: usize = 256;

/// Largest accepted canvas side, in pixels. A bound of this slice.
pub const MAX_CANVAS_SIDE: u32 = 16384;

/// Largest accepted canvas, in pixels: 32 MiB of RGBA8, or 4096x2048.
///
/// Both sides are still bounded by [`MAX_CANVAS_SIDE`]; this is the separate
/// total, checked before the image is allocated. A bound of this slice.
pub const MAX_CANVAS_PIXELS: u32 = 8 * 1024 * 1024;

/// Largest accepted total paint work of one layout, in destination pixels.
///
/// Each image is charged its destination rectangle clipped to the canvas and
/// each label its ink box, so off-canvas parts and unused label rectangle are
/// free. The cap is absolute rather than a multiple of the canvas: a small
/// preview keeps accepting many tiny layers that together cover it several
/// times, and a large canvas does not get a proportionally larger allowance.
/// Sixteen Mi pixels is twice [`MAX_CANVAS_PIXELS`], which admits a full-canvas
/// background plus one more full-canvas overlay even at the largest accepted
/// canvas size. A bound of this slice.
pub const MAX_PAINT_WORK_PIXELS: u64 = 16 * 1024 * 1024;

/// Largest accepted number of distinct `textures/ui/` images one screen may
/// reference. A bound of this slice.
pub const MAX_TEXTURES: usize = 16;

/// Largest accepted total of `textures/ui/` RGBA8 bytes one screen may hold,
/// across all of its images: 32 MiB, or two maximum-size PNGs.
pub const MAX_DECODED_TEXTURE_BYTES_TOTAL: usize = 32 * 1024 * 1024;

/// One of the nine anchor points this slice accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    TopLeft,
    TopMiddle,
    TopRight,
    MiddleLeft,
    Center,
    MiddleRight,
    BottomLeft,
    BottomMiddle,
    BottomRight,
}

impl Anchor {
    /// Every anchor this slice accepts, in documentation order.
    pub const ALL: [Self; 9] = [
        Self::TopLeft,
        Self::TopMiddle,
        Self::TopRight,
        Self::MiddleLeft,
        Self::Center,
        Self::MiddleRight,
        Self::BottomLeft,
        Self::BottomMiddle,
        Self::BottomRight,
    ];

    /// The spelling used in a screen file.
    pub fn name(self) -> &'static str {
        match self {
            Self::TopLeft => "top_left",
            Self::TopMiddle => "top_middle",
            Self::TopRight => "top_right",
            Self::MiddleLeft => "middle_left",
            Self::Center => "center",
            Self::MiddleRight => "middle_right",
            Self::BottomLeft => "bottom_left",
            Self::BottomMiddle => "bottom_middle",
            Self::BottomRight => "bottom_right",
        }
    }

    /// Parse one anchor name, or `None` when it is not in the set.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|anchor| anchor.name() == text)
    }

    /// The `(x, y)` fraction of a parent this anchor sits on.
    fn factors(self) -> (f32, f32) {
        match self {
            Self::TopLeft => (0.0, 0.0),
            Self::TopMiddle => (0.5, 0.0),
            Self::TopRight => (1.0, 0.0),
            Self::MiddleLeft => (0.0, 0.5),
            Self::Center => (0.5, 0.5),
            Self::MiddleRight => (1.0, 0.5),
            Self::BottomLeft => (0.0, 1.0),
            Self::BottomMiddle => (0.5, 1.0),
            Self::BottomRight => (1.0, 1.0),
        }
    }
}

/// One `size` component: whole pixels or a percentage of the parent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dimension {
    /// A whole number of pixels.
    Pixels(u32),
    /// A percentage of the parent's extent on this axis, 0..=1000.
    Percent(u32),
}

impl Dimension {
    /// Resolve this component against the parent's extent on its axis.
    pub fn resolve(self, parent_extent: f32) -> f32 {
        match self {
            Self::Pixels(pixels) => pixels as f32,
            Self::Percent(percent) => parent_extent * (percent as f32) / 100.0,
        }
    }
}

/// The three element types this slice supports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementKind {
    /// A layout container. Paints nothing.
    Panel,
    /// A `textures/ui/` image scaled into its rectangle.
    Image,
    /// One line of `en_US.lang` text, centred in its rectangle.
    Label,
}

impl ElementKind {
    /// The spelling used in a screen file.
    pub fn name(self) -> &'static str {
        match self {
            Self::Panel => "panel",
            Self::Image => "image",
            Self::Label => "label",
        }
    }

    /// Parse one element type name, or `None` when it is outside the subset.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "panel" => Some(Self::Panel),
            "image" => Some(Self::Image),
            "label" => Some(Self::Label),
            _ => None,
        }
    }
}

/// The four `font_size` names this slice accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontSize {
    /// Glyph scale 2.
    Small,
    /// Glyph scale 3. The default.
    Medium,
    /// Glyph scale 4.
    Large,
    /// Glyph scale 5.
    ExtraLarge,
}

impl FontSize {
    /// The glyph scale this name maps to in the crate's bitmap font.
    pub fn glyph_scale(self) -> u32 {
        match self {
            Self::Small => 2,
            Self::Medium => 3,
            Self::Large => 4,
            Self::ExtraLarge => 5,
        }
    }

    /// The default when `font_size` is absent.
    pub const DEFAULT: Self = Self::Medium;

    /// The spelling used in a screen file.
    pub fn name(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Large => "large",
            Self::ExtraLarge => "extra_large",
        }
    }

    /// Parse one font size name, or `None` when it is not in the set.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "small" => Some(Self::Small),
            "medium" => Some(Self::Medium),
            "large" => Some(Self::Large),
            "extra_large" => Some(Self::ExtraLarge),
            _ => None,
        }
    }
}

/// What one laid-out element paints.
#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    /// A panel: container only.
    None,
    /// An image, by its normalized pack-relative path.
    Image { texture: String },
    /// A label with its resolved text, ink colour and glyph scale.
    Label {
        text: String,
        ink: Rgb,
        glyph_scale: u32,
    },
}

/// One element placed in canvas pixels, ready to paint.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    /// Control name from the screen file.
    pub name: String,
    /// Element type.
    pub kind: ElementKind,
    /// Canvas rectangle, in pixels with the origin at the top-left.
    pub rect: Rect,
    /// Paint layer; ascending, ties in document order.
    pub layer: i32,
    /// What this element paints.
    pub content: Content,
}

/// A parsed screen from one pack.
#[derive(Clone, Debug)]
struct Screen {
    namespace: String,
    root: Element,
    elements: usize,
    textures: Vec<String>,
}

/// One parsed element.
#[derive(Clone, Debug)]
struct Element {
    name: String,
    kind: ElementKind,
    size: Option<[Dimension; 2]>,
    offset: [i32; 2],
    anchor_from: Anchor,
    anchor_to: Anchor,
    layer: i32,
    texture: Option<String>,
    text: Option<ElementText>,
    color: Option<Rgb>,
    font_size: Option<FontSize>,
    children: Vec<Element>,
}

/// A label's `text`, with the localize decision already applied.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ElementText {
    value: String,
    literal: bool,
}

/// One opened pack screen: manifest, strings, screen and decoded textures.
#[derive(Debug)]
pub struct PackUi {
    root: PathBuf,
    pack: ResourcePack,
    strings: LanguageFile,
    screen_file: String,
    screen: Screen,
    textures: BTreeMap<String, TextureImage>,
}

impl PackUi {
    /// Open a pack directory and load everything one static screen needs.
    ///
    /// Loads, in order: the manifest ([`crate::resource_pack`]),
    /// `ui/_ui_defs.json`, the one screen file it lists, `texts/en_US.lang`, and
    /// every `textures/ui/` PNG the screen references. Every file must be a
    /// regular non-symlink file inside the pack, every read is bounded, and the
    /// textures are capped as a group (see the module's memory bounds).
    pub fn open_dir(root: impl AsRef<Path>) -> Result<Self, PackUiError> {
        let root = root.as_ref().to_path_buf();
        let pack = ResourcePack::open_dir(&root)?;
        let canonical = fs::canonicalize(&root).map_err(|source| PackUiError::Io {
            path: root.clone(),
            source,
        })?;

        let defs = pack_texture::read_contained_file(
            &canonical,
            UI_DEFS_FILE,
            MAX_UI_DEFS_BYTES,
            "ui defs",
        )?;
        let screen_file = parse_ui_defs(&defs)?;

        let bytes = pack_texture::read_contained_file(
            &canonical,
            &screen_file,
            MAX_SCREEN_BYTES,
            "screen",
        )?;
        let screen = parse_screen(&screen_file, &bytes)?;

        let strings = LanguageFile::open_pack_dir(&root, &Locale::en_us())?;

        // Bound the total before reading anything: one screen may not name a
        // thousand textures just to have each one rejected on its own.
        if screen.textures.len() > MAX_TEXTURES {
            return Err(PackUiError::TooLarge {
                context: "the screen's UI texture count".to_owned(),
                limit: MAX_TEXTURES,
            });
        }
        let mut textures = BTreeMap::new();
        let mut decoded_bytes = 0usize;
        for path in &screen.textures {
            let bytes = pack_texture::read_contained_file(
                &canonical,
                path,
                MAX_ENCODED_TEXTURE_BYTES,
                "ui texture",
            )?;
            let texture = pack_texture::decode_png(&bytes)?;
            // Checked after each decode, so the peak is this limit plus at most
            // one per-image maximum, and a rejected pack drops what it decoded.
            decoded_bytes = decoded_bytes.saturating_add(texture.rgba().len());
            if decoded_bytes > MAX_DECODED_TEXTURE_BYTES_TOTAL {
                return Err(PackUiError::TooLarge {
                    context: "the pack's decoded UI texture bytes".to_owned(),
                    limit: MAX_DECODED_TEXTURE_BYTES_TOTAL,
                });
            }
            textures.insert(path.clone(), texture);
        }

        Ok(Self {
            root,
            pack,
            strings,
            screen_file,
            screen,
            textures,
        })
    }

    /// The pack directory this screen was read from.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The validated manifest this pack was opened with.
    pub fn manifest(&self) -> &crate::resource_pack::Manifest {
        self.pack.manifest()
    }

    /// The screen's declared `namespace`.
    pub fn namespace(&self) -> &str {
        &self.screen.namespace
    }

    /// The pack-relative path of the screen file.
    pub fn screen_file(&self) -> &str {
        &self.screen_file
    }

    /// The `en_US.lang` entries this screen resolves its labels against.
    pub fn strings(&self) -> &LanguageFile {
        &self.strings
    }

    /// How many elements the screen holds, root included.
    pub fn elements(&self) -> usize {
        self.screen.elements
    }

    /// Every texture path the screen references, in document order.
    pub fn texture_paths(&self) -> &[String] {
        &self.screen.textures
    }

    /// One decoded texture, by normalized pack-relative path.
    pub fn texture(&self, path: &str) -> Option<&TextureImage> {
        self.textures.get(path)
    }

    /// Lay the screen out on a canvas of `width` x `height` pixels.
    ///
    /// The returned elements are in paint order: ascending `layer`, ties in
    /// document order. Label text is resolved here, so a missing `en_US.lang`
    /// key or text that does not fit its rectangle is an error rather than a
    /// blank or clipped label.
    ///
    /// The layout's aggregate paint work is checked against
    /// [`MAX_PAINT_WORK_PIXELS`] here too, so an over-budget screen fails
    /// before [`PackUi::render`] allocates a canvas or paints a pixel.
    pub fn layout(&self, width: u32, height: u32) -> Result<Vec<Placed>, PackUiError> {
        layout_screen(&self.screen, &self.strings, width, height)
    }

    /// Paint the screen into an opaque RGBA image of `width` x `height` pixels.
    ///
    /// The canvas and the layout's paint work are both validated by
    /// [`PackUi::layout`] before [`Image::new`] runs, so either rejection
    /// allocates nothing.
    pub fn render(&self, width: u32, height: u32) -> Result<Image, PackUiError> {
        let placed = self.layout(width, height)?;
        let mut canvas = Image::new(width, height);
        canvas.fill_rect(
            Rect::new(0.0, 0.0, width as f32, height as f32),
            paint::BACKDROP,
        );
        for element in &placed {
            match &element.content {
                Content::None => {}
                Content::Image { texture } => {
                    let source = self
                        .textures
                        .get(texture)
                        .ok_or_else(|| PackUiError::MissingTexture(texture.clone()))?;
                    blit(
                        &mut canvas,
                        element.rect,
                        source.width(),
                        source.height(),
                        source.rgba(),
                    );
                }
                Content::Label {
                    text,
                    ink,
                    glyph_scale,
                } => paint::draw_text(
                    &mut canvas,
                    element.rect,
                    text,
                    *glyph_scale,
                    Align::Center,
                    0.0,
                    *ink,
                ),
            }
        }
        Ok(canvas)
    }
}

/// Why a pack UI screen was rejected.
#[derive(Debug)]
pub enum PackUiError {
    /// The pack manifest was rejected.
    Pack(PackError),
    /// The `texts/en_US.lang` file was rejected.
    Lang(LangError),
    /// A screen, defs, or texture path was rejected.
    Texture(TextureError),
    /// A file could not be read.
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    /// A file or a count exceeded this slice's limit.
    TooLarge { context: String, limit: usize },
    /// A JSON file is not valid JSON, or repeats an object key.
    Json {
        file: String,
        source: serde_json::Error,
    },
    /// The JSON is well formed but does not match this slice's schema.
    Schema(String),
    /// The JSON is well formed but uses a feature outside this slice.
    Unsupported(String),
    /// A label's `text` is not a localization key but was not marked literal.
    NotAKey { element: String, text: String },
    /// A label's localization key is not defined in `en_US.lang`.
    MissingString { element: String, key: String },
    /// A canvas asked for more pixels than this slice allows.
    CanvasTooLarge {
        width: u32,
        height: u32,
        pixels: u64,
        limit: u64,
    },
    /// One layout would paint more destination pixels than this slice allows.
    PaintWorkTooLarge { pixels: u64, limit: u64 },
    /// A label's text is wider or taller than its own rectangle.
    TextOverflow {
        element: String,
        text: String,
        ink_width: u32,
        ink_height: u32,
        width: f32,
        height: f32,
    },
    /// A referenced texture was not decoded when the pack opened.
    MissingTexture(String),
}

impl fmt::Display for PackUiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pack(error) => write!(f, "{error}"),
            Self::Lang(error) => write!(f, "{error}"),
            Self::Texture(error) => write!(f, "{error}"),
            Self::Io { path, source } => write!(f, "cannot read {}: {source}", path.display()),
            Self::TooLarge { context, limit } => {
                write!(f, "{context} exceeds the limit of {limit}")
            }
            Self::Json { file, source } => write!(f, "{file} is not valid JSON: {source}"),
            Self::Schema(message) => write!(f, "invalid pack UI: {message}"),
            Self::Unsupported(message) => write!(f, "unsupported pack UI: {message}"),
            Self::NotAKey { element, text } => write!(
                f,
                "{element}: `text` {text:?} is not a localization key (keys are printable non-space ASCII); set `\"localize\": false` for literal text"
            ),
            Self::MissingString { element, key } => write!(
                f,
                "{element}: `texts/en_US.lang` has no entry named {key:?}"
            ),
            Self::CanvasTooLarge {
                width,
                height,
                pixels,
                limit,
            } => write!(
                f,
                "canvas {width}x{height} is {pixels} pixels; the limit is {limit} ({} MiB of RGBA8)",
                limit.saturating_mul(4) / (1024 * 1024)
            ),
            Self::PaintWorkTooLarge { pixels, limit } => write!(
                f,
                "the layout paints {pixels} destination pixels; the limit is {limit}"
            ),
            Self::TextOverflow {
                element,
                text,
                ink_width,
                ink_height,
                width,
                height,
            } => write!(
                f,
                "{element}: text {text:?} is {ink_width}x{ink_height} px and does not fit its {width}x{height} px rectangle"
            ),
            Self::MissingTexture(path) => {
                write!(f, "no decoded texture for {path:?}")
            }
        }
    }
}

impl std::error::Error for PackUiError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Pack(error) => Some(error),
            Self::Lang(error) => Some(error),
            Self::Texture(error) => Some(error),
            Self::Io { source, .. } => Some(source),
            Self::Json { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl From<PackError> for PackUiError {
    fn from(error: PackError) -> Self {
        Self::Pack(error)
    }
}

impl From<LangError> for PackUiError {
    fn from(error: LangError) -> Self {
        Self::Lang(error)
    }
}

impl From<TextureError> for PackUiError {
    fn from(error: TextureError) -> Self {
        Self::Texture(error)
    }
}

fn schema(message: impl Into<String>) -> PackUiError {
    PackUiError::Schema(message.into())
}

fn unsupported(message: impl Into<String>) -> PackUiError {
    PackUiError::Unsupported(message.into())
}

fn validate_canvas(width: u32, height: u32) -> Result<(), PackUiError> {
    if width == 0 || height == 0 || width > MAX_CANVAS_SIDE || height > MAX_CANVAS_SIDE {
        return Err(schema(format!(
            "canvas {width}x{height} is outside 1..={MAX_CANVAS_SIDE} pixels per side"
        )));
    }
    let pixels = u64::from(width) * u64::from(height);
    if pixels > u64::from(MAX_CANVAS_PIXELS) {
        return Err(PackUiError::CanvasTooLarge {
            width,
            height,
            pixels,
            limit: u64::from(MAX_CANVAS_PIXELS),
        });
    }
    Ok(())
}

/// Parse `ui/_ui_defs.json` and return the one screen path it lists.
fn parse_ui_defs(bytes: &[u8]) -> Result<String, PackUiError> {
    let value = parse_json(UI_DEFS_FILE, bytes, MAX_UI_DEFS_BYTES)?;
    let object = expect_object(&value, UI_DEFS_FILE)?;
    for key in object.keys() {
        if key != "ui_defs" {
            return Err(unsupported(format!(
                "{UI_DEFS_FILE}: top-level key {key:?} is not supported; only `ui_defs` is"
            )));
        }
    }
    let entries = object
        .get("ui_defs")
        .ok_or_else(|| schema(format!("{UI_DEFS_FILE} has no `ui_defs` array")))?;
    let Value::Array(entries) = entries else {
        return Err(schema(format!(
            "{UI_DEFS_FILE}: `ui_defs` must be an array, got {}",
            json_kind(entries)
        )));
    };
    if entries.len() != 1 {
        return Err(unsupported(format!(
            "{UI_DEFS_FILE}: `ui_defs` lists {} screens; this preview supports exactly one",
            entries.len()
        )));
    }
    let path = expect_string(&entries[0], "ui_defs[0]")?;
    let path = resource_pack::parse_pack_path(path.to_owned(), "ui_defs[0]")?;
    let path = path.as_str();
    if !path.starts_with(SCREEN_PATH_PREFIX) {
        return Err(unsupported(format!(
            "{UI_DEFS_FILE}: screen {path:?} must be under `{SCREEN_PATH_PREFIX}`"
        )));
    }
    if !path.ends_with(".json") {
        return Err(unsupported(format!(
            "{UI_DEFS_FILE}: screen {path:?} must be a `.json` file"
        )));
    }
    Ok(path.to_owned())
}

/// Parse one screen file.
fn parse_screen(file: &str, bytes: &[u8]) -> Result<Screen, PackUiError> {
    let value = parse_json(file, bytes, MAX_SCREEN_BYTES)?;
    let object = expect_object(&value, file)?;
    let mut namespace = None;
    let mut root = None;
    let mut count = 0;
    for (key, value) in object {
        if key.as_str() == "namespace" {
            let text = expect_string(value, &format!("{file}: `namespace`"))?;
            if text.is_empty() || text.len() > MAX_NAME_BYTES {
                return Err(schema(format!(
                    "{file}: `namespace` must be 1..={MAX_NAME_BYTES} UTF-8 bytes"
                )));
            }
            if !text.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) {
                return Err(schema(format!(
                    "{file}: `namespace` {text:?} must be printable non-space ASCII"
                )));
            }
            namespace = Some(text.to_owned());
        } else if key.as_str() == SCREEN_ELEMENT {
            root = Some(parse_element(key, value, 1, &mut count)?);
        } else {
            return Err(unsupported(format!(
                "{file}: top-level key {key:?} is not supported; expected `namespace` and `{SCREEN_ELEMENT}`"
            )));
        }
    }
    let namespace = namespace.ok_or_else(|| schema(format!("{file} has no `namespace`")))?;
    let root = root.ok_or_else(|| {
        schema(format!(
            "{file} has no `{SCREEN_ELEMENT}` element; this preview treats `{SCREEN_ELEMENT}` as the screen"
        ))
    })?;
    let mut textures = Vec::new();
    collect_textures(&root, &mut textures);
    Ok(Screen {
        namespace,
        root,
        elements: count,
        textures,
    })
}

fn collect_textures(element: &Element, out: &mut Vec<String>) {
    if let Some(path) = &element.texture
        && !out.contains(path)
    {
        out.push(path.clone());
    }
    for child in &element.children {
        collect_textures(child, out);
    }
}

fn parse_element(
    name: &str,
    value: &Value,
    depth: usize,
    count: &mut usize,
) -> Result<Element, PackUiError> {
    let context = format!("element {name:?}");
    if depth > MAX_DEPTH {
        return Err(unsupported(format!(
            "{context} is at level {depth}; the limit is {MAX_DEPTH}"
        )));
    }
    *count += 1;
    if *count > MAX_ELEMENTS {
        return Err(PackUiError::TooLarge {
            context: "the screen's element count".to_owned(),
            limit: MAX_ELEMENTS,
        });
    }
    validate_name(name, &context)?;

    let object = expect_object(value, &context)?;
    let mut kind = None;
    let mut size = None;
    let mut offset = [0, 0];
    let mut anchor_from = Anchor::TopLeft;
    let mut anchor_to = Anchor::TopLeft;
    let mut layer = 0;
    let mut texture = None;
    let mut text_value = None;
    let mut label_text = None;
    let mut localize = None;
    let mut color = None;
    let mut font_size = None;
    let mut children = Vec::new();

    for (key, value) in object {
        match key.as_str() {
            "type" => {
                let text = expect_string(value, &format!("{context}: `type`"))?;
                if text.starts_with('@') {
                    return Err(unsupported(format!(
                        "{context}: `type` {text:?} inherits another element; `@` inheritance is not supported"
                    )));
                }
                kind = Some(ElementKind::parse(text).ok_or_else(|| {
                    unsupported(format!(
                        "{context}: element type {text:?} is not supported; the subset is `panel`, `image` and `label`"
                    ))
                })?);
            }
            "size" => size = Some(parse_size(value, &context)?),
            "offset" => offset = parse_offset(value, &context)?,
            "anchor_from" => {
                anchor_from = parse_anchor(value, &format!("{context}: `anchor_from`"))?
            }
            "anchor_to" => anchor_to = parse_anchor(value, &format!("{context}: `anchor_to`"))?,
            "layer" => layer = parse_layer(value, &context)?,
            "controls" => children = parse_controls(value, &context, depth, count)?,
            "texture" => {
                texture = Some(parse_texture_reference(value, &context)?);
            }
            "text" => {
                text_value = Some(expect_string(value, &format!("{context}: `text`"))?.to_owned());
            }
            "localize" => {
                localize = Some(match value {
                    Value::Bool(flag) => *flag,
                    other => {
                        return Err(schema(format!(
                            "{context}: `localize` must be a boolean, got {}",
                            json_kind(other)
                        )));
                    }
                });
            }
            "color" => color = Some(parse_color(value, &context)?),
            "font_size" => {
                let text = expect_string(value, &format!("{context}: `font_size`"))?;
                font_size = Some(FontSize::parse(text).ok_or_else(|| {
                    unsupported(format!(
                        "{context}: `font_size` {text:?} is not supported; the subset is `small`, `medium`, `large` and `extra_large`"
                    ))
                })?);
            }
            other => {
                return Err(unsupported(format!(
                    "{context}: property {other:?} is not supported by this preview"
                )));
            }
        }
    }

    let kind = kind.ok_or_else(|| schema(format!("{context} has no `type`")))?;
    let unexpected = |property: &str, belongs_to: &str| -> PackUiError {
        unsupported(format!(
            "{context}: property `{property}` is not supported on a `{}`; it belongs to a {belongs_to}",
            kind.name()
        ))
    };
    match kind {
        ElementKind::Panel => {
            if texture.is_some() {
                return Err(unexpected("texture", "image"));
            }
            if text_value.is_some() || localize.is_some() {
                return Err(unexpected("text", "label"));
            }
            if color.is_some() {
                return Err(unexpected("color", "label"));
            }
            if font_size.is_some() {
                return Err(unexpected("font_size", "label"));
            }
        }
        ElementKind::Image => {
            if texture.is_none() {
                return Err(schema(format!("{context}: an `image` needs a `texture`")));
            }
            if text_value.is_some() || localize.is_some() {
                return Err(unexpected("text", "label"));
            }
            if color.is_some() {
                return Err(unexpected("color", "label"));
            }
            if font_size.is_some() {
                return Err(unexpected("font_size", "label"));
            }
            if size.is_none() {
                return Err(schema(format!(
                    "{context}: an `image` needs an explicit `size`"
                )));
            }
        }
        ElementKind::Label => {
            if texture.is_some() {
                return Err(unexpected("texture", "image"));
            }
            let Some(raw) = text_value.as_deref() else {
                return Err(schema(format!("{context}: a `label` needs a `text`")));
            };
            if size.is_none() {
                return Err(schema(format!(
                    "{context}: a `label` needs an explicit `size`"
                )));
            }
            label_text = Some(parse_text(&context, raw, !localize.unwrap_or(true))?);
        }
    }

    Ok(Element {
        name: name.to_owned(),
        kind,
        size,
        offset,
        anchor_from,
        anchor_to,
        layer,
        texture,
        text: if kind == ElementKind::Label {
            label_text
        } else {
            None
        },
        color,
        font_size,
        children,
    })
}

fn parse_text(context: &str, raw: &str, literal: bool) -> Result<ElementText, PackUiError> {
    if raw.len() > MAX_TEXT_BYTES {
        return Err(PackUiError::TooLarge {
            context: format!("{context}: `text`"),
            limit: MAX_TEXT_BYTES,
        });
    }
    if raw.chars().any(char::is_control) {
        return Err(schema(format!(
            "{context}: `text` must not contain control characters"
        )));
    }
    if literal {
        return Ok(ElementText {
            value: raw.to_owned(),
            literal: true,
        });
    }
    let looks_like_a_key = !raw.is_empty()
        && raw.len() <= crate::pack_localization::MAX_KEY_BYTES
        && raw.bytes().all(|byte| (0x21..=0x7e).contains(&byte));
    if !looks_like_a_key {
        return Err(PackUiError::NotAKey {
            element: context.to_owned(),
            text: raw.to_owned(),
        });
    }
    Ok(ElementText {
        value: raw.to_owned(),
        literal: false,
    })
}

fn parse_controls(
    value: &Value,
    context: &str,
    depth: usize,
    count: &mut usize,
) -> Result<Vec<Element>, PackUiError> {
    let Value::Array(items) = value else {
        return Err(schema(format!(
            "{context}: `controls` must be an array, got {}",
            json_kind(value)
        )));
    };
    if items.len() > MAX_CHILDREN {
        return Err(PackUiError::TooLarge {
            context: format!("{context}: `controls`"),
            limit: MAX_CHILDREN,
        });
    }
    let mut children = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let index_context = format!("{context}: controls[{index}]");
        let object = expect_object(item, &index_context)?;
        if object.len() != 1 {
            return Err(schema(format!(
                "{index_context} must hold exactly one control, found {}",
                object.len()
            )));
        }
        let (name, body) = object
            .iter()
            .next()
            .expect("an object with one entry has a first entry");
        children.push(parse_element(name, body, depth + 1, count)?);
    }
    Ok(children)
}

fn validate_name(name: &str, context: &str) -> Result<(), PackUiError> {
    if name.is_empty() || name.len() > MAX_NAME_BYTES {
        return Err(schema(format!(
            "{context} must be a control name of 1..={MAX_NAME_BYTES} UTF-8 bytes"
        )));
    }
    if !name.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) {
        return Err(schema(format!(
            "{context} must be printable non-space ASCII"
        )));
    }
    if name.starts_with('@') {
        return Err(unsupported(format!(
            "{context} refers to another element; `@` inheritance is not supported"
        )));
    }
    Ok(())
}

fn parse_size(value: &Value, context: &str) -> Result<[Dimension; 2], PackUiError> {
    let items = expect_pair(value, &format!("{context}: `size`"))?;
    Ok([
        parse_dimension(items[0], &format!("{context}: `size` width"))?,
        parse_dimension(items[1], &format!("{context}: `size` height"))?,
    ])
}

fn parse_dimension(value: &Value, context: &str) -> Result<Dimension, PackUiError> {
    match value {
        Value::Number(number) => {
            let pixels = number.as_i64().ok_or_else(|| {
                schema(format!(
                    "{context} must be an integer number of pixels, got {number}"
                ))
            })?;
            if !(0..=i64::from(MAX_PIXELS)).contains(&pixels) {
                return Err(schema(format!(
                    "{context} {pixels} is outside 0..={MAX_PIXELS} pixels"
                )));
            }
            Ok(Dimension::Pixels(pixels as u32))
        }
        Value::String(text) => {
            let Some(digits) = text.strip_suffix('%') else {
                return Err(unsupported(format!(
                    "{context} {text:?} is not a pixel count or a percentage; other size units are not supported"
                )));
            };
            let percent: u32 = digits.parse().map_err(|_| {
                schema(format!(
                    "{context} {text:?} is not a whole percentage such as \"50%\""
                ))
            })?;
            if percent > MAX_PERCENT {
                return Err(schema(format!(
                    "{context} {text:?} is outside 0%..={MAX_PERCENT}%"
                )));
            }
            Ok(Dimension::Percent(percent))
        }
        other => Err(schema(format!(
            "{context} must be a pixel count or a percentage string, got {}",
            json_kind(other)
        ))),
    }
}

fn parse_offset(value: &Value, context: &str) -> Result<[i32; 2], PackUiError> {
    let items = expect_pair(value, &format!("{context}: `offset`"))?;
    let mut offset = [0; 2];
    for (axis, item) in items.iter().enumerate() {
        let axis_context = format!("{context}: `offset` [{axis}]");
        let number = expect_integer(item, &axis_context)?;
        if !(-i64::from(MAX_OFFSET)..=i64::from(MAX_OFFSET)).contains(&number) {
            return Err(schema(format!(
                "{axis_context} {number} is outside -{MAX_OFFSET}..={MAX_OFFSET}"
            )));
        }
        offset[axis] = number as i32;
    }
    Ok(offset)
}

fn parse_anchor(value: &Value, context: &str) -> Result<Anchor, PackUiError> {
    let text = expect_string(value, context)?;
    Anchor::parse(text).ok_or_else(|| {
        unsupported(format!(
            "{context} {text:?} is not one of the nine anchors this preview supports"
        ))
    })
}

fn parse_layer(value: &Value, context: &str) -> Result<i32, PackUiError> {
    let context = format!("{context}: `layer`");
    let layer = expect_integer(value, &context)?;
    if !(i64::from(MIN_LAYER)..=i64::from(MAX_LAYER)).contains(&layer) {
        return Err(schema(format!(
            "{context} {layer} is outside {MIN_LAYER}..={MAX_LAYER}"
        )));
    }
    Ok(layer as i32)
}

fn parse_color(value: &Value, context: &str) -> Result<Rgb, PackUiError> {
    let items = expect_exact(value, &format!("{context}: `color`"), 3)?;
    let mut channels = [0u8; 3];
    let mut components = Vec::with_capacity(3);
    for (index, item) in items.iter().enumerate() {
        let channel_context = format!("{context}: `color` [{index}]");
        let Value::Number(number) = item else {
            return Err(schema(format!(
                "{channel_context} must be a number, got {}",
                json_kind(item)
            )));
        };
        let component = number
            .as_f64()
            .ok_or_else(|| schema(format!("{channel_context} must be a finite number")))?;
        if !(0.0..=1.0).contains(&component) {
            return Err(schema(format!(
                "{channel_context} {component} is outside 0.0..=1.0"
            )));
        }
        components.push(component);
    }
    for (index, component) in components.iter().enumerate() {
        channels[index] = (component * 255.0).round() as u8;
    }
    Ok(Rgb(channels[0], channels[1], channels[2]))
}

fn parse_texture_reference(value: &Value, context: &str) -> Result<String, PackUiError> {
    let text = expect_string(value, &format!("{context}: `texture`"))?;
    let context = format!("{context}: `texture`");
    let path = pack_texture::parse_texture_path(text.to_owned(), &context)?;
    let normalized = path.as_str();
    let Some(rest) = normalized.strip_prefix(TEXTURE_PATH_PREFIX) else {
        return Err(unsupported(format!(
            "{context} {normalized:?} must be under `{TEXTURE_PATH_PREFIX}`; other texture roots are outside this preview"
        )));
    };
    if rest.is_empty() {
        return Err(schema(format!("{context} {normalized:?} names no file")));
    }
    Ok(normalized.to_owned())
}

fn expect_object<'a>(
    value: &'a Value,
    context: &str,
) -> Result<&'a Map<String, Value>, PackUiError> {
    match value {
        Value::Object(object) => Ok(object),
        other => Err(schema(format!(
            "{context} must be a JSON object, got {}",
            json_kind(other)
        ))),
    }
}

fn expect_string<'a>(value: &'a Value, context: &str) -> Result<&'a str, PackUiError> {
    match value {
        Value::String(text) => Ok(text),
        other => Err(schema(format!(
            "{context} must be a string, got {}",
            json_kind(other)
        ))),
    }
}

fn expect_pair<'a>(value: &'a Value, context: &str) -> Result<[&'a Value; 2], PackUiError> {
    let items = expect_exact(value, context, 2)?;
    Ok([&items[0], &items[1]])
}

fn expect_exact<'a>(
    value: &'a Value,
    context: &str,
    expected: usize,
) -> Result<&'a [Value], PackUiError> {
    let Value::Array(items) = value else {
        return Err(schema(format!(
            "{context} must be an array of {expected} values, got {}",
            json_kind(value)
        )));
    };
    if items.len() != expected {
        return Err(schema(format!(
            "{context} must hold exactly {expected} values, found {}",
            items.len()
        )));
    }
    Ok(items)
}

fn expect_integer(value: &Value, context: &str) -> Result<i64, PackUiError> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .ok_or_else(|| schema(format!("{context} must be an integer, got {number}"))),
        other => Err(schema(format!(
            "{context} must be an integer, got {}",
            json_kind(other)
        ))),
    }
}

fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// Parse one bounded JSON document, rejecting duplicate object keys.
fn parse_json(file: &str, bytes: &[u8], limit: usize) -> Result<Value, PackUiError> {
    if bytes.len() > limit {
        return Err(PackUiError::TooLarge {
            context: file.to_owned(),
            limit,
        });
    }
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(bytes);
    serde_json::from_slice::<StrictValue>(bytes)
        .map(|value| value.0)
        .map_err(|source| PackUiError::Json {
            file: file.to_owned(),
            source,
        })
}

/// A JSON value that rejects duplicate object keys.
///
/// `serde_json::Value` keeps the last of two equal keys, which would let a
/// screen file set a property twice and have one value silently win.
struct StrictValue(Value);

impl<'de> Deserialize<'de> for StrictValue {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(StrictVisitor).map(StrictValue)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value with unique object keys")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(Value::from(value))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(Value::from(value))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
        Ok(Number::from_f64(value).map_or(Value::Null, Value::Number))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Value, E> {
        Ok(Value::String(value.to_owned()))
    }

    fn visit_string<E>(self, value: String) -> Result<Value, E> {
        Ok(Value::String(value))
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_none<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = sequence.next_element::<StrictValue>()? {
            items.push(item.0);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut object = Map::new();
        while let Some((key, value)) = map.next_entry::<String, StrictValue>()? {
            if object.contains_key(&key) {
                return Err(de::Error::custom(format!("duplicate object key {key:?}")));
            }
            object.insert(key, value.0);
        }
        Ok(Value::Object(object))
    }
}

/// Lay one parsed screen out on a canvas.
fn layout_screen(
    screen: &Screen,
    strings: &LanguageFile,
    width: u32,
    height: u32,
) -> Result<Vec<Placed>, PackUiError> {
    validate_canvas(width, height)?;
    let mut placed = Vec::new();
    place(
        &screen.root,
        Rect::new(0.0, 0.0, width as f32, height as f32),
        strings,
        &mut placed,
    )?;
    placed.sort_by_key(|element| element.layer);
    let work = paint_work(&placed, width, height);
    if work > MAX_PAINT_WORK_PIXELS {
        return Err(PackUiError::PaintWorkTooLarge {
            pixels: work,
            limit: MAX_PAINT_WORK_PIXELS,
        });
    }
    Ok(placed)
}

/// Deterministic upper bound on the destination pixels `placed` writes.
///
/// An image costs its clipped destination rectangle, exactly the cells
/// [`blit`] writes, so a layer dragged off-canvas is free. A label costs its
/// ink box, an upper bound on the glyph cells [`paint::draw_text`] fills and
/// the full length of its text scan, not its (possibly much larger) rectangle.
fn paint_work(placed: &[Placed], width: u32, height: u32) -> u64 {
    let mut total = 0u64;
    for element in placed {
        let cost = match &element.content {
            Content::None => 0,
            Content::Image { .. } => clipped_area(element.rect, width, height),
            Content::Label {
                text, glyph_scale, ..
            } => u64::from(paint::font::text_width(text, *glyph_scale))
                .saturating_mul(u64::from(paint::font::text_height(*glyph_scale))),
        };
        total = total.saturating_add(cost);
    }
    total
}

/// Pixels of `rect` that land on a `width` x `height` canvas.
///
/// Mirrors [`blit`]'s rounding exactly, so the preflight charge is the work the
/// blit would really do; a non-finite edge contributes no pixels.
fn clipped_area(rect: Rect, width: u32, height: u32) -> u64 {
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return 0;
    }
    let snap = |value: f32, limit: u32| -> u32 {
        if value.is_finite() {
            value.round().clamp(0.0, limit as f32) as u32
        } else {
            0
        }
    };
    let left = snap(rect.x, width);
    let top = snap(rect.y, height);
    let right = snap(rect.right(), width);
    let bottom = snap(rect.bottom(), height);
    let columns = u64::from(right.saturating_sub(left));
    let rows = u64::from(bottom.saturating_sub(top));
    columns.saturating_mul(rows)
}

/// Place one element and its children, in document order.
fn place(
    element: &Element,
    parent: Rect,
    strings: &LanguageFile,
    placed: &mut Vec<Placed>,
) -> Result<(), PackUiError> {
    let width = element
        .size
        .map_or(parent.width, |size| size[0].resolve(parent.width));
    let height = element
        .size
        .map_or(parent.height, |size| size[1].resolve(parent.height));
    let (from_x, from_y) = element.anchor_from.factors();
    let (to_x, to_y) = element.anchor_to.factors();
    let rect = Rect::new(
        parent.x + parent.width * from_x - width * to_x + element.offset[0] as f32,
        parent.y + parent.height * from_y - height * to_y + element.offset[1] as f32,
        width,
        height,
    );
    let content = content(element, rect, strings)?;
    placed.push(Placed {
        name: element.name.clone(),
        kind: element.kind,
        rect,
        layer: element.layer,
        content,
    });
    for child in &element.children {
        place(child, rect, strings, placed)?;
    }
    Ok(())
}

fn content(element: &Element, rect: Rect, strings: &LanguageFile) -> Result<Content, PackUiError> {
    match element.kind {
        ElementKind::Panel => Ok(Content::None),
        ElementKind::Image => Ok(Content::Image {
            texture: element
                .texture
                .clone()
                .expect("a parsed image carries a texture"),
        }),
        ElementKind::Label => {
            let raw = element
                .text
                .as_ref()
                .expect("a parsed label carries a text");
            let text = if raw.literal {
                raw.value.clone()
            } else {
                strings
                    .get(&raw.value)
                    .ok_or_else(|| PackUiError::MissingString {
                        element: format!("element {:?}", element.name),
                        key: raw.value.clone(),
                    })?
                    .to_owned()
            };
            let glyph_scale = element.font_size.unwrap_or(FontSize::DEFAULT).glyph_scale();
            let ink_width = paint::font::text_width(&text, glyph_scale);
            let ink_height = paint::font::text_height(glyph_scale);
            if ink_width as f32 > rect.width || ink_height as f32 > rect.height {
                return Err(PackUiError::TextOverflow {
                    element: format!("element {:?}", element.name),
                    text,
                    ink_width,
                    ink_height,
                    width: rect.width,
                    height: rect.height,
                });
            }
            Ok(Content::Label {
                text,
                ink: element.color.unwrap_or(paint::LABEL_INK),
                glyph_scale,
            })
        }
    }
}

/// Nearest-neighbour blit of one RGBA source into `rect`, source-over.
fn blit(canvas: &mut Image, rect: Rect, width: u32, height: u32, rgba: &[u8]) {
    if width == 0 || height == 0 || rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    let snap = |value: f32, limit: u32| -> u32 {
        if value.is_finite() {
            value.round().clamp(0.0, limit as f32) as u32
        } else {
            0
        }
    };
    let left = snap(rect.x, canvas.width);
    let top = snap(rect.y, canvas.height);
    let right = snap(rect.right(), canvas.width);
    let bottom = snap(rect.bottom(), canvas.height);
    for y in top..bottom {
        let v = ((y as f32 - rect.y) * height as f32 / rect.height).floor();
        let v = (v.max(0.0) as u32).min(height - 1);
        for x in left..right {
            let u = ((x as f32 - rect.x) * width as f32 / rect.width).floor();
            let u = (u.max(0.0) as u32).min(width - 1);
            let offset = ((v as usize * width as usize) + u as usize) * 4;
            let Some(source) = rgba.get(offset..offset + 4) else {
                continue;
            };
            let source = [source[0], source[1], source[2], source[3]];
            canvas.put(x, y, over(source, canvas.pixel(x, y)));
        }
    }
}

/// Straight-alpha source-over of one texture pixel onto an opaque colour.
///
/// Rounds to nearest, so a fully transparent pixel reproduces the background
/// exactly and a fully opaque one reproduces the source exactly.
fn over(source: [u8; 4], background: Rgb) -> Rgb {
    let alpha = u32::from(source[3]);
    let inverse = 255 - alpha;
    let mix = |channel: u8, under: u8| -> u8 {
        ((u32::from(channel) * alpha + u32::from(under) * inverse + 127) / 255) as u8
    };
    Rgb(
        mix(source[0], background.0),
        mix(source[1], background.1),
        mix(source[2], background.2),
    )
}
#[cfg(test)]
mod tests {
    use super::*;

    use std::path::PathBuf;

    const FIXTURE_SCREEN: &str = "ui/lithicraft_screen.json";

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
    }

    fn fixture_bytes(relative: &str) -> Vec<u8> {
        fs::read(repo_root().join("fixtures/pack-ui").join(relative))
            .unwrap_or_else(|error| panic!("read fixture {relative}: {error}"))
    }

    /// A screen with the given `main` body and a namespace.
    fn screen(body: &str) -> String {
        format!(r#"{{ "namespace": "test", "main": {body} }}"#)
    }

    /// Parse `body` as a screen and lay it out, with `lang` as `en_US.lang`.
    fn lay_out(
        body: &str,
        lang: &str,
        width: u32,
        height: u32,
    ) -> Result<Vec<Placed>, PackUiError> {
        let screen = parse_screen("ui/test.json", screen(body).as_bytes())?;
        let strings = LanguageFile::from_lang_bytes(Locale::en_us(), lang.as_bytes())?;
        layout_screen(&screen, &strings, width, height)
    }

    fn parse_error(body: &str) -> PackUiError {
        parse_screen("ui/test.json", screen(body).as_bytes()).expect_err("the screen is rejected")
    }

    fn rect_of(placed: &[Placed], name: &str) -> Rect {
        placed
            .iter()
            .find(|element| element.name == name)
            .unwrap_or_else(|| panic!("element {name:?} is placed"))
            .rect
    }

    fn content_of<'a>(placed: &'a [Placed], name: &str) -> &'a Content {
        &placed
            .iter()
            .find(|element| element.name == name)
            .unwrap_or_else(|| panic!("element {name:?} is placed"))
            .content
    }

    #[test]
    fn the_fixture_screen_parses_into_the_expected_tree() {
        let bytes = fixture_bytes(FIXTURE_SCREEN);
        let screen = parse_screen(FIXTURE_SCREEN, &bytes).expect("the fixture screen parses");
        assert_eq!(screen.namespace, "lithicraft");
        assert_eq!(screen.elements, 5, "root plus four controls");
        assert_eq!(
            screen.textures,
            [
                "textures/ui/pack_fixture_backdrop.png",
                "textures/ui/pack_fixture_badge.png"
            ],
            "both textures are found, once each, normalized and in document order"
        );
        assert_eq!(screen.root.name, SCREEN_ELEMENT);
        assert_eq!(screen.root.kind, ElementKind::Panel);
        assert_eq!(
            screen.root.size,
            Some([Dimension::Percent(100), Dimension::Percent(100)])
        );
        let names: Vec<&str> = screen
            .root
            .children
            .iter()
            .map(|child| child.name.as_str())
            .collect();
        assert_eq!(names, ["backdrop", "badge", "title", "subtitle"]);
    }

    #[test]
    fn the_fixture_screen_lays_out_at_the_documented_rectangles() {
        let bytes = fixture_bytes(FIXTURE_SCREEN);
        let screen = parse_screen(FIXTURE_SCREEN, &bytes).expect("the fixture screen parses");
        let strings =
            LanguageFile::from_lang_bytes(Locale::en_us(), &fixture_bytes("texts/en_US.lang"))
                .expect("the fixture lang parses");
        let placed = layout_screen(&screen, &strings, 960, 540).expect("the fixture lays out");
        assert_eq!(rect_of(&placed, "main"), Rect::new(0.0, 0.0, 960.0, 540.0));
        assert_eq!(
            rect_of(&placed, "backdrop"),
            Rect::new(0.0, 0.0, 960.0, 540.0)
        );
        assert_eq!(
            rect_of(&placed, "badge"),
            Rect::new(456.0, 24.0, 48.0, 48.0)
        );
        assert_eq!(
            rect_of(&placed, "title"),
            Rect::new(240.0, 88.0, 480.0, 28.0)
        );
        assert_eq!(
            rect_of(&placed, "subtitle"),
            Rect::new(16.0, 508.0, 480.0, 16.0)
        );
        assert_eq!(
            content_of(&placed, "title"),
            &Content::Label {
                text: "Lithicraft Pack UI".to_owned(),
                ink: Rgb(237, 242, 250),
                glyph_scale: 4,
            }
        );
    }

    #[test]
    fn every_anchor_places_a_fixed_box_on_its_parent_point() {
        for anchor in Anchor::ALL {
            let body = format!(
                r#"{{ "type": "image", "size": [20, 10], "texture": "textures/ui/p", "anchor_from": "{}", "anchor_to": "{}" }}"#,
                anchor.name(),
                anchor.name()
            );
            let placed = lay_out(&body, "", 100, 100).expect("the image lays out");
            let rect = rect_of(&placed, SCREEN_ELEMENT);
            let (fx, fy) = anchor.factors();
            assert_eq!(
                (rect.x, rect.y),
                (80.0 * fx, 90.0 * fy),
                "anchor {}",
                anchor.name()
            );
        }
    }

    #[test]
    fn mixed_anchors_use_the_from_edge_and_the_to_edge() {
        // An element anchored top_left but aligned to bottom_right hangs its
        // own bottom-right corner on the parent's top-left corner.
        let body = r#"{ "type": "image", "size": [8, 4], "texture": "textures/ui/probe",
            "anchor_from": "top_left", "anchor_to": "bottom_right" }"#;
        let placed = lay_out(body, "", 100, 100).expect("the image lays out");
        let rect = rect_of(&placed, SCREEN_ELEMENT);
        assert_eq!((rect.x, rect.y), (-8.0, -4.0));
    }

    #[test]
    fn offsets_are_measured_from_the_anchored_position() {
        let body = r#"{ "type": "image", "size": [10, 8], "texture": "textures/ui/p",
            "anchor_from": "center", "anchor_to": "center", "offset": [-5, 7] }"#;
        let placed = lay_out(body, "", 200, 100).expect("the image lays out");
        let rect = rect_of(&placed, SCREEN_ELEMENT);
        // 200/2 - 10/2 - 5 across, 100/2 - 8/2 + 7 down.
        assert_eq!((rect.x, rect.y), (90.0, 53.0));
    }

    #[test]
    fn percent_sizes_resolve_against_the_parent() {
        let body = r#"{ "type": "panel", "size": ["50%", "50%"], "controls": [
            { "inner": { "type": "panel", "size": ["50%", "25%"],
                "anchor_from": "bottom_right", "anchor_to": "bottom_right" } } ] }"#;
        let placed = lay_out(body, "", 200, 200).expect("the panels lay out");
        assert_eq!(
            rect_of(&placed, SCREEN_ELEMENT),
            Rect::new(0.0, 0.0, 100.0, 100.0)
        );
        assert_eq!(rect_of(&placed, "inner"), Rect::new(50.0, 75.0, 50.0, 25.0));
    }

    #[test]
    fn a_panel_without_a_size_fills_its_parent() {
        let body = r#"{ "type": "panel", "size": [40, 30], "controls": [
            { "inner": { "type": "panel" } } ] }"#;
        let placed = lay_out(body, "", 100, 100).expect("the panels lay out");
        assert_eq!(rect_of(&placed, "inner"), Rect::new(0.0, 0.0, 40.0, 30.0));
    }

    #[test]
    fn layers_sort_the_flattened_tree_and_ties_keep_document_order() {
        let body = r#"{ "type": "panel", "controls": [
            { "a": { "type": "panel", "layer": 2 } },
            { "b": { "type": "image", "size": [1, 1], "texture": "textures/ui/p", "layer": -1 } },
            { "c": { "type": "image", "size": [1, 1], "texture": "textures/ui/p" } },
            { "d": { "type": "image", "size": [1, 1], "texture": "textures/ui/p" } } ] }"#;
        let placed = lay_out(body, "", 100, 100).expect("the screen lays out");
        let names: Vec<&str> = placed.iter().map(|element| element.name.as_str()).collect();
        // `b` is the only negative layer, so it paints first; the root and the
        // three zero-layer controls keep document order behind it.
        assert_eq!(names, ["b", SCREEN_ELEMENT, "c", "d", "a"]);
    }

    #[test]
    fn label_text_is_a_key_by_default_and_literal_only_when_marked() {
        let placed = lay_out(
            r#"{ "type": "label", "size": [400, 24], "text": "probe.hello" }"#,
            "probe.hello=HELLO THERE\n",
            400,
            100,
        )
        .expect("the key resolves");
        assert_eq!(
            placed[0].content,
            Content::Label {
                text: "HELLO THERE".to_owned(),
                ink: paint::LABEL_INK,
                glyph_scale: FontSize::DEFAULT.glyph_scale(),
            }
        );

        let placed = lay_out(
            r#"{ "type": "label", "size": [400, 24], "text": "Hello there", "localize": false }"#,
            "",
            400,
            100,
        )
        .expect("literal text is accepted");
        assert!(matches!(&placed[0].content, Content::Label { text, .. } if text == "Hello there"));
    }

    #[test]
    fn a_sentence_without_localize_is_rejected_as_a_key() {
        let error = lay_out(
            r#"{ "type": "label", "size": [400, 20], "text": "Hello there" }"#,
            "",
            400,
            100,
        )
        .expect_err("a sentence is not a key");
        assert!(matches!(error, PackUiError::NotAKey { .. }), "{error}");
        assert!(error.to_string().contains("localize"), "{error}");
    }

    #[test]
    fn a_missing_language_key_names_the_element_and_the_key() {
        let error = lay_out(
            r#"{ "type": "label", "size": [400, 20], "text": "probe.absent" }"#,
            "other=value\n",
            400,
            100,
        )
        .expect_err("the key is undefined");
        assert!(
            matches!(error, PackUiError::MissingString { .. }),
            "{error}"
        );
        assert!(error.to_string().contains("probe.absent"), "{error}");
    }

    #[test]
    fn a_label_that_does_not_fit_its_rectangle_is_an_error() {
        let error = lay_out(
            r#"{ "type": "label", "size": [40, 28], "text": "probe.long", "font_size": "large" }"#,
            "probe.long=LITHICRAFT PACK UI\n",
            400,
            100,
        )
        .expect_err("the text is wider than its rectangle");
        assert!(matches!(error, PackUiError::TextOverflow { .. }), "{error}");
        assert!(error.to_string().contains("does not fit"), "{error}");

        let error = lay_out(
            r#"{ "type": "label", "size": [480, 20], "text": "probe.long", "font_size": "large" }"#,
            "probe.long=LITHICRAFT PACK UI\n",
            960,
            100,
        )
        .expect_err("the text is taller than its rectangle");
        assert!(matches!(error, PackUiError::TextOverflow { .. }), "{error}");
    }

    #[test]
    fn a_label_exactly_as_wide_and_tall_as_its_rectangle_fits() {
        // 18 glyphs at scale 4 is 428x28 px.
        let placed = lay_out(
            r#"{ "type": "label", "size": [428, 28], "text": "probe.long", "font_size": "large" }"#,
            "probe.long=LITHICRAFT PACK UI\n",
            960,
            100,
        )
        .expect("an exact fit is not an overflow");
        assert!(matches!(
            &placed[0].content,
            Content::Label { glyph_scale: 4, .. }
        ));
    }

    #[test]
    fn unknown_properties_types_and_font_sizes_are_named() {
        let error = parse_error(r#"{ "type": "panel", "alpha": 0.5 }"#);
        assert!(matches!(error, PackUiError::Unsupported(_)), "{error}");
        assert!(error.to_string().contains("alpha"), "{error}");

        let error = parse_error(r#"{ "type": "button" }"#);
        assert!(error.to_string().contains("button"), "{error}");

        let error = parse_error(r#"{ "type": "panel", "bindings": [] }"#);
        assert!(error.to_string().contains("bindings"), "{error}");

        let error = parse_error(
            r#"{ "type": "label", "size": [400, 20], "text": "k", "font_size": "huge" }"#,
        );
        assert!(error.to_string().contains("huge"), "{error}");

        let error = parse_error(r#"{ "type": "@common.button" }"#);
        assert!(error.to_string().contains("inheritance"), "{error}");

        let error = parse_error(r#"{ "type": "panel", "controls": [ { "@common.button": {} } ] }"#);
        assert!(error.to_string().contains("inheritance"), "{error}");
    }

    #[test]
    fn label_only_and_image_only_properties_are_rejected_elsewhere() {
        for (body, property) in [
            (r#"{ "type": "panel", "text": "k" }"#, "text"),
            (r#"{ "type": "panel", "color": [1, 1, 1] }"#, "color"),
            (
                r#"{ "type": "panel", "texture": "textures/ui/p" }"#,
                "texture",
            ),
            (
                r#"{ "type": "image", "size": [8, 8], "texture": "textures/ui/p", "font_size": "large" }"#,
                "font_size",
            ),
            (r#"{ "type": "image", "size": [8, 8] }"#, "texture"),
            (
                r#"{ "type": "label", "size": [80, 20], "text": "k", "texture": "textures/ui/p" }"#,
                "texture",
            ),
            (r#"{ "type": "label", "text": "k" }"#, "size"),
        ] {
            let error = parse_error(body);
            assert!(
                error.to_string().contains(property),
                "{body}: {error} is missing {property:?}"
            );
        }
    }

    #[test]
    fn sizes_offsets_layers_and_colours_are_bounded() {
        let oversized = parse_error(r#"{ "type": "panel", "size": [4097, 10] }"#);
        assert!(oversized.to_string().contains("4097"), "{oversized}");

        let negative = parse_error(r#"{ "type": "panel", "size": [-1, 10] }"#);
        assert!(negative.to_string().contains("-1"), "{negative}");

        let percent = parse_error(r#"{ "type": "panel", "size": ["1001%", "10%"] }"#);
        assert!(percent.to_string().contains("1001%"), "{percent}");

        let unit = parse_error(r#"{ "type": "panel", "size": ["100%sm + 30px", 10] }"#);
        assert!(unit.to_string().contains("not supported"), "{unit}");

        let offset = parse_error(r#"{ "type": "panel", "offset": [0, 4097] }"#);
        assert!(offset.to_string().contains("4097"), "{offset}");

        let layer = parse_error(r#"{ "type": "panel", "layer": 101 }"#);
        assert!(layer.to_string().contains("101"), "{layer}");

        let colour = parse_error(
            r#"{ "type": "label", "size": [80, 20], "text": "k", "color": [1.1, 0, 0] }"#,
        );
        assert!(colour.to_string().contains("1.1"), "{colour}");

        let short =
            parse_error(r#"{ "type": "label", "size": [80, 20], "text": "k", "color": [1, 0] }"#);
        assert!(short.to_string().contains("exactly 3"), "{short}");
    }

    #[test]
    fn colours_round_to_eight_bit_channels() {
        let placed = lay_out(
            r#"{ "type": "label", "size": [80, 24], "text": "k", "color": [0.93, 0.95, 0.98] }"#,
            "k=K\n",
            100,
            100,
        )
        .expect("the label lays out");
        assert!(matches!(
            &placed[0].content,
            Content::Label { ink, .. } if *ink == Rgb(237, 242, 250)
        ));
    }

    #[test]
    fn textures_must_be_pngs_under_textures_ui() {
        for (texture, expected) in [
            ("textures/items/probe", "textures/ui/"),
            ("textures/ui/probe.jpg", "non-PNG"),
            ("textures/ui/../items/probe", "`..` component"),
            ("/textures/ui/probe", "relative"),
        ] {
            let body = format!(r#"{{ "type": "image", "size": [8, 8], "texture": "{texture}" }}"#);
            let error = parse_error(&body);
            assert!(
                error.to_string().contains(expected),
                "{texture}: {error} is missing {expected:?}"
            );
        }

        // The extension is added when a pack omits it, as real packs do.
        let screen = parse_screen(
            "ui/test.json",
            screen(r#"{ "type": "image", "size": [8, 8], "texture": "textures/ui/probe" }"#)
                .as_bytes(),
        )
        .expect("an extensionless path is accepted");
        assert_eq!(screen.textures, ["textures/ui/probe.png"]);
    }

    #[test]
    fn a_screen_needs_a_namespace_and_a_main_element() {
        let error = parse_screen("ui/test.json", br#"{ "main": { "type": "panel" } }"#)
            .expect_err("no namespace");
        assert!(error.to_string().contains("namespace"), "{error}");

        let error =
            parse_screen("ui/test.json", br#"{ "namespace": "test" }"#).expect_err("no main");
        assert!(error.to_string().contains("main"), "{error}");

        let error = parse_screen(
            "ui/test.json",
            br#"{ "namespace": "test", "main": { "type": "panel" }, "extra": 1 }"#,
        )
        .expect_err("an unknown top-level key");
        assert!(error.to_string().contains("extra"), "{error}");
    }

    #[test]
    fn duplicate_object_keys_are_rejected_rather_than_last_one_winning() {
        let error = parse_screen(
            "ui/test.json",
            br#"{ "namespace": "test", "main": { "type": "panel", "layer": 1, "layer": 2 } }"#,
        )
        .expect_err("a repeated key is an error");
        assert!(matches!(error, PackUiError::Json { .. }), "{error}");
        assert!(error.to_string().contains("duplicate"), "{error}");
    }

    #[test]
    fn controls_need_one_key_each_and_are_bounded() {
        let error = parse_error(
            r#"{ "type": "panel", "controls": [ { "a": { "type": "panel" }, "b": { "type": "panel" } } ] }"#,
        );
        assert!(error.to_string().contains("exactly one control"), "{error}");

        let controls: Vec<String> = (0..MAX_CHILDREN + 1)
            .map(|index| format!(r#"{{ "c{index}": {{ "type": "panel" }} }}"#))
            .collect();
        let error = parse_error(&format!(
            r#"{{ "type": "panel", "controls": [ {} ] }}"#,
            controls.join(", ")
        ));
        assert!(matches!(error, PackUiError::TooLarge { .. }), "{error}");
        assert!(error.to_string().contains("controls"), "{error}");
    }

    #[test]
    fn the_element_count_and_depth_are_bounded() {
        // One root, sixteen children, and three panels under each child is 65.
        let child = r#"{ "type": "panel", "controls": [
            { "a": { "type": "panel" } },
            { "b": { "type": "panel" } },
            { "c": { "type": "panel" } } ] }"#;
        let controls: Vec<String> = (0..MAX_CHILDREN)
            .map(|index| format!(r#"{{ "c{index}": {child} }}"#))
            .collect();
        let error = parse_error(&format!(
            r#"{{ "type": "panel", "controls": [ {} ] }}"#,
            controls.join(", ")
        ));
        assert!(matches!(error, PackUiError::TooLarge { .. }), "{error}");
        assert!(error.to_string().contains("element count"), "{error}");

        fn nested(levels: usize) -> String {
            let mut body = String::from(r#"{ "type": "panel" }"#);
            for _ in 1..levels {
                body = format!(r#"{{ "type": "panel", "controls": [ {{ "child": {body} }} ] }}"#);
            }
            body
        }
        parse_screen("ui/test.json", screen(&nested(MAX_DEPTH)).as_bytes())
            .expect("the deepest permitted level is accepted");
        let error = parse_screen("ui/test.json", screen(&nested(MAX_DEPTH + 1)).as_bytes())
            .expect_err("one level deeper is rejected");
        assert!(error.to_string().contains("level"), "{error}");
    }

    #[test]
    fn ui_defs_must_list_exactly_one_screen_under_ui() {
        let error = parse_ui_defs(br#"{ "ui_defs": ["ui/a.json", "ui/b.json"] }"#)
            .expect_err("two screens");
        assert!(error.to_string().contains("exactly one"), "{error}");

        let error = parse_ui_defs(br#"{ "ui_defs": [] }"#).expect_err("no screens");
        assert!(error.to_string().contains("exactly one"), "{error}");

        let error =
            parse_ui_defs(br#"{ "ui_defs": ["textures/ui/a.json"] }"#).expect_err("outside ui/");
        assert!(error.to_string().contains("`ui/`"), "{error}");

        let error =
            parse_ui_defs(br#"{ "ui_defs": ["ui/a.json.bak"] }"#).expect_err("not a json file");
        assert!(error.to_string().contains(".json"), "{error}");

        let error =
            parse_ui_defs(br#"{ "ui_defs": ["ui/../a.json"] }"#).expect_err("an escape attempt");
        assert!(error.to_string().contains("`..`"), "{error}");

        let error = parse_ui_defs(br#"{ "ui_defs": ["ui/a.json"], "extra": 1 }"#)
            .expect_err("an unknown key");
        assert!(error.to_string().contains("extra"), "{error}");

        assert_eq!(
            parse_ui_defs(br#"{ "ui_defs": ["ui/a.json"] }"#).expect("valid defs"),
            "ui/a.json"
        );
    }

    #[test]
    fn a_blit_composites_alpha_over_what_is_underneath() {
        let mut canvas = Image::new(2, 2);
        canvas.fill_rect(Rect::new(0.0, 0.0, 2.0, 2.0), Rgb(10, 20, 30));
        let rgba = [
            0, 0, 0, 0, /* transparent: the pixel underneath shows */
            200, 100, 50, 255, /* opaque: the source shows exactly */
            200, 100, 50, 128, /* half transparent: mixed */
            255, 255, 255, 255, /* opaque white */
        ];
        blit(&mut canvas, Rect::new(0.0, 0.0, 2.0, 2.0), 2, 2, &rgba);
        assert_eq!(canvas.pixel(0, 0), Rgb(10, 20, 30));
        assert_eq!(canvas.pixel(1, 0), Rgb(200, 100, 50));
        assert_eq!(canvas.pixel(0, 1), Rgb(105, 60, 40));
        assert_eq!(canvas.pixel(1, 1), Rgb(255, 255, 255));
    }

    #[test]
    fn a_blit_scales_by_nearest_neighbour_with_floor_sampling() {
        let mut canvas = Image::new(6, 6);
        canvas.fill_rect(Rect::new(0.0, 0.0, 6.0, 6.0), Rgb(0, 0, 0));
        let rgba = [
            10, 10, 10, 255, 20, 20, 20, 255, 30, 30, 30, 255, 40, 40, 40, 255,
        ];
        blit(&mut canvas, Rect::new(0.0, 0.0, 6.0, 6.0), 2, 2, &rgba);
        // Each source pixel becomes an exact 3x3 block.
        for (x, y, expected) in [
            (0, 0, 10),
            (2, 2, 10),
            (3, 0, 20),
            (5, 2, 20),
            (0, 3, 30),
            (2, 5, 30),
            (3, 3, 40),
            (5, 5, 40),
        ] {
            assert_eq!(canvas.pixel(x, y).0, expected, "pixel ({x}, {y})");
        }
    }

    #[test]
    fn a_blit_is_clipped_to_the_canvas() {
        let mut canvas = Image::new(2, 2);
        canvas.fill_rect(Rect::new(0.0, 0.0, 2.0, 2.0), Rgb(0, 0, 0));
        let rgba = [255, 0, 0, 255];
        // A 4x4 rectangle hanging off the bottom-right corner writes only the
        // one pixel that lands on the canvas.
        blit(&mut canvas, Rect::new(1.0, 1.0, 4.0, 4.0), 1, 1, &rgba);
        assert_eq!(canvas.pixel(1, 1), Rgb(255, 0, 0));
        assert_eq!(canvas.pixel(0, 0), Rgb(0, 0, 0));
    }

    #[test]
    fn a_canvas_of_zero_or_absurd_size_is_rejected() {
        for (width, height) in [(0, 540), (960, 0), (MAX_CANVAS_SIDE + 1, 540)] {
            let error = lay_out(r#"{ "type": "panel" }"#, "", width, height)
                .expect_err("the canvas is rejected");
            assert!(matches!(error, PackUiError::Schema(_)), "{error}");
        }
    }

    #[test]
    fn a_canvas_over_the_pixel_budget_is_rejected_before_allocation() {
        // The preview size and a long thin canvas are both fine.
        validate_canvas(960, 540).expect("the preview canvas is accepted");
        validate_canvas(MAX_CANVAS_SIDE, 1).expect("a one-pixel-tall canvas is accepted");
        let rows = MAX_CANVAS_PIXELS / 4096;
        validate_canvas(4096, rows).expect("exactly at the pixel budget is accepted");
        for (width, height) in [
            (4096, rows + 1),
            (4096, 4096),
            (MAX_CANVAS_SIDE, MAX_CANVAS_SIDE),
        ] {
            let error = validate_canvas(width, height).expect_err("the canvas is too large");
            assert!(
                matches!(error, PackUiError::CanvasTooLarge { .. }),
                "{width}x{height}: {error}"
            );
            assert!(error.to_string().contains("the limit is"), "{error}");
        }
    }

    #[test]
    fn paint_work_is_clipped_to_the_canvas_and_capped_at_an_exact_boundary() {
        fn image(name: &str, size: &str, extra: &str) -> String {
            format!(
                r#"{{ "{name}": {{ "type": "image", "size": {size}, "texture": "textures/ui/probe"{extra} }} }}"#
            )
        }
        fn body(controls: &[String]) -> String {
            format!(
                r#"{{ "type": "panel", "size": ["100%", "100%"], "controls": [ {} ] }}"#,
                controls.join(", ")
            )
        }

        // 4096x2048 is the largest accepted canvas. Two full-canvas images are
        // exactly MAX_PAINT_WORK_PIXELS; one layer hanging entirely off the
        // bottom-right writes nothing and costs nothing.
        let controls = [
            image("a", r#"["100%", "100%"]"#, ""),
            image("b", r#"["100%", "100%"]"#, ""),
            image("off", "[10, 10]", r#", "offset": [4096, 2048]"#),
        ];
        lay_out(&body(&controls), "", 4096, 2048).expect("exactly at the paint budget is accepted");

        // One more visible pixel is one more than the budget.
        let controls = [
            image("a", r#"["100%", "100%"]"#, ""),
            image("b", r#"["100%", "100%"]"#, ""),
            image("off", "[10, 10]", r#", "offset": [4096, 2048]"#),
            image("dot", "[1, 1]", ""),
        ];
        let error = lay_out(&body(&controls), "", 4096, 2048)
            .expect_err("one pixel over the budget is rejected");
        let message = error.to_string();
        match error {
            PackUiError::PaintWorkTooLarge { pixels, limit } => {
                assert_eq!(pixels, MAX_PAINT_WORK_PIXELS + 1);
                assert_eq!(limit, MAX_PAINT_WORK_PIXELS);
            }
            other => panic!("expected PaintWorkTooLarge, got {other:?}"),
        }
        assert!(message.contains("destination pixels"), "{message}");
    }

    #[test]
    fn a_label_costs_its_ink_box_not_its_rectangle() {
        // A full-canvas image on the largest canvas is half the paint budget.
        // Charging the label's whole rectangle would put this layout one pixel
        // over, but `draw_text` only touches the 25x35 ink box, so it is cheap.
        let body = r#"{ "type": "panel", "size": ["100%", "100%"], "controls": [
            { "fill": { "type": "image", "size": ["100%", "100%"], "texture": "textures/ui/probe" } },
            { "text": { "type": "label", "size": ["100%", "100%"], "text": "probe.k", "font_size": "extra_large" } },
            { "dot": { "type": "image", "size": [1, 1], "texture": "textures/ui/probe" } }
        ] }"#;
        lay_out(body, "probe.k=K\n", 4096, 2048)
            .expect("the label's unused rectangle is not charged as paint work");
    }

    #[test]
    fn a_transparent_png_leaves_the_backdrop_visible() {
        // The renderer starts from an opaque backdrop, so a fully transparent
        // pack image can never make the PNG translucent.
        let mut canvas = Image::new(3, 3);
        canvas.fill_rect(Rect::new(0.0, 0.0, 3.0, 3.0), paint::BACKDROP);
        blit(
            &mut canvas,
            Rect::new(0.0, 0.0, 3.0, 3.0),
            1,
            1,
            &[0, 0, 0, 0],
        );
        assert_eq!(canvas.pixel(0, 0), paint::BACKDROP);
    }
}
