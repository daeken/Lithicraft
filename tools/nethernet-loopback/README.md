# NetherNet loopback transport proof

A reproducible, **local-only** proof that two peers we control can establish
localhost ICE, DTLS and SCTP, open the two data channels the Bedrock NetherNet
partner guide names, and exchange fragment-framed synthetic protocol-2225
`RequestNetworkSettings` / `NetworkSettings` messages without ever sending
`Login`.

The settings transaction is not scripted in this tool. It is run by the project's
bounded driver, `src/bedrock/settings_driver.rs`, included by path (so its own
tests run here too), with this tool's live data channel as the injected channel and
an `Instant`-derived monotonic clock as the injected time source. The driver's one
send, one reply and one close therefore cross a real SCTP association, and its
redacted trace (packet ids, message lengths, close outcome) is printed beside the
exact frames. There is no second settings state machine and no second fragment
implementation in this crate.

It is an opt-in crate: its own `Cargo.toml`, its own `Cargo.lock`, and its own
`[workspace]` root. It is not a dependency of the `lithicraft` package and adds
nothing to the client build, the render smoke test, or the root `Cargo.lock`.

```sh
cargo run  --offline --locked --manifest-path tools/nethernet-loopback/Cargo.toml
cargo test --offline --locked --manifest-path tools/nethernet-loopback/Cargo.toml
```

One process runs two scenarios, each with its own fresh peer pair and its own
20-second deadline: the settings exchange above, then the peer-close regression
described below. A successful run prints one `PASS` line per scenario and exits 0.
Any assertion failure, a refused frame, or either deadline prints `FAIL: ...` and
exits 1.

## What this proves, and what it does not

Proved by the run:

- Two independent `RTCPeerConnection`s, each with its own UDP socket bound to
  `127.0.0.1:0`, complete a real ICE connectivity check, DTLS handshake and SCTP
  association over loopback UDP.
- The client-created channels arrive at the synthetic server with the expected
  labels and options: `ReliableDataChannel` ordered and reliable, and
  `UnreliableDataChannel` unordered with `maxRetransmits = 0`. Both sides report
  `maxMessageSize = 262144` from the SCTP association.
- A 3000-byte synthetic payload on the reliable channel is split into three
  fragments with headers `[2, 1, 0]` and reassembles byte for byte; a short probe
  on the unreliable channel arrives with header `00`. Both run before the settings
  transaction, because the driver closes the reliable channel when it is done.
- The integrated driver then runs the settings transaction on that same live
  channel: exactly one `RequestNetworkSettings` send, framed with the guide's
  one-byte fragment header (header `00`, complete message, `00 c1 01 00 00 08 b1`),
  one accepted `NetworkSettings` reply (header `00`, id 143,
  `00 8f 01 01 00 00 00 00 00 00 00 00 00`) whose bytes and typed fields match the
  fixture exactly, and exactly one close call.
- The driver ends in `Closed`: its trace is `[RequestSent { packet_id: 193,
  message_len: 6 }, ReplyReceived { packet_id: 143, message_len: 12 }, Closed]` (no
  payload bytes), `finish()` is an idempotent no-op when called twice, and a
  further `poll()` is refused as `WrongState { state: Closed }`.
- The driver's close is real: afterwards the server's channel registry no longer
  has `ReliableDataChannel` and the client's channel reports `Closed`. The report
  prints `close_calls=1`, so a second close would show up.
- Only packet ids 193 and 143 are seen. `Login` (id 1) is never built or sent.
- No STUN/TURN server appears in either SDP, and neither SDP carries an
  `a=identity` line.
- The second peer pair runs the early-close regression: the synthetic peer accepts
  the one `RequestNetworkSettings`, sends no reply, and closes its reliable channel.
  The client's observed close of the driver's own channel while the driver is
  `AwaitingReply` is recorded as `ChannelFault::Closed` and reaches the next poll, so
  the driver ends `Failed` with `Error::Channel(Closed)` - not `TimedOut`. Its trace is
  `[RequestSent { packet_id: 193, message_len: 6 }, CloseFailed]`, it asked for exactly
  one cleanup close, and no reply, retry or `Login` appears.

Not proved, and not claimed:

- **This is not stock Bedrock Dedicated Server evidence.** The "server" is a
  second peer in the same process that we wrote. Mojang's HTTP signaling
  (`GET/POST /v1/join`), `a=identity` assertions, admission policy, Bedrock-level
  login, encryption, spawn and gameplay are all out of scope.
- No identity or token exists here, by design. The partner guide's normal offer
  uses a service-issued GameServerToken with a signed fingerprint assertion; this
  fixture deliberately sends no assertion and runs both peers under our control,
  so nothing here establishes what a stock server would accept.
- No LAN discovery, no remote host, no wildcard listener. Both sockets bind
  `127.0.0.1` and the signaling "channel" is a pair of Rust values, not HTTP.
- The Bedrock packet envelope around the two payloads is a fixture choice, not a
  verified wire format. See below.

## Stack choice and pin

`rtc = 0.21.3` (webrtc-rs, `MIT/Apache-2.0`), pinned exactly, plus
`tokio = 1.54.1`, `bytes = 1.12.1` and `anyhow = 1.0.100`. `Cargo.lock` is
committed, so every transitive version and checksum is fixed; `--locked` refuses
any change. On this machine the macOS (`aarch64-apple-darwin`) dependency graph
resolved to 168 packages and all were already in the cargo cache, so the build
ran with `--offline`. The licences reported by `cargo metadata` are all
permissive:

```
cargo metadata --offline --locked --filter-platform aarch64-apple-darwin \
  --format-version 1 | jq -r '.packages[] | "\(.name) \(.version) \(.license)"'
```

At that pin: 81 `MIT OR Apache-2.0`, 26 `MIT`, 22 `MIT/Apache-2.0`, 18
`Unicode-3.0`, 12 `Apache-2.0 OR MIT`, 2 `Unlicense OR MIT`, 2 `ISC`, 1 each of
`Apache-2.0 AND ISC`, `Apache-2.0 OR ISC OR MIT`, `BSD-3-Clause`,
`Zlib OR Apache-2.0 OR MIT`, and `(MIT OR Apache-2.0) AND Unicode-3.0`. No GPL,
MPL, CDDL or source-available entries.

Why not `bedrock-crustaceans/nethernet` (Apache-2.0)? It is a full NetherNet
client: its public surface covers HTTP and LAN signaling, identity envelopes and
JWT/JWS handling, admission and a session layer. Using it would drag identity and
signaling concerns, which is the stop condition here, and its data-channel API is
not the low-level transport this proof is about. It remains a cited independent
reference (its `MessageSegment` agrees with the fragment header semantics).

`rtc` is used at the ICE/DTLS/SCTP and data-channel level only. This crate writes
no server, no authentication, and no Bedrock login.

## What the peers actually do

1. Each `Peer::new` binds `127.0.0.1:0`, builds a peer connection with **no ICE
   servers** (the guide recommends no STUN/TURN), `max-bundle` and `rtcp-mux`
   required, and `SctpMaxMessageSize::Bounded(262144)` (the size vanilla
   advertises). It hands the connection exactly one host candidate for the bound
   loopback socket.
2. The client creates `ReliableDataChannel` (ordered, reliable) and
   `UnreliableDataChannel` (`ordered: false`, `maxRetransmits: 0`).
3. Offer and answer are exchanged **in memory**. Each SDP carries a DTLS
   `a=fingerprint` and the single loopback host candidate (the library also
   derives a component-2 candidate on the same address/port for muxed RTCP; the
   check rejects anything else). No `a=identity` is present.
4. One event loop drives both connections: it drains `poll_write` to each UDP
   socket, feeds received datagrams back with `handle_read`, and replays
   `poll_timeout`/`handle_timeout` until both sides report `Connected` and both
   channels are open.
5. Phase A: a multi-fragment payload on the reliable channel and a short unordered
   probe on the unreliable channel.
6. Phase B: the reliable channel is handed to the driver, which sends
   `RequestNetworkSettings`, accepts one `NetworkSettings` reply from the scripted
   server, closes the channel and returns the decoded reply. The harness then waits
   until both peers have observed that close.
7. A second, independent pair of peers repeats steps 1-4 without the phase-A probe
   traffic, then runs the peer-close regression below.

## The settings driver, as wired here

`src/bedrock/settings_driver.rs` is the project's single bounded
request/reply/close transaction; this crate includes it and does not restate it.
`src/settings_link.rs` supplies the two things the driver injects:

- **Channel**: `send` fragments the message with the same fragment codec and the
  same send helper the scripted exercise uses, then hands each frame to the real
  `rtc` data channel; `recv` returns one fully reassembled message (the event loop
  feeds frames in through a shared handle); `close` closes the real channel. A
  refused send, receive or close reaches the driver as a `ChannelFault`; nothing
  is queued and then reported as success.
- **Clock**: milliseconds since the exchange started, from `Instant`.

The driver's `Config::fixture()` envelope (64-byte message, two-byte packet id,
ten-byte payload) is used as-is; only the timeout is replaced, with the time left
until this tool's 20-second deadline. A stalled reply therefore ends as the
driver's `TimedOut` rather than the outer timeout, and the driver's close path
still runs on that failure. Nothing in that envelope is a stock-server claim.

`cargo test` runs 40 tests here: the fixture, settings, fragment and driver suites
(the driver's ten included), plus four for the receive-side hand-off and the
peer-close accounting. They check that three frames reassemble into one message,
that a refused or empty frame becomes a recorded channel fault, that a close of the
driver's channel while it is `AwaitingReply` becomes `ChannelFault::Closed` and is
reported by the next poll with one cleanup close and no retry, and that a close of
another channel, or one seen before the request or after the reply, is not recorded
as a fault.

## The peer-close regression

The event loop already removes a channel from its open set on `OnClose`. That is not
enough for the driver: a peer that closes the reliable channel after the request would
otherwise leave the driver polling until its own deadline and reporting `TimedOut`, which
is the wrong story. `LinkHandle::note_peer_close(id, state)` is the one place that decides
what such a close means, and it uses the driver's own `State` rather than a copy of it:

- the close is the driver's channel (matching handle) **and** the driver is in
  `State::AwaitingReply` **and** no fault is recorded yet: the link records
  `ChannelFault::Closed`, and the driver's next `recv` returns it, so the next `poll`
  fails with `Error::Channel(Closed)` and the driver takes its one cleanup close. No
  packet, retry or second close is added;
- anything else - a close of another channel, a close before the request, a close after
  the reply - is counted as a close and not as a fault, and can never overwrite a fault
  that was already recorded.

The scenario in `main.rs` drives exactly that: the synthetic peer accepts one
`RequestNetworkSettings` (id 193, the fixture bytes), sends **no** reply, and closes its
reliable channel. The run then requires `Error::Channel(Closed)`, `State::Failed`, one
close call, `[RequestSent { 193, 6 }, Closed | CloseFailed]` as the trace, one recorded
close, no received frame, no reply frame, one request and packet ids `{193}`.

`LiveChannel::close` keeps what the channel actually reported, so the trace's last event
is checked against the real outcome instead of being assumed: in this run the channel has
already been removed by the peer's close, the cleanup close reports
`ChannelFault::Closed`, and the driver honestly records `CloseFailed`. A run that could
close for real would print and check `Closed` instead. Neither is faked.

The regression prints only enums, channel handles, packet ids and counts. The negative
case never prints payload bytes, an endpoint or an SDP, and it does not enable the
`LOOPBACK_PRINT_SDP` dump even when that variable is set.

## Fragment framing

The one-byte header is Mojang's, not ours: `0` means a complete/final message and
`N > 0` means `N` fragments still follow, descending to `0`; only the reliable
channel may fragment; the unreliable channel must always send `0` and drops an
oversized message. The codec is the project's existing
`src/bedrock/nethernet_fragment.rs`, included by path so there is one
implementation and its tests run here too. The reassembler also refuses an empty
frame, a non-descending sequence, an oversized frame and a bound overflow.

**Fixture choice:** the frame size is deliberately small, 1024 bytes including
header, so the multi-fragment path can be exercised without multi-hundred-kilobyte
SCTP messages. The guide fixes no chunk size, only the header semantics.

## Packet envelope: fixture choice, not verified

The two payloads come from the pinned schema module `src/bedrock/settings.rs`
(release tag `v1.26.66`, protocol 2225) and are reused as-is. Around them the
driver (for the request) and this tool's synthetic server (for the reply) write one
unsigned LEB128 packet id followed by the payload, with **no** batch length prefix,
**no** compression tag and **no** RakNet `0xFE` frame id, and put that whole packet
in one data-channel message. The run asserts that the driver's bytes are exactly
the fixture's request bytes, so the two encoders cannot drift apart unnoticed.

That envelope is a fixture choice. Independent implementations disagree about
the batch shape for NetherNet (gophertunnel gives `nethernet` a nil
`BatchHeader`; Pumpkin's documentation claims `0xFE` batches), and we have no
stock capture. Nothing in this proof should be read as settling that question.

Exact bytes asserted by the run:

| message | data-channel bytes |
|---|---|
| `RequestNetworkSettings` | `00 c1 01 00 00 08 b1` |
| `NetworkSettings` reply | `00 8f 01 01 00 00 00 00 00 00 00 00 00` |

(The leading `00` is the fragment header; `c1 01` = 193, `8f 01` = 143; the
request payload is protocol 2225 big-endian; the reply is threshold 1, ZLib,
throttling off.)

## macOS notes

Loopback only: no multicast, no broadcast, no LAN listener, so this should not
trigger the macOS local-network privacy prompt. If it does, something is binding
more than `127.0.0.1` and that is a bug. `LOOPBACK_PRINT_SDP=1` prints both SDPs
of the settings-exchange scenario for inspection; the peer-close regression never
prints one.

## Status

Synthetic loopback proof only. It says nothing about stock BDS admission, the
signaling endpoints a console or client would use, `a=identity` acceptance, or
Bedrock login. Those remain separate, unverified gates in `MILESTONE-1.md`.
The peer-close regression pins this crate's own behavior when the peer closes the
reliable channel; it is not evidence about how a stock server closes a session or
what a stock client does with it.
