# Synthetic item-texture pack fixture

This directory is a hand-written, directory-backed Bedrock resource-pack
fixture for `src/pack_texture.rs`. It is not a distributable pack and is not
derived from Minecraft or from any third-party pack.

Contents:

- `manifest.json`: a minimal format-2 manifest with synthetic UUIDs so the
  directory is a well-formed pack for the existing manifest reader. The item
  texture reader does not read it.
- `textures/item_texture.json`: two entries, one extensionless path
  (`textures/items/lithicraft_slate`) and one explicit `.png` path
  (`textures/items/lithicraft_tile.png`), matching the two path spellings shown
  in Microsoft's "How to Add Custom Items" documentation.
- `textures/items/lithicraft_slate.png`: an original 16x16 RGBA image. Pixels
  in the top-left 8x8 quadrant are `(32, 40, 56, 255)`, the other two top and
  left quadrants are `(72, 88, 112, 255)`, and the bottom-right 8x8 quadrant is
  `(16, 20, 28, 128)`.
- `textures/items/lithicraft_tile.png`: an original 8x8 RGBA image where pixel
  `(x, y)` is `(x * 16, y * 16, 64, 255)`.

Both PNGs were generated from those formulas, are fully synthetic, and are
covered by the project's MIT license.
