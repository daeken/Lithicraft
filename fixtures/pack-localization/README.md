# Synthetic pack-localization fixture

This directory is a hand-written, directory-backed Bedrock resource-pack
fixture for `src/pack_localization.rs`. It is not a distributable pack and is
not derived from Minecraft or from any third-party pack. Every key and every
string below was written for this repository and is covered by the project's
MIT license.

Contents:

- `texts/en_US.lang`: eleven entries in the default locale. It exercises the
  two documented comment-terminator spellings (a tab followed by `#` and a tab
  followed by `##` plus text), a value that contains an `=`, a `%1$s`-style
  placeholder that must be preserved verbatim, and a value with punctuation.
- `texts/de_DE.lang`: four of the same keys in German, so tests can tell locale
  selection apart from the `en_US` fallback. The remaining keys are absent on
  purpose: the reader does not fill a missing key from the default locale.

The fixture has no `manifest.json`, no textures, no `texts/languages.json`, and
no other pack content, because the localization reader does not read any of
those. It exists only to give the reader a realistic directory layout.