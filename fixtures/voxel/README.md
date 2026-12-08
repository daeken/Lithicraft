# Voxel fixtures

Two tiny binary files for the offline world-to-pixels slice, plus the container
they use. Everything here is Lithicraft's own data under the project's MIT
license: no Mojang bytes, no Minecraft assets, and no colors copied from a
resource pack. The palette is file-local, so there is no global block registry.

These files are **not** Bedrock subchunk data and nothing in the project decodes
Bedrock storage from them. `LXVB` is our own container, defined below and in
`src/voxel_fixture.rs`.

## `LXVB` version 1

All fields are unsigned bytes, in order:

| Offset | Size | Field | Rules |
| --- | --- | --- | --- |
| 0 | 4 | magic | ASCII `LXVB` |
| 4 | 1 | version | `1` |
| 5 | 1 | flags | must be `0` |
| 6 | 1 | width | cells along +X, `1..=16` |
| 7 | 1 | height | cells along +Y, `1..=16` |
| 8 | 1 | depth | cells along +Z, `1..=16` |
| 9 | 1 | palette length | entries, `2..=16` |
| 10 | 2 | reserved | must be `0` |
| 12 | 4 × palette | palette | RGBA8 per entry |
| ... | width × height × depth | cells | one palette index per cell |

The file must be exactly as long as its header says. Palette index `0` is air
and its entry is all zeros; every other entry must be opaque (alpha 255). Cells
are stored with X fastest, then Z, then Y, so the index of cell `(x, y, z)` is

```text
(y * depth + z) * width + x
```

Cell `(x, y, z)` occupies the unit cube `[x, x+1] x [y, y+1] x [z, z+1]` in
normalized world units with the subchunk's low corner at the origin. Decoding
scales nothing: the mesher and the camera see those coordinates directly.

Rejections, each with an error rather than a partial decode: wrong magic, other
versions, non-zero flags or reserved bytes, dims or palette length out of range,
any length mismatch, an out-of-range palette index, a non-opaque block entry, and
a colored air entry.

## The pair

`hill-with-marker.lxsub` and `hill-without-marker.lxsub` are 16 × 16 × 16 cells,
4128 bytes each. They differ in exactly one byte: the palette index of the single
marker block at cell `(8, 6, 8)`, which is `4` in the first file and `0` (air) in
the second.

Palette (8-bit channel values, interpreted as linear RGB):

| Index | Name | RGBA |
| --- | --- | --- |
| 0 | air | 0, 0, 0, 0 |
| 1 | stone | 112, 115, 120, 255 |
| 2 | dirt | 92, 66, 46, 255 |
| 3 | grass | 61, 122, 51, 255 |
| 4 | marker | 255, 20, 158, 255 |

Content rule, for `x, z` in `0..16` and `ridge = max(|x - 8|, |z - 8|)`:

```text
surface = 3 + max(0, floor((7 - ridge) / 2))     # 3..=6, a four-step pyramid
y = surface - 1                                  -> grass
surface - 3 <= y < surface - 1                   -> dirt
0 <= y < surface - 3                             -> stone
y >= surface                                     -> air
```

The marker sits on the summit, at `(8, 6, 8)`, which the rule leaves empty in
both files' terrain; the first file puts palette index 4 there and the second
leaves it as air. That makes the marker the highest cell of the first file
(bounds `0,0,0 .. 16,7,16`) and the only block that differs.

SHA-256 of the committed bytes:

```text
d8b7da640a494aa4e56783e5f6d0a35be4e0a299b17a452fd2307ff78ae69d40  hill-with-marker.lxsub
0ed1e4aef72b900680cf613a272d91c5df39e675f6b538db40d27e85aad25ad9  hill-without-marker.lxsub
```

## Reproducing

`cargo run --locked --offline -- --voxel-fixture` decodes the pair, frames it
with one camera, renders both files through the Metal pipeline into
`target/lithicraft-voxel-fixture{,-plain,-diff}.png`, and fails unless the marker
is visible and the only pixels that changed are the marker's own.
