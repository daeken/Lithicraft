//! Offline, directory-backed Bedrock resource-pack metadata.
//!
//! This module reads `manifest.json` from a pack directory and validates the
//! small metadata surface Lithicraft needs before any pack content is used. It
//! is deliberately not an archive reader, a pack loader, or a client feature:
//! it does not read textures, UI JSON, or subpacks, and it has no network,
//! rendering, or game-state dependency.
//!
//! The manifest is deserialized into typed structures with `serde` and
//! `serde_json`. Fields that are not part of the surface below are ignored, not
//! interpreted, so a valid pack that carries optional extensions is still
//! readable. Nothing ignored is loaded, resolved, or trusted as pack content.
//!
//! # Supported compatibility surface
//!
//! The rules below follow the official creator documentation for resource-pack
//! manifests (format version 2). Only the listed fields are interpreted; a
//! value of an unsupported form is rejected rather than guessed at.
//!
//! * A pack is an existing directory with a `manifest.json` at its root. The
//!   manifest must be a regular file of at most [`MAX_MANIFEST_BYTES`] bytes. A
//!   symlinked `manifest.json` is rejected, so a pack cannot point the manifest
//!   read outside its own directory.
//! * The manifest is UTF-8 JSON. One leading UTF-8 byte-order mark is stripped
//!   before parsing. Malformed JSON, trailing data, and duplicate occurrences of
//!   supported fields are rejected. The 64 KiB cap bounds the whole document.
//! * `format_version` must be the integer `2`. Format 1 (skin packs) and format 3
//!   (preview) are not supported, and neither are string or array spellings.
//! * `header` must contain `uuid`, `name`, `description`, `version`, and
//!   `min_engine_version`.
//! * `modules` must be a non-empty array (at most [`MAX_MODULES`] entries) of
//!   `resources` modules. Each module must contain `uuid` and `version`; its
//!   `description` and `entry` fields are optional.
//! * Header and module UUIDs must differ, and module UUIDs must be unique.
//!   UUIDs are accepted in canonical `8-4-4-4-12` hexadecimal form, upper- or
//!   lowercase, and are normalized to lowercase.
//! * Version fields accept either a JSON array of exactly three non-negative
//!   integers or a numeric `MAJOR.MINOR.PATCH` string. Components are limited to
//!   `0..=65535`, so neither form can overflow the stored `u16` components.
//!   Numeric string components must not have leading zeros. Pre-release and
//!   build suffixes (`1.2.3-beta`, `1.2.3+4`) are not supported.
//! * `header.name` must be non-empty after trimming. `description` fields must be
//!   present but may be empty.
//! * A module `entry` is optional. When present it is validated as a portable
//!   relative path (no absolute path, drive letter, backslash, `.`/`..`
//!   component, empty component, Windows-reserved name, or Windows-forbidden
//!   character). It is not resolved, read, or checked for existence here.
//!
//! Fields outside that list are ignored. This includes documented optional
//! metadata such as root `metadata`, `dependencies`, `subpacks`, and
//! `capabilities`, header `pack_scope`, and module extensions such as `language`,
//! as well as unknown future fields. Ignored values are still bounded by the
//! manifest byte cap, but they are not validated, loaded, or resolved as pack
//! content.
//!
//! The reader does not verify that referenced asset files exist, does not compare
//! `min_engine_version` with a running game, and does not resolve dependencies or
//! subpacks. It does not accept `.mcpack`/zip archives. Those are outside this
//! slice.

use std::collections::HashSet;
use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::de::{self, IgnoredAny, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};

/// File name a directory-backed pack must contain at its root.
pub const MANIFEST_FILE_NAME: &str = "manifest.json";

/// The only `format_version` this reader supports (resource packs, format 2).
pub const SUPPORTED_FORMAT_VERSION: u32 = 2;

/// Largest accepted `manifest.json`, in bytes. Real manifests are a few KiB.
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;

/// Largest accepted number of `modules` entries.
pub const MAX_MODULES: usize = 32;

/// Largest accepted `header.name` length, in UTF-8 bytes.
pub const MAX_NAME_BYTES: usize = 256;

/// Largest accepted description length, in UTF-8 bytes.
pub const MAX_DESCRIPTION_BYTES: usize = 1024;

/// Largest accepted module `entry` path length, in UTF-8 bytes.
pub const MAX_PATH_BYTES: usize = 512;

/// A validated, normalized pack UUID.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Uuid(String);

impl Uuid {
    /// The canonical lowercase `8-4-4-4-12` spelling.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// How a version field was written in the manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VersionForm {
    /// A JSON array such as `[1, 20, 80]`.
    Array,
    /// A JSON string such as `"1.20.80"`.
    String,
}

/// A three-component pack or engine version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackVersion {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
    pub form: VersionForm,
}

impl fmt::Display for PackVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl<'de> Deserialize<'de> for PackVersion {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(VersionVisitor)
    }
}

struct VersionVisitor;

impl<'de> Visitor<'de> for VersionVisitor {
    type Value = PackVersion;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("three integer components or a numeric MAJOR.MINOR.PATCH string")
    }

    fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let major = sequence
            .next_element::<u16>()?
            .ok_or_else(|| de::Error::invalid_length(0, &self))?;
        let minor = sequence
            .next_element::<u16>()?
            .ok_or_else(|| de::Error::invalid_length(1, &self))?;
        let patch = sequence
            .next_element::<u16>()?
            .ok_or_else(|| de::Error::invalid_length(2, &self))?;
        if sequence.next_element::<IgnoredAny>()?.is_some() {
            return Err(de::Error::invalid_length(4, &self));
        }
        Ok(PackVersion {
            major,
            minor,
            patch,
            form: VersionForm::Array,
        })
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        let [major, minor, patch] = parse_semver_triple(value).map_err(E::custom)?;
        Ok(PackVersion {
            major,
            minor,
            patch,
            form: VersionForm::String,
        })
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        self.visit_str(&value)
    }
}

/// The only module type this slice supports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleType {
    Resources,
}

impl fmt::Display for ModuleType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Resources => f.write_str("resources"),
        }
    }
}

/// A validated portable relative path from a module `entry` field.
///
/// Validation is syntactic only: the path is never resolved or read, and its
/// existence under the pack root is not checked.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PackPath(String);

impl PackPath {
    /// The path as written, using `/` separators.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PackPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The parsed `header` object of a resource-pack manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub uuid: Uuid,
    pub name: String,
    pub description: String,
    pub version: PackVersion,
    pub min_engine_version: PackVersion,
}

/// A parsed module entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Module {
    pub kind: ModuleType,
    pub uuid: Uuid,
    pub version: PackVersion,
    pub description: Option<String>,
    pub entry: Option<PackPath>,
}

/// A validated resource-pack manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub format_version: u32,
    pub header: Header,
    pub modules: Vec<Module>,
}

/// A directory-backed pack whose manifest has been read and validated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourcePack {
    root: PathBuf,
    manifest: Manifest,
}

impl ResourcePack {
    /// Open a pack directory and validate its `manifest.json`.
    ///
    /// `root` must resolve to an existing directory. The manifest itself must be
    /// a regular file, not a symlink, and no larger than [`MAX_MANIFEST_BYTES`].
    pub fn open_dir(root: impl AsRef<Path>) -> Result<Self, PackError> {
        let root = root.as_ref().to_path_buf();
        let metadata = fs::metadata(&root).map_err(|source| PackError::Io {
            path: root.clone(),
            source,
        })?;
        if !metadata.is_dir() {
            return Err(PackError::Schema(format!(
                "pack root {} is not a directory",
                root.display()
            )));
        }

        let manifest_path = root.join(MANIFEST_FILE_NAME);
        let link_metadata =
            fs::symlink_metadata(&manifest_path).map_err(|source| PackError::Io {
                path: manifest_path.clone(),
                source,
            })?;
        if link_metadata.file_type().is_symlink() {
            return Err(PackError::Schema(format!(
                "{MANIFEST_FILE_NAME} must be a regular file, not a symlink"
            )));
        }
        if !link_metadata.is_file() {
            return Err(PackError::Schema(format!(
                "{MANIFEST_FILE_NAME} is not a regular file"
            )));
        }
        if link_metadata.len() > MAX_MANIFEST_BYTES as u64 {
            return Err(PackError::TooLarge {
                context: format!("{MANIFEST_FILE_NAME} in {}", root.display()),
                limit: MAX_MANIFEST_BYTES,
            });
        }

        let file = File::open(&manifest_path).map_err(|source| PackError::Io {
            path: manifest_path.clone(),
            source,
        })?;
        let mut bytes = Vec::with_capacity(link_metadata.len() as usize);
        file.take(MAX_MANIFEST_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|source| PackError::Io {
                path: manifest_path,
                source,
            })?;
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err(PackError::TooLarge {
                context: format!("{MANIFEST_FILE_NAME} in {}", root.display()),
                limit: MAX_MANIFEST_BYTES,
            });
        }

        let manifest = Manifest::from_json_bytes(&bytes)?;
        Ok(Self { root, manifest })
    }

    /// The pack directory as passed to [`ResourcePack::open_dir`].
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The validated manifest.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
}

impl Manifest {
    /// Parse and validate a manifest from its raw bytes.
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, PackError> {
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err(PackError::TooLarge {
                context: "manifest".to_owned(),
                limit: MAX_MANIFEST_BYTES,
            });
        }
        let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(bytes);
        let raw: RawManifest = serde_json::from_slice(bytes).map_err(PackError::Json)?;
        Self::from_raw(raw)
    }

    fn from_raw(raw: RawManifest) -> Result<Self, PackError> {
        if raw.format_version != SUPPORTED_FORMAT_VERSION {
            return Err(PackError::Unsupported(format!(
                "format_version {}; only integer {SUPPORTED_FORMAT_VERSION} (resource packs) is supported",
                raw.format_version
            )));
        }

        let header = Header::from_raw(raw.header)?;
        if raw.modules.is_empty() {
            return Err(PackError::Schema(
                "manifest.modules must contain at least one resources module".to_owned(),
            ));
        }
        if raw.modules.len() > MAX_MODULES {
            return Err(PackError::Schema(format!(
                "manifest.modules has {} entries; the limit is {MAX_MODULES}",
                raw.modules.len()
            )));
        }

        let mut modules = Vec::with_capacity(raw.modules.len());
        let mut seen_uuids = HashSet::with_capacity(raw.modules.len() + 1);
        seen_uuids.insert(header.uuid.clone());
        for (index, raw_module) in raw.modules.into_iter().enumerate() {
            let module = Module::from_raw(raw_module, index)?;
            if !seen_uuids.insert(module.uuid.clone()) {
                return Err(PackError::Schema(format!(
                    "manifest.modules[{index}].uuid {} duplicates the header or another module",
                    module.uuid
                )));
            }
            modules.push(module);
        }

        Ok(Self {
            format_version: raw.format_version,
            header,
            modules,
        })
    }
}

impl Header {
    fn from_raw(raw: RawHeader) -> Result<Self, PackError> {
        let RawHeader {
            uuid,
            name,
            description,
            version,
            min_engine_version,
        } = raw;
        Ok(Self {
            uuid: parse_uuid(uuid, "header.uuid")?,
            name: validate_text(name, "header.name", MAX_NAME_BYTES, false)?,
            description: validate_text(
                description,
                "header.description",
                MAX_DESCRIPTION_BYTES,
                true,
            )?,
            version,
            min_engine_version,
        })
    }
}

impl Module {
    fn from_raw(raw: RawModule, index: usize) -> Result<Self, PackError> {
        let context = format!("manifest.modules[{index}]");
        if raw.kind != "resources" {
            return Err(PackError::Unsupported(format!(
                "{context}.type {:?}; only \"resources\" is supported",
                raw.kind
            )));
        }
        let uuid = parse_uuid(raw.uuid, &format!("{context}.uuid"))?;
        let description = raw
            .description
            .map(|text| {
                validate_text(
                    text,
                    &format!("{context}.description"),
                    MAX_DESCRIPTION_BYTES,
                    true,
                )
            })
            .transpose()?;
        let entry = raw
            .entry
            .map(|text| parse_pack_path(text, &format!("{context}.entry")))
            .transpose()?;
        Ok(Self {
            kind: ModuleType::Resources,
            uuid,
            version: raw.version,
            description,
            entry,
        })
    }
}

#[derive(Deserialize)]
struct RawManifest {
    format_version: u32,
    header: RawHeader,
    modules: Vec<RawModule>,
}

#[derive(Deserialize)]
struct RawHeader {
    uuid: String,
    name: String,
    description: String,
    version: PackVersion,
    min_engine_version: PackVersion,
}

#[derive(Deserialize)]
struct RawModule {
    #[serde(rename = "type")]
    kind: String,
    uuid: String,
    version: PackVersion,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    entry: Option<String>,
}

/// Why a pack or manifest was rejected.
#[derive(Debug)]
pub enum PackError {
    /// Reading the pack directory or manifest failed.
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    /// The manifest exceeded a size limit.
    TooLarge { context: String, limit: usize },
    /// The manifest is not valid JSON or does not match the typed schema.
    Json(serde_json::Error),
    /// The JSON is well formed but the manifest does not match the schema.
    Schema(String),
    /// The manifest is well formed but uses a feature outside this slice.
    Unsupported(String),
}

impl fmt::Display for PackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "cannot read {}: {source}", path.display()),
            Self::TooLarge { context, limit } => {
                write!(f, "{context} exceeds the {limit}-byte limit")
            }
            Self::Json(source) => write!(f, "invalid JSON: {source}"),
            Self::Schema(message) => write!(f, "invalid resource-pack manifest: {message}"),
            Self::Unsupported(message) => {
                write!(f, "unsupported resource-pack manifest: {message}")
            }
        }
    }
}

impl std::error::Error for PackError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Json(source) => Some(source),
            _ => None,
        }
    }
}

fn schema(message: impl Into<String>) -> PackError {
    PackError::Schema(message.into())
}

fn validate_text(
    text: String,
    context: &str,
    max_bytes: usize,
    allow_empty: bool,
) -> Result<String, PackError> {
    if text.len() > max_bytes {
        return Err(schema(format!(
            "{context} is {} UTF-8 bytes; the limit is {max_bytes}",
            text.len()
        )));
    }
    if text.contains('\0') {
        return Err(schema(format!(
            "{context} must not contain a NUL character"
        )));
    }
    if !allow_empty && text.trim().is_empty() {
        return Err(schema(format!("{context} must not be empty")));
    }
    Ok(text)
}

fn parse_uuid(text: String, context: &str) -> Result<Uuid, PackError> {
    let bytes = text.as_bytes();
    if bytes.len() != 36 {
        return Err(schema(format!(
            "{context} must be a canonical 8-4-4-4-12 UUID, got {text:?}"
        )));
    }
    for (index, byte) in bytes.iter().enumerate() {
        let valid = match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        };
        if !valid {
            return Err(schema(format!(
                "{context} must be a canonical 8-4-4-4-12 UUID, got {text:?}"
            )));
        }
    }
    Ok(Uuid(text.to_ascii_lowercase()))
}

fn parse_semver_triple(text: &str) -> Result<[u16; 3], String> {
    let mut parts = text.split('.');
    let mut components = [0u16; 3];
    for (index, component) in components.iter_mut().enumerate() {
        let part = parts
            .next()
            .ok_or_else(|| format!("{text:?} is not a numeric MAJOR.MINOR.PATCH version"))?;
        if part.is_empty()
            || !part.bytes().all(|byte| byte.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
        {
            return Err(format!(
                "{text:?} is not a numeric MAJOR.MINOR.PATCH version"
            ));
        }
        *component = part
            .parse::<u16>()
            .map_err(|_| format!("{text:?} component {index} is outside 0..=65535"))?;
    }
    if parts.next().is_some() {
        return Err(format!(
            "{text:?} is not a numeric MAJOR.MINOR.PATCH version"
        ));
    }
    Ok(components)
}

/// Validate one portable pack-relative path.
///
/// Shared with [`crate::pack_ui`], which adds a `ui/` prefix and `.json`
/// suffix check on top of the same rules.
pub(crate) fn parse_pack_path(text: String, context: &str) -> Result<PackPath, PackError> {
    if text.is_empty() {
        return Err(schema(format!("{context} must not be empty")));
    }
    if text.len() > MAX_PATH_BYTES {
        return Err(schema(format!(
            "{context} is {} UTF-8 bytes; the limit is {MAX_PATH_BYTES}",
            text.len()
        )));
    }
    if text.starts_with('/') {
        return Err(schema(format!("{context} must be relative, got {text:?}")));
    }
    for character in text.chars() {
        if character.is_control()
            || matches!(character, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        {
            return Err(schema(format!(
                "{context} contains a forbidden character {character:?}"
            )));
        }
    }
    for component in text.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(schema(format!(
                "{context} has an empty, `.` or `..` component: {text:?}"
            )));
        }
        if component.ends_with(' ') || component.ends_with('.') {
            return Err(schema(format!(
                "{context} component {component:?} must not end with a space or dot"
            )));
        }
        let stem = component
            .split_once('.')
            .map_or(component, |(stem, _)| stem)
            .to_ascii_lowercase();
        if is_windows_reserved_name(&stem) {
            return Err(schema(format!(
                "{context} component {component:?} is a reserved device name"
            )));
        }
    }
    Ok(PackPath(text))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    const ARRAY_MANIFEST: &str = r#"{
        "format_version": 2,
        "header": {
            "name": "Synthetic Slate Pack",
            "description": "Hand-written fixture for the Lithicraft manifest reader.",
            "uuid": "3f2a9c1e-7b4d-4e8a-9c6f-1d2b3a4c5e6f",
            "version": [1, 2, 3],
            "min_engine_version": [1, 20, 80]
        },
        "modules": [
            {
                "type": "resources",
                "uuid": "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d",
                "version": [1, 0, 0],
                "description": "Synthetic module."
            }
        ]
    }"#;

    const STRING_MANIFEST: &str = r#"{
        "format_version": 2,
        "header": {
            "name": "Synthetic Semver Pack",
            "description": "Hand-written string-version fixture.",
            "uuid": "5e6f7a8b-9c0d-4e1f-8a2b-3c4d5e6f7a8b",
            "version": "1.2.3",
            "min_engine_version": "1.20.80"
        },
        "modules": [
            {
                "type": "resources",
                "uuid": "0f1e2d3c-4b5a-4968-8776-5a4b3c2d1e0f",
                "version": "1.0.0",
                "entry": "textures/slate"
            }
        ]
    }"#;

    fn parse_ok(json: &str) -> Manifest {
        Manifest::from_json_bytes(json.as_bytes()).expect("manifest should parse")
    }

    fn parse_err(json: &str, needle: &str) {
        let error =
            Manifest::from_json_bytes(json.as_bytes()).expect_err("manifest should be rejected");
        let message = error.to_string();
        assert!(
            message.contains(needle),
            "expected an error containing {needle:?}, got {message:?}"
        );
    }

    fn replaced(source: &str, from: &str, to: &str) -> String {
        assert!(source.contains(from), "fixture does not contain {from:?}");
        source.replacen(from, to, 1)
    }

    #[test]
    fn accepts_documented_array_shape() {
        let manifest = parse_ok(ARRAY_MANIFEST);
        assert_eq!(manifest.format_version, 2);
        assert_eq!(
            manifest.header.uuid.as_str(),
            "3f2a9c1e-7b4d-4e8a-9c6f-1d2b3a4c5e6f"
        );
        assert_eq!(manifest.header.name, "Synthetic Slate Pack");
        assert_eq!(
            manifest.header.description,
            "Hand-written fixture for the Lithicraft manifest reader."
        );
        assert_eq!(
            manifest.header.version,
            PackVersion {
                major: 1,
                minor: 2,
                patch: 3,
                form: VersionForm::Array
            }
        );
        assert_eq!(manifest.header.min_engine_version.to_string(), "1.20.80");
        assert_eq!(manifest.modules.len(), 1);
        let module = &manifest.modules[0];
        assert_eq!(module.kind, ModuleType::Resources);
        assert_eq!(module.uuid.as_str(), "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d");
        assert_eq!(module.version.to_string(), "1.0.0");
        assert_eq!(module.description.as_deref(), Some("Synthetic module."));
        assert_eq!(module.entry, None);
    }

    #[test]
    fn accepts_numeric_semver_strings_and_relative_entry() {
        let manifest = parse_ok(STRING_MANIFEST);
        assert_eq!(manifest.header.version.form, VersionForm::String);
        assert_eq!(manifest.header.version.to_string(), "1.2.3");
        assert_eq!(manifest.header.min_engine_version.major, 1);
        assert_eq!(manifest.header.min_engine_version.minor, 20);
        assert_eq!(manifest.header.min_engine_version.patch, 80);
        assert_eq!(
            manifest.modules[0].entry,
            Some(PackPath("textures/slate".to_owned()))
        );
    }

    #[test]
    fn tolerates_one_utf8_bom() {
        let with_bom = format!("\u{feff}{ARRAY_MANIFEST}");
        assert_eq!(parse_ok(&with_bom), parse_ok(ARRAY_MANIFEST));
        let double_bom = format!("\u{feff}\u{feff}{ARRAY_MANIFEST}");
        parse_err(&double_bom, "invalid JSON");
    }

    #[test]
    fn ignores_documented_extensions_and_unknown_fields() {
        let json = replaced(
            ARRAY_MANIFEST,
            "\"format_version\": 2,",
            "\"format_version\": 2, \"metadata\": {\"authors\": [\"Synthetic\"], \"nested\": [1, 2, 3]}, \"dependencies\": [{\"uuid\": \"11111111-1111-4111-8111-111111111111\", \"version\": [1, 0, 0]}], \"subpacks\": [{\"folder_name\": \"high\", \"name\": \"High\", \"memory_tier\": 2}], \"capabilities\": [\"pbr\"], \"extension_field\": true,",
        );
        let json = replaced(
            &json,
            "\"min_engine_version\": [1, 20, 80]",
            "\"min_engine_version\": [1, 20, 80], \"pack_scope\": \"any\"",
        );
        let json = replaced(
            &json,
            "\"description\": \"Synthetic module.\"",
            "\"description\": \"Synthetic module.\", \"language\": \"en_US\"",
        );
        assert_eq!(parse_ok(&json), parse_ok(ARRAY_MANIFEST));
    }

    #[test]
    fn uuid_spelling_is_canonical_and_case_insensitive() {
        let uppercase = replaced(
            ARRAY_MANIFEST,
            "3f2a9c1e-7b4d-4e8a-9c6f-1d2b3a4c5e6f",
            "3F2A9C1E-7B4D-4E8A-9C6F-1D2B3A4C5E6F",
        );
        let manifest = parse_ok(&uppercase);
        assert_eq!(
            manifest.header.uuid.as_str(),
            "3f2a9c1e-7b4d-4e8a-9c6f-1d2b3a4c5e6f"
        );

        for bad in [
            "3f2a9c1e7b4d4e8a9c6f1d2b3a4c5e6f",
            "{3f2a9c1e-7b4d-4e8a-9c6f-1d2b3a4c5e6f}",
            "3f2a9c1e-7b4d-4e8a-9c6f-1d2b3a4c5e6g",
            "3f2a9c1e-7b4d-4e8a9c6f-1d2b3a4c5e6f",
        ] {
            let json = replaced(ARRAY_MANIFEST, "3f2a9c1e-7b4d-4e8a-9c6f-1d2b3a4c5e6f", bad);
            parse_err(&json, "canonical 8-4-4-4-12 UUID");
        }
    }

    #[test]
    fn rejects_other_format_versions() {
        for (from, to, needle) in [
            (
                "\"format_version\": 2",
                "\"format_version\": 1",
                "format_version 1",
            ),
            (
                "\"format_version\": 2",
                "\"format_version\": 3",
                "format_version 3",
            ),
            (
                "\"format_version\": 2",
                "\"format_version\": \"2\"",
                "invalid type",
            ),
            (
                "\"format_version\": 2",
                "\"format_version\": [2, 0, 0]",
                "invalid type",
            ),
            (
                "\"format_version\": 2",
                "\"format_version\": 2.0",
                "invalid type",
            ),
        ] {
            parse_err(&replaced(ARRAY_MANIFEST, from, to), needle);
        }
    }

    #[test]
    fn requires_every_header_field() {
        for (from, needle) in [
            (
                "\"name\": \"Synthetic Slate Pack\",",
                "missing field `name`",
            ),
            (
                "\"description\": \"Hand-written fixture for the Lithicraft manifest reader.\",",
                "missing field `description`",
            ),
            (
                "\"uuid\": \"3f2a9c1e-7b4d-4e8a-9c6f-1d2b3a4c5e6f\",",
                "missing field `uuid`",
            ),
            ("\"version\": [1, 2, 3],", "missing field `version`"),
            (
                ",\n            \"min_engine_version\": [1, 20, 80]",
                "missing field `min_engine_version`",
            ),
        ] {
            parse_err(&replaced(ARRAY_MANIFEST, from, ""), needle);
        }
    }

    #[test]
    fn header_name_must_not_be_blank() {
        parse_err(
            &replaced(ARRAY_MANIFEST, "Synthetic Slate Pack", "   "),
            "header.name must not be empty",
        );
        parse_err(
            &replaced(ARRAY_MANIFEST, "Synthetic Slate Pack", ""),
            "header.name must not be empty",
        );
    }

    #[test]
    fn description_may_be_empty_but_has_a_limit() {
        let json = replaced(
            ARRAY_MANIFEST,
            "Hand-written fixture for the Lithicraft manifest reader.",
            "",
        );
        assert_eq!(parse_ok(&json).header.description, "");

        let long = "d".repeat(MAX_DESCRIPTION_BYTES + 1);
        let json = replaced(
            ARRAY_MANIFEST,
            "Hand-written fixture for the Lithicraft manifest reader.",
            &long,
        );
        parse_err(&json, "header.description is");
    }

    #[test]
    fn rejects_non_resources_modules() {
        parse_err(
            &replaced(
                ARRAY_MANIFEST,
                "\"type\": \"resources\"",
                "\"type\": \"data\"",
            ),
            "only \"resources\" is supported",
        );
        parse_err(
            &replaced(ARRAY_MANIFEST, "\"type\": \"resources\"", "\"type\": 4"),
            "invalid type",
        );
    }

    #[test]
    fn modules_must_be_non_empty_and_bounded() {
        let empty = r#"{
            "format_version": 2,
            "header": {
                "name": "Empty",
                "description": "",
                "uuid": "3f2a9c1e-7b4d-4e8a-9c6f-1d2b3a4c5e6f",
                "version": [1, 0, 0],
                "min_engine_version": [1, 20, 80]
            },
            "modules": []
        }"#;
        parse_err(empty, "at least one resources module");

        let mut modules = Vec::new();
        for index in 0..=MAX_MODULES {
            modules.push(format!(
                r#"{{"type":"resources","uuid":"00000000-0000-4000-8000-{index:012x}","version":[1,0,0]}}"#
            ));
        }
        let json = format!(
            r#"{{"format_version":2,"header":{{"name":"Many","description":"","uuid":"3f2a9c1e-7b4d-4e8a-9c6f-1d2b3a4c5e6f","version":[1,0,0],"min_engine_version":[1,20,80]}},"modules":[{}]}}"#,
            modules.join(",")
        );
        parse_err(&json, "the limit is 32");
    }

    #[test]
    fn rejects_duplicate_uuids() {
        let module_uuid_repeated = replaced(
            ARRAY_MANIFEST,
            "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d",
            "3f2a9c1e-7b4d-4e8a-9c6f-1d2b3a4c5e6f",
        );
        parse_err(
            &module_uuid_repeated,
            "duplicates the header or another module",
        );
    }

    #[test]
    fn rejects_bad_version_forms() {
        for (from, to, needle) in [
            ("[1, 2, 3]", "[1, 2]", "invalid length 2"),
            ("[1, 2, 3]", "[1, 2, 3, 4]", "invalid length 4"),
            ("[1, 2, 3]", "[1, -2, 3]", "expected u16"),
            ("[1, 2, 3]", "[1, 2.0, 3]", "expected u16"),
            ("[1, 2, 3]", "[1, 65536, 3]", "expected u16"),
            ("[1, 2, 3]", "[1, \"2\", 3]", "expected u16"),
            (
                "[1, 2, 3]",
                "2",
                "three integer components or a numeric MAJOR.MINOR.PATCH string",
            ),
        ] {
            parse_err(&replaced(ARRAY_MANIFEST, from, to), needle);
        }

        for (bad, needle) in [
            ("1.2", "numeric MAJOR.MINOR.PATCH"),
            ("1.2.3.4", "numeric MAJOR.MINOR.PATCH"),
            ("1..3", "numeric MAJOR.MINOR.PATCH"),
            ("1.02.3", "numeric MAJOR.MINOR.PATCH"),
            ("1.2.3-beta", "numeric MAJOR.MINOR.PATCH"),
            ("1.2.3+build", "numeric MAJOR.MINOR.PATCH"),
            (" 1.2.3", "numeric MAJOR.MINOR.PATCH"),
            ("1.2.-3", "numeric MAJOR.MINOR.PATCH"),
            ("1.2.65536", "outside 0..=65535"),
        ] {
            let json = replaced(STRING_MANIFEST, "\"1.2.3\"", &format!("{bad:?}"));
            parse_err(&json, needle);
        }
    }

    #[test]
    fn accepts_version_component_edges() {
        let json = replaced(ARRAY_MANIFEST, "[1, 2, 3]", "[0, 65535, 0]");
        let manifest = parse_ok(&json);
        assert_eq!(manifest.header.version.to_string(), "0.65535.0");
    }

    #[test]
    fn validates_optional_entry_paths() {
        let valid = [
            "textures/slate",
            "textures/slate.tga",
            "a/b/c/d.png",
            "spaces are fine/inside.png",
            "unicode/\u{00e9}.png",
        ];
        for entry in valid {
            let json = replaced(
                STRING_MANIFEST,
                "\"entry\": \"textures/slate\"",
                &format!("\"entry\": {entry:?}"),
            );
            let manifest = parse_ok(&json);
            assert_eq!(
                manifest.modules[0].entry.as_ref().map(PackPath::as_str),
                Some(entry)
            );
        }

        let invalid = [
            "",
            "/etc/passwd",
            "../escape",
            "textures/../../escape",
            "textures/./slate",
            "textures//slate",
            "textures/",
            "textures\\slate",
            "C:/slate",
            "textures/slate:stream",
            "textures/CON",
            "textures/nul.png",
            "textures/slate.",
            "textures/slate ",
            "textures/*.png",
        ];
        for entry in invalid {
            let json = replaced(
                STRING_MANIFEST,
                "\"entry\": \"textures/slate\"",
                &format!("\"entry\": {entry:?}"),
            );
            parse_err(&json, ".entry");
        }
    }

    #[test]
    fn rejects_duplicate_supported_fields() {
        let duplicate = replaced(
            ARRAY_MANIFEST,
            "\"name\": \"Synthetic Slate Pack\",",
            "\"name\": \"Synthetic Slate Pack\", \"name\": \"Duplicate\",",
        );
        parse_err(&duplicate, "duplicate field");
    }

    #[test]
    fn rejects_json_syntax_errors_without_panicking() {
        for json in [
            "{}",
            "[]",
            "{\"a\":1} trailing",
            "{\"a\":01}",
            "{\"format_version\":2.0}",
            "{\"format_version\":-1}",
            "{\"format_version\":\"2\"}",
            "{\"a\":\"\\q\"}",
            "{\"a\":\"\\uD800\"}",
            "{\"a\":\"line\nbreak\"}",
            "{\"a\":tru}",
            "{\"a\":}",
            "",
        ] {
            parse_err(json, "invalid JSON");
        }
    }

    #[test]
    fn handles_unicode_escapes_and_surrogate_pairs() {
        let json = replaced(
            ARRAY_MANIFEST,
            "Synthetic Slate Pack",
            "Paper \\u00e9 \\uD83E\\uDD98",
        );
        let manifest = parse_ok(&json);
        assert_eq!(manifest.header.name, "Paper \u{00e9} \u{1f998}");
    }

    #[test]
    fn skips_deeply_nested_ignored_values() {
        let mut deep = String::new();
        for _ in 0..200 {
            deep.push('[');
        }
        deep.push('0');
        for _ in 0..200 {
            deep.push(']');
        }
        let json = replaced(
            ARRAY_MANIFEST,
            "\"format_version\": 2,",
            &format!("\"format_version\": 2, \"deep\": {deep},"),
        );
        assert_eq!(parse_ok(&json), parse_ok(ARRAY_MANIFEST));
    }

    #[test]
    fn enforces_manifest_size_limit() {
        let oversized = vec![b' '; MAX_MANIFEST_BYTES + 1];
        let error = Manifest::from_json_bytes(&oversized).expect_err("must be rejected");
        assert!(matches!(error, PackError::TooLarge { .. }));
    }

    #[test]
    fn every_prefix_errors_without_panicking() {
        for end in 0..ARRAY_MANIFEST.len() {
            let _ = Manifest::from_json_bytes(&ARRAY_MANIFEST.as_bytes()[..end]);
        }
    }

    #[test]
    fn rejects_non_utf8_manifest_bytes() {
        let mut bytes = ARRAY_MANIFEST.as_bytes().to_vec();
        let position = bytes
            .iter()
            .position(|byte| *byte == b'S')
            .expect("fixture has an S");
        bytes[position] = 0xFF;
        let error = Manifest::from_json_bytes(&bytes).expect_err("must be rejected");
        assert!(error.to_string().contains("invalid JSON"), "{error}");
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "lithicraft-pack-test-{}-{tag}-{serial}",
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

    #[test]
    fn opens_a_directory_backed_pack() {
        let dir = TempDir::new("valid");
        fs::write(dir.path().join(MANIFEST_FILE_NAME), ARRAY_MANIFEST).unwrap();
        let pack = ResourcePack::open_dir(dir.path()).expect("pack should open");
        assert_eq!(pack.root(), dir.path());
        assert_eq!(pack.manifest().header.name, "Synthetic Slate Pack");
    }

    #[test]
    fn missing_manifest_is_an_io_error() {
        let dir = TempDir::new("missing");
        let error = ResourcePack::open_dir(dir.path()).expect_err("must be rejected");
        assert!(matches!(error, PackError::Io { .. }), "{error}");
        assert!(error.to_string().contains(MANIFEST_FILE_NAME), "{error}");
    }

    #[test]
    fn pack_root_must_be_a_directory() {
        let dir = TempDir::new("not-dir");
        let file = dir.path().join("pack-file");
        fs::write(&file, b"not a directory").unwrap();
        let error = ResourcePack::open_dir(&file).expect_err("must be rejected");
        assert!(error.to_string().contains("is not a directory"), "{error}");
    }

    #[test]
    fn manifest_must_be_a_regular_file() {
        let dir = TempDir::new("manifest-dir");
        fs::create_dir(dir.path().join(MANIFEST_FILE_NAME)).unwrap();
        let error = ResourcePack::open_dir(dir.path()).expect_err("must be rejected");
        assert!(error.to_string().contains("not a regular file"), "{error}");
    }

    #[test]
    fn oversized_file_is_rejected_before_parsing() {
        let dir = TempDir::new("oversized");
        fs::write(
            dir.path().join(MANIFEST_FILE_NAME),
            vec![b' '; MAX_MANIFEST_BYTES + 1],
        )
        .unwrap();
        let error = ResourcePack::open_dir(dir.path()).expect_err("must be rejected");
        assert!(matches!(error, PackError::TooLarge { .. }), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_manifest_is_rejected() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new("symlink");
        let outside = TempDir::new("symlink-target");
        let target = outside.path().join("manifest.json");
        fs::write(&target, ARRAY_MANIFEST).unwrap();
        symlink(&target, dir.path().join(MANIFEST_FILE_NAME)).unwrap();
        let error = ResourcePack::open_dir(dir.path()).expect_err("must be rejected");
        assert!(error.to_string().contains("not a symlink"), "{error}");
    }
}
