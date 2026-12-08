# Pack UI compatibility: smallest real pack customization

Status: read-only plan. No client source changes, no stock assets, no network,
no server or authentication work. Task `task-20261208-052404-986dfa`,
2026-12-08. Scope is a *first demonstrable slice*, not Bedrock UI parity.

## Question

Which is the smallest real Bedrock resource-pack UI customization Lithicraft
can load from a directory-backed pack and visibly apply, without bundling
stock assets and without forking the offline menu (`src/ui/`)? Compare
localization text, a standard referenced texture, and Bedrock JSON UI
controls; recommend one slice with an exact input contract, original
fixtures, acceptance evidence, and limitations; flag undocumented syntax and
missing samples.

## Sources and provenance

Primary documentation (accessed 2026-12-08):

| # | Page | Last updated | Used for |
|---|------|--------------|----------|
| D1 | [Introduction to Resource Packs](https://learn.microsoft.com/en-us/minecraft/creator/documents/resourcepack) | 2026-01-28 | pack layout, `manifest.json` fields, pack stacking |
| D2 | [Comprehensive List of Pack Contents](https://learn.microsoft.com/en-us/minecraft/creator/documents/comprehensivepackcontents) | 2025-08-19 | `texts/`, `textures/ui/`, required files |
| D3 | [Preparing Raw Text for Localization](https://learn.microsoft.com/en-us/minecraft/creator/documents/preparingrawtextforlocalization) | 2023-09-20 | `.lang` line syntax, UTF-8 |
| D4 | [manifest.json reference](https://learn.microsoft.com/en-us/minecraft/creator/reference/content/addonsreference/packmanifest) | 2025-08-04 | `format_version`, `min_engine_version` |
| D5 | [JSON UI index](https://learn.microsoft.com/en-us/minecraft/creator/reference/content/jsonuireference/examples/jsonuilist) | 2026-01-28 | documented JSON UI surface |
| D6 | [minecraft:ui_defs](https://learn.microsoft.com/en-us/minecraft/creator/reference/content/jsonuireference/examples/jsonuicomponents/ui_defs) | 2026-01-28 | `_ui_defs.json` |
| D7 | [minecraft:ui_screen](https://learn.microsoft.com/en-us/minecraft/creator/reference/content/jsonuireference/examples/jsonuicomponents/ui_screen) | 2026-03-05 | screen files, `namespace`, `@` inheritance |
| D8 | [minecraft:ui_global_variables](https://learn.microsoft.com/en-us/minecraft/creator/reference/content/jsonuireference/examples/jsonuicomponents/ui_global_variables) | 2026-01-28 | `$` variables, colour arrays |
| D9 | [minecraft:ui_element](https://learn.microsoft.com/en-us/minecraft/creator/reference/content/jsonuireference/examples/jsonuicomponents/ui_element) | 2026-03-05 | element property table |

D5-D9 are generated from `MicrosoftDocs/minecraft-creator` (CC-BY-4.0; repo
HEAD `b067ea5`, 2026-12-02) and are quoted here with attribution. D1-D4 are
prose pages in the same documentation set; D1 quotes the pack-stacking rule,
D2 states that only `manifest.json` is required and lists `texts/` and
`textures/ui/`, D3 gives the `.lang` grammar, D4 makes `min_engine_version`
required for resource packs.

First-party sample code:

| Source | Licence | Revision | What it contains |
|--------|---------|----------|------------------|
| [microsoft/minecraft-samples](https://github.com/microsoft/minecraft-samples) | MIT, Copyright (c) Microsoft Corporation | `5e04b6f719c316b0611f569af0cab7d6e9a2fb26` | `debug_tools/resource_packs/common/ui/hud_screen.json` (blob `8c8571d23848c9def044bcbb61649a322eeae895`, 4054 B), plus `debug_tools/resource_packs/debug_tools_ingame/manifest.json` (format 2, `min_engine_version` `[1,20,0]`) |
| [Mojang/bedrock-samples](https://github.com/Mojang/bedrock-samples) | **Not open**: `LICENSE.md` (222 B) is "(c) Mojang AB. All rights reserved." plus the Minecraft EULA | `15701fa9c13923f12662984c32c124327e40e3d3` | complete vanilla pack, including `resource_pack/ui/_ui_defs.json`, `_global_variables.json` and 206 `ui/*.json`; **metadata only, not reused** |

The MIT sample is the only first-party, publicly licensed JSON UI file found.
It is a *fragment override*: `debug_tools/resource_packs/common/` has no
`manifest.json` (404 in the tree), so it is merged into the sibling packs by
the sample's build; it ships no `ui/_ui_defs.json`, no custom screen, and no
texture under `textures/ui/`. It references the vanilla texture
`textures/ui/hud_tip_text_background` and the global binding
`#hud_title_text_string`, and uses `"localize": false` on label text.

The local retail Windows APPX (`1.21.11401.0`) is a test reference only, is
not in the repository, and was not read for this plan.

## What Lithicraft already has

- `resource_pack::ResourcePack::open_dir` (`src/resource_pack.rs`, `04ced32`):
directory-backed `manifest.json`, format 2, typed header, unique UUIDs,
`min_engine_version`, `resources` modules, 64 KiB cap. It resolves no content.
- `pack_localization::LanguageFile` (`src/pack_localization.rs`, `2e9b761`):
`texts/<xx_YY>.lang`, key/value, 512 KiB, 8192 entries, no `languages.json`,
no fallback across locales, entries never applied to any UI.
- `pack_texture::ItemTextureTable` (`src/pack_texture.rs`, `2fa5e39`): one
`textures/item_texture.json` table, PNG bounds, path containment. This is the
*item* table; it cannot address a JSON UI `textures/ui/...` reference without
abusing the schema.
- `ui` (`src/ui/`, `af5f2b5`, `ce886e1`): renderer-agnostic `Menu`, layout and
display list; `ui::paint` with the original palette, 5x7 font, public
`Image`, `draw_text` and `render_scene`; lowercase falls back to capitals,
non-ASCII glyphs are skipped.

So pack reading, localization parsing and original CPU painting already
exist. What is missing is the *UI layer*: a pack-relative texture resolver and
a JSON UI subset that turns a pack screen into pixels.

## The three mechanisms

### 1. Localization text (`texts/en_US.lang`)

D3 defines `StringName=StringValue`, uniqueness, UTF-8 and the `<tab>#`
terminator; D2 lists `texts/` and says "Only English (en_US.lang) is
required."; D9 says label `text` "Can include localization keys". The loaded
key set is already implemented and fixture-tested.

Gap: no primary page states the resolution rule (key lookup vs literal
fallback vs order against stock strings), and the `localize` switch that the
MIT sample uses is *absent* from D9's property table. A lang-only slice is
cheap, but it cannot be *applied* to the offline menu without changing
`ui::Menu` or duplicating its labels in a host, which is the fork the task
excludes; on its own it is a string table, not a UI customization.

### 2. Standard referenced texture (`textures/ui/<graphic>.png`)

D2 lists `textures/ui/<graphic>.png`; D9's `texture` property says the path is
"Relative to the resource pack textures folder", while the MIT sample writes
the pack-root-relative, extensionless `textures/ui/hud_tip_text_background`
and the vanilla tree lists `resource_pack/textures/ui/...`. The document text
and the sample disagree; the sample is unambiguous and is what real packs
look like. A texture alone is an image, not a control, and the existing
item-texture preview uses the wrong table for this purpose.

### 3. Bedrock JSON UI controls (`ui/_ui_defs.json` + `ui/*.json`)

D6: "This file is required for custom UI screens to be recognized" and its
`ui_defs` array holds pack-root-relative paths that "typically start with
'ui/'". D7: a screen file has a `namespace`; "Elements can inherit from other
elements using the '@' syntax". D9 documents element properties (`type`,
`size`, `anchor_from`, `anchor_to`, `offset`, `texture`, `text`, `color`,
`layer`, `controls`, `bindings`, `variables`, ...). This is the only mechanism
that *is* UI, and it depends on the other two for content.

Cost: a parser and painter for a deliberately small subset. It is the only
candidate that exercises pack -> manifest -> UI file -> referenced texture /
localized label -> pixels end to end.

| | Localization only | Texture only | JSON UI screen |
|---|---|---|---|
| Primary-doc basis | syntax yes, UI resolution no | path listed, property text wrong | file/control docs, enumerations broken |
| First-party licensed sample | none | none | one HUD fragment (MIT) |
| Reuses existing code | `pack_localization` | `pack_texture` (wrong table) | manifest + localization + paint |
| New code | host label mapping | path resolver + blit | resolver + subset parser + layout + paint |
| Visible without menu fork | no | as a standalone image | yes, a pack-defined screen |
| Genuine UI customization | no | no | yes |
| Risk of inventing semantics | low | low | medium (documented below) |

**Recommendation:** one static, pack-defined screen rendered offscreen. The
localization key and the `textures/ui/` image are its content; the JSON UI
file is what makes it a UI customization. Keep it out of `--menu` and out of
`ui::Menu`; do not wire it into gameplay.

## Slice P1: pack-provided static screen, offscreen

New code (when approved): `src/pack_ui.rs` (bounded reader + layout + paint
into `ui::paint::Image`) and `examples/pack_ui_preview.rs` (CLI + PNG).
Nothing in `src/ui/` changes; `--menu` is untouched; the existing `ui::paint`
`Image`, `draw_text` and palette are reused.

### Input contract (exact)

A pack is an existing directory. No zip, no `.mcpack`, no network, no writes
into the pack, no stock paths. All files must be regular, non-symlink files
resolving inside the pack root.

```
manifest.json                  required; existing resource_pack reader
ui/_ui_defs.json               required; UTF-8, <= 16 KiB
texts/en_US.lang               required; existing pack_localization reader
ui/<screen>.json               exactly the file(s) listed by _ui_defs.json
textures/ui/<name>.png         only when referenced
```

- `manifest.json`: format 2, `resources` module, unique UUIDs,
  `min_engine_version` present (existing `PackError` bounds apply).
- `ui/_ui_defs.json`: one object, only key `ui_defs`, an array holding
  exactly one string in P1 (the format allows more; the slice does not). The
  entry is a portable relative path, `ui/` prefix, `.json` suffix, no `..`, no
  absolute path, no backslash or colon, <= 512 bytes. The file must exist and
  parse; the screen is the element named `main` in it.
- `texts/en_US.lang`: loaded with `LanguageFile::open_pack_dir`; only
  `en_US`; no `languages.json`, no other locale, no stock fallback.
- `textures/ui/`: referenced path is pack-root-relative and may omit `.png`;
  the slice accepts only paths beginning `textures/ui/`. PNG only, <= 4 MiB
  encoded, <= 2048 px per side, <= 16 MiB decoded; RGBA straight alpha.
- Screen JSON: UTF-8, one object, <= 256 KiB, `namespace` plus exactly one
  top-level element named `main`; unknown top-level keys are errors.

Element subset (all other properties are a named `Unsupported` error, never
silently ignored):

| Property | Accepted |
|---|---|
| `type` | `panel`, `image`, `label` (sample-verified names) |
| `size` | `[w,h]`: integer 0..=4096 px, or string `"<0..=1000>%"`; `panel` may omit it (defaults to parent) |
| `offset` | `[x,y]` integers -4096..=4096 |
| `anchor_from`, `anchor_to` | `top_left`, `top_middle`, `top_right`, `middle_left`, `center`, `middle_right`, `bottom_left`, `bottom_middle`, `bottom_right` (**only `top_middle` and `bottom_left` occur in the MIT sample**) |
| `controls` | array <= 16 objects, one key each, <= 64 elements total, depth <= 8; no `@` inheritance |
| `texture` (image only) | path as above; size required |
| `text` (label only) | localization key (default) or literal only with `"localize": false` |
| `color` (label only) | `[r,g,b]` finite 0.0..=1.0 |
| `font_size` (label only) | `small` 2, `medium` 3, `large` 4, `extra_large` 5 (**mapping is ours**) |
| `layer` | integer -100..=100; paint order is ascending layer, ties in document order |

Derived rules: child x = parent.x + parent.w*from_x - w*to_x + offset.x (same
for y); `%` sizes are relative to the parent's width/height; the root rect is
the full canvas; a label whose rendered width exceeds its `size` width, or
whose glyph height exceeds its `size` height, is an error (no silent clipping);
the backdrop is filled with `ui::paint::BACKDROP` first so the PNG is opaque.
Offsets are `[x,y]` with +x right and +y down. Label text is centre-aligned in
its rect, with `color` as ink or `ui::paint::LABEL_INK` when absent; `layer`
defaults to 0.

Explicitly unsupported in P1: `bindings`, `#` and `$` references,
`variables`/`requires`, `_global_variables.json`, `anims`/`@` animations,
`alpha`, `visible`, `ignored`, `uv`/`uv_size`, `tiled`, `nine_slice_*`,
`clip_*`, `fill`, `button`, `toggle`, `slider`, `edit_box`, `scroll_*`,
`grid`, `stack_panel`, `collection_panel`, `button_mappings`, focus and input,
`textures/` paths outside `textures/ui/`, non-PNG images, locales other than
`en_US`, and any second screen.

### Original fixture (`fixtures/pack-ui/`)

All files written for this repository, MIT, no Minecraft bytes:

- `manifest.json` - fixed original UUIDs, format 2, `min_engine_version`
  `[1,21,0]`, one `resources` module.
- `texts/en_US.lang` - `packui.title=Lithicraft Pack UI` and
  `packui.subtitle=Original fixture pack, no game assets` (bare `key=value`,
  the form the existing reader accepts; D3's tab-`#` terminator is also
  accepted but not required).
- `ui/_ui_defs.json` - `{"ui_defs":["ui/lithicraft_screen.json"]}`.
- `ui/lithicraft_screen.json` - namespace `lithicraft`; `main` panel,
  `size` `["100%","100%"]`, four children: a full-bleed `backdrop` image, a
  48x48 `badge` image at `top_middle` offset `[0,24]`, a `title` label
  (key `packui.title`, `large`, colour `[0.93,0.95,0.98]`, size `[480,28]`),
  and a `subtitle` label (`small`, `bottom_left`, offset `[16,-16]`, size
  `[480,16]`).
- `textures/ui/pack_fixture_backdrop.png` and
  `textures/ui/pack_fixture_badge.png` - 16x16 RGBA, generated from stated
  formulas: backdrop is a 4 px `#202833` border around 4 px cells alternating
  `#2A3242`/`#313B4E`; badge is four 8x8 quadrants `#E0732F`, `#3F7FA6`,
  `#F2E8D5`, `#202833`. Scaling is nearest-neighbour with floor sampling; the
  48 px badge is an exact 3x of its 16 px source.
- `README.md` - provenance: originals, formulas, SHA-256 of both PNGs, MIT,
  "not affiliated with Mojang or Microsoft; no game assets".

The screen file in full (this is the whole accepted syntax):

```json
{
  "namespace": "lithicraft",
  "main": {
    "type": "panel",
    "size": ["100%", "100%"],
    "controls": [
      { "backdrop": { "type": "image", "size": ["100%", "100%"],
        "anchor_from": "top_middle", "anchor_to": "top_middle",
        "texture": "textures/ui/pack_fixture_backdrop" } },
      { "badge": { "type": "image", "size": [48, 48],
        "anchor_from": "top_middle", "anchor_to": "top_middle", "offset": [0, 24],
        "texture": "textures/ui/pack_fixture_badge" } },
      { "title": { "type": "label", "size": [480, 28],
        "anchor_from": "top_middle", "anchor_to": "top_middle", "offset": [0, 88],
        "text": "packui.title", "color": [0.93, 0.95, 0.98], "font_size": "large" } },
      { "subtitle": { "type": "label", "size": [480, 16],
        "anchor_from": "bottom_left", "anchor_to": "bottom_left",
        "offset": [16, -16], "text": "packui.subtitle", "color": [0.64, 0.71, 0.82],
        "font_size": "small" } }
    ]
  }
}
```

Fit check: `packui.title` is 18 glyphs, 428 px at scale 4 (height 28);
`packui.subtitle` is 37 glyphs, 442 px at scale 2 (height 14). Both fit the
480-wide label rects, so the slice's no-overflow rule passes. Ink colours are
`(237, 242, 250)` and `(163, 181, 209)` after rounding `color * 255`.

### Acceptance evidence

1. `cargo test --locked --offline` - unit tests for manifest/lang/defs/screen
   parsing, anchors and percentages, alpha blit, layer order, all bounds, and
   the failure cases below.
2. `cargo run --example pack_ui_preview --locked --offline -- --pack
   fixtures/pack-ui --out target/pack-ui-preview.png` - 960x540 opaque PNG.
   Assert: corner pixel is the backdrop border colour `#202833`; in the badge
   rect, `+(3,3)` is `#E0732F`, `+(36,3)` is `#3F7FA6`, `+(3,36)` is `#F2E8D5`
   and `+(36,36)` is `#202833`; title and subtitle rectangles contain glyph
   pixels of their declared ink colours and > 0 ink pixels; a rerun is
   byte-identical.
3. Marker runs, in the style of the voxel fixture: copy the fixture and change
   only `packui.title` to a different same-length string -> changed pixels
   confined to the title band, badge band byte-identical; replace only
   `pack_fixture_badge.png` -> changed pixels confined to the badge rectangle,
   text bands unchanged. Record the counts.
4. Negative runs exit non-zero, name the error, and leave no output file:
   missing `manifest.json`; bad `format_version`; `_ui_defs.json` listing a
   path outside `ui/` or not listing the screen; unknown control `type`;
   unknown property; missing lang key; `text` containing a space without
   `localize: false`; missing texture or a `.jpg` path; symlink or `..` escape;
   oversized screen/texture; label text that does not fit.
5. `cargo fmt --all --check` and `cargo clippy --locked --offline
   --all-targets -- -D warnings` clean, and the existing suite unaffected.

### Limitations and non-claims

- Not stock Bedrock interoperability, admission, Login, or a pack manager. A
  passing fixture is evidence of this repository's contract only.
- Screen selection (`main` in the sole `_ui_defs.json` entry) and the
  `font_size` mapping are Lithicraft conventions; no primary source states
  how a pack screen is named or opened (D7 documents only `namespace`).
- Offscreen only in P1; no window, DPI, input, focus, buttons, animation or
  gameplay integration. No `ui::Menu` change, no `--menu` change.
- `en_US` only, one screen, ASCII glyph coverage (lowercase mapped to
  capitals, non-ASCII skipped), integer/percent layout only.
- No tinting, tiling, nine-slice, clipping, `@` inheritance, bindings,
  variables, or global variables; a real pack using any of them is rejected,
  not approximated.
- No pack stacking, override order, dependencies, subpacks or `.mcpack`.
  `manifest.dependencies` (used by the MIT sample's pack) is ignored by the
  existing reader and is not honoured here either.

## Slice P2: the same static screen in a window

Backfill after P1: `--pack-ui DIR` (a binary flag with no default pack) opens the
screen P1 already supports in a winit window. It reuses
`menu_renderer::MenuRenderer` (the menu's texture blit) and `PackUi::render`;
no shader, pipeline, menu state or gameplay code is added or changed, and
`src/ui`, `--menu` and `examples/pack_ui_preview.rs` stay as they are.

- Window glue lives in `src/pack_ui_window.rs`. It builds no scene, menu or
  walker, and routes no input beyond Escape and window close.
- The preview paints at the window's own physical size only while that size is
  inside `PackUi`'s existing canvas budget (8,388,608 px total, 16,384 px per
  side). An unchanged size is neither repainted nor re-uploaded. A window that
  grows past the budget keeps the last image and reports the skip once,
  allocating nothing, and recovers on the next resize that fits. A zero-size
  resize is ignored.
- The starting window must fit the budget; otherwise the run fails before the
  pack is opened, naming the limit and `--size`.
- No display: the run reports the missing window or display and exits non-zero
  instead of waiting. `examples/pack_ui_preview` remains the offscreen path.

Non-claims: still one static screen, one `main` entry point, `en_US`, ASCII
glyphs, no DPI- or input-driven UI, no Bedrock JSON UI engine, no stock assets
and no server. A presented window proves this presenter path on this machine,
not Minecraft compatibility.

## Undocumented or broken syntax (flag separately)

These are blockers for any wider claim, not for P1 as scoped:

1. **Every enumeration in D9 renders `undefined`.** The `Type choices`,
   `Anchor From`/`Anchor To choices`, `Binding Type`, `Binding Condition`,
   `Mapping Type`, `Input Mode Condition` and `Grid Rescaling Type` tables
   have rows whose only value is the literal string `undefined`, in the
   served HTML and in the CC-BY markdown source (`ui_element.md`, docs commit
   `b067ea5`). Consequently `panel`, `label`, `image`, `button`, `top_middle`,
   `bottom_left`, `view`/`global`/`collection` and friends are **not**
   specified by the primary reference; P1's list comes from the MIT sample and
   community naming, and is labelled as such.
2. **`texture` is described wrongly.** D9 says "Relative to the resource pack
   textures folder"; the MIT sample and the vanilla tree use pack-root paths
   (`textures/ui/...`, no extension). Following the document literally would
   produce `textures/textures/ui/...`. P1 follows the sample.
3. **Localization binding is undocumented.** D9 says `text` "Can include
   localization keys" but gives no lookup, literal-fallback or priority rule;
   the `localize` property used by the MIT sample is missing from D9. P1 makes
   key-only the default and requires `"localize": false` for literals.
4. **`size` units are named but undefined.** D9 mentions `'fill'`, `'100%c'`,
   `'100%cm'` with no semantics; the MIT sample uses arithmetic such as
   `"100%sm + 30px"` that appears nowhere in the documentation. P1 rejects all
   of these.
5. **`variables`/`requires` are barely defined.** D9 documents `requires` as a
   boolean; the sample uses `"(not $title_shadow)"` and `$` values pointing at
   `@hud.anim_*` animations. The condition language and `@` animation
   namespace are undocumented.
6. **`@` inheritance, merge and override order are undocumented.** D7 notes
   the syntax exists; no page says how a base element is located across
   files, how children merge, or what wins.
7. **File locations are incomplete.** D6 never states that `_ui_defs.json`
   itself lives at `ui/_ui_defs.json`; D8 never states the path of
   `_global_variables.json`. The vanilla tree shows both under
   `resource_pack/ui/`, but that tree is EULA material and cannot be cited as
   reusable specification.
8. **No complete first-party sample.** D5-D9 have snippets only. The MIT
   sample is a fragment override of an existing vanilla HUD element: no
   `_ui_defs.json`, no custom screen, no localization-key label, no bundled
   texture. There is therefore no shipped example of "add a screen and open
   it".
9. **The only complete reference pack is not licensed for reuse.**
   `Mojang/bedrock-samples` is "All rights reserved" + EULA. Its 206 vanilla
   UI files cannot be copied, bundled, or used as fixtures; only the fact that
   the paths exist was inspected here.
10. **`ui_screen` covers one property.** D7 documents `namespace` and notes
    `@` inheritance; element types, screen lifecycle, open/close and input are
    not documented on that page.

## Sequenced follow-ups (not part of P1)

- **P2 - window presentation.** Show the same parsed screen in the existing
  window presenter path without touching `ui::Menu`; still one static screen.
- **P3 - one interactive control.** `button` plus pointer hit-testing, only
  after the `button` properties and input mapping are specified from a
  licensed sample; otherwise stay unsupported.
- **P4 - data binding.** `bindings`/`#`/`$`/`variables` only with an explicit
  spec; no guessed expression evaluator.
- **P5 - real pack acceptance.** Requires a lawfully obtained local vanilla
  pack used as an untracked test input; it must never enter the repository or
  CI, and an acceptance result must state the exact pack version and hash.
  Not in P1.

## Decision summary

Adopt Slice P1: `manifest.json` + `texts/en_US.lang` + `textures/ui/*.png` +
`ui/_ui_defs.json` + one static `ui/*.json` screen, parsed by a strict bounded
subset and painted offscreen with the existing `ui::paint` primitives. It is
the smallest slice that is recognisably a Bedrock resource-pack UI
customization, is visibly applied, uses only original assets, and leaves the
offline menu untouched. The alternatives are ingredients, not UI; a wider
JSON UI subset is blocked on the documentation gaps above.
