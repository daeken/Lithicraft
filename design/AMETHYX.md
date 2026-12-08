# Lessons from Amethyx

Amethyx is Sera Brocious’s earlier C# Bedrock client. Its first-party work may be adapted with permission; cite source paths when adapting code. This is not a blanket license for Amethyx or its inputs. Leave out stock Minecraft assets, third-party generated tables and skins, Xbox app identity values from the old auth path, and the out-of-tree crypto dependency.

## Keep

- **Verify the protocol instead of inheriting it.** RakNet transport version and Bedrock application version are separate. The server-advertised Bedrock protocol is diagnostic evidence, never an input that changes our supported protocol. Amethyx mixed a server-selected value with independently versioned packet and block-state tables. Its only recorded session stopped at authentication; it does not establish official BDS spawn.
- **Separate transport, session framing and world decode.** Use the old RakNet implementation as a checklist for MTU, cookie, ordering and split-packet handling; independently verify layout and behavior against the chosen fixture. Verify the versioned network settings exchange before login. Test exact bytes, not just round trips. Treat the old encryption layout as a candidate to check; if used, validate inbound integrity trailers in all builds.
- **Port narrowly after the live gate.** Candidate references: `BedrockProtocol/Crypto.cs` plus `Tests/CryptoSeamTests.cs`; the session framing pair in `BedrockProtocol/Client.cs`; then `BedrockProtocol/World/SubchunkDecoder.cs` and `BlockRegistry.cs`. Check subchunk count sentinels, palette encoding, registry version, and coordinates against the pinned release. Once there is real chunk data, consider the original WGSL and face-culling logic in `Amethyx.Render`.

## Leave behind

Do not adopt the unverified Xbox login path, generated C# packet tables, dropped registry packets, resource-pack acknowledgements that claim nonexistent packs, or the monolithic window. Keep the small wgpu smoke slice on original synthetic geometry. Avoid a parallel software GPU implementation and avoid a packet generator until maintenance costs justify one.
