//! Offline, directory-backed Bedrock item-texture catalog.
//!
//! This module reads `textures/item_texture.json` from a directory-backed
//! resource pack and resolves an item texture short name to one PNG file
//! inside that same directory. It is deliberately not a pack loader or a
//! client feature: it does not read `manifest.json`, does not open `.mcpack`
//! or zip archives, does not merge packs or resolve override order, does not
//! stitch an atlas, and does not fetch anything over the network. It has no
//! rendering or game-state dependency.
//!
//! # Schema basis
//!
//! The surface below follows Microsoft's official Bedrock creator
//! documentation, "How to Add Custom Items"
//! (<https://learn.microsoft.com/en-us/minecraft/creator/documents/addcustomitems>).
//! That page shows `textures/item_texture.json` as a JSON object with
//! `resource_pack_name` (a string, present in some examples and omitted in
//! another) and `texture_data`, an object whose keys are item texture short
//! names and whose values are objects with a `textures` field. Its examples
//! write `textures` as a single path string, both without an extension
//! (`"textures/items/goo"`) and with one
//! (`"textures/items/custom_chestplate.png"`); a dyeable-item example also
//! uses a `.tga` path.
//!
//! The official page does not show an array form of `textures`, and does not
//! discuss `texture_name`, `padding`, `num_mip_levels`, or `overlay_color`.
//! This module therefore interprets only the documented string form, rejects
//! the array form as unsupported rather than guessing its meaning, and
//! ignores unknown fields (including `overlay_color`) instead of acting on
//! them. No tinting is applied and only PNG images are decoded; `.tga` and
//! other formats are rejected as unsupported.
//!
//! # Supported compatibility surface
//!
//! * A pack is an existing directory containing `textures/item_texture.json`.
//!   That file must be a regular file, not a symlink, at most
//!   [`MAX_ITEM_TEXTURE_BYTES`] bytes, and must resolve inside the pack
//!   directory. The table is UTF-8 JSON; one leading UTF-8 byte-order mark is
//!   stripped before parsing. Malformed JSON, trailing data, and duplicate
//!   occurrences of supported fields or short names are rejected.
//! * `resource_pack_name` is optional. When present it must be a string of at
//!   most [`MAX_RESOURCE_PACK_NAME_BYTES`] UTF-8 bytes with no control
//!   characters. It is metadata only and is not used for lookup.
//! * `texture_data` is required and may be empty. It is an object of at most
//!   [`MAX_TEXTURE_ENTRIES`] entries. Keys (short names) must be 1 to
//!   [`MAX_SHORT_NAME_BYTES`] bytes of printable non-space ASCII and must be
//!   unique; namespaced names such as `demo:goo` are accepted because the
//!   documentation uses them.
//! * Each entry must contain `textures` as a single string. Other entry fields
//!   are ignored. An array, number, boolean, null, or object is rejected.
//! * A `textures` string is a portable relative path of at most
//!   [`MAX_PATH_BYTES`] bytes: no absolute path, drive letter, backslash,
//!   control character, `:` (or other Windows-forbidden character), empty,
//!   `.` or `..` component, trailing space or dot, or Windows-reserved device
//!   name. If it has no extension, `.png` is appended; if it has one, it must
//!   be exactly `png` (lowercase). The path is never resolved while parsing.
//! * Loading one texture reads a regular file that is not a symlink, resolves
//!   inside the pack directory, is at most [`MAX_ENCODED_TEXTURE_BYTES`] bytes,
//!   and decodes to at most [`MAX_TEXTURE_DIMENSION`] pixels per side and
//!   [`MAX_DECODED_TEXTURE_BYTES`] RGBA bytes. The PNG decoder is given a byte
//!   limit as well. Grayscale, grayscale-alpha, RGB, and RGBA PNG images are
//!   normalized to 8-bit RGBA; indexed and 16-bit forms are normalized by the
//!   decoder. Only the first frame of an animated PNG is decoded; animation
//!   timing is not modeled.
//!
//! Every size and count above is a bound of this slice, not a claim about
//! what Minecraft accepts. The path checks are best-effort against a
//! concurrently modified pack; this is not a filesystem sandbox. This reader
//! does not validate that a pack's `manifest.json` exists or is valid, does
//! not verify that short names match any item definition, and does not claim
//! to load general Bedrock packs.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

/// Pack-relative location of the item texture table.
pub const ITEM_TEXTURE_FILE: &str = "textures/item_texture.json";

/// Largest accepted `textures/item_texture.json`, in bytes.
pub const MAX_ITEM_TEXTURE_BYTES: usize = 256 * 1024;

/// Largest accepted number of `texture_data` entries.
pub const MAX_TEXTURE_ENTRIES: usize = 4096;

/// Largest accepted short name length, in UTF-8 bytes.
pub const MAX_SHORT_NAME_BYTES: usize = 128;

/// Largest accepted texture path length, in UTF-8 bytes.
pub const MAX_PATH_BYTES: usize = 512;

/// Largest accepted `resource_pack_name` length, in UTF-8 bytes.
pub const MAX_RESOURCE_PACK_NAME_BYTES: usize = 256;

/// Largest accepted encoded PNG file, in bytes.
pub const MAX_ENCODED_TEXTURE_BYTES: usize = 4 * 1024 * 1024;

/// Largest accepted PNG width or height, in pixels.
pub const MAX_TEXTURE_DIMENSION: u32 = 2048;

/// Largest accepted decoded image, in RGBA8 bytes.
pub const MAX_DECODED_TEXTURE_BYTES: usize =
    MAX_TEXTURE_DIMENSION as usize * MAX_TEXTURE_DIMENSION as usize * 4;

/// A validated, normalized pack-relative texture path.
///
/// The path always names a `.png` file and is never resolved, read, or checked
/// for existence while parsing.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TexturePath(String);

impl TexturePath {
    /// The normalized path, using `/` separators and a lowercase `png`
    /// extension.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TexturePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One `texture_data` entry, resolved to a single PNG path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemTextureEntry {
    texture: TexturePath,
}

impl ItemTextureEntry {
    /// The normalized pack-relative PNG path.
    pub fn texture(&self) -> &TexturePath {
        &self.texture
    }
}

/// A parsed and validated `textures/item_texture.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemTextureTable {
    resource_pack_name: Option<String>,
    entries: BTreeMap<String, ItemTextureEntry>,
}

impl ItemTextureTable {
    /// Parse and validate a table from its raw bytes.
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, TextureError> {
        if bytes.len() > MAX_ITEM_TEXTURE_BYTES {
            return Err(TextureError::TooLarge {
                context: "item texture table".to_owned(),
                limit: MAX_ITEM_TEXTURE_BYTES,
            });
        }
        let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(bytes);
        let raw: RawTable = serde_json::from_slice(bytes).map_err(TextureError::Json)?;
        Self::from_raw(raw)
    }

    /// Read and validate `textures/item_texture.json` from a pack directory.
    pub fn open_pack_dir(root: impl AsRef<Path>) -> Result<Self, TextureError> {
        let root = root.as_ref();
        let metadata = fs::metadata(root).map_err(|source| TextureError::Io {
            path: root.to_path_buf(),
            source,
        })?;
        if !metadata.is_dir() {
            return Err(TextureError::Schema(format!(
                "pack root {} is not a directory",
                root.display()
            )));
        }
        let canonical = fs::canonicalize(root).map_err(|source| TextureError::Io {
            path: root.to_path_buf(),
            source,
        })?;
        let bytes = read_contained_file(
            &canonical,
            ITEM_TEXTURE_FILE,
            MAX_ITEM_TEXTURE_BYTES,
            "item texture table",
        )?;
        Self::from_json_bytes(&bytes)
    }

    /// The `resource_pack_name` string, when the table carried one.
    pub fn resource_pack_name(&self) -> Option<&str> {
        self.resource_pack_name.as_deref()
    }

    /// The number of short names in the table.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the table has no short names.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Look up one short name.
    pub fn get(&self, short_name: &str) -> Option<&ItemTextureEntry> {
        self.entries.get(short_name)
    }

    /// Every short name and entry, sorted by short name.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &ItemTextureEntry)> {
        self.entries
            .iter()
            .map(|(name, entry)| (name.as_str(), entry))
    }

    /// Load and decode the PNG for `short_name` from `root`.
    ///
    /// `root` is normally the same directory passed to
    /// [`ItemTextureTable::open_pack_dir`]. The referenced file must resolve
    /// inside that directory.
    pub fn load_texture(
        &self,
        root: impl AsRef<Path>,
        short_name: &str,
    ) -> Result<TextureImage, TextureError> {
        let entry = self
            .entries
            .get(short_name)
            .ok_or_else(|| TextureError::UnknownTexture(short_name.to_owned()))?;
        let root = root.as_ref();
        let canonical = fs::canonicalize(root).map_err(|source| TextureError::Io {
            path: root.to_path_buf(),
            source,
        })?;
        let bytes = read_contained_file(
            &canonical,
            entry.texture.as_str(),
            MAX_ENCODED_TEXTURE_BYTES,
            "texture",
        )?;
        decode_png(&bytes)
    }

    fn from_raw(raw: RawTable) -> Result<Self, TextureError> {
        let resource_pack_name = raw
            .resource_pack_name
            .map(|name| validate_text(name, "resource_pack_name", MAX_RESOURCE_PACK_NAME_BYTES))
            .transpose()?;

        if raw.texture_data.len() > MAX_TEXTURE_ENTRIES {
            return Err(TextureError::Schema(format!(
                "texture_data has {} entries; the limit is {MAX_TEXTURE_ENTRIES}",
                raw.texture_data.len()
            )));
        }

        let mut entries = BTreeMap::new();
        for raw_entry in raw.texture_data {
            let name = validate_short_name(raw_entry.name)?;
            let context = format!("texture_data[{name:?}].textures");
            let texture = parse_texture_reference(raw_entry.entry.textures, &context)?;
            entries.insert(name, ItemTextureEntry { texture });
        }

        Ok(Self {
            resource_pack_name,
            entries,
        })
    }
}

/// A decoded, 8-bit RGBA item texture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextureImage {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl TextureImage {
    /// Image width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Image height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Tightly packed RGBA8 pixels, row-major from the top-left corner.
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// One RGBA pixel, or `None` when the coordinates are outside the image.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let offset = (y as usize * self.width as usize + x as usize) * 4;
        self.rgba
            .get(offset..offset + 4)
            .map(|pixel| [pixel[0], pixel[1], pixel[2], pixel[3]])
    }
}

/// Why an item texture table or texture was rejected.
#[derive(Debug)]
pub enum TextureError {
    /// Reading the pack directory, table, or texture file failed.
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    /// A table or texture exceeded a size limit.
    TooLarge { context: String, limit: usize },
    /// The table is not valid JSON or does not match the typed schema.
    Json(serde_json::Error),
    /// The JSON is well formed but does not match the schema.
    Schema(String),
    /// The JSON is well formed but uses a feature outside this slice.
    Unsupported(String),
    /// A PNG texture could not be decoded.
    Png(png::DecodingError),
    /// The requested short name is not present in the table.
    UnknownTexture(String),
}

impl fmt::Display for TextureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "cannot read {}: {source}", path.display()),
            Self::TooLarge { context, limit } => {
                write!(f, "{context} exceeds the {limit}-byte limit")
            }
            Self::Json(source) => write!(f, "invalid JSON: {source}"),
            Self::Schema(message) => write!(f, "invalid item texture table: {message}"),
            Self::Unsupported(message) => {
                write!(f, "unsupported item texture table: {message}")
            }
            Self::Png(source) => write!(f, "invalid PNG texture: {source}"),
            Self::UnknownTexture(name) => write!(f, "no item texture named {name:?}"),
        }
    }
}

impl std::error::Error for TextureError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Json(source) => Some(source),
            Self::Png(source) => Some(source),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct RawTable {
    #[serde(default)]
    resource_pack_name: Option<String>,
    #[serde(deserialize_with = "deserialize_entries")]
    texture_data: Vec<RawNamedEntry>,
}

struct RawNamedEntry {
    name: String,
    entry: RawEntry,
}

#[derive(Deserialize)]
struct RawEntry {
    textures: serde_json::Value,
}

fn deserialize_entries<'de, D>(deserializer: D) -> Result<Vec<RawNamedEntry>, D::Error>
where
    D: Deserializer<'de>,
{
    struct EntriesVisitor;

    impl<'de> Visitor<'de> for EntriesVisitor {
        type Value = Vec<RawNamedEntry>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an object mapping item texture short names to entries")
        }

        fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
        where
            A: MapAccess<'de>,
        {
            let mut seen = HashSet::new();
            let mut entries = Vec::new();
            while let Some((name, entry)) = map.next_entry::<String, RawEntry>()? {
                if !seen.insert(name.clone()) {
                    return Err(de::Error::custom(format!(
                        "duplicate texture_data key {name:?}"
                    )));
                }
                entries.push(RawNamedEntry { name, entry });
            }
            Ok(entries)
        }
    }

    deserializer.deserialize_map(EntriesVisitor)
}

fn validate_text(text: String, context: &str, max_bytes: usize) -> Result<String, TextureError> {
    if text.len() > max_bytes {
        return Err(TextureError::Schema(format!(
            "{context} is {} UTF-8 bytes; the limit is {max_bytes}",
            text.len()
        )));
    }
    if text.chars().any(char::is_control) {
        return Err(TextureError::Schema(format!(
            "{context} must not contain control characters"
        )));
    }
    Ok(text)
}

fn validate_short_name(name: String) -> Result<String, TextureError> {
    if name.is_empty() {
        return Err(TextureError::Schema(
            "texture_data keys must not be empty".to_owned(),
        ));
    }
    if name.len() > MAX_SHORT_NAME_BYTES {
        return Err(TextureError::Schema(format!(
            "short name {name:?} is {} UTF-8 bytes; the limit is {MAX_SHORT_NAME_BYTES}",
            name.len()
        )));
    }
    if !name.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) {
        return Err(TextureError::Schema(format!(
            "short name {name:?} must be printable non-space ASCII"
        )));
    }
    Ok(name)
}

fn parse_texture_reference(
    value: serde_json::Value,
    context: &str,
) -> Result<TexturePath, TextureError> {
    match value {
        serde_json::Value::String(text) => parse_texture_path(text, context),
        serde_json::Value::Array(_) => Err(TextureError::Unsupported(format!(
            "{context} is an array; the array form is not documented and is not supported"
        ))),
        other => Err(TextureError::Schema(format!(
            "{context} must be a path string, got {}",
            json_kind(&other)
        ))),
    }
}

fn json_kind(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "a boolean",
        serde_json::Value::Number(_) => "a number",
        serde_json::Value::String(_) => "a string",
        serde_json::Value::Array(_) => "an array",
        serde_json::Value::Object(_) => "an object",
    }
}

/// Validate one texture reference and normalize it to an explicit `.png` path.
///
/// Shared with [`crate::pack_ui`], which adds a `textures/ui/` prefix check on
/// top of the same portable-path rules.
pub(crate) fn parse_texture_path(text: String, context: &str) -> Result<TexturePath, TextureError> {
    if text.is_empty() {
        return Err(TextureError::Schema(format!("{context} must not be empty")));
    }
    if text.len() > MAX_PATH_BYTES {
        return Err(TextureError::Schema(format!(
            "{context} is {} UTF-8 bytes; the limit is {MAX_PATH_BYTES}",
            text.len()
        )));
    }
    if text.starts_with('/') {
        return Err(TextureError::Schema(format!(
            "{context} must be relative, got {text:?}"
        )));
    }
    for character in text.chars() {
        if character.is_control()
            || matches!(character, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        {
            return Err(TextureError::Schema(format!(
                "{context} contains a forbidden character {character:?}"
            )));
        }
    }
    for component in text.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(TextureError::Schema(format!(
                "{context} has an empty, `.` or `..` component: {text:?}"
            )));
        }
        if component.ends_with(' ') || component.ends_with('.') {
            return Err(TextureError::Schema(format!(
                "{context} component {component:?} must not end with a space or dot"
            )));
        }
        let stem = component
            .split_once('.')
            .map_or(component, |(stem, _)| stem)
            .to_ascii_lowercase();
        if is_windows_reserved_name(&stem) {
            return Err(TextureError::Schema(format!(
                "{context} component {component:?} is a reserved device name"
            )));
        }
        if stem.is_empty() && component.contains('.') {
            return Err(TextureError::Schema(format!(
                "{context} component {component:?} has an empty file name"
            )));
        }
    }

    let last = text.rsplit('/').next().unwrap_or(text.as_str());
    let normalized = match last.rsplit_once('.') {
        Some((_, extension)) => {
            if extension != "png" {
                return Err(TextureError::Unsupported(format!(
                    "{context} names a non-PNG texture {text:?}; only `png` is supported"
                )));
            }
            text
        }
        None => format!("{text}.png"),
    };
    if normalized.len() > MAX_PATH_BYTES {
        return Err(TextureError::Schema(format!(
            "{context} is {} UTF-8 bytes after adding `.png`; the limit is {MAX_PATH_BYTES}",
            normalized.len()
        )));
    }
    Ok(TexturePath(normalized))
}

fn is_windows_reserved_name(stem: &str) -> bool {
    matches!(
        stem,
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
    )
}

/// Read one pack-relative file, bounded and contained.
///
/// Shared with [`crate::pack_ui`] so a screen file, its `_ui_defs.json` and a
/// UI texture go through exactly the same containment and size checks as this
/// module's item textures.
pub(crate) fn read_contained_file(
    canonical_root: &Path,
    relative: &str,
    limit: usize,
    context: &str,
) -> Result<Vec<u8>, TextureError> {
    let target = canonical_root.join(relative);
    let metadata = fs::symlink_metadata(&target).map_err(|source| TextureError::Io {
        path: target.clone(),
        source,
    })?;
    if metadata.file_type().is_symlink() {
        return Err(TextureError::Schema(format!(
            "{context} {relative:?} must be a regular file, not a symlink"
        )));
    }
    if !metadata.is_file() {
        return Err(TextureError::Schema(format!(
            "{context} {relative:?} is not a regular file"
        )));
    }
    if metadata.len() > limit as u64 {
        return Err(TextureError::TooLarge {
            context: format!("{context} {relative:?}"),
            limit,
        });
    }
    let resolved = fs::canonicalize(&target).map_err(|source| TextureError::Io {
        path: target.clone(),
        source,
    })?;
    if !resolved.starts_with(canonical_root) {
        return Err(TextureError::Schema(format!(
            "{context} {relative:?} must not resolve outside the pack directory"
        )));
    }
    let file = File::open(&resolved).map_err(|source| TextureError::Io {
        path: resolved.clone(),
        source,
    })?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|source| TextureError::Io {
            path: resolved,
            source,
        })?;
    if bytes.len() > limit {
        return Err(TextureError::TooLarge {
            context: format!("{context} {relative:?}"),
            limit,
        });
    }
    Ok(bytes)
}

/// Decode one bounded PNG into RGBA8.
///
/// Shared with [`crate::pack_ui`], which uses the same decoder and the same
/// dimension and decoded-byte limits for `textures/ui/` images.
pub(crate) fn decode_png(bytes: &[u8]) -> Result<TextureImage, TextureError> {
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(bytes),
        png::Limits {
            bytes: MAX_DECODED_TEXTURE_BYTES,
        },
    );
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(TextureError::Png)?;

    let (canvas_width, canvas_height) = reader.info().size();
    if canvas_width == 0
        || canvas_height == 0
        || canvas_width > MAX_TEXTURE_DIMENSION
        || canvas_height > MAX_TEXTURE_DIMENSION
    {
        return Err(TextureError::Schema(format!(
            "texture is {canvas_width}x{canvas_height} pixels; each side must be 1..={MAX_TEXTURE_DIMENSION}"
        )));
    }
    let canvas_bytes = canvas_width as usize * canvas_height as usize * 4;
    if canvas_bytes > MAX_DECODED_TEXTURE_BYTES {
        return Err(TextureError::TooLarge {
            context: format!("decoded texture {canvas_width}x{canvas_height}"),
            limit: MAX_DECODED_TEXTURE_BYTES,
        });
    }
    let buffer_size = reader
        .output_buffer_size()
        .ok_or_else(|| TextureError::TooLarge {
            context: format!("decoded texture {canvas_width}x{canvas_height}"),
            limit: MAX_DECODED_TEXTURE_BYTES,
        })?;
    if buffer_size > MAX_DECODED_TEXTURE_BYTES {
        return Err(TextureError::TooLarge {
            context: format!("decoded texture {canvas_width}x{canvas_height}"),
            limit: MAX_DECODED_TEXTURE_BYTES,
        });
    }

    let mut buffer = vec![0u8; buffer_size];
    let frame = reader.next_frame(&mut buffer).map_err(TextureError::Png)?;
    let width = frame.width as usize;
    let height = frame.height as usize;
    let channels = match frame.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => {
            return Err(TextureError::Unsupported(
                "indexed PNG frames are not expected after expansion".to_owned(),
            ));
        }
    };
    let data = &buffer[..frame.buffer_size()];
    let expected = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| TextureError::TooLarge {
            context: "decoded texture".to_owned(),
            limit: MAX_DECODED_TEXTURE_BYTES,
        })?;
    if expected > MAX_DECODED_TEXTURE_BYTES {
        return Err(TextureError::TooLarge {
            context: format!("decoded texture {width}x{height}"),
            limit: MAX_DECODED_TEXTURE_BYTES,
        });
    }
    if data.len() != width * height * channels {
        return Err(TextureError::Schema(format!(
            "decoded frame has {} bytes; expected {}x{}x{channels}",
            data.len(),
            width,
            height
        )));
    }

    let mut rgba = Vec::with_capacity(expected);
    match frame.color_type {
        png::ColorType::Rgba => rgba.extend_from_slice(data),
        png::ColorType::Rgb => {
            for pixel in data.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 0xFF]);
            }
        }
        png::ColorType::Grayscale => {
            for &value in data {
                rgba.extend_from_slice(&[value, value, value, 0xFF]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for pixel in data.as_chunks::<2>().0 {
                rgba.extend_from_slice(&[pixel[0], pixel[0], pixel[0], pixel[1]]);
            }
        }
        png::ColorType::Indexed => unreachable!("indexed frames were rejected above"),
    }
    if rgba.len() != expected {
        return Err(TextureError::Schema(format!(
            "decoded texture has {} RGBA bytes; expected {expected}",
            rgba.len()
        )));
    }

    Ok(TextureImage {
        width: width as u32,
        height: height as u32,
        rgba,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// The `demo:goo` example from Microsoft's "How to Add Custom Items" page.
    const DOC_EXAMPLE: &str = r#"{
  "resource_pack_name": "Goo Resource Pack",
  "texture_data": {
    "demo:goo": {
      "textures": "textures/items/goo"
    }
  }
}"#;

    /// The chestplate example from the same page, which omits
    /// `resource_pack_name` and writes an explicit `.png` extension.
    const DOC_EXAMPLE_NO_PACK_NAME: &str = r#"{
    "texture_data": {
        "custom_chestplate": {
            "textures": "textures/items/custom_chestplate.png"
        }
    }
}"#;

    fn parse_ok(json: &str) -> ItemTextureTable {
        ItemTextureTable::from_json_bytes(json.as_bytes()).expect("table should parse")
    }

    fn parse_err(json: &str, needle: &str) -> TextureError {
        let error = ItemTextureTable::from_json_bytes(json.as_bytes())
            .expect_err("table should be rejected");
        let message = error.to_string();
        assert!(
            message.contains(needle),
            "expected an error containing {needle:?}, got {message:?}"
        );
        error
    }

    fn entry_texture(table: &ItemTextureTable, name: &str) -> String {
        table
            .get(name)
            .unwrap_or_else(|| panic!("missing entry {name:?}"))
            .texture()
            .to_string()
    }

    fn fixture_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/pack-texture")
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "lithicraft-pack-texture-test-{}-{tag}-{serial}",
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

    fn encode_png(width: u32, height: u32, color: png::ColorType, data: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, width, height);
            encoder.set_color(color);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().expect("PNG header");
            writer.write_image_data(data).expect("PNG data");
        }
        bytes
    }

    fn load_png_bytes(png: &[u8]) -> Result<TextureImage, TextureError> {
        let dir = TempDir::new("decode");
        fs::create_dir_all(dir.path().join("textures/items")).unwrap();
        fs::write(dir.path().join("textures/items/probe.png"), png).unwrap();
        let table = parse_ok(r#"{"texture_data":{"probe":{"textures":"textures/items/probe"}}}"#);
        table.load_texture(dir.path(), "probe")
    }

    #[test]
    fn parses_the_official_documentation_example() {
        let table = parse_ok(DOC_EXAMPLE);
        assert_eq!(table.resource_pack_name(), Some("Goo Resource Pack"));
        assert_eq!(table.len(), 1);
        assert!(!table.is_empty());
        assert_eq!(entry_texture(&table, "demo:goo"), "textures/items/goo.png");
    }

    #[test]
    fn accepts_explicit_png_and_omitted_pack_name() {
        let table = parse_ok(DOC_EXAMPLE_NO_PACK_NAME);
        assert_eq!(table.resource_pack_name(), None);
        assert_eq!(
            entry_texture(&table, "custom_chestplate"),
            "textures/items/custom_chestplate.png"
        );
    }

    #[test]
    fn accepts_an_empty_table() {
        let table = parse_ok(r#"{"texture_data":{}}"#);
        assert!(table.is_empty());
        assert_eq!(table.entries().count(), 0);
    }

    #[test]
    fn tolerates_one_utf8_bom() {
        let with_bom = format!("\u{feff}{DOC_EXAMPLE}");
        assert_eq!(parse_ok(&with_bom), parse_ok(DOC_EXAMPLE));
        let double_bom = format!("\u{feff}\u{feff}{DOC_EXAMPLE}");
        parse_err(&double_bom, "invalid JSON");
    }

    #[test]
    fn entries_are_sorted_by_short_name() {
        let table = parse_ok(
            r#"{"texture_data":{"zeta":{"textures":"textures/items/z"},"alpha":{"textures":"textures/items/a"}}}"#,
        );
        let names: Vec<_> = table.entries().map(|(name, _)| name).collect();
        assert_eq!(names, ["alpha", "zeta"]);
    }

    #[test]
    fn ignores_unknown_fields_at_every_level() {
        let json = r#"{"resource_pack_name":"Goo Resource Pack","texture_name":"atlas.items","padding":8,"num_mip_levels":2,"texture_data":{"demo:goo":{"textures":"textures/items/goo","overlay_color":[1,2,3,4],"future":{"nested":[1,2]}}}}"#;
        assert_eq!(parse_ok(json), parse_ok(DOC_EXAMPLE));
    }

    #[test]
    fn rejects_duplicate_short_names() {
        parse_err(
            r#"{"texture_data":{"demo:goo":{"textures":"a"},"demo:goo":{"textures":"b"}}}"#,
            "duplicate texture_data key",
        );
    }

    #[test]
    fn rejects_duplicate_supported_fields() {
        parse_err(
            r#"{"resource_pack_name":"a","resource_pack_name":"b","texture_data":{}}"#,
            "duplicate field",
        );
        parse_err(
            r#"{"texture_data":{"x":{"textures":"a","textures":"b"}}}"#,
            "duplicate field",
        );
    }

    #[test]
    fn rejects_the_array_texture_form() {
        let error = parse_err(
            r#"{"texture_data":{"axe":{"textures":["textures/items/wood_axe","textures/items/stone_axe"]}}}"#,
            "array form",
        );
        assert!(matches!(error, TextureError::Unsupported(_)), "{error}");
    }

    #[test]
    fn rejects_non_string_texture_values() {
        for (value, kind) in [
            ("4", "a number"),
            ("null", "null"),
            ("true", "a boolean"),
            ("{}", "an object"),
        ] {
            let json = format!(r#"{{"texture_data":{{"x":{{"textures":{value}}}}}}}"#);
            parse_err(&json, &format!("must be a path string, got {kind}"));
        }
    }

    #[test]
    fn requires_texture_data_and_textures() {
        parse_err(r#"{}"#, "missing field `texture_data`");
        parse_err(r#"{"texture_data":{"x":{}}}"#, "missing field `textures`");
        parse_err(r#"{"texture_data":[]}"#, "invalid type");
        parse_err(
            r#"{"texture_data":{"x":"textures/items/x"}}"#,
            "invalid type",
        );
    }

    #[test]
    fn accepts_documented_path_shapes() {
        for (written, normalized) in [
            ("textures/items/goo", "textures/items/goo.png"),
            ("textures/items/goo.png", "textures/items/goo.png"),
            ("spaces are fine/inside", "spaces are fine/inside.png"),
            ("textures/un\u{00e9}", "textures/un\u{00e9}.png"),
            ("a/b.c/d", "a/b.c/d.png"),
        ] {
            let json = format!(r#"{{"texture_data":{{"x":{{"textures":{written:?}}}}}}}"#);
            assert_eq!(entry_texture(&parse_ok(&json), "x"), normalized);
        }
    }

    #[test]
    fn rejects_unsafe_or_invalid_paths() {
        for path in [
            "",
            "/etc/passwd",
            "../escape",
            "textures/../../escape",
            "textures/./goo",
            "textures//goo",
            "textures/",
            "textures\\goo",
            "C:/goo",
            "http://example.com/goo",
            "textures/goo:stream",
            "textures/CON",
            "textures/nul.png",
            "textures/goo.",
            "textures/goo ",
            "textures/*.png",
            ".png",
            "textures/.png",
        ] {
            let json = format!(r#"{{"texture_data":{{"x":{{"textures":{path:?}}}}}}}"#);
            parse_err(&json, "texture_data");
        }
    }

    #[test]
    fn rejects_non_png_extensions_as_unsupported() {
        for path in [
            "textures/items/goo.tga",
            "textures/items/goo.jpg",
            "textures/items/goo.PNG",
        ] {
            let json = format!(r#"{{"texture_data":{{"x":{{"textures":{path:?}}}}}}}"#);
            let error = parse_err(&json, "only `png` is supported");
            assert!(matches!(error, TextureError::Unsupported(_)), "{error}");
        }
    }

    #[test]
    fn enforces_path_length_including_the_appended_extension() {
        let long = format!("textures/items/{}", "a".repeat(MAX_PATH_BYTES));
        let json = format!(r#"{{"texture_data":{{"x":{{"textures":{long:?}}}}}}}"#);
        parse_err(&json, "the limit is 512");

        let almost = format!("textures/items/{}", "a".repeat(MAX_PATH_BYTES - 15 - 3));
        assert_eq!(almost.len(), MAX_PATH_BYTES - 3);
        let json = format!(r#"{{"texture_data":{{"x":{{"textures":{almost:?}}}}}}}"#);
        parse_err(&json, "after adding `.png`");
    }

    #[test]
    fn validates_short_names() {
        for name in ["demo:goo", "custom_chestplate", "a", "Upper.case-1"] {
            let json = format!(r#"{{"texture_data":{{{name:?}:{{"textures":"t"}}}}}}"#);
            assert_eq!(parse_ok(&json).len(), 1);
        }
        let long = "a".repeat(MAX_SHORT_NAME_BYTES);
        let json = format!(r#"{{"texture_data":{{{long:?}:{{"textures":"t"}}}}}}"#);
        assert_eq!(parse_ok(&json).len(), 1);

        for name in ["", " ", "a b", "a\u{7f}", "\u{00e9}"] {
            let json = format!(r#"{{"texture_data":{{{name:?}:{{"textures":"t"}}}}}}"#);
            let result = ItemTextureTable::from_json_bytes(json.as_bytes());
            assert!(result.is_err(), "short name {name:?} should be rejected");
        }
        let empty = parse_err(
            r#"{"texture_data":{"":{"textures":"t"}}}"#,
            "texture_data keys must not be empty",
        );
        assert!(matches!(empty, TextureError::Schema(_)), "{empty}");
    }

    #[test]
    fn short_name_limit_is_enforced() {
        let too_long = "a".repeat(MAX_SHORT_NAME_BYTES + 1);
        let json = format!(r#"{{"texture_data":{{{too_long:?}:{{"textures":"t"}}}}}}"#);
        parse_err(&json, "the limit is 128");
    }

    #[test]
    fn bounds_resource_pack_name() {
        let long = "n".repeat(MAX_RESOURCE_PACK_NAME_BYTES + 1);
        let json = format!(r#"{{"resource_pack_name":{long:?},"texture_data":{{}}}}"#);
        parse_err(&json, "resource_pack_name is");

        parse_err(
            r#"{"resource_pack_name":"line\nbreak","texture_data":{}}"#,
            "control characters",
        );
        parse_err(
            r#"{"resource_pack_name":4,"texture_data":{}}"#,
            "invalid type",
        );
    }

    #[test]
    fn bounds_the_number_of_entries() {
        let mut entries = Vec::new();
        for index in 0..=MAX_TEXTURE_ENTRIES {
            entries.push(format!(
                r#""item{index}":{{"textures":"textures/items/x{index}"}}"#
            ));
        }
        let json = format!(r#"{{"texture_data":{{{}}}}}"#, entries.join(","));
        parse_err(&json, "the limit is 4096");
    }

    #[test]
    fn enforces_table_size_limit() {
        let oversized = vec![b' '; MAX_ITEM_TEXTURE_BYTES + 1];
        let error = ItemTextureTable::from_json_bytes(&oversized).expect_err("must be rejected");
        assert!(matches!(error, TextureError::TooLarge { .. }), "{error}");
    }

    #[test]
    fn rejects_json_syntax_errors_without_panicking() {
        for json in [
            "{}",
            "[]",
            "{\"texture_data\":{}} trailing",
            "{\"texture_data\":{},\"texture_data\":{}}",
            "{\"texture_data\":{},\"resource_pack_name\":4}",
            "{\"a\":01}",
            "{\"a\":\"\\q\"}",
            "{\"a\":\"\\uD800\"}",
            "",
        ] {
            let _ = ItemTextureTable::from_json_bytes(json.as_bytes());
        }
        parse_err("[]", "invalid JSON");
        parse_err("{\"texture_data\":{}} trailing", "invalid JSON");
    }

    #[test]
    fn rejects_non_utf8_bytes() {
        let mut bytes = DOC_EXAMPLE.as_bytes().to_vec();
        let position = bytes.iter().position(|byte| *byte == b'G').unwrap();
        bytes[position] = 0xFF;
        let error = ItemTextureTable::from_json_bytes(&bytes).expect_err("must be rejected");
        assert!(error.to_string().contains("invalid JSON"), "{error}");
    }

    #[test]
    fn every_prefix_errors_without_panicking() {
        for end in 0..DOC_EXAMPLE.len() {
            ItemTextureTable::from_json_bytes(&DOC_EXAMPLE.as_bytes()[..end])
                .expect_err("a truncated table must be rejected");
        }
    }

    #[test]
    fn opens_the_synthetic_fixture_pack() {
        let table =
            ItemTextureTable::open_pack_dir(fixture_root()).expect("fixture pack should open");
        assert_eq!(
            table.resource_pack_name(),
            Some("Lithicraft Synthetic Item Textures")
        );
        assert_eq!(table.len(), 2);
        assert_eq!(
            entry_texture(&table, "lithicraft:slate"),
            "textures/items/lithicraft_slate.png"
        );
        assert_eq!(
            entry_texture(&table, "lithicraft:slate_explicit"),
            "textures/items/lithicraft_tile.png"
        );
    }

    #[test]
    fn loads_the_synthetic_slate_texture() {
        let root = fixture_root();
        let table = ItemTextureTable::open_pack_dir(&root).unwrap();
        let image = table
            .load_texture(&root, "lithicraft:slate")
            .expect("fixture texture should decode");
        assert_eq!((image.width(), image.height()), (16, 16));
        assert_eq!(image.rgba().len(), 16 * 16 * 4);
        assert_eq!(image.pixel(0, 0), Some([32, 40, 56, 255]));
        assert_eq!(image.pixel(8, 0), Some([72, 88, 112, 255]));
        assert_eq!(image.pixel(0, 8), Some([72, 88, 112, 255]));
        assert_eq!(image.pixel(15, 15), Some([16, 20, 28, 128]));
        assert_eq!(image.pixel(16, 0), None);
        assert_eq!(image.pixel(0, 16), None);
    }

    #[test]
    fn loads_the_explicit_extension_fixture_and_is_deterministic() {
        let root = fixture_root();
        let table = ItemTextureTable::open_pack_dir(&root).unwrap();
        let first = table
            .load_texture(&root, "lithicraft:slate_explicit")
            .unwrap();
        let second = table
            .load_texture(&root, "lithicraft:slate_explicit")
            .unwrap();
        assert_eq!(first, second);
        assert_eq!((first.width(), first.height()), (8, 8));
        assert_eq!(first.pixel(1, 2), Some([16, 32, 64, 255]));
        assert_eq!(first.pixel(7, 7), Some([112, 112, 64, 255]));
    }

    #[test]
    fn unknown_short_name_is_not_found() {
        let table = parse_ok(DOC_EXAMPLE);
        let error = table
            .load_texture(fixture_root(), "demo:missing")
            .expect_err("must be rejected");
        assert!(matches!(error, TextureError::UnknownTexture(_)), "{error}");
        assert!(error.to_string().contains("demo:missing"), "{error}");
    }

    #[test]
    fn missing_texture_file_is_an_io_error() {
        let dir = TempDir::new("missing-texture");
        fs::create_dir_all(dir.path().join("textures/items")).unwrap();
        let table = parse_ok(r#"{"texture_data":{"probe":{"textures":"textures/items/absent"}}}"#);
        let error = table
            .load_texture(dir.path(), "probe")
            .expect_err("must be rejected");
        assert!(matches!(error, TextureError::Io { .. }), "{error}");
        assert!(error.to_string().contains("absent.png"), "{error}");
    }

    #[test]
    fn texture_path_must_be_a_regular_file() {
        let dir = TempDir::new("texture-dir");
        fs::create_dir_all(dir.path().join("textures/items/probe.png")).unwrap();
        let table = parse_ok(r#"{"texture_data":{"probe":{"textures":"textures/items/probe"}}}"#);
        let error = table
            .load_texture(dir.path(), "probe")
            .expect_err("must be rejected");
        assert!(error.to_string().contains("not a regular file"), "{error}");
    }

    #[test]
    fn oversized_encoded_texture_is_rejected_before_decoding() {
        let dir = TempDir::new("encoded-limit");
        fs::create_dir_all(dir.path().join("textures/items")).unwrap();
        fs::write(
            dir.path().join("textures/items/probe.png"),
            vec![0u8; MAX_ENCODED_TEXTURE_BYTES + 1],
        )
        .unwrap();
        let table = parse_ok(r#"{"texture_data":{"probe":{"textures":"textures/items/probe"}}}"#);
        let error = table
            .load_texture(dir.path(), "probe")
            .expect_err("must be rejected");
        assert!(matches!(error, TextureError::TooLarge { .. }), "{error}");
    }

    #[test]
    fn rejects_non_png_and_truncated_textures() {
        let error = load_png_bytes(b"not a png at all").expect_err("must be rejected");
        assert!(matches!(error, TextureError::Png(_)), "{error}");

        let root = fixture_root();
        let bytes = fs::read(root.join("textures/items/lithicraft_slate.png")).unwrap();
        for end in [0, 1, 8, 16, 24] {
            let error = load_png_bytes(&bytes[..end]).expect_err("must be rejected");
            assert!(matches!(error, TextureError::Png(_)), "{error}");
        }
    }

    #[test]
    fn rejects_textures_over_the_dimension_limit() {
        let png = encode_png(
            MAX_TEXTURE_DIMENSION + 1,
            1,
            png::ColorType::Rgba,
            &vec![0u8; (MAX_TEXTURE_DIMENSION as usize + 1) * 4],
        );
        let error = load_png_bytes(&png).expect_err("must be rejected");
        assert!(error.to_string().contains("must be 1..=2048"), "{error}");
    }

    #[test]
    fn normalizes_rgb_grayscale_and_grayscale_alpha() {
        let rgb = encode_png(2, 1, png::ColorType::Rgb, &[10, 20, 30, 40, 50, 60]);
        let image = load_png_bytes(&rgb).unwrap();
        assert_eq!(image.pixel(0, 0), Some([10, 20, 30, 255]));
        assert_eq!(image.pixel(1, 0), Some([40, 50, 60, 255]));

        let gray = encode_png(2, 1, png::ColorType::Grayscale, &[0, 255]);
        let image = load_png_bytes(&gray).unwrap();
        assert_eq!(image.pixel(0, 0), Some([0, 0, 0, 255]));
        assert_eq!(image.pixel(1, 0), Some([255, 255, 255, 255]));

        let gray_alpha = encode_png(2, 1, png::ColorType::GrayscaleAlpha, &[70, 10, 80, 20]);
        let image = load_png_bytes(&gray_alpha).unwrap();
        assert_eq!(image.pixel(0, 0), Some([70, 70, 70, 10]));
        assert_eq!(image.pixel(1, 0), Some([80, 80, 80, 20]));
    }

    #[test]
    fn expands_indexed_png_textures() {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
            encoder.set_color(png::ColorType::Indexed);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_palette(vec![255, 0, 0, 0, 255, 0]);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[0, 1]).unwrap();
        }
        let image = load_png_bytes(&bytes).unwrap();
        assert_eq!(image.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(image.pixel(1, 0), Some([0, 255, 0, 255]));
    }

    #[test]
    fn pack_root_must_be_a_directory() {
        let dir = TempDir::new("root-file");
        let file = dir.path().join("pack-file");
        fs::write(&file, b"not a directory").unwrap();
        let error = ItemTextureTable::open_pack_dir(&file).expect_err("must be rejected");
        assert!(error.to_string().contains("is not a directory"), "{error}");
    }

    #[test]
    fn item_texture_file_must_be_a_regular_file() {
        let dir = TempDir::new("table-dir");
        fs::create_dir_all(dir.path().join(ITEM_TEXTURE_FILE)).unwrap();
        let error = ItemTextureTable::open_pack_dir(dir.path()).expect_err("must be rejected");
        assert!(error.to_string().contains("not a regular file"), "{error}");
    }

    #[test]
    fn oversized_table_file_is_rejected_before_parsing() {
        let dir = TempDir::new("table-size");
        fs::create_dir_all(dir.path().join("textures")).unwrap();
        fs::write(
            dir.path().join(ITEM_TEXTURE_FILE),
            vec![b' '; MAX_ITEM_TEXTURE_BYTES + 1],
        )
        .unwrap();
        let error = ItemTextureTable::open_pack_dir(dir.path()).expect_err("must be rejected");
        assert!(matches!(error, TextureError::TooLarge { .. }), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_table_and_texture_are_rejected() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new("table-symlink");
        let outside = TempDir::new("table-symlink-target");
        let target = outside.path().join("item_texture.json");
        fs::write(&target, DOC_EXAMPLE).unwrap();
        fs::create_dir_all(dir.path().join("textures")).unwrap();
        symlink(&target, dir.path().join(ITEM_TEXTURE_FILE)).unwrap();
        let error = ItemTextureTable::open_pack_dir(dir.path()).expect_err("must be rejected");
        assert!(error.to_string().contains("not a symlink"), "{error}");

        let pack = TempDir::new("texture-symlink");
        fs::create_dir_all(pack.path().join("textures/items")).unwrap();
        let png = fixture_root().join("textures/items/lithicraft_slate.png");
        symlink(&png, pack.path().join("textures/items/probe.png")).unwrap();
        let table = parse_ok(r#"{"texture_data":{"probe":{"textures":"textures/items/probe"}}}"#);
        let error = table
            .load_texture(pack.path(), "probe")
            .expect_err("must be rejected");
        assert!(error.to_string().contains("not a symlink"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_texture_directory_cannot_escape_the_pack() {
        use std::os::unix::fs::symlink;

        let outside = TempDir::new("escape-target");
        let png = fixture_root().join("textures/items/lithicraft_slate.png");
        fs::write(outside.path().join("probe.png"), fs::read(png).unwrap()).unwrap();

        let pack = TempDir::new("escape-pack");
        fs::create_dir_all(pack.path().join("textures")).unwrap();
        symlink(outside.path(), pack.path().join("textures/items")).unwrap();
        let table = parse_ok(r#"{"texture_data":{"probe":{"textures":"textures/items/probe"}}}"#);
        let error = table
            .load_texture(pack.path(), "probe")
            .expect_err("must be rejected");
        assert!(
            error.to_string().contains("outside the pack directory"),
            "{error}"
        );
    }
}
