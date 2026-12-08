//! Offline, directory-backed Bedrock resource-pack language files.
//!
//! This module reads one `texts/<locale>.lang` file from a directory-backed
//! resource pack and resolves entries from it. It is deliberately not a pack
//! loader or a client feature: it does not read `manifest.json` or
//! `texts/languages.json`, does not open `.mcpack` or zip archives, does not
//! merge packs or resolve override order, and does not fetch anything over the
//! network. It has no rendering, UI, or game-state dependency.
//!
//! # Schema basis
//!
//! The location and naming follow Microsoft's official Bedrock creator
//! documentation, "Comprehensive List of Pack Contents"
//! (<https://learn.microsoft.com/en-us/minecraft/creator/documents/comprehensivepackcontents>),
//! whose pack trees show `texts` containing `languages.json`, `en_US.lang`, and
//! `<language>.lang`, and which states: "Only English (en_US.lang) is required.
//! If you want to support other languages you can make other xx_YY.lang files
//! and then edit the languages.json file to tell the game you support them."
//! The same page lists the locale codes it currently supports, all in `xx_YY`
//! form (`en_US`, `de_DE`, `pt_BR`, `zh_TW`, `nb_NO`, `uk_UA`, and so on).
//!
//! The line syntax follows "Preparing Raw Text for Localization"
//! (<https://learn.microsoft.com/en-us/minecraft/creator/documents/preparingrawtextforlocalization>),
//! which states: "The string name (key/ID) starts at the beginning of a line and
//! end with an equals = sign. It must be unique when compared with all other
//! names within the file." and "`<tab>#` is the required terminator for our
//! parser to recognize the string." It also says that comments are added "by
//! adding two more hashtag characters at the end of the line", and that the
//! file "must be saved in UTF-8 encoding".
//!
//! # Ambiguities and how this slice resolves them
//!
//! The documentation's prose requires a tab before the `#`, while its own
//! examples show a space instead, and shipped packs write bare `key=value`
//! lines with no terminator at all. This slice therefore accepts a line whose
//! value runs to
//! the end of the line, and accepts the documented terminator only in its
//! documented spelling: a tab followed by `#` (no comment) or by `##` and an
//! optional comment. Any other tab is rejected rather than guessed at. Comments
//! are validated for shape and otherwise ignored; they are not stored.
//!
//! The documentation says processing fails on a UTF-8 byte-order mark, but at
//! least one `.lang` file shipped in the 1.21.11401.0 Windows build begins with
//! one. Like the other pack readers in this crate, this reader strips exactly
//! one leading UTF-8 BOM. That is a deliberate tolerance, not a claim about
//! what the game accepts.
//!
//! # Supported compatibility surface
//!
//! * A pack is an existing directory. A language file is
//!   `texts/<locale>.lang` inside it, where `<locale>` is a [`Locale`]: exactly
//!   two lowercase ASCII letters, an underscore, and two uppercase ASCII
//!   letters (`xx_YY`). The locale string is validated before it is joined to
//!   any path, so it cannot contain separators, dot components, or other
//!   traversal syntax. The file must be a regular file, not a symlink, must
//!   resolve inside the pack directory, and must be at most
//!   [`MAX_LANG_BYTES`] bytes.
//! * The file is UTF-8. One leading BOM is stripped. Invalid UTF-8 is rejected
//!   with the line number of the first bad byte. Lines end with `\n`; one
//!   trailing `\r` per line is stripped so CRLF files parse.
//! * Empty lines are skipped. Every other line must contain `=`; the key is
//!   everything before the first `=`, and the value is everything after it, so
//!   a value may contain `=`.
//! * A key is 1 to [`MAX_KEY_BYTES`] bytes of printable non-space ASCII and
//!   must be unique in the file. Leading or trailing spaces around the `=` are
//!   rejected, as the documentation instructs. A duplicate key is an error that
//!   names both lines; later entries never silently shadow earlier ones.
//! * A value is 0 to [`MAX_VALUE_BYTES`] bytes of UTF-8 with no control
//!   characters. Values are otherwise kept verbatim: leading spaces after the
//!   `=` are rejected per the documentation, while trailing spaces, punctuation,
//!   and placeholder syntax such as `%1$s` are preserved exactly. Nothing is
//!   interpolated, escaped, or localized.
//! * A file holds at most [`MAX_ENTRIES`] entries. Entries are stored sorted by
//!   key.
//! * [`LanguageFile::open_pack_dir`] reads exactly the requested locale.
//!   [`LanguageFile::open_pack_dir_or_default`] adds one resolution step: if the
//!   requested file is missing, it reads [`DEFAULT_LOCALE`] (`en_US`) instead.
//!   There is no other fallback: a present but invalid file is an error, a
//!   missing key is not filled from `en_US`, and a missing regional variant is
//!   not satisfied by its base language (`de_AT` does not resolve to
//!   `de_DE`).
//!
//! Every size and count above is a bound of this slice, not a claim about what
//! Minecraft accepts. The path checks are best-effort against a concurrently
//! modified pack; this is not a filesystem sandbox. This reader does not read
//! `texts/languages.json`, does not check that a locale is one of the
//! documentation's supported codes, does not require an `en_US.lang`, and does
//! not claim that entries match any UI definition or stock game key.
//!
//! # Fixture
//!
//! `fixtures/pack-localization/` holds an original, hand-written pack with an
//! `en_US.lang` and a partial `de_DE.lang`. Its keys and text are written for
//! this repository, not taken from the game or from a third-party pack.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::str::FromStr;

/// Pack-relative directory that holds language files.
pub const TEXTS_DIR: &str = "texts";

/// Locale used when a requested locale file is missing.
pub const DEFAULT_LOCALE: &str = "en_US";

/// Largest accepted `texts/<locale>.lang` file, in bytes.
pub const MAX_LANG_BYTES: usize = 512 * 1024;

/// Largest accepted number of entries in one language file.
pub const MAX_ENTRIES: usize = 8192;

/// Largest accepted key length, in UTF-8 bytes.
pub const MAX_KEY_BYTES: usize = 128;

/// Largest accepted value length, in UTF-8 bytes.
pub const MAX_VALUE_BYTES: usize = 4096;

/// A validated `xx_YY` locale code.
///
/// The form is the one Microsoft's pack documentation uses for `.lang` files:
/// two lowercase ASCII letters, an underscore, and two uppercase ASCII letters.
/// Codes outside that shape (`en`, `en_us`, `en-US`, `en_US.UTF-8`, paths) are
/// rejected, so a locale can be joined to a path without further checks.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Locale {
    code: String,
}

impl Locale {
    /// Validate a locale code of the form `xx_YY`.
    pub fn parse(code: &str) -> Result<Self, LangError> {
        let bytes = code.as_bytes();
        let shape_ok = bytes.len() == 5
            && bytes[0].is_ascii_lowercase()
            && bytes[1].is_ascii_lowercase()
            && bytes[2] == b'_'
            && bytes[3].is_ascii_uppercase()
            && bytes[4].is_ascii_uppercase();
        if !shape_ok {
            return Err(LangError::Locale(code.to_owned()));
        }
        Ok(Self {
            code: code.to_owned(),
        })
    }

    /// The default locale, [`DEFAULT_LOCALE`].
    pub fn en_us() -> Self {
        Self::parse(DEFAULT_LOCALE).expect("the default locale is well formed")
    }

    /// The locale code.
    pub fn as_str(&self) -> &str {
        &self.code
    }

    /// The pack-relative path of this locale's language file.
    pub fn lang_path(&self) -> String {
        format!("{TEXTS_DIR}/{}.lang", self.code)
    }
}

impl Default for Locale {
    fn default() -> Self {
        Self::en_us()
    }
}

impl fmt::Display for Locale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.code)
    }
}

impl FromStr for Locale {
    type Err = LangError;

    fn from_str(code: &str) -> Result<Self, Self::Err> {
        Self::parse(code)
    }
}

/// One parsed entry, with the line it came from for error reporting.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    value: String,
    line: usize,
}

/// A parsed `texts/<locale>.lang` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanguageFile {
    locale: Locale,
    entries: BTreeMap<String, Entry>,
}

impl LanguageFile {
    /// Parse and validate a language file from its raw bytes.
    ///
    /// The locale is recorded but does not affect parsing; it only names the
    /// file the entries came from.
    pub fn from_lang_bytes(locale: Locale, bytes: &[u8]) -> Result<Self, LangError> {
        if bytes.len() > MAX_LANG_BYTES {
            return Err(LangError::TooLarge {
                context: "language file".to_owned(),
                limit: MAX_LANG_BYTES,
            });
        }
        let bytes = strip_bom(bytes);
        let text = std::str::from_utf8(bytes).map_err(|error| LangError::Utf8 {
            line: line_number_at(bytes, error.valid_up_to()),
        })?;
        let mut entries: BTreeMap<String, Entry> = BTreeMap::new();
        for (index, raw_line) in text.split('\n').enumerate() {
            let line = index + 1;
            let raw_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if raw_line.is_empty() {
                continue;
            }
            let Some((key, rest)) = raw_line.split_once('=') else {
                return Err(LangError::Schema(format!(
                    "line {line}: expected a `key=value` line"
                )));
            };
            validate_key(key, line)?;
            let value = strip_terminator(rest, line)?;
            validate_value(value, line)?;
            if !entries.contains_key(key) && entries.len() == MAX_ENTRIES {
                return Err(LangError::TooMany {
                    context: format!("language file at line {line}"),
                    limit: MAX_ENTRIES,
                });
            }
            if let Some(previous) = entries.get(key) {
                return Err(LangError::Schema(format!(
                    "line {line}: duplicate key {key:?}, first defined on line {}",
                    previous.line
                )));
            }
            entries.insert(
                key.to_owned(),
                Entry {
                    value: value.to_owned(),
                    line,
                },
            );
        }
        Ok(Self { locale, entries })
    }

    /// Read and validate `texts/<locale>.lang` from a pack directory.
    ///
    /// The file must be a regular file, not a symlink, must resolve inside the
    /// pack directory, and must be at most [`MAX_LANG_BYTES`] bytes.
    pub fn open_pack_dir(root: impl AsRef<Path>, locale: &Locale) -> Result<Self, LangError> {
        let root = root.as_ref();
        let metadata = fs::metadata(root).map_err(|source| LangError::Io {
            path: root.to_path_buf(),
            source,
        })?;
        if !metadata.is_dir() {
            return Err(LangError::Schema(format!(
                "pack root {} is not a directory",
                root.display()
            )));
        }
        let canonical = fs::canonicalize(root).map_err(|source| LangError::Io {
            path: root.to_path_buf(),
            source,
        })?;
        let relative = locale.lang_path();
        let bytes = read_contained_file(&canonical, &relative, MAX_LANG_BYTES, "language file")?;
        Self::from_lang_bytes(locale.clone(), &bytes)
    }

    /// Read the requested locale, falling back to [`DEFAULT_LOCALE`] when that
    /// file is missing.
    ///
    /// Only a missing file falls back. A file that exists but cannot be read or
    /// parsed is an error, and entries missing from a present file are not
    /// filled from the default locale.
    pub fn open_pack_dir_or_default(
        root: impl AsRef<Path>,
        requested: &Locale,
    ) -> Result<Self, LangError> {
        let root = root.as_ref();
        match Self::open_pack_dir(root, requested) {
            Ok(file) => Ok(file),
            Err(error) => {
                let missing = matches!(
                    &error,
                    LangError::Io { source, .. }
                        if source.kind() == std::io::ErrorKind::NotFound
                );
                if missing && *requested != Locale::en_us() {
                    Self::open_pack_dir(root, &Locale::en_us())
                } else {
                    Err(error)
                }
            }
        }
    }

    /// The locale this file was read for.
    pub fn locale(&self) -> &Locale {
        &self.locale
    }

    /// The value for `key`, if the file defines it.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(|entry| entry.value.as_str())
    }

    /// The value for `key`, or an error naming the missing key.
    pub fn text(&self, key: &str) -> Result<&str, LangError> {
        self.get(key)
            .ok_or_else(|| LangError::MissingKey(key.to_owned()))
    }

    /// The number of entries in the file.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the file has no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// All entries, sorted by key.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &str)> + '_ {
        self.entries
            .iter()
            .map(|(key, entry)| (key.as_str(), entry.value.as_str()))
    }
}

/// Why a language file could not be read or parsed.
#[derive(Debug)]
pub enum LangError {
    /// Reading the pack directory or language file failed.
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    /// A language file exceeded a byte limit.
    TooLarge { context: String, limit: usize },
    /// A language file exceeded a count limit.
    TooMany { context: String, limit: usize },
    /// The bytes are not UTF-8.
    Utf8 { line: usize },
    /// The text is UTF-8 but does not match the supported syntax.
    Schema(String),
    /// The locale code is not of the form `xx_YY`.
    Locale(String),
    /// The requested key is not defined.
    MissingKey(String),
}

impl fmt::Display for LangError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "cannot read {}: {source}", path.display()),
            Self::TooLarge { context, limit } => {
                write!(f, "{context} exceeds the {limit}-byte limit")
            }
            Self::TooMany { context, limit } => {
                write!(f, "{context} exceeds the {limit}-entry limit")
            }
            Self::Utf8 { line } => {
                write!(f, "language file is not UTF-8: invalid byte on line {line}")
            }
            Self::Schema(message) => write!(f, "invalid language file: {message}"),
            Self::Locale(code) => write!(
                f,
                "unsupported locale {code:?}: expected two lowercase ASCII letters, an underscore, and two uppercase ASCII letters (xx_YY)"
            ),
            Self::MissingKey(key) => write!(f, "no language entry named {key:?}"),
        }
    }
}

impl std::error::Error for LangError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

fn strip_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(bytes)
}

fn line_number_at(bytes: &[u8], offset: usize) -> usize {
    1 + bytes[..offset.min(bytes.len())]
        .iter()
        .filter(|&&byte| byte == b'\n')
        .count()
}

fn validate_key(key: &str, line: usize) -> Result<(), LangError> {
    if key.is_empty() {
        return Err(LangError::Schema(format!("line {line}: key is empty")));
    }
    if key.len() > MAX_KEY_BYTES {
        return Err(LangError::TooLarge {
            context: format!("line {line}: key"),
            limit: MAX_KEY_BYTES,
        });
    }
    if let Some(character) = key
        .chars()
        .find(|character| !matches!(character, '!'..='~'))
    {
        return Err(LangError::Schema(format!(
            "line {line}: key {key:?} contains {character:?}; keys are printable non-space ASCII"
        )));
    }
    Ok(())
}

/// Split the documented tab-hash terminator off a value.
fn strip_terminator(rest: &str, line: usize) -> Result<&str, LangError> {
    let Some(tab) = rest.find('\t') else {
        return Ok(rest);
    };
    let (value, tail) = rest.split_at(tab);
    let tail = &tail[1..];
    if tail == "#" || tail.starts_with("##") {
        Ok(value)
    } else {
        Err(LangError::Schema(format!(
            "line {line}: a tab may only introduce the documented `#` or `##` comment terminator"
        )))
    }
}

fn validate_value(value: &str, line: usize) -> Result<(), LangError> {
    if value.len() > MAX_VALUE_BYTES {
        return Err(LangError::TooLarge {
            context: format!("line {line}: value"),
            limit: MAX_VALUE_BYTES,
        });
    }
    if value.starts_with(' ') {
        return Err(LangError::Schema(format!(
            "line {line}: value must not start with a space"
        )));
    }
    if let Some(character) = value.chars().find(|character| character.is_control()) {
        return Err(LangError::Schema(format!(
            "line {line}: value contains the control character {character:?}"
        )));
    }
    Ok(())
}

fn read_contained_file(
    canonical_root: &Path,
    relative: &str,
    limit: usize,
    context: &str,
) -> Result<Vec<u8>, LangError> {
    let target = canonical_root.join(relative);
    let metadata = fs::symlink_metadata(&target).map_err(|source| LangError::Io {
        path: target.clone(),
        source,
    })?;
    if metadata.file_type().is_symlink() {
        return Err(LangError::Schema(format!(
            "{context} {relative:?} must be a regular file, not a symlink"
        )));
    }
    if !metadata.is_file() {
        return Err(LangError::Schema(format!(
            "{context} {relative:?} is not a regular file"
        )));
    }
    if metadata.len() > limit as u64 {
        return Err(LangError::TooLarge {
            context: format!("{context} {relative:?}"),
            limit,
        });
    }
    let resolved = fs::canonicalize(&target).map_err(|source| LangError::Io {
        path: target.clone(),
        source,
    })?;
    if !resolved.starts_with(canonical_root) {
        return Err(LangError::Schema(format!(
            "{context} {relative:?} must not resolve outside the pack directory"
        )));
    }
    let file = File::open(&resolved).map_err(|source| LangError::Io {
        path: resolved.clone(),
        source,
    })?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|source| LangError::Io {
            path: resolved,
            source,
        })?;
    if bytes.len() > limit {
        return Err(LangError::TooLarge {
            context: format!("{context} {relative:?}"),
            limit,
        });
    }
    Ok(bytes)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn locale(code: &str) -> Locale {
        Locale::parse(code).expect("locale should parse")
    }

    fn parse(text: &str) -> LanguageFile {
        LanguageFile::from_lang_bytes(Locale::en_us(), text.as_bytes())
            .expect("language file should parse")
    }

    fn parse_err(bytes: &[u8], needle: &str) -> LangError {
        let error = LanguageFile::from_lang_bytes(Locale::en_us(), bytes)
            .expect_err("file should be rejected");
        let message = error.to_string();
        assert!(
            message.contains(needle),
            "expected an error containing {needle:?}, got {message:?}"
        );
        error
    }

    fn repo_root() -> PathBuf {
        let module = PathBuf::from(file!());
        let dir = module.parent().expect("module path has a parent");
        let root = dir.parent().expect("module lives under src/");
        if root.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            root.to_path_buf()
        }
    }

    fn fixture_root() -> PathBuf {
        repo_root().join("fixtures/pack-localization")
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "lithicraft-pack-localization-test-{}-{tag}-{serial}",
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

    fn write_lang(dir: &Path, code: &str, text: &str) {
        fs::create_dir_all(dir.join(TEXTS_DIR)).unwrap();
        fs::write(dir.join(format!("{TEXTS_DIR}/{code}.lang")), text).unwrap();
    }

    #[test]
    fn accepts_the_locales_the_documentation_lists() {
        for code in [
            "en_US", "de_DE", "ru_RU", "zh_CN", "fr_FR", "pt_BR", "fr_CA", "zh_TW", "es_MX",
            "es_ES", "pt_PT", "en_GB", "ko_KR", "ja_JP", "nl_NL", "nb_NO", "uk_UA", "tr_TR",
        ] {
            assert_eq!(locale(code).as_str(), code);
        }
        assert_eq!(Locale::default(), Locale::en_us());
        assert_eq!(Locale::en_us().as_str(), DEFAULT_LOCALE);
        assert_eq!("en_US".parse::<Locale>().unwrap(), Locale::en_us());
    }

    #[test]
    fn rejects_locale_codes_outside_the_xx_yy_shape() {
        for code in [
            "",
            "en",
            "eng",
            "en_us",
            "EN_US",
            "eN_US",
            "en-US",
            "en_USA",
            "e_US",
            "en_U",
            "1n_US",
            "en_1S",
            "en_US/",
            "../en_US",
            "en_US ",
            " en_US",
            "en_US.UTF-8",
            "en_\u{dc}",
            "texts/en_US",
        ] {
            let error = Locale::parse(code).expect_err("locale should be rejected");
            assert!(
                matches!(error, LangError::Locale(_)),
                "expected a locale error for {code:?}"
            );
        }
    }

    #[test]
    fn locale_paths_are_pack_relative_and_bounded() {
        assert_eq!(locale("en_US").lang_path(), "texts/en_US.lang");
        assert_eq!(locale("zh_TW").lang_path(), "texts/zh_TW.lang");
        assert_eq!(locale("de_DE").to_string(), "de_DE");
    }

    #[test]
    fn reads_the_fixture_english_file() {
        let file = LanguageFile::open_pack_dir(fixture_root(), &locale("en_US"))
            .expect("fixture en_US should load");
        assert_eq!(file.locale().as_str(), "en_US");
        assert_eq!(file.len(), 11);
        assert!(!file.is_empty());
        assert_eq!(file.get("menu.title"), Some("Lithicraft Fixture World"));
        assert_eq!(file.text("menu.play").unwrap(), "Enter the fixture");
        assert_eq!(file.get("menu.settings"), Some("Settings"));
        assert_eq!(
            file.get("lantern.description"),
            Some("A warm light for a quiet cave.")
        );
        assert_eq!(
            file.get("hint.recipe"),
            Some("sand + copper = lantern"),
            "the documented terminator must be stripped and the value kept"
        );
        assert_eq!(
            file.get("status.wayfarers"),
            Some("%1$s of %2$s wayfarers"),
            "placeholders are preserved, not interpreted"
        );
        assert_eq!(file.get("status.none"), Some("No wayfarers nearby"));
    }

    #[test]
    fn reads_the_fixture_german_file() {
        let file = LanguageFile::open_pack_dir(fixture_root(), &locale("de_DE"))
            .expect("fixture de_DE should load");
        assert_eq!(file.locale().as_str(), "de_DE");
        assert_eq!(file.len(), 4);
        assert_eq!(file.get("menu.title"), Some("Lithicraft Testwelt"));
        assert_eq!(
            file.get("settings.fullscreen"),
            None,
            "a missing key is absent, not filled from en_US"
        );
    }

    #[test]
    fn missing_locale_resolves_to_english_only() {
        let requested = locale("de_AT");
        assert!(
            LanguageFile::open_pack_dir(fixture_root(), &requested).is_err(),
            "de_AT has no file in the fixture"
        );
        let file = LanguageFile::open_pack_dir_or_default(fixture_root(), &requested)
            .expect("fallback should load en_US");
        assert_eq!(file.locale().as_str(), DEFAULT_LOCALE);
        assert_eq!(file.get("menu.title"), Some("Lithicraft Fixture World"));

        let direct = LanguageFile::open_pack_dir(fixture_root(), &locale("de_DE")).unwrap();
        assert_eq!(direct.locale().as_str(), "de_DE");
        assert_ne!(
            direct.get("menu.title"),
            file.get("menu.title"),
            "de_AT must not be satisfied by de_DE"
        );

        let default_request = Locale::en_us();
        let error =
            LanguageFile::open_pack_dir_or_default(TempDir::new("empty").path(), &default_request)
                .expect_err("an empty pack has no default file");
        assert!(matches!(error, LangError::Io { .. }));
    }

    #[test]
    fn does_not_fall_back_when_the_requested_file_is_present_but_invalid() {
        let dir = TempDir::new("invalid-nofallback");
        write_lang(dir.path(), "en_US", "menu.title=Fallback\n");
        write_lang(dir.path(), "de_DE", "menu.title\n");
        let error = LanguageFile::open_pack_dir_or_default(dir.path(), &locale("de_DE"))
            .expect_err("a present invalid file must not fall back");
        assert!(
            error.to_string().contains("expected a `key=value` line"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn parses_the_documented_terminator_and_comments() {
        let file = parse("menu.play=Play\t#\nmenu.quit=Leave\t## a short comment\n");
        assert_eq!(file.get("menu.play"), Some("Play"));
        assert_eq!(file.get("menu.quit"), Some("Leave"));
        assert_eq!(file.len(), 2, "comments are not stored as entries");

        let comment_only = parse("menu.play=Play\t##\n");
        assert_eq!(comment_only.get("menu.play"), Some("Play"));
    }

    #[test]
    fn accepts_a_value_with_no_terminator_at_end_of_line() {
        let file = parse("menu.title=Lithicraft\nmenu.play=Play");
        assert_eq!(file.get("menu.title"), Some("Lithicraft"));
        assert_eq!(file.get("menu.play"), Some("Play"));
    }

    #[test]
    fn splits_on_the_first_equals_only() {
        let file = parse("hint.recipe=sand + copper = lantern\n");
        assert_eq!(file.get("hint.recipe"), Some("sand + copper = lantern"));
    }

    #[test]
    fn strips_crlf_and_skips_empty_lines() {
        let file = parse("\r\nmenu.title=Title\r\n\r\nmenu.play=Play\r\n");
        assert_eq!(file.len(), 2);
        assert_eq!(file.get("menu.title"), Some("Title"));
        assert_eq!(file.get("menu.play"), Some("Play"));
    }

    #[test]
    fn tolerates_one_bom_and_rejects_a_second() {
        let with_bom = "\u{feff}menu.title=Title\n";
        assert_eq!(parse(with_bom).get("menu.title"), Some("Title"));
        parse_err(
            "\u{feff}\u{feff}menu.title=Title\n".as_bytes(),
            "keys are printable non-space ASCII",
        );
    }

    #[test]
    fn preserves_values_verbatim() {
        let file = parse("greeting=Gr\u{fc}\u{df}e\nnote=trailing spaces  \nempty=\nshout=Hi!\n");
        assert_eq!(file.get("greeting"), Some("Gr\u{fc}\u{df}e"));
        assert_eq!(file.get("note"), Some("trailing spaces  "));
        assert_eq!(file.get("empty"), Some(""));
        assert_eq!(file.get("shout"), Some("Hi!"));
    }

    #[test]
    fn rejects_tabs_outside_the_documented_terminator() {
        parse_err(
            b"menu.title=Two\twords\n",
            "a tab may only introduce the documented",
        );
        parse_err(
            b"menu.title=Play\t# trailing text\n",
            "a tab may only introduce the documented",
        );
    }

    #[test]
    fn rejects_spaces_around_the_equals_sign() {
        parse_err(b" menu.title=Title\n", "keys are printable non-space ASCII");
        parse_err(b"menu.title =Title\n", "keys are printable non-space ASCII");
        parse_err(b"menu.title= Title\n", "value must not start with a space");
    }

    #[test]
    fn rejects_empty_and_non_ascii_keys() {
        parse_err(b"=Title\n", "key is empty");
        parse_err(
            "n\u{fc}tzer=Wert\n".as_bytes(),
            "keys are printable non-space ASCII",
        );
        parse_err(b"menu\ttitle=Title\n", "keys are printable non-space ASCII");
        parse("demo:key=Value\n");
        parse("menu.title=Title\n");
    }

    #[test]
    fn rejects_control_characters_in_values() {
        parse_err(b"menu.title=Bad\x00value\n", "control character");
        parse_err(b"menu.title=Bad\x7fvalue\n", "control character");
        parse_err(b"menu.title=Bad\x0bvalue\n", "control character");
    }

    #[test]
    fn rejects_duplicate_keys_with_both_line_numbers() {
        let error = parse_err(
            b"menu.title=One\nmenu.play=Play\nmenu.title=Two\n",
            "line 3",
        );
        let message = error.to_string();
        assert!(
            message.contains("duplicate key \"menu.title\"") && message.contains("line 1"),
            "unexpected error: {message}"
        );
    }

    #[test]
    fn rejects_invalid_utf8_with_its_line() {
        let error = parse_err(b"menu.title=Title\nmenu.play=\xff\n", "line 2");
        assert!(error.to_string().contains("not UTF-8"));
        parse_err(b"\xff\n", "line 1");
    }

    #[test]
    fn rejects_files_over_the_byte_cap() {
        let bytes = vec![b'x'; MAX_LANG_BYTES + 1];
        let error = LanguageFile::from_lang_bytes(Locale::en_us(), &bytes)
            .expect_err("oversized file should be rejected");
        assert!(matches!(error, LangError::TooLarge { .. }));
        let at_cap = vec![b'\n'; MAX_LANG_BYTES];
        let file = LanguageFile::from_lang_bytes(Locale::en_us(), &at_cap)
            .expect("a file exactly at the cap is accepted");
        assert!(file.is_empty());
    }

    #[test]
    fn rejects_files_over_the_entry_cap() {
        let mut text = String::new();
        for index in 0..MAX_ENTRIES {
            text.push_str(&format!("key{index}=value\n"));
        }
        let at_cap = parse(&text);
        assert_eq!(at_cap.len(), MAX_ENTRIES);
        text.push_str("one.too.many=value\n");
        let error = LanguageFile::from_lang_bytes(Locale::en_us(), text.as_bytes())
            .expect_err("entry cap should be enforced");
        assert!(matches!(error, LangError::TooMany { .. }));
    }

    #[test]
    fn rejects_over_long_keys_and_values() {
        let key = "k".repeat(MAX_KEY_BYTES + 1);
        let text = format!("{key}=value\n");
        let error = LanguageFile::from_lang_bytes(Locale::en_us(), text.as_bytes()).unwrap_err();
        assert!(matches!(error, LangError::TooLarge { .. }));

        let value = "v".repeat(MAX_VALUE_BYTES + 1);
        let text = format!("key={value}\n");
        let error = LanguageFile::from_lang_bytes(Locale::en_us(), text.as_bytes()).unwrap_err();
        assert!(matches!(error, LangError::TooLarge { .. }));

        parse(&format!("{}=value\n", "k".repeat(MAX_KEY_BYTES)));
        parse(&format!("key={}\n", "v".repeat(MAX_VALUE_BYTES)));
    }

    #[test]
    fn entries_are_sorted_and_iterable() {
        let file = parse("zeta=Last\nalpha=First\nmid=Middle\n");
        let names: Vec<_> = file.entries().map(|(key, _)| key).collect();
        assert_eq!(names, ["alpha", "mid", "zeta"]);
        let values: Vec<_> = file.entries().map(|(_, value)| value).collect();
        assert_eq!(values, ["First", "Middle", "Last"]);
    }

    #[test]
    fn missing_key_is_an_error() {
        let file = parse("menu.title=Title\n");
        assert_eq!(file.get("menu.play"), None);
        let error = file.text("menu.play").expect_err("key is absent");
        assert!(matches!(error, LangError::MissingKey(_)));
        assert!(error.to_string().contains("menu.play"));
    }

    #[test]
    fn empty_files_are_allowed() {
        let file = parse("");
        assert!(file.is_empty());
        assert_eq!(file.len(), 0);
    }

    #[test]
    fn rejects_a_missing_language_file() {
        let dir = TempDir::new("missing");
        let error = LanguageFile::open_pack_dir(dir.path(), &locale("en_US"))
            .expect_err("missing file should fail");
        assert!(matches!(error, LangError::Io { .. }));
        assert!(error.to_string().contains("en_US.lang"));
    }

    #[test]
    fn rejects_a_pack_root_that_is_not_a_directory() {
        let dir = TempDir::new("root-file");
        let file = dir.path().join("pack.txt");
        fs::write(&file, b"not a pack").unwrap();
        let error = LanguageFile::open_pack_dir(&file, &locale("en_US")).unwrap_err();
        assert!(error.to_string().contains("is not a directory"));
    }

    #[test]
    fn rejects_non_file_language_paths() {
        let dir = TempDir::new("lang-dir");
        fs::create_dir_all(dir.path().join("texts/en_US.lang")).unwrap();
        let error = LanguageFile::open_pack_dir(dir.path(), &locale("en_US")).unwrap_err();
        assert!(
            error.to_string().contains("is not a regular file"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn rejects_a_language_file_over_the_cap_on_read() {
        let dir = TempDir::new("oversized-read");
        fs::create_dir_all(dir.path().join(TEXTS_DIR)).unwrap();
        fs::write(
            dir.path().join("texts/en_US.lang"),
            vec![b'x'; MAX_LANG_BYTES + 1],
        )
        .unwrap();
        let error = LanguageFile::open_pack_dir(dir.path(), &locale("en_US")).unwrap_err();
        assert!(matches!(error, LangError::TooLarge { .. }));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_a_symlinked_language_file() {
        use std::os::unix::fs::symlink;
        let outer = TempDir::new("symlink-file");
        let pack = outer.path().join("pack");
        let outside = outer.path().join("outside.lang");
        fs::create_dir_all(pack.join(TEXTS_DIR)).unwrap();
        fs::write(&outside, b"menu.title=Outside\n").unwrap();
        symlink(&outside, pack.join("texts/en_US.lang")).unwrap();
        let error = LanguageFile::open_pack_dir(&pack, &locale("en_US")).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("must be a regular file, not a symlink"),
            "unexpected error: {error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_a_language_file_resolving_outside_the_pack() {
        use std::os::unix::fs::symlink;
        let outer = TempDir::new("symlink-dir");
        let pack = outer.path().join("pack");
        let outside = outer.path().join("outside-texts");
        fs::create_dir_all(&pack).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("en_US.lang"), b"menu.title=Outside\n").unwrap();
        symlink(&outside, pack.join(TEXTS_DIR)).unwrap();
        let error = LanguageFile::open_pack_dir(&pack, &locale("en_US")).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("must not resolve outside the pack directory"),
            "unexpected error: {error}"
        );
    }
}
