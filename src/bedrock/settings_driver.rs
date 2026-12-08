//! A bounded, fixture-only driver for the protocol 2225 network-settings exchange.
//!
//! It performs exactly one `RequestNetworkSettings` send, accepts exactly one
//! `NetworkSettings` reply, and closes the injected channel before returning that reply.
//! It does not retry, send any other packet, open a socket, perform NetherNet/HTTP
//! signaling, authenticate, log in, or carry an identity. `Login` (packet id 1) is never
//! sent and is refused if it appears in a reply.
//!
//! # Everything here is a fixture
//!
//! The caller injects both the [`Channel`] and the [`EnvelopeProfile`]. The only profile in
//! this module is a labelled fixture choice: one unsigned LEB128 packet id immediately
//! followed by the payload, with no batch length prefix, compression tag, or RakNet `0xFE`
//! marker. That is **not** a description of stock Bedrock Dedicated Server framing. The
//! NetherNet batch envelope is not settled (independent implementations disagree), so no
//! byte here should be read as a claim about a stock peer.
//!
//! The payloads themselves are reused from [`crate::bedrock::settings`], which is pinned to
//! the schema release (`v1.26.66`, protocol 2225), not to a live capture.
//!
//! # Bounds and time
//!
//! Every message, packet id and payload is checked against the injected profile. Time comes
//! from an injected [`Monotonic`] clock, and [`Driver::poll`] is non-blocking: it never waits,
//! and it fails with [`Error::TimedOut`] once the deadline captured at construction is reached.
//! A caller can therefore drive it with its own bounded loop and does not need a real clock
//! or a network in tests.
//!
//! The trace kept by the driver is redacted: it records packet ids, message lengths, the
//! close outcome (`Closed` or `CloseFailed`) and a timeout. It never records payload bytes,
//! the protocol version, a profile name or an identity.

#![forbid(unsafe_code)]

use std::fmt;

use crate::bedrock::settings::{self, NetworkSettings, RequestNetworkSettings};

/// Bedrock packet id of `Login`. This driver never sends it and refuses it in a reply.
pub const PACKET_ID_LOGIN: u16 = 1;

/// A labelled fixture envelope, not stock Bedrock framing.
///
/// The driver frames a packet as a canonical unsigned LEB128 packet id followed by the
/// payload. The bounds are fixture choices chosen for the two packets in this exchange;
/// they are not negotiated, observed on a live server, or derived from a stock peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnvelopeProfile {
    /// Maximum total data-channel message length, including the packet-id prefix.
    pub max_message_len: usize,
    /// Maximum width of the LEB128 packet-id prefix.
    pub max_id_bytes: usize,
    /// Maximum payload length after the packet-id prefix.
    pub max_payload_len: usize,
}

impl EnvelopeProfile {
    /// The fixture profile used by this module's tests and examples.
    ///
    /// Request id 193 and reply id 143 both need two LEB128 bytes; the largest payload in
    /// this exchange is the fixed ten-byte `NetworkSettings` body. Nothing about this profile
    /// is stock.
    pub const fn fixture() -> Self {
        Self {
            max_message_len: 64,
            max_id_bytes: 2,
            max_payload_len: 10,
        }
    }
}

/// Driver settings: a deadline and the injected envelope profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Milliseconds from construction until the deadline. The deadline is inclusive.
    pub timeout_millis: u64,
    pub profile: EnvelopeProfile,
}

impl Config {
    /// The fixture profile with a one-second bound. Not a stock-server timing claim.
    pub const fn fixture() -> Self {
        Self {
            timeout_millis: 1_000,
            profile: EnvelopeProfile::fixture(),
        }
    }
}

/// A failure reported by an injected [`Channel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelFault {
    Closed,
    Unavailable,
}

/// The only transport surface this driver uses. Implementations live outside this module;
/// tests normally use an in-memory fixture. No implementation is provided here, and nothing
/// in this module opens a socket or performs signaling.
pub trait Channel {
    /// Send one complete data-channel message.
    fn send(&mut self, message: &[u8]) -> Result<(), ChannelFault>;
    /// Receive at most one message without blocking; `None` means nothing is available yet.
    fn recv(&mut self) -> Result<Option<Vec<u8>>, ChannelFault>;
    /// Close the channel. The driver asks for this at most once.
    fn close(&mut self) -> Result<(), ChannelFault>;
}

/// Injected monotonic millisecond clock. The driver never reads the system clock.
pub trait Monotonic {
    fn now_millis(&self) -> u64;
}

/// Redacted trace of the exchange. No payload bytes appear here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceEvent {
    RequestSent {
        packet_id: u16,
        message_len: usize,
    },
    ReplyReceived {
        packet_id: u16,
        message_len: usize,
    },
    TimedOut {
        deadline_millis: u64,
    },
    /// The channel was asked to close and reported success.
    Closed,
    /// The channel was asked to close and reported failure. This is never logged as `Closed`.
    CloseFailed,
}

/// Driver state. Visible so a caller can distinguish a completed exchange from a failed one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Start,
    AwaitingReply,
    Closed,
    Failed,
}

/// Everything this driver can refuse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// A length exceeded the injected profile.
    Overlimit {
        what: &'static str,
        found: usize,
        limit: usize,
    },
    /// The message did not start with a canonical LEB128 packet id, or used the reserved
    /// `0xFE` marker that this fixture profile does not accept.
    UnknownFraming,
    /// The packet id did not fit in a `u16`.
    PacketIdOutOfRange { value: u32 },
    /// A `Login` packet (id 1) was received. This driver never participates in login.
    LoginRefused,
    /// A well-framed packet that is not `NetworkSettings`.
    UnexpectedPacket { found: u16 },
    /// The `NetworkSettings` payload did not decode under the pinned codec.
    Codec(settings::Error),
    /// The injected monotonic clock reached the inclusive deadline.
    TimedOut {
        deadline_millis: u64,
        now_millis: u64,
    },
    /// The injected channel failed during send or receive.
    Channel(ChannelFault),
    /// The channel was asked to close and reported failure. The driver never claims `Closed`
    /// for this outcome.
    CloseFailed(ChannelFault),
    /// The call is not valid in the current state. No further I/O is attempted.
    WrongState { state: State },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Overlimit { what, found, limit } => {
                write!(f, "{what} length {found} exceeds fixture limit {limit}")
            }
            Error::UnknownFraming => write!(f, "unknown fixture framing"),
            Error::PacketIdOutOfRange { value } => {
                write!(f, "packet id {value} does not fit in u16")
            }
            Error::LoginRefused => write!(f, "Login (packet id 1) is refused"),
            Error::UnexpectedPacket { found } => {
                write!(f, "unexpected packet id {found}")
            }
            Error::Codec(error) => write!(f, "network settings payload: {error}"),
            Error::TimedOut {
                deadline_millis,
                now_millis,
            } => write!(
                f,
                "deadline {deadline_millis} ms reached at {now_millis} ms"
            ),
            Error::Channel(fault) => write!(f, "channel fault: {fault:?}"),
            Error::CloseFailed(fault) => write!(f, "channel close failed: {fault:?}"),
            Error::WrongState { state } => write!(f, "driver is in state {state:?}"),
        }
    }
}

impl std::error::Error for Error {}

/// One non-blocking step of the exchange.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Poll {
    /// No reply yet; call again while the deadline has not been reached.
    Pending,
    /// The single reply decoded successfully and the channel was already closed. Calling
    /// [`Driver::finish`] afterwards is an optional no-op.
    Reply(NetworkSettings),
}

/// Exactly one request, one reply, one close.
///
/// The driver borrows its channel and clock so the caller keeps ownership and can inspect a
/// fixture after the exchange.
pub struct Driver<'a, C: Channel, M: Monotonic> {
    channel: &'a mut C,
    monotonic: &'a M,
    profile: EnvelopeProfile,
    deadline_millis: u64,
    state: State,
    trace: Vec<TraceEvent>,
}

impl<'a, C: Channel, M: Monotonic> Driver<'a, C, M> {
    /// Capture the start time and build a driver in [`State::Start`]. No I/O happens here.
    pub fn new(channel: &'a mut C, monotonic: &'a M, config: Config) -> Self {
        let start_millis = monotonic.now_millis();
        Self {
            channel,
            monotonic,
            profile: config.profile,
            deadline_millis: start_millis.saturating_add(config.timeout_millis),
            state: State::Start,
            trace: Vec::new(),
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// The redacted trace so far.
    pub fn trace(&self) -> &[TraceEvent] {
        &self.trace
    }

    pub fn deadline_millis(&self) -> u64 {
        self.deadline_millis
    }

    /// Advance the exchange without blocking.
    ///
    /// The first call sends the request and returns [`Poll::Pending`]. Later calls receive at
    /// most one message. Exactly one reply is accepted; after that, polling is a state error.
    /// When the reply decodes, the driver closes the channel before returning
    /// [`Poll::Reply`]. A close failure returns [`Error::CloseFailed`], enters [`State::Failed`]
    /// and records [`TraceEvent::CloseFailed`]; it is never reported as a successful close.
    pub fn poll(&mut self) -> Result<Poll, Error> {
        match self.state {
            State::Start => self.send_request(),
            State::AwaitingReply => self.await_reply(),
            State::Closed | State::Failed => Err(Error::WrongState { state: self.state }),
        }
    }

    /// A successful [`Poll::Reply`] has already closed the channel, so this is only an
    /// idempotent acknowledgement. It is a no-op in [`State::Closed`] and never asks the channel
    /// to close again; any other state is a state error.
    pub fn finish(&mut self) -> Result<(), Error> {
        match self.state {
            State::Closed => Ok(()),
            state => Err(Error::WrongState { state }),
        }
    }

    fn send_request(&mut self) -> Result<Poll, Error> {
        if let Err(error) = self.check_deadline() {
            self.terminate();
            return Err(error);
        }

        let payload = RequestNetworkSettings::for_pinned_protocol().to_payload();
        let message = match encode_packet(self.profile, RequestNetworkSettings::PACKET_ID, &payload)
        {
            Ok(message) => message,
            Err(error) => {
                self.terminate();
                return Err(error);
            }
        };

        match self.channel.send(&message) {
            Ok(()) => {
                self.state = State::AwaitingReply;
                self.trace.push(TraceEvent::RequestSent {
                    packet_id: RequestNetworkSettings::PACKET_ID,
                    message_len: message.len(),
                });
                Ok(Poll::Pending)
            }
            Err(fault) => {
                self.terminate();
                Err(Error::Channel(fault))
            }
        }
    }

    fn await_reply(&mut self) -> Result<Poll, Error> {
        if let Err(error) = self.check_deadline() {
            self.trace.push(TraceEvent::TimedOut {
                deadline_millis: self.deadline_millis,
            });
            self.terminate();
            return Err(error);
        }

        match self.channel.recv() {
            Ok(None) => Ok(Poll::Pending),
            Ok(Some(body)) => self.handle_reply(&body),
            Err(fault) => {
                self.terminate();
                Err(Error::Channel(fault))
            }
        }
    }

    fn handle_reply(&mut self, body: &[u8]) -> Result<Poll, Error> {
        let settings = match decode_reply(self.profile, body) {
            Ok(settings) => settings,
            Err(error) => {
                self.terminate();
                return Err(error);
            }
        };

        self.trace.push(TraceEvent::ReplyReceived {
            packet_id: NetworkSettings::PACKET_ID,
            message_len: body.len(),
        });
        match self.channel.close() {
            Ok(()) => {
                self.state = State::Closed;
                self.trace.push(TraceEvent::Closed);
                Ok(Poll::Reply(settings))
            }
            Err(fault) => {
                self.state = State::Failed;
                self.trace.push(TraceEvent::CloseFailed);
                Err(Error::CloseFailed(fault))
            }
        }
    }

    fn check_deadline(&self) -> Result<(), Error> {
        let now_millis = self.monotonic.now_millis();
        if now_millis >= self.deadline_millis {
            return Err(Error::TimedOut {
                deadline_millis: self.deadline_millis,
                now_millis,
            });
        }
        Ok(())
    }

    /// Close once for a terminal failure, recording what the channel actually reported. A
    /// closed or failed driver is not closed again.
    fn terminate(&mut self) {
        if matches!(self.state, State::Closed | State::Failed) {
            return;
        }
        let close_result = self.channel.close();
        self.state = State::Failed;
        match close_result {
            Ok(()) => self.trace.push(TraceEvent::Closed),
            Err(_) => self.trace.push(TraceEvent::CloseFailed),
        }
    }
}

/// Encode the fixture envelope: canonical unsigned LEB128 packet id, then the payload.
fn encode_packet(
    profile: EnvelopeProfile,
    packet_id: u16,
    payload: &[u8],
) -> Result<Vec<u8>, Error> {
    let mut id = Vec::with_capacity(3);
    write_varuint(u32::from(packet_id), &mut id);
    if id.len() > profile.max_id_bytes {
        return Err(Error::Overlimit {
            what: "packet id",
            found: id.len(),
            limit: profile.max_id_bytes,
        });
    }
    if payload.len() > profile.max_payload_len {
        return Err(Error::Overlimit {
            what: "payload",
            found: payload.len(),
            limit: profile.max_payload_len,
        });
    }
    let message_len = id.len() + payload.len();
    if message_len > profile.max_message_len {
        return Err(Error::Overlimit {
            what: "message",
            found: message_len,
            limit: profile.max_message_len,
        });
    }
    id.extend_from_slice(payload);
    Ok(id)
}

/// Decode the fixture envelope and the pinned `NetworkSettings` payload.
fn decode_reply(profile: EnvelopeProfile, body: &[u8]) -> Result<NetworkSettings, Error> {
    if body.len() > profile.max_message_len {
        return Err(Error::Overlimit {
            what: "message",
            found: body.len(),
            limit: profile.max_message_len,
        });
    }

    let (packet_id, id_len) = decode_packet_id(body)?;
    if id_len > profile.max_id_bytes {
        return Err(Error::Overlimit {
            what: "packet id",
            found: id_len,
            limit: profile.max_id_bytes,
        });
    }

    let payload = &body[id_len..];
    if payload.len() > profile.max_payload_len {
        return Err(Error::Overlimit {
            what: "payload",
            found: payload.len(),
            limit: profile.max_payload_len,
        });
    }

    match packet_id {
        NetworkSettings::PACKET_ID => NetworkSettings::from_payload(payload).map_err(Error::Codec),
        PACKET_ID_LOGIN => Err(Error::LoginRefused),
        found => Err(Error::UnexpectedPacket { found }),
    }
}

/// Read one canonical LEB128 packet id. `0xFE` is reserved by the fixture profile regardless of
/// what a generic LEB128 reader would make of it.
fn decode_packet_id(body: &[u8]) -> Result<(u16, usize), Error> {
    if body.first() == Some(&0xfe) {
        return Err(Error::UnknownFraming);
    }
    let (value, used) = read_varuint(body).ok_or(Error::UnknownFraming)?;
    // A multi-byte LEB128 value whose last group is zero is not the canonical encoding.
    if used > 1 && body[used - 1] == 0 {
        return Err(Error::UnknownFraming);
    }
    let packet_id = u16::try_from(value).map_err(|_| Error::PacketIdOutOfRange { value })?;
    Ok((packet_id, used))
}

fn write_varuint(mut value: u32, out: &mut Vec<u8>) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn read_varuint(input: &[u8]) -> Option<(u32, usize)> {
    let mut value = 0u32;
    for (index, &byte) in input.iter().take(5).enumerate() {
        value |= u32::from(byte & 0x7f) << (7 * index);
        if byte & 0x80 == 0 {
            return Some((value, index + 1));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::settings::CompressionAlgorithm;
    use std::cell::Cell;

    struct FixtureChannel {
        incoming: Vec<Vec<u8>>,
        sent: Vec<Vec<u8>>,
        recv_calls: usize,
        close_calls: usize,
        closed: bool,
        close_fault: Option<ChannelFault>,
    }

    impl FixtureChannel {
        fn replying(body: &[u8]) -> Self {
            Self {
                incoming: vec![body.to_vec()],
                sent: Vec::new(),
                recv_calls: 0,
                close_calls: 0,
                closed: false,
                close_fault: None,
            }
        }

        fn silent() -> Self {
            Self {
                incoming: Vec::new(),
                sent: Vec::new(),
                recv_calls: 0,
                close_calls: 0,
                closed: false,
                close_fault: None,
            }
        }

        fn replying_with_close_fault(body: &[u8], fault: ChannelFault) -> Self {
            Self {
                close_fault: Some(fault),
                ..Self::replying(body)
            }
        }

        fn silent_with_close_fault(fault: ChannelFault) -> Self {
            Self {
                close_fault: Some(fault),
                ..Self::silent()
            }
        }
    }

    impl Channel for FixtureChannel {
        fn send(&mut self, message: &[u8]) -> Result<(), ChannelFault> {
            if self.closed {
                return Err(ChannelFault::Closed);
            }
            self.sent.push(message.to_vec());
            Ok(())
        }

        fn recv(&mut self) -> Result<Option<Vec<u8>>, ChannelFault> {
            if self.closed {
                return Err(ChannelFault::Closed);
            }
            self.recv_calls += 1;
            if self.incoming.is_empty() {
                Ok(None)
            } else {
                Ok(Some(self.incoming.remove(0)))
            }
        }

        fn close(&mut self) -> Result<(), ChannelFault> {
            self.close_calls += 1;
            if let Some(fault) = self.close_fault {
                return Err(fault);
            }
            self.closed = true;
            Ok(())
        }
    }

    struct FixedClock(Cell<u64>);

    impl FixedClock {
        fn at(now_millis: u64) -> Self {
            Self(Cell::new(now_millis))
        }

        fn set(&self, now_millis: u64) {
            self.0.set(now_millis);
        }
    }

    impl Monotonic for FixedClock {
        fn now_millis(&self) -> u64 {
            self.0.get()
        }
    }

    fn config() -> Config {
        Config {
            timeout_millis: 100,
            profile: EnvelopeProfile::fixture(),
        }
    }

    fn expected_fixture_reply() -> NetworkSettings {
        NetworkSettings {
            compression_threshold: 1,
            compression_algorithm: CompressionAlgorithm::Zlib,
            client_throttle_enabled: false,
            client_throttle_threshold: 0,
            client_throttle_scalar: 0.0,
        }
    }

    #[test]
    fn fixture_exchange_is_exactly_one_request_reply_and_close() {
        // Fixed reply bytes: LEB128 143 = 8f 01, then threshold 1, ZLib, throttling off.
        let mut channel = FixtureChannel::replying(&[
            0x8f, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ]);
        let clock = FixedClock::at(10);
        let mut driver = Driver::new(&mut channel, &clock, config());

        assert_eq!(driver.state(), State::Start);
        assert_eq!(driver.poll().unwrap(), Poll::Pending);
        assert_eq!(driver.state(), State::AwaitingReply);
        assert_eq!(
            driver.poll().unwrap(),
            Poll::Reply(expected_fixture_reply())
        );
        // The successful poll already closed the channel; finish is only an idempotent no-op.
        assert_eq!(driver.state(), State::Closed);
        assert_eq!(
            driver.poll().unwrap_err(),
            Error::WrongState {
                state: State::Closed
            }
        );
        driver.finish().unwrap();
        driver.finish().unwrap();

        let trace = driver.trace().to_vec();
        drop(driver);

        // The request body is the fixed fixture: LEB128 193 = c1 01, then the big-endian
        // protocol version 2225. Literal bytes, independent of the encoder under test.
        assert_eq!(channel.sent, vec![vec![0xc1, 0x01, 0x00, 0x00, 0x08, 0xb1]]);
        assert_eq!(channel.recv_calls, 1);
        assert_eq!(channel.close_calls, 1);
        assert_eq!(
            trace,
            vec![
                TraceEvent::RequestSent {
                    packet_id: 193,
                    message_len: 6
                },
                TraceEvent::ReplyReceived {
                    packet_id: 143,
                    message_len: 12
                },
                TraceEvent::Closed,
            ]
        );
    }

    #[test]
    fn wrong_packet_is_refused() {
        // A `Login` reply. It is well framed, but this driver never participates in login.
        let mut channel = FixtureChannel::replying(&[
            0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ]);
        let clock = FixedClock::at(0);
        let mut driver = Driver::new(&mut channel, &clock, config());
        assert_eq!(driver.poll().unwrap(), Poll::Pending);
        assert_eq!(driver.poll().unwrap_err(), Error::LoginRefused);
        assert_eq!(driver.state(), State::Failed);
        drop(driver);
        assert_eq!(channel.sent.len(), 1);
        assert_eq!(channel.close_calls, 1);

        // The request id echoed back is also not the expected reply.
        let mut channel = FixtureChannel::replying(&[0xc1, 0x01, 0x00, 0x00, 0x08, 0xb1]);
        let clock = FixedClock::at(0);
        let mut driver = Driver::new(&mut channel, &clock, config());
        assert_eq!(driver.poll().unwrap(), Poll::Pending);
        assert_eq!(
            driver.poll().unwrap_err(),
            Error::UnexpectedPacket { found: 193 }
        );
        drop(driver);
        assert_eq!(channel.close_calls, 1);
    }

    #[test]
    fn unknown_framing_is_refused() {
        let cases: &[&[u8]] = &[
            // Continuation bit set, but the message ends before the id does.
            &[0x80],
            // The reserved legacy/batch marker some third-party notes claim. This fixture
            // profile refuses it rather than reading it as packet id 254.
            &[
                0xfe, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
            // Non-canonical LEB128 for id 0: 80 00 instead of 00.
            &[
                0x80, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
        ];

        for body in cases {
            let mut channel = FixtureChannel::replying(body);
            let clock = FixedClock::at(0);
            let mut driver = Driver::new(&mut channel, &clock, config());
            assert_eq!(driver.poll().unwrap(), Poll::Pending);
            assert_eq!(driver.poll().unwrap_err(), Error::UnknownFraming);
            drop(driver);
            assert_eq!(channel.close_calls, 1, "body {body:02x?}");
        }
    }

    #[test]
    fn overlimit_is_refused() {
        // 65 bytes exceeds the fixture message limit of 64.
        let oversized_message = [0u8; 65];
        let mut channel = FixtureChannel::replying(&oversized_message);
        let clock = FixedClock::at(0);
        let mut driver = Driver::new(&mut channel, &clock, config());
        assert_eq!(driver.poll().unwrap(), Poll::Pending);
        assert_eq!(
            driver.poll().unwrap_err(),
            Error::Overlimit {
                what: "message",
                found: 65,
                limit: 64
            }
        );
        drop(driver);
        assert_eq!(channel.close_calls, 1);

        // 143 then 11 payload bytes: the message fits, the payload exceeds ten.
        let oversized_payload = [
            0x8f, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let mut channel = FixtureChannel::replying(&oversized_payload);
        let clock = FixedClock::at(0);
        let mut driver = Driver::new(&mut channel, &clock, config());
        assert_eq!(driver.poll().unwrap(), Poll::Pending);
        assert_eq!(
            driver.poll().unwrap_err(),
            Error::Overlimit {
                what: "payload",
                found: 11,
                limit: 10
            }
        );
        drop(driver);
        assert_eq!(channel.close_calls, 1);

        // Three-byte id 16384 (80 80 01) exceeds the two-byte id limit.
        let oversized_id = [
            0x80, 0x80, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let mut channel = FixtureChannel::replying(&oversized_id);
        let clock = FixedClock::at(0);
        let mut driver = Driver::new(&mut channel, &clock, config());
        assert_eq!(driver.poll().unwrap(), Poll::Pending);
        assert_eq!(
            driver.poll().unwrap_err(),
            Error::Overlimit {
                what: "packet id",
                found: 3,
                limit: 2
            }
        );
        drop(driver);
        assert_eq!(channel.close_calls, 1);
    }

    #[test]
    fn timeout_is_bounded_and_closes_once() {
        let mut channel = FixtureChannel::silent();
        let clock = FixedClock::at(100);
        let mut driver = Driver::new(
            &mut channel,
            &clock,
            Config {
                timeout_millis: 25,
                profile: EnvelopeProfile::fixture(),
            },
        );

        assert_eq!(driver.poll().unwrap(), Poll::Pending);
        clock.set(125);
        assert_eq!(
            driver.poll().unwrap_err(),
            Error::TimedOut {
                deadline_millis: 125,
                now_millis: 125
            }
        );
        assert_eq!(
            driver.poll().unwrap_err(),
            Error::WrongState {
                state: State::Failed
            }
        );

        let trace = driver.trace().to_vec();
        drop(driver);

        assert_eq!(channel.sent.len(), 1);
        // The deadline is checked before a receive is attempted.
        assert_eq!(channel.recv_calls, 0);
        assert_eq!(channel.close_calls, 1);
        assert_eq!(
            trace,
            vec![
                TraceEvent::RequestSent {
                    packet_id: 193,
                    message_len: 6
                },
                TraceEvent::TimedOut {
                    deadline_millis: 125
                },
                TraceEvent::Closed,
            ]
        );
    }

    #[test]
    fn an_expired_deadline_sends_nothing() {
        let mut channel = FixtureChannel::silent();
        let clock = FixedClock::at(7);
        let mut driver = Driver::new(
            &mut channel,
            &clock,
            Config {
                timeout_millis: 0,
                profile: EnvelopeProfile::fixture(),
            },
        );

        assert_eq!(
            driver.poll().unwrap_err(),
            Error::TimedOut {
                deadline_millis: 7,
                now_millis: 7
            }
        );
        drop(driver);
        assert!(channel.sent.is_empty());
        assert_eq!(channel.recv_calls, 0);
        assert_eq!(channel.close_calls, 1);
    }

    #[test]
    fn malformed_network_settings_payload_is_refused() {
        // Correct packet id and framing, but only nine payload bytes.
        let mut channel = FixtureChannel::replying(&[
            0x8f, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ]);
        let clock = FixedClock::at(0);
        let mut driver = Driver::new(&mut channel, &clock, config());
        assert_eq!(driver.poll().unwrap(), Poll::Pending);
        assert_eq!(
            driver.poll().unwrap_err(),
            Error::Codec(settings::Error::Truncated {
                context: "network settings payload",
                needed: 10,
                available: 9
            })
        );
        drop(driver);
        assert_eq!(channel.close_calls, 1);
    }

    #[test]
    fn close_failure_after_reply_is_reported() {
        let mut channel = FixtureChannel::replying_with_close_fault(
            &[
                0x8f, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
            ChannelFault::Unavailable,
        );
        let clock = FixedClock::at(0);
        let mut driver = Driver::new(&mut channel, &clock, config());
        assert_eq!(driver.poll().unwrap(), Poll::Pending);
        assert_eq!(
            driver.poll().unwrap_err(),
            Error::CloseFailed(ChannelFault::Unavailable)
        );
        assert_eq!(driver.state(), State::Failed);
        // finish cannot retry the one close attempt.
        assert_eq!(
            driver.finish().unwrap_err(),
            Error::WrongState {
                state: State::Failed
            }
        );

        let trace = driver.trace().to_vec();
        drop(driver);

        assert_eq!(channel.close_calls, 1);
        assert_eq!(
            trace,
            vec![
                TraceEvent::RequestSent {
                    packet_id: 193,
                    message_len: 6
                },
                TraceEvent::ReplyReceived {
                    packet_id: 143,
                    message_len: 12
                },
                TraceEvent::CloseFailed,
            ]
        );
        assert!(!trace.contains(&TraceEvent::Closed));
    }

    #[test]
    fn terminal_error_reports_close_failure() {
        // Timeout is a terminal error path; its close attempt fails and must not be logged as
        // `Closed`.
        let mut channel = FixtureChannel::silent_with_close_fault(ChannelFault::Closed);
        let clock = FixedClock::at(0);
        let mut driver = Driver::new(
            &mut channel,
            &clock,
            Config {
                timeout_millis: 1,
                profile: EnvelopeProfile::fixture(),
            },
        );
        assert_eq!(driver.poll().unwrap(), Poll::Pending);
        clock.set(1);
        assert_eq!(
            driver.poll().unwrap_err(),
            Error::TimedOut {
                deadline_millis: 1,
                now_millis: 1
            }
        );
        assert_eq!(driver.state(), State::Failed);

        let trace = driver.trace().to_vec();
        drop(driver);

        assert_eq!(channel.close_calls, 1);
        assert_eq!(
            trace,
            vec![
                TraceEvent::RequestSent {
                    packet_id: 193,
                    message_len: 6
                },
                TraceEvent::TimedOut { deadline_millis: 1 },
                TraceEvent::CloseFailed,
            ]
        );
        assert!(!trace.contains(&TraceEvent::Closed));
    }

    #[test]
    fn trace_is_redacted() {
        // A valid reply with distinctive payload bytes: threshold 0x1234, ZLib, throttling on,
        // threshold 0x56, scalar bits 0xdeadbeef.
        let mut channel = FixtureChannel::replying(&[
            0x8f, 0x01, 0x34, 0x12, 0x00, 0x00, 0x01, 0x56, 0xef, 0xbe, 0xad, 0xde,
        ]);
        let clock = FixedClock::at(0);
        let mut driver = Driver::new(&mut channel, &clock, config());
        assert_eq!(driver.poll().unwrap(), Poll::Pending);
        let reply = match driver.poll().unwrap() {
            Poll::Reply(settings) => settings,
            Poll::Pending => panic!("expected one reply"),
        };
        driver.finish().unwrap();

        let trace = driver.trace().to_vec();
        let debug = format!("{trace:?}");
        drop(driver);

        assert_eq!(
            (reply.compression_threshold, reply.client_throttle_threshold),
            (0x1234, 0x56)
        );
        assert_eq!(reply.client_throttle_scalar.to_bits(), 0xdead_beef);
        assert_eq!(
            trace,
            vec![
                TraceEvent::RequestSent {
                    packet_id: 193,
                    message_len: 6
                },
                TraceEvent::ReplyReceived {
                    packet_id: 143,
                    message_len: 12
                },
                TraceEvent::Closed,
            ]
        );
        // Neither the request's protocol version nor the reply's payload bytes appear.
        assert!(!debug.contains("2225"));
        assert!(!debug.contains("dead"));
        assert!(!debug.contains("0x34"));
    }
}
