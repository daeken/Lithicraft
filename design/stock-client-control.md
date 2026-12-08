# Preliminary stock-client control

This check tests whether a signed-in stock client can enter a public, online-authenticated BDS fixture. It is not the Windows/isolated-LAN [M1 baseline](../MILESTONE-1.md), proof of credential-free admission, or a Lithicraft test.

## Candidate

The fixture runs BDS `1.26.66.1` (build `53696239`), `transport=nethernet`, `online-mode=true`. The [US Google Play listing](https://play.google.com/store/apps/details?id=com.mojang.minecraftpe&hl=en_US&gl=US) advertised Android retail `26.66`, with catalog version `1.26.66.1` when checked. Confirm the actual install before testing: catalog metadata can change. No matching installed client or join has been verified. The archived Windows APPX `1.21.11401.0` is not a match. Protocol `2225` is a [schema reference](https://github.com/Mojang/bedrock-protocol-docs/releases/tag/v1.26.66), not a runtime observation.

## One join attempt

1. Use a physical Android device with Mojang retail package `com.mojang.minecraftpe`, not Beta or Preview. Verify installed App info version `1.26.66.1` and the literal in-game version (`26.66`). Record OS, channel, and signed-in state. Use your own multiplayer-enabled Microsoft/Xbox account; don't record its identity or credentials.
2. Coordinate a brief UTC window. The fixture operator confirms the BDS build and settings above and that the existing service is ready. Don't change settings for this test.
3. In stock Minecraft, use [Play → Servers → Add Server](https://help.minecraft.net/hc/en-us/articles/4410316619533-How-to-Play-Minecraft-Bedrock-Edition-Multiplayer). Enter the fixture hostname and explicit port supplied by the operator, with no scheme or path. Stop if you see an unexpected identity or certificate warning.
4. Record the time, whether the flat world loaded and you spawned, and whether you disconnected. The operator correlates this privately with the service journal for the same UTC window. Share only timestamps and event types; omit gamertags, account IDs, client IPs, tokens, and raw logs.

**Pass:** Exact installed build, stock UI spawn, and unambiguous corroboration of the same session in the server journal. Record missing Add Server as a UI/platform issue, an explicit outdated error as version mismatch, and explicit sign-in/permission errors separately. A timeout or generic failure without corroboration does not identify a root cause.

A pass proves stock admission on this fixture. It does not by itself reveal the signaling scheme, transport ports selected by the client, or packet framing. The independent public `GET /v1/join` returned HTTP 200 with an empty body, which confirms only reachability of that route.
