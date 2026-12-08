//! Reproducible **local-only** proof of the NetherNet data-channel transport.
//!
//! Two peers we control, both in this process, each with its own UDP socket bound
//! to `127.0.0.1:0`, negotiate a WebRTC session: localhost ICE, DTLS, SCTP, and the
//! two data channels Mojang's partner guide names. Over those channels they
//! exchange synthetic protocol-2225 `RequestNetworkSettings` and `NetworkSettings`
//! messages wrapped in the guide's one-byte fragment framing. No `Login` (packet id
//! 1) is sent, and there is no signaling listener, no identity, and no token.
//!
//! This is **not** evidence about stock Bedrock Dedicated Server. It does not
//! exercise Mojang's HTTP signaling, `a=identity` assertions, admission, Bedrock
//! login or encryption. The server side here is a synthetic peer we wrote.
//!
//! Dependencies: `rtc = 0.21.3` (webrtc-rs, MIT/Apache-2.0, sans-I/O) for
//! ICE/DTLS/SCTP and data channels. The packet payloads and the fragment codec are
//! the project's own modules, included by path, not copied.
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

mod fixture;

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use bytes::BytesMut;
use nethernet_fragment::{Channel, Reassembler, fragments};
use rtc::data_channel::{RTCDataChannelId, RTCDataChannelInit};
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

/// Overall wall-clock deadline for the whole proof, not per step.
const TEST_DEADLINE: Duration = Duration::from_secs(20);

/// Size of the synthetic multi-fragment payload; at 1024-byte frames this needs
/// three fragments.
const OVERSIZED_BYTES: usize = 3_000;

/// Decoded facts about a data channel, as observed by one peer.
#[derive(Debug)]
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
    pc: RTCPeerConnection,
    socket: UdpSocket,
    local_addr: SocketAddr,
    state: RTCPeerConnectionState,
    opened: BTreeMap<RTCDataChannelId, ChannelFacts>,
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
            pc,
            socket,
            local_addr,
            state: RTCPeerConnectionState::New,
            opened: BTreeMap::new(),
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
#[derive(Debug)]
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
}

/// Progress flags and reassembly state for the scripted exchange.
struct Script {
    channels_verified: bool,
    request_sent: bool,
    request_body: Option<Vec<u8>>,
    request_frames: Vec<Frame>,
    reply_sent: bool,
    reply_body: Option<Vec<u8>>,
    reply_frames: Vec<Frame>,
    reply_settings: Option<settings::NetworkSettings>,
    oversized_sent: bool,
    oversized_frames: usize,
    oversized_headers: Vec<u8>,
    oversized_received: bool,
    unreliable_sent: bool,
    unreliable_received: bool,
    server_reliable: Reassembler,
    server_unreliable: Reassembler,
    client_reliable: Reassembler,
    packet_ids: BTreeSet<u16>,
}

impl Script {
    fn new() -> Result<Self> {
        Ok(Self {
            channels_verified: false,
            request_sent: false,
            request_body: None,
            request_frames: Vec::new(),
            reply_sent: false,
            reply_body: None,
            reply_frames: Vec::new(),
            reply_settings: None,
            oversized_sent: false,
            oversized_frames: 0,
            oversized_headers: Vec::new(),
            oversized_received: false,
            unreliable_sent: false,
            unreliable_received: false,
            server_reliable: new_reassembler(Channel::Reliable, "server reliable")?,
            server_unreliable: new_reassembler(Channel::Unreliable, "server unreliable")?,
            client_reliable: new_reassembler(Channel::Reliable, "client reliable")?,
            packet_ids: BTreeSet::new(),
        })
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
    request_frames: Vec<Frame>,
    reply_frames: Vec<Frame>,
    request_body: Vec<u8>,
    reply_body: Vec<u8>,
    reply_settings: settings::NetworkSettings,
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

    match runtime.block_on(async { tokio::time::timeout(TEST_DEADLINE, run()).await }) {
        Ok(Ok(report)) => {
            print_report(&report);
            println!(
                "[nethernet-loopback] PASS: transport + fragment framing + synthetic exchange"
            );
            ExitCode::SUCCESS
        }
        Ok(Err(error)) => {
            eprintln!("FAIL: {error:#}");
            ExitCode::FAILURE
        }
        Err(_) => {
            eprintln!(
                "FAIL: overall deadline of {:?} elapsed before the exchange completed",
                TEST_DEADLINE
            );
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<Report> {
    let mut client = Peer::new("client").await?;
    let mut server = Peer::new("server").await?;

    // The client opens both channels the guide names, with the documented options:
    // reliable = ordered and reliable (defaults); unreliable = unordered, no retransmits.
    let reliable_id = client
        .pc
        .create_data_channel(RELIABLE_LABEL, Some(RTCDataChannelInit::default()))?
        .id();
    let unreliable_id = client
        .pc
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
    let offer = client.pc.create_offer(None)?;
    client.pc.set_local_description(Instant::now(), offer)?;
    let offer = client
        .pc
        .local_description()
        .context("client did not produce a local description")?;
    client.inspect_local_sdp(&offer);
    let offer_sdp = offer.sdp.clone();
    if std::env::var_os("LOOPBACK_PRINT_SDP").is_some() {
        println!("--- client offer ---\n{offer_sdp}");
    }

    server
        .pc
        .set_remote_description(Instant::now(), offer)
        .context("server rejected the synthetic offer")?;
    let answer = server.pc.create_answer(None)?;
    server.pc.set_local_description(Instant::now(), answer)?;
    let answer = server
        .pc
        .local_description()
        .context("server did not produce a local description")?;
    server.inspect_local_sdp(&answer);
    let answer_sdp = answer.sdp.clone();
    if std::env::var_os("LOOPBACK_PRINT_SDP").is_some() {
        println!("--- server answer ---\n{answer_sdp}");
    }

    client
        .pc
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

    let mut script = Script::new()?;
    let ids = Ids {
        reliable: reliable_id,
        unreliable: unreliable_id,
    };
    drive(&mut client, &mut server, &ids, &mut script).await?;

    let sctp = [
        client.pc.sctp().and_then(|sctp| sctp.max_message_size()),
        server.pc.sctp().and_then(|sctp| sctp.max_message_size()),
    ];
    ensure!(
        sctp.iter().all(|size| *size == Some(SCTP_MAX_MESSAGE_SIZE)),
        "SCTP association did not report the configured max message size: {sctp:?}"
    );

    let ice_states = [
        client
            .pc
            .sctp()
            .map(|sctp| sctp.transport().ice_transport().state()),
        server
            .pc
            .sctp()
            .map(|sctp| sctp.transport().ice_transport().state()),
    ];
    let dtls_states = [
        client.pc.sctp().map(|sctp| sctp.transport().state()),
        server.pc.sctp().map(|sctp| sctp.transport().state()),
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

    let request_body = script.request_body.context("request was never received")?;
    let reply_body = script.reply_body.context("reply was never received")?;
    let reply_settings = script.reply_settings.context("reply was not decoded")?;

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
        client_channels: std::mem::take(&mut client.opened).into_iter().collect(),
        server_channels: std::mem::take(&mut server.opened).into_iter().collect(),
        sctp_max_message_size: sctp,
        ice_states,
        dtls_states,
        request_frames: std::mem::take(&mut script.request_frames),
        reply_frames: std::mem::take(&mut script.reply_frames),
        request_body,
        reply_body,
        reply_settings,
        oversized_frames: script.oversized_frames,
        oversized_headers: std::mem::take(&mut script.oversized_headers),
        packet_ids: std::mem::take(&mut script.packet_ids),
    })
}

struct Ids {
    reliable: RTCDataChannelId,
    unreliable: RTCDataChannelId,
}

/// The single event loop: drive both peers, then advance the script.
async fn drive(client: &mut Peer, server: &mut Peer, ids: &Ids, script: &mut Script) -> Result<()> {
    let deadline = Instant::now() + TEST_DEADLINE;
    let mut client_buf = vec![0u8; 65_536];
    let mut server_buf = vec![0u8; 65_536];

    loop {
        pump(client)?;
        pump(server)?;
        if advance(client, server, ids, script)? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!(
                "deadline reached with state: client={:?} server={:?}",
                client.state,
                server.state
            );
        }

        let wait = next_wait(&mut client.pc, &mut server.pc, deadline);
        tokio::select! {
            received = client.socket.recv_from(&mut client_buf) => {
                let (len, from) = received.context("client socket receive")?;
                handle_datagram(&mut client.pc, client.local_addr, &client_buf[..len], from)?;
            }
            received = server.socket.recv_from(&mut server_buf) => {
                let (len, from) = received.context("server socket receive")?;
                handle_datagram(&mut server.pc, server.local_addr, &server_buf[..len], from)?;
            }
            _ = tokio::time::sleep(wait) => {
                let now = Instant::now();
                client.pc.handle_timeout(now).context("client timeout handling")?;
                server.pc.handle_timeout(now).context("server timeout handling")?;
            }
        }
    }
}

fn pump(peer: &mut Peer) -> Result<()> {
    let Peer {
        pc,
        socket,
        opened,
        inbox,
        state,
        ..
    } = peer;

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
    pc: &mut RTCPeerConnection,
    local_addr: SocketAddr,
    data: &[u8],
    from: SocketAddr,
) -> Result<()> {
    pc.handle_read(TaggedBytesMut {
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
    client: &mut RTCPeerConnection,
    server: &mut RTCPeerConnection,
    deadline: Instant,
) -> Duration {
    let mut until = deadline;
    for timeout in [client.poll_timeout(), server.poll_timeout()]
        .into_iter()
        .flatten()
    {
        until = until.min(timeout);
    }
    until
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(1))
}

/// Advance the scripted exchange; returns true when every step has passed.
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
        script.channels_verified = true;
    }

    // 2. Client sends RequestNetworkSettings on the reliable channel.
    if !script.request_sent {
        script.request_frames = send_frame_message(
            &mut client.pc,
            ids.reliable,
            &fixture::request_network_settings(),
            Channel::Reliable,
            "client request",
        )?;
        ensure!(
            script.request_frames.len() == 1
                && script.request_frames[0].bytes() == fixture::expected_request_frame(),
            "request did not go out as the single expected fragment-framed message: {:?}",
            script
                .request_frames
                .iter()
                .map(|frame| hex(&frame.bytes()))
                .collect::<Vec<_>>()
        );
        script.request_sent = true;
        println!(
            "[nethernet-loopback] sent client->server 1 frame on {RELIABLE_LABEL}: {}",
            hex(&script.request_frames[0].bytes())
        );
    }

    // 3. Server consumes anything it received.
    take_inbox(server, &mut |label, data| {
        match label {
            RELIABLE_LABEL => {
                let complete = script.server_reliable.push(&data).map_err(reassembler)?;
                if let Some(message) = complete {
                    if script.request_body.is_none() {
                        let (id, payload) = fixture::decode_packet(message)?;
                        ensure!(
                            id == settings::PACKET_ID_REQUEST_NETWORK_SETTINGS,
                            "expected RequestNetworkSettings (193), got id {id}"
                        );
                        let request = settings::RequestNetworkSettings::from_payload(payload)?;
                        request.verify_protocol(fixture::expected_request_version())?;
                        ensure!(
                            message == fixture::request_network_settings().as_slice(),
                            "request bytes differ from the fixture: {}",
                            hex(message)
                        );
                        script.packet_ids.insert(id);
                        script.request_body = Some(message.to_vec());
                    } else if !script.oversized_received {
                        let expected = fixture::oversized_probe(OVERSIZED_BYTES);
                        ensure!(
                            message == expected.as_slice(),
                            "oversized payload did not round-trip byte for byte"
                        );
                        script.oversized_received = true;
                    } else {
                        bail!("unexpected extra reliable message on the server");
                    }
                }
            }
            UNRELIABLE_LABEL => {
                let complete = script.server_unreliable.push(&data).map_err(reassembler)?;
                if let Some(message) = complete {
                    ensure!(
                        message == fixture::unreliable_probe().as_slice(),
                        "unreliable probe did not arrive intact"
                    );
                    script.unreliable_received = true;
                }
            }
            other => bail!("server received a message on unexpected label {other:?}"),
        }
        Ok(())
    })?;

    // 4. Server replies with NetworkSettings on the reliable channel.
    if script.request_body.is_some() && !script.reply_sent {
        let reply_channel = server_channel_id(server, RELIABLE_LABEL)?;
        script.reply_frames = send_frame_message(
            &mut server.pc,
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
        script.reply_body = Some(fixture::network_settings_packet());
        script.reply_sent = true;
        println!(
            "[nethernet-loopback] sent server->client 1 frame on {RELIABLE_LABEL}: {}",
            hex(&script.reply_frames[0].bytes())
        );
    }

    // 5. Client consumes the reply.
    take_inbox(client, &mut |label, data| {
        match label {
            RELIABLE_LABEL => {
                let complete = script.client_reliable.push(&data).map_err(reassembler)?;
                if let Some(message) = complete {
                    let (id, payload) = fixture::decode_packet(message)?;
                    ensure!(
                        id == settings::PACKET_ID_NETWORK_SETTINGS,
                        "expected NetworkSettings (143), got id {id}"
                    );
                    let decoded = settings::NetworkSettings::from_payload(payload)?;
                    ensure!(
                        message == fixture::network_settings_packet().as_slice(),
                        "reply bytes differ from the fixture"
                    );
                    ensure!(
                        decoded == fixture::network_settings(),
                        "reply fields differ"
                    );
                    script.packet_ids.insert(id);
                    script.reply_settings = Some(decoded);
                }
            }
            UNRELIABLE_LABEL => {
                bail!("client received unexpected traffic on the unreliable channel")
            }
            other => bail!("client received a message on unexpected label {other:?}"),
        }
        Ok(())
    })?;

    // 6. Client exercises the multi-fragment path and the unreliable channel.
    if script.reply_settings.is_some() {
        if !script.oversized_sent {
            let frames = send_frame_message(
                &mut client.pc,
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
                &mut client.pc,
                ids.unreliable,
                &fixture::unreliable_probe(),
                Channel::Unreliable,
                "client unreliable probe",
            )?;
            script.unreliable_sent = true;
        }
    }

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
    pc: &mut RTCPeerConnection,
    channel: RTCDataChannelId,
    body: &[u8],
    kind: Channel,
    what: &str,
) -> Result<Vec<Frame>> {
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
        "[nethernet-loopback] request frames={:?} body={} bytes={}",
        report
            .request_frames
            .iter()
            .map(|frame| format!("{:02x}", frame.header))
            .collect::<Vec<_>>(),
        hex(&report.request_body),
        report.request_body.len()
    );
    println!(
        "[nethernet-loopback] reply frames={:?} body={} bytes={}",
        report
            .reply_frames
            .iter()
            .map(|frame| format!("{:02x}", frame.header))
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
