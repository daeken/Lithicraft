# Bedrock world to LXVB marker: evidence gates and the smallest version-matched test

**Status: decision document. No capture was taken, no decoder exists, and the public fixture is
unchanged. This file defines what later evidence must prove before any 2225 marker decode may be
written, tested or claimed.**

The target is one stock-server block cell rendered as one cell in Lithicraft's existing normalized
16^3 `LXVB` subchunk (`src/voxel_fixture.rs`), not a world decoder. The candidate path was sketched in
the research task: `StartGame` (for `block_network_ids_are_hashes`) -> `ClientCacheStatus(false)` ->
`RequestChunkRadius` + `LevelChunk` -> `SubChunkRequest` (175) -> `SubChunk` (174), with the section
palette read out of the `SubChunk` payload.

## 1. Claim boundary

Until the gates in section 5 pass on **protocol 2225 from the pinned 1.26.66.1 build**, nothing about
the subchunk payload may be described as Bedrock 1.26.66 behaviour. It is a hypothesis reconstructed
from a different protocol version. The only things citable today are the schema facts (class A), the
recomputed algorithms (class B) and explicitly version-labeled third-party observations (class C).

## 2. Evidence classes

Every fact used below carries its class, and classes never get merged into one "we know" statement.

| Class | Meaning | May be cited as |
| --- | --- | --- |
| A | First-party Mojang documentation, read directly from the `v1.26.66` release assets and the current BDS docs page | schema and field semantics for 2225 |
| B | Independently recomputed by us from a written description, checked against published values | algorithm behaviour, not wire behaviour |
| C | Third-party observation on a **different** protocol version (public stock BDS 1.26.51 / 2193 capture) | a hypothesis generator, never 2225 evidence |
| D | Our own inference | nothing; must become class A/B/C or be dropped |

### Class A: first-party, version-matched to 2225
- `LevelChunk` = 58: chunk position (zigzag int32 pair), dimension, `sub_chunk_count` varint,
  optional client-request limit, cache-enabled bool, blob ids (u64), serialized chunk data, trailing
  `IsClientBiomeUpdate` bool. Subchunk metadata in this packet is only a blob id.
- `SubChunk` = 174: cache-enabled bool, dimension, center `SubChunkPos` (three int32), entries of
  `{offset int8x3, result enum, optional serialized subchunk, two optional heightmap arrays,
  optional blob id}`. Result enum 2225: 1 Success, 2 LevelChunkDoesntExist, 3 WrongDimension,
  4 PlayerDoesntExist, 5 IndexOutOfBounds, 6 SuccessAllAir.
- `SubChunkRequest` = 175 (2225 field order): dimension, request offsets, center.
- `StartGame` = 11 carries `block_properties` (`{name, state: unknown}`), the
  `block_network_ids_are_hashes` bool, and a u64 `block_pallette_checksum`. Mojang documents the
  `state` element only as an untyped map.
- The BDS `server.properties` reference documents `block-network-ids-are-hashes` (default `true`):
  "the server will send hashed block network IDs instead of consecutive IDs starting at 0. These IDs
  are stable and won't change regardless of other block changes." That is a setting-level fact, not a
  payload format.
- The client-cache guide states blob hashes are XXH64 over the blob, written as an unsigned 8-byte
  little-endian value, and gives `Hello_World_This_Is_A_Data_Blob!` -> `13304731967790798388`.
- **Not documented anywhere first-party:** the serialized subchunk byte layout, the hash function
  behind "hashed block network IDs", the concrete NBT encoding of `block_properties.state`, and how
  the LevelChunk request/limit fields select request mode in 2225.

### Class B: recomputed here
- XXH64 vector above reproduced with `xxhsum -H1` (seed 0, exact bytes, no trailing newline).
- FNV-1a 32 over little-endian NBT with u16 string lengths, root compound `0a 00 00`, `name` then
  `states`, sorted state keys, no version field: reproduces the published hash values for stone,
  glowstone, grass_block and dirt. Our implementation and the published values now agree; neither is
  a first-party statement about what the 1.26.66 server sends.

### Class C: third-party observation, protocol 2193 only
Source: a public stock BDS 1.26.51 join capture in an LGPL-3.0 project, plus that project's block
hash data. No capture bytes, data files or code from it are in this repository; only numbers quoted
below. On that build: hash flag `true`; 98 `block_properties` entries; `block_pallette_checksum`
`16293054936561511634`; client's `ClientCacheStatus(false)` left `cache=false` on both packets;
`LevelChunk` sent `sub_chunk_count=0` with an optional highest count of 1 and a 26-byte payload rather
than the 1.18 guide's `0xfffffffe` sentinel; one `SubChunk` at origin `(0,0,0)` with 24 entries
`dy -4..19`, only `dy -4` populated, payload 1741 bytes starting `09 01 fc 07` (= version 9, one
storage, Y-index -4, 3 bits per block, runtime palette), 410 words, a 6-entry zigzag palette of
zigzag hashes (bedrock, dirt, grass_block, air, stone, chest facing north), a flat floor matching
those cells, and a chest block-entity NBT tail.

### Class D: our inference (must not be implemented yet)
- That 2225 still sends payload version 9 with the v9 Y-index byte, zigzag palette counts and hashed
  palette entries; and that the payload cell order is `(x*16+z)*16+y` with Y fastest.
- That the fixture will hand us request mode rather than a pushed full chunk.

## 3. Why the older capture cannot decide the question

Each limit maps to the gate it fails in section 5.

1. **Different protocol.** 2193 vs 2225. Wire version, packet set and payload version may all differ;
   the payload prefix is the least stable part of the protocol. Fails G0.
2. **No first-party payload spec exists at any version.** The only Mojang pointer is a 2018
   community gist for v8, which lacks the v9 Y-index byte, the zigzag palette count and hashed
   entries. Nothing in class A constrains the bytes we would parse. Fails G6.
3. **Hash function is unpublished.** Agreement with class C values shows our FNV-1a variant matches
   *that* server's palette; it does not show the 1.26.66 server uses it. Fails G8 unless the 2225
   palette is compared directly.
4. **One build, one configuration, one client.** That capture came from one session, cache disabled
   by the client, default radius, one dimension, one section populated. Cache, radius and dimension
   branches were therefore never exercised. Fails G4/G5 for anything but the happy path.
5. **No ground truth in it.** No cell in that world was placed and verified by the operator, so the
   capture cannot show which cell the server intended; only that our decode was self-consistent. Fails
   G7/G9.
6. **Axis order is not proven by a symmetric layout.** A flat floor looks identical under `(x,y,z)`
   permutations. Proving order needs a marker with distinct x and z. Fails G9.
7. **Unknown-hash behaviour.** A third-party decoder falls back to air for hashes it cannot resolve.
   That would convert "we failed to parse" into "the world is empty" and is rejected here (G10).

## 4. What is already safe to reuse

The candidate packet set (section 1) is schema-backed, so later work does not need to rediscover it.
The `ClientCacheStatus(false)` route removes blob ids and the XXH64 framing from the path entirely if
the 2225 server also honours it; that must be observed, not assumed. Nothing else from class C should
be turned into code before the gates pass.

## 5. Evidence gates

A marker decoder, or any claim about 2225 chunks, must satisfy all of G0-G11. Each gate names the
observation that passes it and the action when it does not.

| Gate | Question | Passing evidence | On failure |
| --- | --- | --- | --- |
| G0 Build and version identity | Is this the pinned stock server? | BDS build string, protocol 2225, and the version reported in the capture handshake, all recorded; same host and world copy as the baseline | stop; the capture is not 2225 evidence |
| G1 Configuration snapshot | Under what settings was it sent? | Read-only copy of the fixture's `server.properties`, unchanged for the whole test: at minimum `block-network-ids-are-hashes`, `online-mode`, `compression-algorithm`, `compression-threshold`, `view-distance`, `client-side-chunk-generation-enabled`, `server-build-radius-ratio` | stop; payload cannot be interpreted without the config |
| G2 Plaintext provenance | Are these decoded fields, not ciphertext? | Capture produced by an admitted endpoint that terminates the WebRTC channel and any Bedrock-layer encryption, with the tool, version and key source recorded (section 6) | a passive NIC capture can never pass; do not attempt to decrypt it |
| G3 StartGame facts | What does 2225 actually announce? | Received `block_network_ids_are_hashes`, `block_pallette_checksum`, `block_properties` count, recorded verbatim rather than inferred from `server.properties` | if the flag is false, this plan stops: a runtime-ID to canonical-palette mapping becomes the problem, and needs its own licence decision |
| G4 Delivery mode | Does the server push chunks or answer requests? | `LevelChunk` field values (`sub_chunk_count`, presence of the optional client-request limit, cache bool, blob count) plus the `SubChunkRequest` that followed | pushed chunks mean the `LevelChunk` payload parser becomes mandatory before any marker claim |
| G5 SubChunk shape | Which payload version and section? | `SubChunk` dimension, center, offset, result = Success, payload length, and the first bytes hex-dumped; payload version and absolute Y-index recorded exactly | other result codes, unexpected center, or another payload version: record and stop |
| G6 Payload self-consistency | Does the parse consume exactly what the server sent? | Bits per block, word count `ceil(4096 / floor(32/bits))`, palette count and entries all consumed with no unexplained bytes between the paletted storage and the block-entity tail | leftover or short bytes: stop, do not guess |
| G7 Marker ground truth | Was the marker really in that cell? | `testforblock <x> <y> <z> minecraft:glowstone` output captured, from the same world copy the capture read; baseline capture of the same section before placement shows air there | no ground truth, no decode claim |
| G8 Palette match | Is our hash the server's hash? | The recomputed marker hash occurs exactly once in the 2225 palette, and is the only entry that changed between baseline and marker captures | hash mismatch: stop; the 1.26.51 algorithm does not describe 2225 |
| G9 Cell and axis order | Is the cell where we say, in the order we say? | Exactly one cell differs between the two decodes; it is local `(3,6,5)` under `(x*16+z)*16+y`; a deliberately transposed decode disagrees; the changed cell is the marker cell and no other palette entry moved | ambiguous or multiple differing cells: the decode is wrong, not the world |
| G10 Fail-closed behaviour | What happens on an unknown palette entry? | An explicit error naming the unknown hash; no air fallback, no partial render | air fallback makes the test worthless |
| G11 Provenance of committed evidence | What is allowed in the repo? | Only our own numbers and console text; no capture bytes, no third-party data tables, no identity/assertion material | scrub and re-derive from our own computation |

## 6. Obtaining plaintext field facts: a second prerequisite, not a task step

A network capture of this fixture yields ciphertext, so it cannot supply any G3-G9 fact:

- **Transport.** NetherNet is WebRTC data channels. DTLS is mandatory in WebRTC and the SCTP data
  channels sit inside it, with endpoint certificates pinned by the SDP `a=identity` assertions. A
  passive capture sees an encrypted DTLS stream.
- **Bedrock layer.** Independently of DTLS, the Bedrock protocol carries its own login-stage
  encryption (transcribed only as a legacy scheme in `design/bedrock-crypto-vectors.md`, unverified
  for 2225) and zlib/snappy compression (`compression-algorithm`, `compression-threshold`). Even
  channel plaintext would not be packet bytes.
- **Server side.** No documented BDS option logs packet contents. `content-log-file-enabled` records
  content errors only. `diagnostics-capture-auto-start` and its size/rotation siblings exist in the
  documented `server.properties` reference, but the page says nothing about what a capture contains;
  whether it includes network data is unknown and untested. Treat it as a lead to check in public
  docs or a scratch server, not as a route.
- **Passive decryption** has no supported path and no legitimate key source, and is out of scope.

What does produce plaintext is an **admitted endpoint**: a program that completes signaling, joins
with a valid identity, negotiates the WebRTC channel and terminates the Bedrock layer, logging what it
sends and receives. On this fixture (`online-mode=true`) that requires Xbox Live authentication and a
valid identity assertion, i.e. client identity and login work. That is the **second prerequisite**
for this whole plan, and it is deliberately not started here:

- It is outside the current milestone's scope, which has no client login path.
- It needs an identity/auth decision from Sera (which account, where credentials live, what may be
  logged), and any capture must be scrubbed of assertions, JWTs, network ids, and addresses.
- A local proxy that re-uses a stock client's own auth chain would also pass G2, but it needs the
  same decision plus a NetherNet-terminating implementation.

The honest ordering is therefore: **P1 admitted-endpoint capability -> the marker test below -> the
marker decoder.** Until P1 exists, the gates cannot be exercised at all, and the correct output of
this lane is this document plus the class A/B facts, not code.

## 7. The smallest future version-matched marker test

Runs only after P1. The public fixture world is never modified in place: copy the world directory to
a scratch location, run a second BDS process from the copy (or an authorized maintenance window with
an explicit revert), and keep the public service as it is while a baseline is taken.

1. **Freeze.** Record the BDS build, protocol, and a read-only copy of `server.properties` (G0, G1).
   Change nothing for the duration.
2. **Baseline capture.** With the marker absent, obtain one admitted session and record `StartGame`
   fields, the `LevelChunk` for the spawn chunk, and the `SubChunk` for section `(0,-4,0)` (G3, G4,
   G5, G6). Record only the fields the gates name, not whole packets.
3. **Place and prove the marker.** On the scratch world: `setblock 3 -58 5 minecraft:glowstone`, then
   `testforblock 3 -58 5 minecraft:glowstone`; save the console output (G7). The cell floats three
   blocks above the flat floor, so terrain generation cannot supply or hide it.
4. **Second capture.** Same section `(0,-4,0)` in a fresh session (or after a chunk reload): the same
   fields again, plus the palette entries (G5, G6).
5. **Decode comparison.** Parse both payloads with the candidate parser (kept out of the shipped
   client until every gate passes). Assert: same palette except the marker hash; exactly one differing
   cell; that cell is local `(3,6,5)` under `(x*16+z)*16+y`; a transposed parse disagrees (G8, G9).
6. **Negative control.** Ask for a section that was never populated and for one offset outside the
   served area; record the result codes and confirm the decoder errors rather than rendering air
   (G10). If the palette arrives with an entry we cannot hash, that is an error path, not air.
7. **Clean up.** Discard the scratch world copy; leave the public fixture's world, settings and
   service untouched.
8. **Evidence file.** One committed markdown note: build and config, the class A field list, the
   observed field values, console text, palette hash numbers we recomputed, and the decoded cell map
   digest. Scrub identity assertions, JWTs, network ids, XUIDs, gamertags, IP addresses and raw
   payload bytes (G11). Then, and only then, memory and the milestone may describe a verified
   2225 marker path.

Expected cost: one admitted session (preferably two), a scratch world copy, and a small parser
module of the same scale as the existing settings and `PlayStatus` payload slices. No stock assets
and no third-party code are needed for it.

## 8. What would reopen or falsify this plan

- `block_network_ids_are_hashes = false` on 1.26.66.1: the palette is runtime ids and needs a
  version-matched, licence-cleared state mapping.
- A payload version other than 9, or an extra storage/heightmap layout: the parser is re-derived from
  the new bytes; the gates do not move.
- `SubChunk` answering with a pushed full chunk instead: the `LevelChunk` chunk-data parser becomes
  the prerequisite, and the marker test moves into it.
- Any check whose failure is only visible as wrong pixels: that is a G9 failure, not a rendering bug.

## 9. Provenance

Class A: Mojang `bedrock-protocol-docs` release `v1.26.66` (`metadata.zip` SHA-256
`039b33d9b5d4610517a054637be35d17edc13c3071eb4ddc8412925b81830c8d`) and the BDS `server.properties`
reference page. Class B: our own recomputation. Class C: one public MIT/LGPL-licensed ecosystem
observation, quoted as numbers only; no bytes, tables, code or assets were copied from it, and its
licence does not extend to anything in this repository. Nothing here is a client compatibility,
stock-asset or live-fixture result.
