//! Reproducible **local-only** proof of the NetherNet data-channel transport.
//!
//! Two peers we control, both in this process, each with its own UDP socket bound
//! to `127.0.0.1:0`, negotiate a WebRTC session: localhost ICE, DTLS, SCTP, and the
//! two data channels Mojang's partner guide names. Over those channels they
//! exchange synthetic protocol-2225 `RequestNetworkSettings` and `NetworkSettings`
//! messages wrapped in the guide's one-byte fragment framing. No `Login` (packet id
//! 1) is sent, and there is no signaling listener, no identity, and no token.
//!
//! The settings transaction is not scripted here: it is run by the project's bounded
//! driver (`src/bedrock/settings_driver.rs`, included by path), whose injected channel
//! is this tool's live data channel. The driver's one send, one reply and one close
//! therefore cross a real SCTP association instead of an in-memory fixture, and its
//! redacted trace (packet ids, message lengths, close outcome) is printed next to the
//! exact frames. The multi-fragment exercise runs before that hand-over, because the
//! driver closes the reliable channel when its transaction ends.
//!
//! A second, independent peer pair then runs the **peer-close regression**: the synthetic
//! peer accepts exactly one `RequestNetworkSettings`, sends no reply, and closes the
//! reliable channel. The client's close is offered to the driver's link together with the
//! driver's real state, and only the driver's own channel closing while it is
//! `AwaitingReply` becomes `ChannelFault::Closed`, which the next poll reports. The driver
//! must end `Failed` with `Error::Channel(Closed)`, one honest cleanup close (printed as
//! `Closed` or `CloseFailed` from what the channel actually reported), no retry, no reply
//! and no Login.
//!
//! This is **not** evidence about stock Bedrock Dedicated Server. It does not
//! exercise Mojang's HTTP signaling, `a=identity` assertions, admission, Bedrock
//! login or encryption. The server side here is a synthetic peer we wrote.
//!
//! Dependencies: `rtc = 0.21.3` (webrtc-rs, MIT/Apache-2.0, sans-I/O) for
//! ICE/DTLS/SCTP and data channels. The packet payloads, the fragment codec and the
//! settings driver are the project's own modules, included by path, not copied.
//!
//! Run: `cargo run --offline --manifest-path tools/nethernet-loopback/Cargo.toml`

#![forbid(unsafe_code)]

#[path = "../../../src/bedrock/nethernet_fragment.rs"]
mod nethernet_fragment;
// The root module's `to_payload(&self)` signature is deliberate and this tool does
// not modify root code; scope the lint exception to the included module.
#[allow(clippy::wrong_self_convention)]
#[path = "../../../src/bedrock/settings.rs"]
mod settings;

// The bounded settings transaction is the project's single driver, included by path so its
// tests run here too. It is written as `crate::bedrock::settings_driver` and imports
// `crate::bedrock::settings`, so mirror that layout by re-export rather than copying either
// file: one implementation, no second driver.
#[path = "../../../src/bedrock/settings_driver.rs"]
mod settings_driver;

mod bedrock {
    pub(crate) use crate::settings;
    pub(crate) use crate::settings_driver;
}

mod settings_link;

mod fixture;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use bedrock::settings_driver::{
    ChannelFault, Config, Driver, Error as DriverError, Poll, State, TraceEvent,
};
use bytes::BytesMut;
use nethernet_fragment::{Channel, Reassembler, fragments};
use rtc::data_channel::{RTCDataChannelId, RTCDataChannelInit, RTCDataChannelState};
use rtc::peer_connection::RTCPeerConnection;
use rtc::peer_connection::RTCPeerConnectionBuilder;
use rtc::peer_connection::configuration::setting_engine::{
    SctpMaxMessageSize, SettingEngineBuilder,
};
use rtc::peer_connection::configuration::{
    RTCBundlePolicy, RTCConfigurationBuilder, RTCRtcpMuxPolicy,
};
use rtc::peer_connection::event::{RTCDataChannelEvent, RTCPeerConnectionEvent};
use rtc::peer_connection::message::{RTCMessage, TaggedRTCMessage};
use rtc::peer_connection::sdp::RTCSessionDescription;
use rtc::peer_connection::state::RTCPeerConnectionState;
use rtc::peer_connection::transport::{
    CandidateConfig, CandidateHostConfig, RTCDtlsTransportState, RTCIceCandidate,
    RTCIceTransportState,
};
use rtc::sansio::Protocol;
use rtc::shared::{TaggedBytesMut, TransportContext, TransportProtocol};
use settings_link::{ExchangeClock, LinkHandle, LiveChannel};
use tokio::net::UdpSocket;

/// Labels from the partner guide, section 6.
const RELIABLE_LABEL: &str = "ReliableDataChannel";
const UNRELIABLE_LABEL: &str = "UnreliableDataChannel";

/// Vanilla BDS is documented to advertise 262144 (see project memory
/// `memory/nethernet.md`). Set explicitly here so the SCTP association and our
/// fragment limit are visible in the run rather than inherited from a crate default.
const SCTP_MAX_MESSAGE_SIZE: u32 = 262_144;

/// One data-channel message, header byte included. **Fixture choice**: a small
/// frame limit so the multi-fragment path runs without huge SCTP messages. The
/// guide does not fix a chunk size, only that a message too large for one SCTP
/// message is fragmented.
const FRAME_MAX_BYTES: usize = 1_024;

/// Total reassembled message bound for the synthetic peers.
const REASSEMBLY_MAX_BYTES: usize = 64 * 1024;

/// Wall-clock deadline for each scenario, not per step.
const TEST_DEADLINE: Duration = Duration::from_secs(20);

/// Size of the synthetic multi-fragment payload; at 1024-byte frames this needs
/// three fragments.
const OVERSIZED_BYTES: usize = 3_000;

/// Decoded facts about a data channel, as observed by one peer.
#[derive(Debug, Clone)]
struct ChannelFacts {
    label: String,
    ordered: bool,
    max_retransmits: Option<u16>,
    stream_id: Option<u16>,
}

/// One received data-channel message, copied out of the peer connection.
struct Inbound {
    label: String,
    data: Vec<u8>,
}

/// One side of the proof: a peer connection, its UDP socket, and what it observed.
struct Peer {
    // Shared with the driver's channel, which needs the connection to send and close its
    // channel while the event loop keeps pumping the same connection between polls.
    pc: Rc<RefCell<RTCPeerConnection>>,
    socket: UdpSocket,
    local_addr: SocketAddr,
    state: RTCPeerConnectionState,
    opened: BTreeMap<RTCDataChannelId, ChannelFacts>,
    /// Channel handles this peer observed closing, in order. Only the handle is kept, so a
    /// report can name the channel without carrying any of its traffic.
    closed: Vec<RTCDataChannelId>,
    inbox: Vec<Inbound>,
    candidates: Vec<String>,
    has_fingerprint: bool,
    has_identity: bool,
}

impl Peer {
    async fn new(role: &'static str) -> Result<Self> {
        // Loopback only: no wildcard bind, so nothing outside this machine can reach it.
        let socket = UdpSocket::bind("127.0.0.1:0")
            .await
            .with_context(|| format!("{role}: bind loopback UDP socket"))?;
        let local_addr = socket.local_addr()?;

        // No ICE servers: the guide recommends no STUN/TURN. Max-bundle matches the
        // guide's single bundled transport, so only component 1 is gathered. The peer
        // connection is sans-I/O, so the candidate below is handed to it explicitly.
        let configuration = RTCConfigurationBuilder::new()
            .with_ice_servers(Vec::new())
            .with_bundle_policy(RTCBundlePolicy::MaxBundle)
            .with_rtcp_mux_policy(RTCRtcpMuxPolicy::Require)
            .build();
        let engine = SettingEngineBuilder::new()
            .with_sctp_max_message_size(SctpMaxMessageSize::Bounded(SCTP_MAX_MESSAGE_SIZE))
            .build();
        let mut pc = RTCPeerConnectionBuilder::new()
            .with_configuration(configuration)
            .with_setting_engine(engine)
            .build(Instant::now())
            .with_context(|| format!("{role}: build peer connection"))?;

        let candidate = CandidateHostConfig {
            base_config: CandidateConfig {
                network: "udp".to_owned(),
                address: local_addr.ip().to_string(),
                port: local_addr.port(),
                component: 1,
                ..Default::default()
            },
            ..Default::default()
        }
        .new_candidate_host()?;
        pc.add_local_candidate(RTCIceCandidate::from(&candidate).to_json()?)
            .with_context(|| format!("{role}: add host candidate"))?;

        Ok(Self {
            pc: Rc::new(RefCell::new(pc)),
            socket,
            local_addr,
            state: RTCPeerConnectionState::New,
            opened: BTreeMap::new(),
            closed: Vec::new(),
            inbox: Vec::new(),
            candidates: Vec::new(),
            has_fingerprint: false,
            has_identity: false,
        })
    }

    /// Record the candidate and DTLS fingerprint lines from the SDP this peer sent.
    fn inspect_local_sdp(&mut self, description: &RTCSessionDescription) {
        for line in description.sdp.lines() {
            if line.starts_with("a=candidate:") {
                self.candidates.push(line.to_owned());
            }
            if line.starts_with("a=fingerprint:") && !self.has_fingerprint {
                self.has_fingerprint = true;
            }
            if line.starts_with("a=identity") {
                self.has_identity = true;
            }
        }
    }
}

/// A fragment-framed data-channel message, retained for exact-byte assertions.
#[derive(Debug, Clone)]
struct Frame {
    header: u8,
    body: Vec<u8>,
}

impl Frame {
    fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(1 + self.body.len());
        out.push(self.header);
        out.extend_from_slice(&self.body);
        out
    }

    /// Split one received data-channel message into its fragment header and body.
    fn from_message(data: &[u8]) -> Option<Self> {
        let (header, body) = data.split_first()?;
        Some(Self {
            header: *header,
            body: body.to_vec(),
        })
    }
}

/// Progress flags and reassembly state for the scripted side of the exchange. The client's
/// side of the settings transaction belongs to the driver, so it keeps no state here.
struct Script {
    channels_verified: bool,
    request_body: Option<Vec<u8>>,
    reply_sent: bool,
    reply_frames: Vec<Frame>,
    oversized_sent: bool,
    oversized_frames: usize,
    oversized_headers: Vec<u8>,
    oversized_received: bool,
    unreliable_sent: bool,
    unreliable_received: bool,
    server_reliable: Reassembler,
    server_unreliable: Reassembler,
    packet_ids: BTreeSet<u16>,
    /// The channel shape both peers reported when the channels were verified, kept because
    /// the driver closes the reliable channel before the report is built.
    client_channels: Vec<(RTCDataChannelId, ChannelFacts)>,
    server_channels: Vec<(RTCDataChannelId, ChannelFacts)>,
}

impl Script {
    fn new() -> Result<Self> {
        Ok(Self {
            channels_verified: false,
            request_body: None,
            reply_sent: false,
            reply_frames: Vec::new(),
            oversized_sent: false,
            oversized_frames: 0,
            oversized_headers: Vec::new(),
            oversized_received: false,
            unreliable_sent: false,
            unreliable_received: false,
            server_reliable: new_reassembler(Channel::Reliable, "server reliable")?,
            server_unreliable: new_reassembler(Channel::Unreliable, "server unreliable")?,
            packet_ids: BTreeSet::new(),
            client_channels: Vec::new(),
            server_channels: Vec::new(),
        })
    }

    /// Consume one data-channel message the synthetic server received. The only messages it
    /// expects are the synthetic multi-fragment probe (phase A) and the driver's request
    /// (phase B), in that order.
    fn server_frame(&mut self, label: &str, data: &[u8]) -> Result<()> {
        match label {
            RELIABLE_LABEL => {
                let complete = self
                    .server_reliable
                    .push(data)
                    .map_err(reassembler)?
                    .map(<[u8]>::to_vec);
                let Some(message) = complete else {
                    return Ok(());
                };
                if !self.oversized_received {
                    ensure!(
                        message == fixture::oversized_probe(OVERSIZED_BYTES).as_slice(),
                        "oversized payload did not round-trip byte for byte"
                    );
                    self.oversized_received = true;
                } else if self.request_body.is_none() {
                    let (id, payload) = fixture::decode_packet(&message)?;
                    ensure!(
                        id == settings::PACKET_ID_REQUEST_NETWORK_SETTINGS,
                        "expected RequestNetworkSettings (193), got id {id}"
                    );
                    let request = settings::RequestNetworkSettings::from_payload(payload)?;
                    request.verify_protocol(fixture::expected_request_version())?;
                    ensure!(
                        message == fixture::request_network_settings().as_slice(),
                        "request bytes differ from the fixture: {}",
                        hex(&message)
                    );
                    self.packet_ids.insert(id);
                    println!(
                        "[nethernet-loopback] server received the driver's request: 1 frame, body={}",
                        hex(&message)
                    );
                    self.request_body = Some(message);
                } else {
                    bail!("unexpected extra reliable message on the server");
                }
            }
            UNRELIABLE_LABEL => {
                let complete = self
                    .server_unreliable
                    .push(data)
                    .map_err(reassembler)?
                    .map(<[u8]>::to_vec);
                let Some(message) = complete else {
                    return Ok(());
                };
                ensure!(
                    message == fixture::unreliable_probe().as_slice(),
                    "unreliable probe did not arrive intact"
                );
                self.unreliable_received = true;
            }
            other => bail!("server received a message on unexpected label {other:?}"),
        }
        Ok(())
    }
}

/// Everything the proof prints and checks at the end.
struct Report {
    client_candidates: Vec<String>,
    server_candidates: Vec<String>,
    client_fingerprint: bool,
    server_fingerprint: bool,
    client_channels: Vec<(RTCDataChannelId, ChannelFacts)>,
    server_channels: Vec<(RTCDataChannelId, ChannelFacts)>,
    sctp_max_message_size: [Option<u32>; 2],
    ice_states: [Option<RTCIceTransportState>; 2],
    dtls_states: [Option<RTCDtlsTransportState>; 2],
    request_frames: Vec<Vec<u8>>,
    reply_frames: Vec<Vec<u8>>,
    request_body: Vec<u8>,
    reply_body: Vec<u8>,
    reply_settings: settings::NetworkSettings,
    driver_state: State,
    driver_trace: Vec<TraceEvent>,
    driver_timeout_millis: u64,
    driver_deadline_millis: u64,
    driver_close_calls: usize,
    oversized_frames: usize,
    oversized_headers: Vec<u8>,
    packet_ids: BTreeSet<u16>,
}

fn main() -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("FAIL: could not build runtime: {error}");
            return ExitCode::FAILURE;
        }
    };

    match runtime.block_on(run_all()) {
        Ok((settings, peer_close)) => {
            print_report(&settings);
            println!(
                "[nethernet-loopback] PASS: transport + fragment framing + driver-run settings exchange, no Login"
            );
            print_peer_close_report(&peer_close);
            println!(
                "[nethernet-loopback] PASS: peer-close regression: one request, no reply, ChannelFault::Closed at the next poll, state Failed, no Login"
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("FAIL: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Run both scenarios in turn, each with a fresh pair of loopback peers and its own deadline, so
/// neither can hide behind the other's state.
async fn run_all() -> Result<(Report, PeerCloseReport)> {
    let settings =
        within_deadline("transport + settings exchange", run_settings_exchange()).await?;
    let peer_close = within_deadline("peer-close regression", run_peer_close()).await?;
    Ok((settings, peer_close))
}

async fn within_deadline<F, T>(what: &str, run: F) -> Result<T>
where
    F: std::future::Future<Output = Result<T>>,
{
    match tokio::time::timeout(TEST_DEADLINE, run).await {
        Ok(result) => result,
        Err(_) => {
            bail!("{what}: deadline of {TEST_DEADLINE:?} elapsed before the exchange completed")
        }
    }
}

/// Both peers with their UDP sockets and the two channels the client opened, negotiated over
/// loopback but not yet handed to any scenario.
struct Session {
    client: Peer,
    server: Peer,
    ids: Ids,
}

/// Bind both peers, open the two guide-named channels, and hand the offer and answer between
/// them in memory. `dump_sdp` only enables the opt-in `LOOPBACK_PRINT_SDP` dump for the scenario
/// that asks for it, so the peer-close regression never prints a description.
async fn establish(dump_sdp: bool) -> Result<Session> {
    let mut client = Peer::new("client").await?;
    let mut server = Peer::new("server").await?;

    // The client opens both channels the guide names, with the documented options:
    // reliable = ordered and reliable (defaults); unreliable = unordered, no retransmits.
    let reliable_id = client
        .pc
        .borrow_mut()
        .create_data_channel(RELIABLE_LABEL, Some(RTCDataChannelInit::default()))?
        .id();
    let unreliable_id = client
        .pc
        .borrow_mut()
        .create_data_channel(
            UNRELIABLE_LABEL,
            Some(RTCDataChannelInit {
                ordered: false,
                max_retransmits: Some(0),
                ..Default::default()
            }),
        )?
        .id();

    // In-memory signaling: the offer and answer are handed between the two peers in
    // this function. There is no HTTP signaling endpoint, no SDP parser at an
    // untrusted boundary, and no `a=identity` assertion (out of scope, and a stop
    // condition: it would need a real identity/token).
    let offer = client.pc.borrow_mut().create_offer(None)?;
    client
        .pc
        .borrow_mut()
        .set_local_description(Instant::now(), offer)?;
    let offer = client
        .pc
        .borrow()
        .local_description()
        .context("client did not produce a local description")?;
    client.inspect_local_sdp(&offer);
    let offer_sdp = offer.sdp.clone();
    if dump_sdp && std::env::var_os("LOOPBACK_PRINT_SDP").is_some() {
        println!("--- client offer ---\n{offer_sdp}");
    }

    server
        .pc
        .borrow_mut()
        .set_remote_description(Instant::now(), offer)
        .context("server rejected the synthetic offer")?;
    let answer = server.pc.borrow_mut().create_answer(None)?;
    server
        .pc
        .borrow_mut()
        .set_local_description(Instant::now(), answer)?;
    let answer = server
        .pc
        .borrow()
        .local_description()
        .context("server did not produce a local description")?;
    server.inspect_local_sdp(&answer);
    let answer_sdp = answer.sdp.clone();
    if dump_sdp && std::env::var_os("LOOPBACK_PRINT_SDP").is_some() {
        println!("--- server answer ---\n{answer_sdp}");
    }

    client
        .pc
        .borrow_mut()
        .set_remote_description(Instant::now(), answer)
        .context("client rejected the synthetic answer")?;

    // The candidate and fingerprint lines are what actually crossed the in-memory
    // signaling boundary, so check them before any UDP flows.
    ensure!(
        client.has_fingerprint && server.has_fingerprint,
        "both descriptions must carry a DTLS a=fingerprint line"
    );
    ensure!(
        !offer_has_ice_server(&offer_sdp) && !offer_has_ice_server(&answer_sdp),
        "no STUN/TURN server should appear in either description"
    );
    ensure!(
        !client.has_identity && !server.has_identity,
        "this fixture must not carry an a=identity assertion"
    );
    check_local_candidate(&client.candidates, client.local_addr, "client")?;
    check_local_candidate(&server.candidates, server.local_addr, "server")?;

    Ok(Session {
        client,
        server,
        ids: Ids {
            reliable: reliable_id,
            unreliable: unreliable_id,
        },
    })
}

/// Scenario 1: the fragment exercise, then the settings transaction over that same reliable
/// channel, ending with the driver's own close observed by both peers.
async fn run_settings_exchange() -> Result<Report> {
    let Session {
        mut client,
        mut server,
        ids,
    } = establish(true).await?;

    let mut script = Script::new()?;
    // The driver's channel and the event loop share one reassembler through this handle. The
    // driver borrows the live channel for its whole transaction and is dropped inside `drive`.
    let handle = LinkHandle::new(ids.reliable)?;
    let mut link = LiveChannel::new(Rc::clone(&client.pc), ids.reliable, &handle);
    let SettingsRun {
        state: driver_state,
        trace: driver_trace,
        reply: reply_settings,
        request_frames,
        reply_frames,
        reply_body,
        timeout_millis: driver_timeout_millis,
        deadline_millis: driver_deadline_millis,
        close_calls: driver_close_calls,
    } = drive(
        &mut client,
        &mut server,
        &ids,
        &mut script,
        &mut link,
        &handle,
    )
    .await?;

    let sctp = [
        client
            .pc
            .borrow()
            .sctp()
            .and_then(|sctp| sctp.max_message_size()),
        server
            .pc
            .borrow()
            .sctp()
            .and_then(|sctp| sctp.max_message_size()),
    ];
    ensure!(
        sctp.iter().all(|size| *size == Some(SCTP_MAX_MESSAGE_SIZE)),
        "SCTP association did not report the configured max message size: {sctp:?}"
    );

    let ice_states = [
        client
            .pc
            .borrow()
            .sctp()
            .map(|sctp| sctp.transport().ice_transport().state()),
        server
            .pc
            .borrow()
            .sctp()
            .map(|sctp| sctp.transport().ice_transport().state()),
    ];
    let dtls_states = [
        client
            .pc
            .borrow()
            .sctp()
            .map(|sctp| sctp.transport().state()),
        server
            .pc
            .borrow()
            .sctp()
            .map(|sctp| sctp.transport().state()),
    ];
    ensure!(
        ice_states
            .iter()
            .all(|state| *state == Some(RTCIceTransportState::Connected)),
        "ICE did not reach Connected on both peers: {ice_states:?}"
    );
    ensure!(
        dtls_states
            .iter()
            .all(|state| *state == Some(RTCDtlsTransportState::Connected)),
        "DTLS did not reach Connected on both peers: {dtls_states:?}"
    );

    let request_body = script
        .request_body
        .take()
        .context("the driver's request never reached the server")?;

    ensure!(
        !script.packet_ids.contains(&fixture::PACKET_ID_LOGIN),
        "a Login packet id was observed; this proof must stop before Login"
    );
    ensure!(
        script.packet_ids
            == BTreeSet::from([
                settings::PACKET_ID_REQUEST_NETWORK_SETTINGS,
                settings::PACKET_ID_NETWORK_SETTINGS
            ]),
        "unexpected set of Bedrock packet ids: {:?}",
        script.packet_ids
    );

    Ok(Report {
        client_candidates: std::mem::take(&mut client.candidates),
        server_candidates: std::mem::take(&mut server.candidates),
        client_fingerprint: client.has_fingerprint,
        server_fingerprint: server.has_fingerprint,
        client_channels: std::mem::take(&mut script.client_channels),
        server_channels: std::mem::take(&mut script.server_channels),
        sctp_max_message_size: sctp,
        ice_states,
        dtls_states,
        request_frames,
        reply_frames,
        request_body,
        reply_body,
        reply_settings,
        driver_state,
        driver_trace,
        driver_timeout_millis,
        driver_deadline_millis,
        driver_close_calls,
        oversized_frames: script.oversized_frames,
        oversized_headers: std::mem::take(&mut script.oversized_headers),
        packet_ids: std::mem::take(&mut script.packet_ids),
    })
}

/// What the peer-close regression observed and checked. Redacted like the driver's own trace:
/// enums, channel handles, packet ids and counts. No payload bytes, endpoint or SDP.
struct PeerCloseReport {
    state: State,
    error: DriverError,
    trace: Vec<TraceEvent>,
    close_calls: usize,
    close_outcome: Option<std::result::Result<(), ChannelFault>>,
    requests_observed: usize,
    request_len: usize,
    request_frames: Vec<Vec<u8>>,
    received_frames: usize,
    recorded_closes: usize,
    pending_polls: usize,
    packet_ids: BTreeSet<u16>,
    timeout_millis: u64,
}

/// Scenario 2: the early-close regression. The synthetic peer accepts exactly one request, sends
/// no reply, and closes the reliable channel. The driver must see that as
/// `ChannelFault::Closed` at its next poll, end `Failed` with one honest cleanup close, and never
/// retry or report success.
async fn run_peer_close() -> Result<PeerCloseReport> {
    let Session {
        mut client,
        mut server,
        ids,
    } = establish(false).await?;
    let deadline = Instant::now() + TEST_DEADLINE;
    let clock = ExchangeClock::new(Instant::now());
    let mut client_buf = vec![0u8; 65_536];
    let mut server_buf = vec![0u8; 65_536];

    // No probe traffic in this scenario: nothing may reach the peer before the driver's single
    // request, so the peer can only ever observe that one message.
    loop {
        pump(&mut client)?;
        pump(&mut server)?;
        if client.state == RTCPeerConnectionState::Connected
            && server.state == RTCPeerConnectionState::Connected
            && has_open_channel(&client, RELIABLE_LABEL)
            && has_open_channel(&server, RELIABLE_LABEL)
        {
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "peer-close: the reliable channel did not open before the deadline"
        );
        tick(
            &mut client,
            &mut server,
            deadline,
            &mut client_buf,
            &mut server_buf,
        )
        .await?;
    }

    let handle = LinkHandle::new(ids.reliable)?;
    let mut link = LiveChannel::new(Rc::clone(&client.pc), ids.reliable, &handle);
    let remaining_millis = clock.remaining_millis(deadline);
    ensure!(
        remaining_millis > 0,
        "peer-close: no time left to start the settings transaction"
    );
    let mut driver = Driver::new(
        &mut link,
        &clock,
        Config {
            timeout_millis: remaining_millis,
            ..Config::fixture()
        },
    );

    // The driver's one send. From here it is `AwaitingReply`, which is the only state in which a
    // peer close of its channel is a channel fault.
    ensure!(
        driver.poll().context("peer-close: driver send")? == Poll::Pending,
        "peer-close: the driver's first poll must send and report Pending"
    );
    ensure!(
        driver.state() == State::AwaitingReply,
        "peer-close: the driver did not enter AwaitingReply: {:?}",
        driver.state()
    );
    println!(
        "[nethernet-loopback] peer-close: driver request sent, state={:?}",
        driver.state()
    );

    let mut script = CloseScript::new()?;
    let mut pending_polls = 0usize;
    let mut recorded_closes = 0usize;
    let error = loop {
        pump(&mut client)?;
        // Every close the client observes is offered to the link together with the driver's
        // real state; the link decides whether it is the driver's channel closing while it
        // waits, and nothing else may be turned into a fault here.
        for id in std::mem::take(&mut client.closed) {
            ensure!(
                handle.note_peer_close(id, driver.state()),
                "peer-close: a channel close was not recorded as the driver's fault: id {id} state {:?}",
                driver.state()
            );
            recorded_closes += 1;
            println!(
                "[nethernet-loopback] peer-close: client observed close id={id} while state={:?}, recorded ChannelFault::Closed",
                driver.state()
            );
        }
        pump(&mut server)?;
        take_inbox(&mut server, &mut |label, data| {
            script.server_frame(label, &data)
        })?;
        ensure!(
            client.inbox.is_empty(),
            "peer-close: the synthetic peer sent data after the request"
        );
        if script.requests == 1 && !script.closed {
            close_server_reliable(&mut server)?;
            script.closed = true;
        }
        match driver.poll() {
            Ok(Poll::Pending) => pending_polls += 1,
            Ok(Poll::Reply(_)) => {
                bail!("peer-close: the driver decoded a reply, but the synthetic peer sent none")
            }
            Err(error) => break error,
        }
        ensure!(
            Instant::now() < deadline,
            "peer-close: deadline reached before the close fault reached the driver"
        );
        tick(
            &mut client,
            &mut server,
            deadline,
            &mut client_buf,
            &mut server_buf,
        )
        .await?;
    };

    // Read what the driver did while it still owns the channel borrow.
    let state = driver.state();
    let trace = driver.trace().to_vec();
    // Failed is terminal: no retry, no second close, and never a successful `finish`.
    let after_failure = driver.poll();
    let finished = driver.finish();
    drop(driver);

    let close_calls = link.close_calls();
    let close_outcome = link.last_close();
    let sent = link.sent();
    let received = handle.received();
    let completed = handle.completed();

    ensure!(
        error == DriverError::Channel(ChannelFault::Closed),
        "peer-close: the next poll must report Channel(Closed), got {error:?}"
    );
    ensure!(
        state == State::Failed,
        "peer-close: the driver must end Failed, got {state:?}"
    );
    ensure!(
        recorded_closes == 1,
        "peer-close: {recorded_closes} closes were recorded as the fault; exactly one is expected"
    );
    ensure!(
        close_calls == 1,
        "peer-close: the driver asked for {close_calls} cleanup closes; its contract is exactly one"
    );
    let close_event = match close_outcome {
        Some(Ok(())) => TraceEvent::Closed,
        Some(Err(_)) => TraceEvent::CloseFailed,
        None => bail!("peer-close: the driver never asked the channel to close"),
    };
    ensure!(
        trace
            == [
                TraceEvent::RequestSent {
                    packet_id: settings::PACKET_ID_REQUEST_NETWORK_SETTINGS,
                    message_len: script.request_len,
                },
                close_event,
            ],
        "peer-close: unexpected driver trace: {trace:?}"
    );
    ensure!(
        script.requests == 1,
        "peer-close: the peer observed {} requests; exactly one is expected",
        script.requests
    );
    ensure!(
        script.packet_ids == BTreeSet::from([settings::PACKET_ID_REQUEST_NETWORK_SETTINGS]),
        "peer-close: unexpected packet ids: {:?}",
        script.packet_ids
    );
    ensure!(
        sent.len() == 1 && sent[0].bytes() == fixture::expected_request_frame(),
        "peer-close: the driver sent {} frame(s); exactly the fixture request is expected",
        sent.len()
    );
    ensure!(
        received.is_empty() && completed.is_empty(),
        "peer-close: the driver's channel received {} frame(s) although the peer sent none",
        received.len()
    );
    ensure!(
        after_failure
            == Err(DriverError::WrongState {
                state: State::Failed
            }),
        "peer-close: a poll after the failure must be refused in Failed, got {after_failure:?}"
    );
    ensure!(
        finished
            == Err(DriverError::WrongState {
                state: State::Failed
            }),
        "peer-close: finish must be refused in Failed, got {finished:?}"
    );

    Ok(PeerCloseReport {
        state,
        error,
        trace,
        close_calls,
        close_outcome,
        requests_observed: script.requests,
        request_len: script.request_len,
        request_frames: sent.iter().map(Frame::bytes).collect(),
        received_frames: received.len(),
        recorded_closes,
        pending_polls,
        packet_ids: script.packet_ids,
        timeout_millis: remaining_millis,
    })
}

/// The synthetic peer's side of the peer-close scenario: read the driver's request, keep its
/// packet id and length, and send nothing back.
struct CloseScript {
    reassembler: Reassembler,
    requests: usize,
    request_len: usize,
    closed: bool,
    packet_ids: BTreeSet<u16>,
}

impl CloseScript {
    fn new() -> Result<Self> {
        Ok(Self {
            reassembler: new_reassembler(Channel::Reliable, "peer-close server reliable")?,
            requests: 0,
            request_len: 0,
            closed: false,
            packet_ids: BTreeSet::new(),
        })
    }

    /// Consume one message the synthetic peer received. Only the driver's request is allowed, and
    /// only once; the request bytes are checked but never printed.
    fn server_frame(&mut self, label: &str, data: &[u8]) -> Result<()> {
        ensure!(
            label == RELIABLE_LABEL,
            "peer-close: the peer received traffic on {label:?}"
        );
        let complete = self
            .reassembler
            .push(data)
            .map_err(reassembler)?
            .map(<[u8]>::to_vec);
        let Some(message) = complete else {
            return Ok(());
        };
        ensure!(
            self.requests == 0,
            "peer-close: the peer received a second reliable message"
        );
        let (id, payload) = fixture::decode_packet(&message)?;
        ensure!(
            id == settings::PACKET_ID_REQUEST_NETWORK_SETTINGS,
            "peer-close: expected RequestNetworkSettings (193), got id {id}"
        );
        settings::RequestNetworkSettings::from_payload(payload)?
            .verify_protocol(fixture::expected_request_version())?;
        ensure!(
            message == fixture::request_network_settings().as_slice(),
            "peer-close: the request bytes differ from the fixture"
        );
        self.packet_ids.insert(id);
        self.request_len = message.len();
        self.requests += 1;
        println!(
            "[nethernet-loopback] peer-close: the synthetic peer received 1 frame, packet_id={id} len={}",
            message.len()
        );
        Ok(())
    }
}

/// Close the synthetic peer's reliable channel: the early close this regression is about. The
/// peer sends nothing else, so the driver has no reply to receive.
fn close_server_reliable(server: &mut Peer) -> Result<()> {
    let id = server_channel_id(server, RELIABLE_LABEL)?;
    let mut pc = server.pc.borrow_mut();
    let Some(mut channel) = pc.data_channel(id) else {
        bail!("peer-close: the peer's reliable channel is no longer registered")
    };
    channel
        .close()
        .context("peer-close: close the peer's reliable channel")?;
    println!(
        "[nethernet-loopback] peer-close: the synthetic peer closed its {RELIABLE_LABEL} id={id} without sending a reply"
    );
    Ok(())
}

fn has_open_channel(peer: &Peer, label: &str) -> bool {
    peer.opened.values().any(|facts| facts.label == label)
}

struct Ids {
    reliable: RTCDataChannelId,
    unreliable: RTCDataChannelId,
}

/// What the integrated settings driver did, checked inside [`drive`] and printed by the report.
struct SettingsRun {
    state: State,
    trace: Vec<TraceEvent>,
    reply: settings::NetworkSettings,
    request_frames: Vec<Vec<u8>>,
    reply_frames: Vec<Vec<u8>>,
    reply_body: Vec<u8>,
    timeout_millis: u64,
    deadline_millis: u64,
    close_calls: usize,
}

/// The single event loop. Phase A brings both peers up and exercises the fragment path; phase
/// B hands the reliable channel to the project's settings driver and checks what it left.
async fn drive(
    client: &mut Peer,
    server: &mut Peer,
    ids: &Ids,
    script: &mut Script,
    link: &mut LiveChannel,
    handle: &LinkHandle,
) -> Result<SettingsRun> {
    let deadline = Instant::now() + TEST_DEADLINE;
    let clock = ExchangeClock::new(Instant::now());
    let mut client_buf = vec![0u8; 65_536];
    let mut server_buf = vec![0u8; 65_536];

    // Phase A. The multi-fragment exercise has to run before the hand-over, because the
    // driver closes the reliable channel when its transaction ends.
    loop {
        pump(client)?;
        pump(server)?;
        if advance(client, server, ids, script)? {
            break;
        }
        if Instant::now() >= deadline {
            bail!(
                "phase A: deadline reached with state: client={:?} server={:?}",
                client.state,
                server.state
            );
        }
        tick(client, server, deadline, &mut client_buf, &mut server_buf).await?;
    }
    println!(
        "[nethernet-loopback] fragment exercise done; {RELIABLE_LABEL} goes to the settings driver"
    );

    // Phase B: the driver owns the exchange. Its own deadline is the harness deadline, so a
    // stalled reply ends as the driver's TimedOut, and its close attempt still runs on that
    // failure path.
    let remaining_millis = clock.remaining_millis(deadline);
    ensure!(
        remaining_millis > 0,
        "no time left to start the settings transaction"
    );
    let mut driver = Driver::new(
        &mut *link,
        &clock,
        // The driver's fixture envelope profile, bounded by the harness deadline instead of
        // the driver's own one-second default.
        Config {
            timeout_millis: remaining_millis,
            ..Config::fixture()
        },
    );
    println!(
        "[nethernet-loopback] settings driver started: fixture envelope profile, deadline {} ms on the driver clock",
        driver.deadline_millis()
    );

    let reply = loop {
        pump(client)?;
        // The driver's channel must not go away under it while it waits for the reply. If the
        // peer closed it here, the link records the fault the next poll would report, and this
        // scenario is the wrong place for that: fail with the channel id instead.
        for id in std::mem::take(&mut client.closed) {
            ensure!(
                !handle.note_peer_close(id, driver.state()),
                "the driver's channel closed while it awaited the reply: id {id} state {:?}",
                driver.state()
            );
            ensure!(
                id == ids.reliable,
                "the client observed a close of a channel the driver does not own: id {id}"
            );
        }
        pump(server)?;
        take_inbox(server, &mut |label, data| script.server_frame(label, &data))?;
        take_inbox(client, &mut |label, data| {
            client_frame(label, &data, handle)
        })?;
        if script.request_body.is_some() && !script.reply_sent {
            send_reply(server, script)?;
        }
        match driver.poll() {
            Ok(Poll::Reply(reply)) => break reply,
            Ok(Poll::Pending) => {}
            Err(error) => {
                println!(
                    "[nethernet-loopback] settings driver failed: state={:?} error={error} trace={:?}",
                    driver.state(),
                    driver.trace()
                );
                if let Some(detail) = handle.fault_detail() {
                    eprintln!("[nethernet-loopback] channel fault: {detail}");
                }
                bail!("settings driver: {error}");
            }
        }
        if Instant::now() >= deadline {
            bail!("phase B: deadline reached without a reply");
        }
        tick(client, server, deadline, &mut client_buf, &mut server_buf).await?;
    };

    // Read what the driver did while it still owns the channel borrow.
    let state = driver.state();
    let trace = driver.trace().to_vec();
    let deadline_millis = driver.deadline_millis();
    // A successful exchange closed the channel before returning the reply, so `finish` is an
    // idempotent no-op and another poll is a state error: no second send, no second close.
    ensure!(
        driver.finish().is_ok(),
        "finish after a reply must be a no-op"
    );
    ensure!(driver.finish().is_ok(), "finish must be idempotent");
    let after_close = driver.poll();
    drop(driver);

    let close_calls = link.close_calls();
    ensure!(
        close_calls == 1,
        "the driver asked for {close_calls} closes; its contract is exactly one"
    );
    let sent = link.sent();
    let received = handle.received();
    let completed = handle.completed();

    ensure!(
        state == State::Closed,
        "the driver did not report a closed channel: {state:?}"
    );
    ensure!(
        after_close
            == Err(DriverError::WrongState {
                state: State::Closed
            }),
        "a poll after the reply must be refused in Closed, got {after_close:?}"
    );
    ensure!(
        trace
            == vec![
                TraceEvent::RequestSent {
                    packet_id: settings::PACKET_ID_REQUEST_NETWORK_SETTINGS,
                    message_len: fixture::request_network_settings().len(),
                },
                TraceEvent::ReplyReceived {
                    packet_id: settings::PACKET_ID_NETWORK_SETTINGS,
                    message_len: fixture::network_settings_packet().len(),
                },
                TraceEvent::Closed,
            ],
        "unexpected driver trace: {trace:?}"
    );
    ensure!(
        sent.len() == 1 && sent[0].bytes() == fixture::expected_request_frame(),
        "the driver's request did not go out as the single expected frame: {:?}",
        sent.iter().map(Frame::bytes).collect::<Vec<_>>()
    );
    ensure!(
        received.len() == 1 && received[0].bytes() == fixture::expected_reply_frame(),
        "the driver's channel did not receive the single expected reply frame: {:?}",
        received.iter().map(Frame::bytes).collect::<Vec<_>>()
    );
    ensure!(
        completed == vec![fixture::network_settings_packet()],
        "the driver's channel reassembled an unexpected reply: {completed:02x?}"
    );
    ensure!(
        reply == fixture::network_settings(),
        "the driver decoded different reply fields: {reply:?}"
    );
    script
        .packet_ids
        .insert(settings::PACKET_ID_NETWORK_SETTINGS);
    println!(
        "[nethernet-loopback] driver request frame(s)={:?}",
        sent.iter()
            .map(|frame| hex(&frame.bytes()))
            .collect::<Vec<_>>()
    );
    println!(
        "[nethernet-loopback] driver received frame(s)={:?} body={} bytes={}",
        received
            .iter()
            .map(|frame| hex(&frame.bytes()))
            .collect::<Vec<_>>(),
        hex(&completed[0]),
        completed[0].len()
    );

    // The close the driver requested has to reach the peer, and nothing may close twice.
    wait_for_close(
        client,
        server,
        ids,
        deadline,
        &mut client_buf,
        &mut server_buf,
    )
    .await?;

    // The close the client observes here is the driver's own close, seen outside
    // `AwaitingReply`: it must be counted as a close and never as a channel fault, or the
    // peer-close regression would be indistinguishable from the normal path.
    let closes = client.closed.clone();
    ensure!(
        closes.iter().all(|id| *id == ids.reliable),
        "the client observed closes of channels the driver does not own: {closes:?}"
    );
    ensure!(
        handle.fault_detail().is_none(),
        "the driver's own close was recorded as a channel fault: {:?}",
        handle.fault_detail()
    );
    println!(
        "[nethernet-loopback] after the driver's own close the client observed {} channel close(s) (driver's channel id={}); none was recorded as a fault",
        closes.len(),
        ids.reliable
    );

    Ok(SettingsRun {
        state,
        trace,
        reply,
        request_frames: sent.iter().map(Frame::bytes).collect(),
        reply_frames: received.iter().map(Frame::bytes).collect(),
        reply_body: completed[0].clone(),
        timeout_millis: remaining_millis,
        deadline_millis,
        close_calls,
    })
}

/// Wait for one socket datagram, one protocol timeout, or the deadline.
async fn tick(
    client: &mut Peer,
    server: &mut Peer,
    deadline: Instant,
    client_buf: &mut [u8],
    server_buf: &mut [u8],
) -> Result<()> {
    let wait = next_wait(&client.pc, &server.pc, deadline);
    tokio::select! {
        received = client.socket.recv_from(client_buf) => {
            let (len, from) = received.context("client socket receive")?;
            handle_datagram(&client.pc, client.local_addr, &client_buf[..len], from)?;
        }
        received = server.socket.recv_from(server_buf) => {
            let (len, from) = received.context("server socket receive")?;
            handle_datagram(&server.pc, server.local_addr, &server_buf[..len], from)?;
        }
        _ = tokio::time::sleep(wait) => {
            let now = Instant::now();
            client
                .pc
                .borrow_mut()
                .handle_timeout(now)
                .context("client timeout handling")?;
            server
                .pc
                .borrow_mut()
                .handle_timeout(now)
                .context("server timeout handling")?;
        }
    }
    Ok(())
}

/// Pump until the close the driver requested has reached both peers.
async fn wait_for_close(
    client: &mut Peer,
    server: &mut Peer,
    ids: &Ids,
    deadline: Instant,
    client_buf: &mut [u8],
    server_buf: &mut [u8],
) -> Result<()> {
    loop {
        pump(client)?;
        pump(server)?;
        let server_open = server
            .opened
            .values()
            .any(|facts| facts.label == RELIABLE_LABEL);
        let client_state = client
            .pc
            .borrow_mut()
            .data_channel(ids.reliable)
            .map(|channel| channel.ready_state());
        let client_open = client_state == Some(RTCDataChannelState::Open);
        if !server_open && !client_open {
            println!(
                "[nethernet-loopback] close observed by both peers: server reliable channel gone, client state {client_state:?}"
            );
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!(
                "the driver closed the channel but the close was not observed: server_open={server_open} client_state={client_state:?}"
            );
        }
        tick(client, server, deadline, client_buf, server_buf).await?;
    }
}

/// Send the synthetic `NetworkSettings` reply once the driver's request has been decoded.
fn send_reply(server: &mut Peer, script: &mut Script) -> Result<()> {
    let reply_channel = server_channel_id(server, RELIABLE_LABEL)?;
    script.reply_frames = send_frame_message(
        &server.pc,
        reply_channel,
        &fixture::network_settings_packet(),
        Channel::Reliable,
        "server reply",
    )?;
    ensure!(
        script.reply_frames.len() == 1
            && script.reply_frames[0].bytes() == fixture::expected_reply_frame(),
        "reply did not go out as the single expected fragment-framed message: {:?}",
        script
            .reply_frames
            .iter()
            .map(|frame| hex(&frame.bytes()))
            .collect::<Vec<_>>()
    );
    script.reply_sent = true;
    println!(
        "[nethernet-loopback] sent server->client 1 frame on {RELIABLE_LABEL}: {}",
        hex(&script.reply_frames[0].bytes())
    );
    Ok(())
}

/// Hand a message the client received to the driver's channel. The only traffic the client
/// expects here is the driver's reply.
fn client_frame(label: &str, data: &[u8], handle: &LinkHandle) -> Result<()> {
    match label {
        RELIABLE_LABEL => {
            handle.push_frame(data);
            Ok(())
        }
        UNRELIABLE_LABEL => bail!("client received unexpected traffic on the unreliable channel"),
        other => bail!("client received a message on unexpected label {other:?}"),
    }
}

fn pump(peer: &mut Peer) -> Result<()> {
    let Peer {
        pc,
        socket,
        opened,
        closed,
        inbox,
        state,
        ..
    } = peer;
    let mut pc = pc.borrow_mut();

    while let Some(out) = pc.poll_write() {
        let data = out.message;
        socket
            .try_send_to(&data, out.transport.peer_addr)
            .with_context(|| format!("send {} bytes to {}", data.len(), out.transport.peer_addr))?;
    }

    while let Some(event) = pc.poll_event() {
        match event {
            RTCPeerConnectionEvent::OnConnectionStateChangeEvent(next) => *state = next,
            RTCPeerConnectionEvent::OnDataChannel(RTCDataChannelEvent::OnOpen(id)) => {
                if let Some(channel) = pc.data_channel(id) {
                    opened.insert(
                        id,
                        ChannelFacts {
                            label: channel.label().to_owned(),
                            ordered: channel.ordered(),
                            max_retransmits: channel.max_retransmits(),
                            stream_id: channel.stream_id(),
                        },
                    );
                }
            }
            RTCPeerConnectionEvent::OnDataChannel(RTCDataChannelEvent::OnClose(id)) => {
                opened.remove(&id);
                closed.push(id);
            }
            _ => {}
        }
    }

    while let Some(TaggedRTCMessage { message, .. }) = pc.poll_read() {
        if let RTCMessage::DataChannelMessage(id, message) = message {
            let label = pc
                .data_channel(id)
                .map(|channel| channel.label().to_owned())
                .unwrap_or_default();
            inbox.push(Inbound {
                label,
                data: message.data.to_vec(),
            });
        }
    }
    Ok(())
}

fn handle_datagram(
    pc: &RefCell<RTCPeerConnection>,
    local_addr: SocketAddr,
    data: &[u8],
    from: SocketAddr,
) -> Result<()> {
    pc.borrow_mut()
        .handle_read(TaggedBytesMut {
            now: Instant::now(),
            transport: TransportContext {
                local_addr,
                peer_addr: from,
                ecn: None,
                transport_protocol: TransportProtocol::UDP,
            },
            message: BytesMut::from(data),
        })
        .context("ICE/DTLS/SCTP input")
}

fn next_wait(
    client: &RefCell<RTCPeerConnection>,
    server: &RefCell<RTCPeerConnection>,
    deadline: Instant,
) -> Duration {
    let mut until = deadline;
    for timeout in [
        client.borrow_mut().poll_timeout(),
        server.borrow_mut().poll_timeout(),
    ]
    .into_iter()
    .flatten()
    {
        until = until.min(timeout);
    }
    until
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(1))
}

/// Phase A: verify the connection and channel shape, then exercise the multi-fragment path and
/// the unreliable channel. Returns true when every phase-A step has passed.
fn advance(client: &mut Peer, server: &mut Peer, ids: &Ids, script: &mut Script) -> Result<bool> {
    // 1. Both sides established and both channels open with the expected shape.
    if !script.channels_verified {
        if client.state != RTCPeerConnectionState::Connected
            || server.state != RTCPeerConnectionState::Connected
            || client.opened.len() < 2
            || server.opened.len() < 2
        {
            return Ok(false);
        }
        verify_channels(client, RELIABLE_LABEL, true, None, "client")?;
        verify_channels(client, UNRELIABLE_LABEL, false, Some(0), "client")?;
        verify_channels(server, RELIABLE_LABEL, true, None, "server")?;
        verify_channels(server, UNRELIABLE_LABEL, false, Some(0), "server")?;
        script.client_channels = client
            .opened
            .iter()
            .map(|(id, facts)| (*id, facts.clone()))
            .collect();
        script.server_channels = server
            .opened
            .iter()
            .map(|(id, facts)| (*id, facts.clone()))
            .collect();
        script.channels_verified = true;
    }

    // 2. Client exercises the multi-fragment path on the reliable channel and sends one short
    //    probe on the unreliable channel. Both come before the settings driver, which closes
    //    the reliable channel when its transaction ends.
    if !script.oversized_sent {
        let frames = send_frame_message(
            &client.pc,
            ids.reliable,
            &fixture::oversized_probe(OVERSIZED_BYTES),
            Channel::Reliable,
            "client oversized probe",
        )?;
        script.oversized_headers = frames.iter().map(|frame| frame.header).collect();
        script.oversized_frames = frames.len();
        ensure!(
            script.oversized_headers == [2, 1, 0],
            "multi-fragment headers are not [2, 1, 0]: {:?}",
            script.oversized_headers
        );
        let sizes: Vec<usize> = frames.iter().map(|frame| frame.body.len()).collect();
        ensure!(
            sizes
                == [
                    FRAME_MAX_BYTES - 1,
                    FRAME_MAX_BYTES - 1,
                    OVERSIZED_BYTES - 2 * (FRAME_MAX_BYTES - 1)
                ],
            "unexpected fragment sizes: {sizes:?}"
        );
        script.oversized_sent = true;
        println!(
            "[nethernet-loopback] sent client->server {}-byte synthetic payload in {} frames, headers {:?}",
            OVERSIZED_BYTES,
            frames.len(),
            script.oversized_headers
        );
    }
    if !script.unreliable_sent {
        send_frame_message(
            &client.pc,
            ids.unreliable,
            &fixture::unreliable_probe(),
            Channel::Unreliable,
            "client unreliable probe",
        )?;
        script.unreliable_sent = true;
    }

    // 3. Server consumes anything it received.
    take_inbox(server, &mut |label, data| script.server_frame(label, &data))?;
    ensure!(
        client.inbox.is_empty(),
        "the client received traffic before the settings transaction"
    );

    Ok(script.oversized_received && script.unreliable_received)
}

/// Move everything received on one peer into its handler.
fn take_inbox(peer: &mut Peer, handler: &mut dyn FnMut(&str, Vec<u8>) -> Result<()>) -> Result<()> {
    for inbound in std::mem::take(&mut peer.inbox) {
        handler(&inbound.label, inbound.data)?;
    }
    Ok(())
}

fn reassembler(error: nethernet_fragment::Error) -> anyhow::Error {
    anyhow::anyhow!("fragment reassembly refused a frame: {error:?}")
}

fn new_reassembler(kind: Channel, what: &str) -> Result<Reassembler> {
    Reassembler::new(kind, FRAME_MAX_BYTES, REASSEMBLY_MAX_BYTES)
        .map_err(|error| anyhow::anyhow!("{what}: cannot create reassembler: {error:?}"))
}

/// Split a message body into fragments and send each as one SCTP data-channel message.
fn send_frame_message(
    pc: &RefCell<RTCPeerConnection>,
    channel: RTCDataChannelId,
    body: &[u8],
    kind: Channel,
    what: &str,
) -> Result<Vec<Frame>> {
    let mut pc = pc.borrow_mut();
    let frames: Vec<Frame> = fragments(body, kind, FRAME_MAX_BYTES)
        .map_err(|error| {
            anyhow::anyhow!(
                "{what}: fragmenting {} bytes was refused: {error:?}",
                body.len()
            )
        })?
        .map(|(header, chunk)| Frame {
            header,
            body: chunk.to_vec(),
        })
        .collect();
    for frame in &frames {
        let mut data_channel = pc
            .data_channel(channel)
            .with_context(|| format!("{what}: channel {channel} is not available"))?;
        data_channel
            .send(Instant::now(), BytesMut::from(frame.bytes().as_slice()))
            .with_context(|| format!("{what}: send frame"))?;
    }
    Ok(frames)
}

fn server_channel_id(server: &mut Peer, label: &str) -> Result<RTCDataChannelId> {
    server
        .opened
        .iter()
        .find(|(_, facts)| facts.label == label)
        .map(|(id, _)| *id)
        .with_context(|| format!("server has no open channel labelled {label}"))
}

fn verify_channels(
    peer: &mut Peer,
    label: &str,
    ordered: bool,
    max_retransmits: Option<u16>,
    who: &str,
) -> Result<()> {
    let mut matching = peer.opened.values().filter(|facts| facts.label == label);
    let facts = matching
        .next()
        .with_context(|| format!("{who}: channel {label} was never opened"))?;
    ensure!(
        matching.next().is_none(),
        "{who}: channel label {label} opened more than once"
    );
    ensure!(
        facts.ordered == ordered,
        "{who}: {label} ordered={} but expected {ordered}",
        facts.ordered
    );
    ensure!(
        facts.max_retransmits == max_retransmits,
        "{who}: {label} max_retransmits={:?} but expected {max_retransmits:?}",
        facts.max_retransmits
    );
    Ok(())
}

/// Assert the SDP advertises only loopback host candidates for the socket this peer
/// actually bound. The ICE agent also derives a component-2 candidate on the same
/// address/port (RTCP mux); anything else would mean a second transport.
fn check_local_candidate(candidates: &[String], bound: SocketAddr, who: &str) -> Result<()> {
    let mut components = BTreeSet::new();
    for candidate in candidates {
        let fields: Vec<&str> = candidate.split_whitespace().collect();
        ensure!(
            fields.len() >= 8 && fields[6] == "typ" && fields[7] == "host",
            "{who}: candidate is not a host candidate: {candidate}"
        );
        let component: u16 = fields[1]
            .parse()
            .with_context(|| format!("{who}: candidate component is not a number: {candidate}"))?;
        ensure!(
            fields[2] == "udp",
            "{who}: candidate transport is not udp: {candidate}"
        );
        ensure!(
            fields[4] == "127.0.0.1" && fields[5] == bound.port().to_string(),
            "{who}: candidate does not name the bound loopback address/port: {candidate}"
        );
        ensure!(
            components.insert(component),
            "{who}: candidate component {component} appears twice: {candidates:?}"
        );
    }
    ensure!(
        components.contains(&1),
        "{who}: no component-1 candidate: {candidates:?}"
    );
    ensure!(
        components
            .iter()
            .all(|component| *component == 1 || *component == 2),
        "{who}: unexpected candidate components {components:?}"
    );
    Ok(())
}

fn offer_has_ice_server(sdp: &str) -> bool {
    sdp.lines().any(|line| line.starts_with("a=ice-server"))
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn print_report(report: &Report) {
    println!(
        "[nethernet-loopback] client candidates={:?} fingerprint={} ",
        report.client_candidates, report.client_fingerprint
    );
    println!(
        "[nethernet-loopback] server candidates={:?} fingerprint={}",
        report.server_candidates, report.server_fingerprint
    );
    for (who, channels) in [
        ("client", &report.client_channels),
        ("server", &report.server_channels),
    ] {
        // Snapshot from the moment both peers were verified, before the driver's close.
        for (id, facts) in channels {
            println!(
                "[nethernet-loopback] channel peer={who} id={id} label={} ordered={} max_retransmits={:?} stream_id={:?}",
                facts.label, facts.ordered, facts.max_retransmits, facts.stream_id
            );
        }
    }
    println!(
        "[nethernet-loopback] transports ice={:?} dtls={:?} sctp max_message_size={:?}",
        report.ice_states, report.dtls_states, report.sctp_max_message_size
    );
    println!(
        "[nethernet-loopback] driver state={:?} close_calls={} timeout_ms={} deadline_ms={} trace={:?}",
        report.driver_state,
        report.driver_close_calls,
        report.driver_timeout_millis,
        report.driver_deadline_millis,
        report.driver_trace
    );
    println!(
        "[nethernet-loopback] driver request frames={:?}",
        report
            .request_frames
            .iter()
            .map(|frame| hex(frame))
            .collect::<Vec<_>>()
    );
    println!(
        "[nethernet-loopback] server received request body={} bytes={}",
        hex(&report.request_body),
        report.request_body.len()
    );
    println!(
        "[nethernet-loopback] driver received reply frames={:?} body={} bytes={}",
        report
            .reply_frames
            .iter()
            .map(|frame| hex(frame))
            .collect::<Vec<_>>(),
        hex(&report.reply_body),
        report.reply_body.len()
    );
    println!(
        "[nethernet-loopback] reply settings: threshold={} algorithm={:?} throttle_enabled={} throttle_threshold={} throttle_scalar={}",
        report.reply_settings.compression_threshold,
        report.reply_settings.compression_algorithm,
        report.reply_settings.client_throttle_enabled,
        report.reply_settings.client_throttle_threshold,
        report.reply_settings.client_throttle_scalar
    );
    println!(
        "[nethernet-loopback] multi-fragment synthetic payload={} bytes in {} frames, headers={:?}",
        OVERSIZED_BYTES, report.oversized_frames, report.oversized_headers
    );
    println!(
        "[nethernet-loopback] bedrock packet ids seen={:?} (no Login)",
        report.packet_ids
    );
}

/// Print the peer-close regression. Everything here is an enum, a channel handle, a packet id or
/// a count: the negative case never prints payload bytes, an endpoint or an SDP.
fn print_peer_close_report(report: &PeerCloseReport) {
    let close_outcome = match report.close_outcome {
        Some(Ok(())) => "Closed",
        Some(Err(ChannelFault::Closed)) => "CloseFailed(Closed)",
        Some(Err(ChannelFault::Unavailable)) => "CloseFailed(Unavailable)",
        None => "none",
    };
    println!(
        "[nethernet-loopback] peer-close: requests={} request_len={} replies={} logins={} retries={} close_calls={} close_outcome={} state={:?} error={:?} timeout_ms={}",
        report.requests_observed,
        report.request_len,
        report.received_frames,
        usize::from(report.packet_ids.contains(&fixture::PACKET_ID_LOGIN)),
        report.request_frames.len().saturating_sub(1),
        report.close_calls,
        close_outcome,
        report.state,
        report.error,
        report.timeout_millis
    );
    println!(
        "[nethernet-loopback] peer-close: recorded_closes={} pending_polls={} received_frames={} packet_ids={:?} trace={:?}",
        report.recorded_closes,
        report.pending_polls,
        report.received_frames,
        report.packet_ids,
        report.trace
    );
}
