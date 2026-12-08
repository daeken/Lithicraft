# Lithicraft
An open-source Minecraft: Bedrock Edition client replacement in Rust and wgpu, targeting multiple platforms and connecting to existing Bedrock servers.

See the [parity roadmap](ROADMAP.md) and the [first compatibility milestone proposal](MILESTONE-1.md) for what we’re targeting and how we’ll test it. Compatibility has not yet been demonstrated.

## Metal render smoke test

On macOS arm64, run `cargo run --locked`. This draws a synthetic scene, checks for the magenta marker, and saves `target/lithicraft-smoke.png`. Run `cargo run --locked -- --window` to view the same scene on a desktop. The smoke test uses no Minecraft assets or server data; it does not connect to a server.
