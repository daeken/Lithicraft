# Lithicraft
An open-source Minecraft: Bedrock Edition client replacement in Rust and wgpu, targeting multiple platforms and connecting to existing Bedrock servers.

See the [parity roadmap](ROADMAP.md) and the [first compatibility milestone proposal](MILESTONE-1.md) for what we’re targeting and how we’ll test it. Compatibility has not yet been demonstrated.

## Metal render smoke test

On macOS arm64, run `cargo run --locked`. This draws a synthetic scene, checks for the magenta marker, and saves `target/lithicraft-smoke.png`. Run `cargo run --locked -- --window` to view the same scene on a desktop. The smoke test uses no Minecraft assets or server data; it does not connect to a server.

All three desktop wgpu backends are compiled, and each build uses one of them by platform: Metal on macOS, Direct3D 12 on Windows, Vulkan elsewhere. Only macOS/Metal has been run so far; the Linux and Windows paths compile but have not rendered here. A GPU test skips when no adapter is found, and `LITHICRAFT_REQUIRE_GPU=1` turns that skip into a failure.

## Try the client offline

On macOS arm64, run `cargo run --locked -- --menu`. Select **Play** to open the local synthetic scene, use **WASD** to walk and the **arrow keys** to look, and press **Escape** to return to the menu. Hold the left mouse button in the scene and drag to look around; the pointer stays visible and is never grabbed or hidden, the arrow keys look too, and releasing the button, leaving the window, losing focus or pressing **Escape** ends the drag. Walking stops at the slabs' side faces, and a walk off an edge falls under bounded gravity and lands on the next slab down when there is one; stepping off the fixture's outer edge respawns at the start rather than landing on an invisible floor. There is still no jumping, no server connection and no stock game assets.

- `cargo run --locked -- --menu --out target/lithicraft-menu.png` captures the title menu offscreen through Metal.
- `cargo run --locked -- --voxel-fixture` renders [two original voxel fixtures](fixtures/voxel/README.md) that differ by one block and checks the pixel difference.
- `cargo run --locked --example item_texture_preview` previews one texture from the [included original resource pack](fixtures/pack-texture/README.md). Pass `-- --pack DIR --name NAME` to preview a supported PNG entry from your own directory-backed pack.
- `cargo run --locked -- --pack-ui fixtures/pack-ui` shows one static screen from a directory-backed resource pack in a window, drawn from the pack's own screen file, text and PNGs and presented through the same blit as the menu. Pass your own pack directory after `--pack-ui`; no server or stock assets are involved, and a window larger than the preview's canvas budget is reported instead of painted (the CPU image is still available via `--example pack_ui_preview`).

See the [local MCP tool](tools/lithicraft-mcp/README.md) for agent-driven screenshots and synthetic session controls.
