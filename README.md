# Lithicraft
An open-source Minecraft: Bedrock Edition client replacement in Rust and wgpu, targeting multiple platforms and connecting to existing Bedrock servers.

See the [parity roadmap](ROADMAP.md) and the [first compatibility milestone proposal](MILESTONE-1.md) for what we’re targeting and how we’ll test it. Compatibility has not yet been demonstrated.

## Offscreen render smoke test

On macOS arm64, run `cargo run --locked`. This draws a synthetic scene, checks for the magenta marker, and saves `target/lithicraft-smoke.png`. Run `cargo run --locked -- --window` to view the same scene on a desktop. The smoke test uses no Minecraft assets or server data; it does not connect to a server.

Offscreen rendering is verified on Apple M4 Metal, [Linux x64 with Mesa lavapipe software Vulkan](https://github.com/daeken/Lithicraft/actions/runs/47999699384), and [Windows Server 2025 x64 with Direct3D 12 WARP](https://github.com/daeken/Lithicraft/actions/runs/48002232179). The hosted Linux and Windows runs verify software rendering only, not hardware acceleration or desktop presentation. Set `LITHICRAFT_REQUIRE_GPU=1` to make the offscreen marker test fail rather than skip if no adapter is available.

## Try the client offline

On macOS arm64, run `cargo run --locked -- --menu`. Select **Play** to open the local synthetic scene, use **WASD** to walk and the **arrow keys** to look, and press **Escape** to return to the menu. Hold the left mouse button in the scene and drag to look around; the pointer stays visible and is never grabbed or hidden, the arrow keys look too, and releasing the button, leaving the window, losing focus or pressing **Escape** ends the drag. Walking stops at the slabs' side faces, and a walk off an edge falls under bounded gravity and lands on the next slab down when there is one; stepping off the fixture's outer edge respawns at the start rather than landing on an invisible floor. **Space** jumps once from a slab you are standing on — a bounded hop that stops under a slab overhead and falls back to the slab it left — and holding it does not hop again; there is still no server connection and no stock game assets.

- `cargo run --locked -- --menu --out target/lithicraft-menu.png` captures the title menu offscreen through Metal.
- Set `LITHICRAFT_SELECTION=1` (for example `LITHICRAFT_SELECTION=1 cargo run --locked -- --menu`) and the windowed Play view also highlights the collision-grid cell that a ray from the centre of the view enters within 6 blocks, drawing the face it entered through and nothing at all when nothing is that close. It is off by default, never selects the marker cube, and changes no blocks: there is no breaking, placing or region outline, and no claim of stock-game selection geometry.
- `cargo run --locked -- --voxel-fixture` renders [two original voxel fixtures](fixtures/voxel/README.md) that differ by one block and checks the pixel difference.
- `cargo run --locked --example item_texture_preview` previews one texture from the [included original resource pack](fixtures/pack-texture/README.md). Pass `-- --pack DIR --name NAME` to preview a supported PNG entry from your own directory-backed pack.
- `cargo run --locked -- --pack-ui fixtures/pack-ui` shows one static screen from a directory-backed resource pack in a window, drawn from the pack's own screen file, text and PNGs and presented through the same blit as the menu. Pass your own pack directory after `--pack-ui`; no server or stock assets are involved, and a window larger than the preview's canvas budget is reported instead of painted (the CPU image is still available via `--example pack_ui_preview`).

## Try the editable hill

`cargo run --locked --example offline_hill_play` opens a separate, opt-in playable window over the [original 16³ LXVB hill fixture](fixtures/voxel/README.md). You start beside the magenta marker block, looking at it: **WASD** walks with collision against the live grid, the **arrow keys** look, holding the **left mouse button** and dragging looks without ever grabbing or hiding the pointer, and **Space** hops from whatever you are standing on. **R** removes the block the centre ray enters within 6 blocks and **U** puts that one block back, exactly — the highlight shows the face a removal would take, and the undo is refused while your own player box overlaps the cell. Only one removal exists at a time, **T** respawns on the hill's own supported pose, **Escape** quits, and losing focus drops every held key. Nothing is placed, saved or sent: there is no placement, undo stack, persistence or network, no stock game asset, and `LXVB`, the reach, the player box, gravity and the jump are this project's prototype numbers, not Bedrock behaviour. The client's `--menu`, `--voxel-fixture`, `--pack-ui` and default paths are unchanged.

- `cargo run --locked --example offline_hill_play -- --out target/hill.png` writes that same fixed camera offscreen through Metal three times — `hill.png`, `hill-removed.png` and `hill-undone.png` — and prints how many pixels the removal changed plus whether the undo reproduced the first image byte for byte. Pass `--size 640x360` to change the capture size; the example writes no file unless `--out` names one.
- `cargo test --locked --offline --example offline_hill_play` runs the deterministic input→model→mesh tests without a GPU. Add `-- --ignored` on a machine with an adapter for the Metal readback that checks the removal changes only the marker's pixels and the undo is pixel-identical.

See the [local MCP tool](tools/lithicraft-mcp/README.md) for agent-driven screenshots and synthetic session controls.
