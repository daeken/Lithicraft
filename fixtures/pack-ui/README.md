# Original pack UI fixture

A hand-written, directory-backed Bedrock resource-pack fixture for
`src/pack_ui.rs`. It is not a distributable pack, it is not derived from
Minecraft, and it contains no game or third-party bytes. Everything here was
written or generated for this repository and is covered by the project's MIT
licence.

Contents:

- `manifest.json`: a minimal format-2 manifest with fixed, synthetic UUIDs, a
  `resources` module and `min_engine_version` `[1, 21, 0]`. Read by
  `src/resource_pack.rs`.
- `texts/en_US.lang`: two bare `key=value` entries, `packui.title` and
  `packui.subtitle`, in the form the existing language reader accepts.
- `ui/_ui_defs.json`: lists exactly one screen, `ui/lithicraft_screen.json`.
- `ui/lithicraft_screen.json`: namespace `lithicraft`; a `main` panel filling
  the canvas with four children:
  - `backdrop`, a full-bleed `image` of `textures/ui/pack_fixture_backdrop`;
  - `badge`, a 48x48 `image` of `textures/ui/pack_fixture_badge`, anchored
    `top_middle` with offset `[0, 24]`;
  - `title`, a `label` of `packui.title`, `large`, colour `[0.93, 0.95, 0.98]`,
    480x28 px, anchored `top_middle` with offset `[0, 88]`;
  - `subtitle`, a `label` of `packui.subtitle`, `small`, colour
    `[0.64, 0.71, 0.82]`, 480x16 px, anchored `bottom_left` with offset
    `[16, -16]`.

## The two PNGs

Both are 16x16 RGBA (straight alpha, fully opaque) and were generated from the
formulas below. Pixel coordinates start at the top-left.

`textures/ui/pack_fixture_backdrop.png`: a 4 px border of `#202833`, and inside
it a 2x2 grid of 4x4 cells alternating `#2A3242` and `#313B4E`. Written as a rule, a
pixel `(x, y)` is the border colour when `x < 4`, `x >= 12`, `y < 4` or
`y >= 12`; otherwise its cell index is `((x - 4) / 4) + ((y - 4) / 4)` and the
colour is `#2A3242` when that index is even and `#313B4E` when it is odd.

`textures/ui/pack_fixture_badge.png`: four 8x8 quadrants, `#E0732F` top-left,
`#3F7FA6` top-right, `#F2E8D5` bottom-left and `#202833` bottom-right.

Both preview images use nearest-neighbour scaling with floor sampling, so the
48 px badge is an exact 3x of its 16 px source. The full-bleed backdrop is
stretched to the canvas: 60x across and 33.75x down at 960x540, so its 4 px
border becomes a 240 px band across and a 135 px band down, and its 2x2 grid
is visible between x 240..720 and y 135..405.

SHA-256 of the committed files:

```text
2c29cadc90cf9d22408d835dd55165002885506a0410d614302ea0e15d7102c4  textures/ui/pack_fixture_backdrop.png
2b67d433e6857be79bff5c3adba4731c0ae11c380f9fe16e27c1ccc5295ad6d0  textures/ui/pack_fixture_badge.png
```

## What it proves and what it does not

Rendering this pack shows a pack-defined screen: its text comes from the
pack's `.lang` file and its images from the pack's `textures/ui/` folder, laid
out by the pack's own `ui/*.json`. `tests/pack_ui_fixture.rs` edits one file at
a time and checks that only the expected pixels move.

It proves this repository's own contract only. It is not evidence about stock
Bedrock: no Mojang software was involved, the entry-point, font-size and
anchor-default conventions are Lithicraft's, and the element subset is small
deliberately. Not affiliated with Mojang or Microsoft; no game assets.
