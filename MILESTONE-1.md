# M1 proposal: join an official Bedrock server

**Direction confirmed:** Lithicraft is a client replacement connecting only to external servers for now. No Lithicraft server is planned for this phase.

**M1 proposal:** Use an independent official server on an isolated LAN for the first compatibility gate. “External” means the server is not Lithicraft; it does not imply Internet-server compatibility in M1. The build pin and test results are pending.

**Exit condition:** On macOS arm64, Lithicraft connects by direct IPv4 address to one pinned, unmodified official Bedrock Dedicated Server (BDS) on a private LAN, spawns in a flat test world, renders the terrain using wgpu/Metal, walks under keyboard control to a server-verified checkpoint, disconnects, and reconnects. The same BDS configuration must first work with a pinned stock Bedrock client.

| Area | M1 target | Out of scope |
|---|---|---|
| Client | Lithicraft → official BDS; address and port, supported LAN login, spawn, first chunks, camera and basic movement, disconnect/rejoin | Microsoft/Xbox sign-in, Internet play, discovery, Realms, inventory, block edits, mobs, gameplay parity |
| Server | Unmodified official BDS on Ubuntu 22.04 LTS or later (x86-64), per the current [download page](https://www.minecraft.net/en-us/download/server/bedrock); isolated world with no plug-ins or required packs | Implementing a Lithicraft server or accepting inbound Bedrock client sessions |
| Formats | One Bedrock network protocol: RakNet transport, negotiated session/batch framing, required login/session packets, and only the block palettes and chunk encodings actually used by the test world's spawn area; map supported states to Lithicraft IDs | Bedrock LevelDB saves, `.mcworld`, `.mcpack`, `.mcaddon`, importing assets, Java Edition, other Bedrock versions |
| Platforms | Native macOS arm64/Metal is the only Lithicraft compatibility gate; stock Windows x64 Bedrock is the proposed control client. Windows x64/D3D12 and Linux x86-64/Vulkan are subsequent Lithicraft smoke targets, not M1 promises. | Mobile, consoles, browsers, packaging and installers |

## 0. Verify a real peer and lock the target

On a private LAN with no public ingress or port forwarding, acquire a matching stable official BDS build and stock client through official channels. LAN login is the supported mode under test; if using `online-mode=false`, keep that setting confined to the isolated lab. [Microsoft documents](https://learn.microsoft.com/en-us/minecraft/creator/documents/bedrockserver/server-properties) that non-LAN connections require Xbox Live authentication even with that setting. A stock-client join is a control for the server and network, not proof that Lithicraft can log in. If the release cannot support a third-party LAN login without online credentials, stop and revisit the scope rather than simulating a login or claiming success from a mock.

Check host isolation and login separately. Verify actual IPv4 and IPv6 listeners, not just configured ports: Microsoft documents that `enable-lan-visibility=true` also binds default UDP ports 19132 and 19133 even when custom ports are set. A successful ping over a private IP or tunnel confirms reachability only, not that BDS classifies the connection as LAN or accepts login.

Initial acquisition candidate: [Linux BDS 1.26.66.1](https://www.minecraft.net/bedrockdedicatedserver/bin-linux/bedrock-server-1.26.66.1.zip), with [Mojang's stable v1.26.66 schema](https://github.com/Mojang/bedrock-protocol-docs/releases/tag/v1.26.66) documenting protocol 2225. This is not a runtime pin. Use the explicit stable schema tag, not the default Preview reference. The locally archived Windows APPX `1.21.11401.0` is not a matching stock control.

Record the canonical download source, archive SHA-256 and build, actual BDS runtime and advertised Bedrock protocol, host OS/architecture, route and auth settings, and fixture world recipe. Track the pre-login negotiation result separately. Before calling the stock baseline pinned, record the exact installed runtime, package version and channel. Do not infer the running versions from archive names or login behavior. Do not commit the official binaries, stock game files, credentials, or captures containing player data. Publish only the recipe and original or synthetic fixtures. A store auto-update invalidates the stock control until it is re-run and the pin is deliberately updated or the exact control build is restored.

Use a fresh, fixed-seed flat world and a small view radius. In setup, place a contrasting opaque block marker at a recorded coordinate within walking distance of spawn. Establish the spawn region and checkpoint with the stock client and verify the checkpoint via the BDS console using a positional selector that excludes spawn. Record the expected block states and checkpoint bounds. Keep each trial clean via a fresh world copy or a documented server-side reset.

## 1. Build a thin Rust/wgpu prototype

- Start with one Cargo package: `bedrock` owns version-pinned transport and packet decoding, `world` owns normalized chunk data and CPU mesh generation, and `client` owns the `winit` event loop, input and `wgpu` rendering. Keep the protocol code testable without a window or GPU. Review any Rust RakNet dependency for wire compatibility, license and maintenance before adopting it.
- First verify status, then establish connected RakNet and exchange `RequestNetworkSettings` → `NetworkSettings` against the approved isolated BDS. In this **pre-login negotiation** check, disconnect without sending `Login`. This can run if the LAN-auth gate is blocked. Without an approved route, test independent byte fixtures only and mark live negotiation unverified. Separately render a synthetic flat chunk and marker. Only after live login and spawn feed server chunks through the same mesher. Use original placeholder textures and an opaque-block mesh; render from decoded block states, not the expected fixture geometry. Support the movement model negotiated by the pinned peer only.
- Put bounds on packet, batch and chunk decoding. Reject unsupported protocol versions with a clear message and reject malformed or unsupported data without panicking. No general-purpose codec, ECS, editor, or server framework is needed for this slice.

## 2. Test interoperability

| Test | Independent oracle and pass condition | Where |
|---|---|---|
| Pre-login negotiation | An isolated official BDS returns a decodable `NetworkSettings` response after connected RakNet and the pinned `RequestNetworkSettings`; the probe disconnects without `Login`. A pong alone is not a pass. | Approved isolated route only |
| Stock baseline | Stock client joins the pinned BDS, sees expected terrain, reaches the checkpoint, then reconnects; BDS console confirms join and checkpoint. Failure invalidates the environment. | Private LAN, before Lithicraft runs |
| Codec and chunk/mesh | Synthetic fixtures based on documented or independently observed fields decode to known packet fields, block positions and mesh face counts. Truncated frames, oversized lengths, and invalid palette indices fail cleanly. A local encode/decode round trip alone is not wire evidence. | Automated `cargo test`, no BDS or GPU |
| Rendering | On Metal, render a synthetic chunk through the same pipeline; check an offscreen draw for non-background pixels and verify expected blocks in the live window. Avoid golden-image byte equality across GPUs. | Apple Silicon smoke run |
| Live join, render, walk and rejoin | With the same BDS pin and settings as the control, see spawn and the expected blocks from network data; walk to the checkpoint, with a fresh server-side positional check confirming movement; quit and reconnect successfully. Include the BDS build, client commit, and redacted server/client logs in the result. | Private LAN on macOS arm64; manual release gate until lab automation exists |
| Unsupported version | Test a synthetic mismatched protocol response; client stops with an explicit version mismatch and never enters play. A real adjacent release is optional evidence, not a requirement to obtain a second BDS build. | Automated |

Do not call M1 compatible until the stock baseline and live test pass. Report the exact tested pair and platform when they do. Site/domain work is separate from this milestone.
