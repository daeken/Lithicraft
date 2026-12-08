# Stock-control evidence card

**Operator inventory (first; no join needed).** For an existing, entitled install of **Minecraft for Windows**, fill in one line, or return `unavailable`. This is a blank template, not a request to install, update, sign in, or run a test. No data has been collected for this card.

| OS / architecture | Game and channel (retail or Preview) | Installed **game** package version | Literal in-game version | In-game Microsoft/Xbox state (in / out / unknown) |
| --- | --- | --- | --- | --- |
| — | — | — | — | — |

Use the installed game, not the Launcher version, a Store listing, or an archive name. Store entitlement is not in-game sign-in. The [M1 candidate](../MILESTONE-1.md) is Linux BDS `1.26.66.1`, build `53696239`, with release schema `v1.26.66` (protocol `2225`). The schema does not establish a runtime protocol, and the Windows package number need not be spelled like the BDS build. If the Windows install is missing, is not x64 retail, or cannot be matched to the target release, do not promote it to an isolated control. An update requires a new control; changing the target pair requires an explicit re-pin.

## Stock compatibility — one card per authorized trial

| Field | Redacted entry |
| --- | --- |
| Trial | UTC window; **public signed-in preliminary** or **isolated signed-out Windows control**; inventory for the client actually used |
| Server | BDS runtime version/build; official archive SHA-256 or pinned recipe reference; transport and `online-mode`; runtime protocol and its source, or `unverified` |
| Setup | Topology and clean world/config recipe reference. For the isolated control: same endpoint, settings and reset world planned for Lithicraft; record verified IPv4/IPv6 isolation (no public/overlay route or egress). No addresses. |
| Outcomes | Stock UI spawn and expected terrain; disconnect. For the isolated control also record checkpoint selector **false at spawn → true after walking**, then reconnect and spawn. Correlate these with BDS console/journal events for the same session(s) and UTC window. |
| Decision | `preliminary only`, `isolated stock control passed`, or `not established: <missing or conflicting fact>` |

The [public preliminary](stock-client-control.md) can use matching retail Android with the player signed in and `online-mode=true`; a corroborated spawn there counts **only** for that fixture. For the isolated control the matching Windows retail client must be signed out in game. Keep any `online-mode=false` configuration confined to the isolated LAN. A stock pass does not establish credential-free Lithicraft admission, negotiated protocol, or completion of M1.

## Plaintext provenance — separate decision, not a condition of the stock trial

Default: **`not established`**. For [marker gates G0–G2](bedrock-world-marker.md#5-evidence-gates), record the observed handshake protocol and matching build, the session and config reference, the approved observation scope, the admitted endpoint/tool and version, and **where** fields were read (after transport and any Bedrock-layer protection; provenance only, never keys). To claim field evidence, name the observed fields and their values, e.g. the received `StartGame.block_network_ids_are_hashes`, not the expected server setting. Even with plaintext provenance, the remaining marker gates still apply. This card does not authorize observation.

Retain only the listed facts and sanitized event types/times. No account or network identifiers, addresses, credentials, keys, assertions, packet bytes, captures, raw logs, screenshots, or game files.

## Synthetic rejection examples (not observations)

| Input | Decision and reason |
| --- | --- |
| Windows x64 retail package `1.21.11401.0`, game `1.21.114`, offered for the `1.26.66` target | **Reject at inventory:** wrong release. A `2225` schema tag beside it does not fix the mismatch. |
| Matching signed-in retail Android, public `online-mode=true`, stock spawn/disconnect and matching server events | **Preliminary only:** a valid public result, but wrong client, topology and identity state for the isolated control. No plaintext established. |
| Otherwise passing isolated Windows control; only a passive encrypted trace | **Stock pass unchanged; plaintext not established:** ciphertext does not show decoded fields. |
| Endpoint event list contains `StartGame` and `SubChunk` IDs and sizes, but no fields | **Reject as field evidence:** packet metadata does not reveal the hash flag, palette, or marker cell. Do not start a marker decoder from it. |
