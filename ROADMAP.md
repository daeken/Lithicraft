# Roadmap: Bedrock client parity

**Goal:** Make Lithicraft a drop-in Minecraft: Bedrock Edition client replacement on supported platforms, connecting to existing servers. Measure parity against named stock releases and platforms; don't claim parity from a protocol codec, screenshot, or mock. Keep the implementation independent of proprietary source, assets, and credentials. A Lithicraft server is not in scope.

## First milestones

1. **Join and play a minimal session.** Follow [M1](MILESTONE-1.md): stock control first, then live NetherNet negotiation, join, network terrain, movement and reconnect on macOS arm64/Metal. Track any identity requirement explicitly.
2. **Get two agents into the same world early.** As soon as one live session works, run two independently controlled Lithicraft sessions against the same stock BDS before expanding gameplay coverage. Confirm distinct player identities and overlapping lifetimes on the server; move one agent, verify the other observes the movement, and confirm one can disconnect and rejoin without disrupting the other. Use authorized test identities if required; never share or store credentials in fixtures.
3. **Expand parity by scenario.** Track stock-verified coverage for multiplayer and entity behavior, terrain and block interaction, inventory and gameplay, UI/input/accessibility, audio and visuals, and platform support. Record the stock release, platform, expected behavior, and failing or untested cases for each claim.

## Parallel offline client work

Rendering, UI, input, and local resource-pack support have their own milestones and tests. None depends on NetherNet, Xbox sign-in, or a live world. Start UI behavior with original fixtures, then support standard Bedrock resource packs supplied by the user; don't bundle stock assets. Use local scene data to exercise the same rendering and UI paths that live sessions will use later.

- **World to pixels:** Decode a bounded synthetic palette/index fixture into blocks, mesh exposed faces, and verify that changing a marker block changes the Metal render. This tests the path into the renderer without claiming Bedrock chunk compatibility.
- **Network settings:** Exercise a bounded client transaction against fixed bytes: one request, one decoded reply, then close without `Login`. Keep the fixture framing separate from unverified stock framing.

## Agent testing

- **MCP:** Start with an opt-in local MCP for repeatable smoke captures. Test session lifecycle, input, state queries, and per-session screenshots with two independent synthetic hosts now. Later use the same controls for two live clients. Keep live and synthetic results clearly labeled.
- **Screenshot review:** Use deterministic assertions where possible, then Jev for fast screenshot triage against an explicit criterion. Send failures, uncertain calls, and regressions to Terra or a human for closer inspection. Visual review complements server-side and protocol evidence; it doesn't replace them.
