//! Payloads of the two Bedrock **protocol 2225** packets exchanged before compression exists
//! on a connection.
//!
//! 1. [`RequestNetworkSettings`] — client to server, packet id 193.
//! 2. [`NetworkSettings`] — server to client, packet id 143.
//!
//! This module is schema-level and transport-agnostic on purpose. It encodes and decodes the
//! two payloads and nothing else: no packet header, no batch envelope, no compression tag, no
//! socket, no authentication. The transport that carries these payloads for protocol 2225 is
//! not established yet, and this module takes no position on it; a caller supplies the framing
//! and dispatches on [`PACKET_ID_REQUEST_NETWORK_SETTINGS`] or [`PACKET_ID_NETWORK_SETTINGS`]
//! before handing the remaining bytes here.
//!
//! It therefore cannot produce a login or authentication result, and it says nothing about any
//! live server.
//!
//! # Where the numbers come from
//!
//! Mojang publishes a schema per release. These payloads were read from the stable release
//! `v1.26.66` of `Mojang/bedrock-protocol-docs`, asset `metadata.zip`,
//! SHA-256 `039b33d9b5d4610517a054637be35d17edc13c3071eb4ddc8412925b81830c8d`:
//!
//! * `RequestNetworkSettingsPacket.json`, `RequestNetworkSettingsPacketPayload.json`
//! * `NetworkSettingsPacket.json`, `NetworkSettingsPacketPayload.json`
//! * `PacketCompressionAlgorithm.json`
//!
//! Two properties of that release are worth stating plainly:
//!
//! * Every file says `x-protocol-version: 2225` but `x-minecraft-version: "1.26.60-beta.0"`,
//!   while the release tag is `v1.26.66`. The pin used here is the pair (tag `v1.26.66`,
//!   protocol integer 2225), not the `x-minecraft-version` string.
//! * The packet id is read from each packet file's `$metaProperties["[cereal:packet"]` entry:
//!   **193** for `RequestNetworkSettings`, **143** for `NetworkSettings`. It is *not* the
//!   position of a name in `MinecraftPacketIds.json`. That enum lists 220 names, the release
//!   carries 239 cereal ids reaching 360, and the two disagree from enum index 121 onward
//!   (`ClientCacheBlobStatusPacket` is enum 121 but cereal 135). Sanity-checked against ids that
//!   have been stable for years: Login 1, PlayStatus 2, ServerToClientHandshake 3,
//!   ClientToServerHandshake 4, Disconnect 5, ResourcePacksInfo 6, Text 9, StartGame 11,
//!   LevelChunk 58, SetLocalPlayerAsInitialized 113 — all match their cereal ids.
//!
//! # Endianness
//!
//! `ClientNetworkVersion` is explicitly marked `"x-serialization-options": ["Big Endian"]`, so
//! it is a big-endian `int32`. The `NetworkSettings` fields carry no serialization option, so
//! they take the protocol's little-endian default — an inference from the convention that only
//! exceptions get marked, not a statement found in the payload file itself. Both are asserted
//! byte for byte in the tests below.
//!
//! # Field order inside `NetworkSettings`, and why it is flagged
//!
//! The schema orders the five fields by `x-ordinal-index`:
//!
//! | ordinal | field | wire type |
//! |---|---|---|
//! | 0 | Compression Threshold | `uint16` |
//! | 1 | CompressionAlgorithm | `uint16` |
//! | 2 | Client Throttle Enabled | `boolean` |
//! | 3 | Client Throttle Threshold | `uint8` |
//! | 4 | Client Throttle Scalar | `float` |
//!
//! That is the order this module uses, and the ordering is identical in the `v1.26.40`
//! (protocol 2168), `v1.26.60` and `v1.26.66` releases, so it is not a one-off slip.
//!
//! It is still worth flagging: some third-party notes instead put the `uint8` threshold and
//! `float` scalar before the `boolean`. Both layouts are ten bytes and agree byte for byte
//! whenever the throttle values are zero, which is why the disagreement has survived. Only a
//! capture containing a non-zero throttle value distinguishes them, and no such capture exists
//! here. The byte at ordinal 2 is decoded strictly — anything other than 0 or 1 is
//! [`Error::InvalidBool`] — so an implementation that disagrees with the vendor ordinals fails
//! loudly instead of quietly shifting three fields.
//!
//! # Example
//!
//! ```
//! use lithicraft::bedrock::settings;
//! let payload = settings::RequestNetworkSettings::for_pinned_protocol().to_payload();
//! assert_eq!(payload, vec![0x00, 0x00, 0x08, 0xb1]);
//!
//! let reply = vec![0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
//! let parsed = settings::NetworkSettings::from_payload(&reply).unwrap();
//! assert_eq!(parsed.compression_threshold, 1);
//! assert_eq!(parsed.compression_algorithm, settings::CompressionAlgorithm::Zlib);
//! ```

#![forbid(unsafe_code)]

use std::fmt;

/// Bedrock network protocol version these payloads are pinned to.
pub const PROTOCOL_VERSION: i32 = 2_225;

/// `NetworkSettings`, server to client. From `[cereal:packet]`, not an enum position.
pub const PACKET_ID_NETWORK_SETTINGS: u16 = 143;

/// `RequestNetworkSettings`, client to server. From `[cereal:packet]`, not an enum position.
pub const PACKET_ID_REQUEST_NETWORK_SETTINGS: u16 = 193;

/// `RequestNetworkSettings` payload length: one `int32`.
pub const REQUEST_NETWORK_SETTINGS_PAYLOAD_LEN: usize = 4;

/// `NetworkSettings` payload length: two `uint16`, one `boolean`, one `uint8`, one `float`.
pub const NETWORK_SETTINGS_PAYLOAD_LEN: usize = 10;

const CTX_REQUEST: &str = "request network settings payload";
const CTX_SETTINGS: &str = "network settings payload";

/// Everything these two decoders can refuse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The payload ended before a field did.
    Truncated {
        context: &'static str,
        needed: usize,
        available: usize,
    },
    /// Bytes left over after the last field of a fixed-length payload.
    TrailingBytes { context: &'static str, extra: usize },
    /// The version the peer named is not the one this build speaks.
    UnsupportedProtocolVersion { found: i32, expected: i32 },
    /// A compression algorithm value the pinned schema does not define.
    UnknownCompressionAlgorithm { value: u16 },
    /// A `boolean` whose byte was neither 0 nor 1.
    InvalidBool { value: u8 },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Truncated {
                context,
                needed,
                available,
            } => write!(
                f,
                "{context}: truncated, need {needed} byte(s) but only {available} available"
            ),
            Error::TrailingBytes { context, extra } => {
                write!(f, "{context}: {extra} byte(s) left over")
            }
            Error::UnsupportedProtocolVersion { found, expected } => write!(
                f,
                "peer protocol version {found} is not the pinned {expected}"
            ),
            Error::UnknownCompressionAlgorithm { value } => write!(
                f,
                "compression algorithm {value} is not 0 (ZLib), 1 (Snappy) or 65535 (None)"
            ),
            Error::InvalidBool { value } => {
                write!(f, "boolean byte {value} is neither 0 nor 1")
            }
        }
    }
}

impl std::error::Error for Error {}

/// Compression setting negotiated by [`NetworkSettings`].
///
/// The values are the `uint16` wire values from `PacketCompressionAlgorithm.json`. `None` is
/// **65535** for this protocol version; 2 is not a valid value and is refused. That matters in
/// practice: the older `v1.26.40` metadata carried no `x-enum-binary-value`, so an
/// implementation deriving values from enum positions would use 2 for `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompressionAlgorithm {
    Zlib,
    Snappy,
    None,
}

impl CompressionAlgorithm {
    pub const fn wire_value(self) -> u16 {
        match self {
            CompressionAlgorithm::Zlib => 0,
            CompressionAlgorithm::Snappy => 1,
            CompressionAlgorithm::None => 65_535,
        }
    }

    pub fn from_wire_value(value: u16) -> Result<Self, Error> {
        match value {
            0 => Ok(CompressionAlgorithm::Zlib),
            1 => Ok(CompressionAlgorithm::Snappy),
            65_535 => Ok(CompressionAlgorithm::None),
            other => Err(Error::UnknownCompressionAlgorithm { value: other }),
        }
    }
}

/// `RequestNetworkSettings` payload: the protocol version the peer speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestNetworkSettings {
    pub client_network_version: i32,
}

impl RequestNetworkSettings {
    pub const PACKET_ID: u16 = PACKET_ID_REQUEST_NETWORK_SETTINGS;
    pub const PAYLOAD_LEN: usize = REQUEST_NETWORK_SETTINGS_PAYLOAD_LEN;

    pub fn new(client_network_version: i32) -> Self {
        Self {
            client_network_version,
        }
    }

    /// The pinned request: protocol 2225, the only value the schema allows here.
    pub fn for_pinned_protocol() -> Self {
        Self::new(PROTOCOL_VERSION)
    }

    /// Write the payload: one big-endian `int32`.
    pub fn encode_payload(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.client_network_version.to_be_bytes());
    }

    pub fn to_payload(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::PAYLOAD_LEN);
        self.encode_payload(&mut out);
        out
    }

    /// Read a payload, requiring exactly four bytes.
    pub fn from_payload(payload: &[u8]) -> Result<Self, Error> {
        let mut reader = PayloadReader::new(payload, CTX_REQUEST);
        let client_network_version = reader.i32_be()?;
        reader.finish()?;
        Ok(Self {
            client_network_version,
        })
    }

    /// Refuse a peer on any other protocol version, before login starts.
    pub fn verify_protocol(&self, expected: i32) -> Result<(), Error> {
        if self.client_network_version != expected {
            return Err(Error::UnsupportedProtocolVersion {
                found: self.client_network_version,
                expected,
            });
        }
        Ok(())
    }
}

/// `NetworkSettings` payload: compression and throttle tunables.
///
/// Field order on the wire is the schema's ordinal order, which is also the field order of this
/// struct: threshold, algorithm, enabled, throttle threshold, scalar. See the module note on
/// why that ordering is flagged rather than merely asserted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NetworkSettings {
    /// Smallest payload, in bytes, that gets compressed. 0 disables compression, 1 compresses
    /// everything.
    pub compression_threshold: u16,
    pub compression_algorithm: CompressionAlgorithm,
    /// Whether the client should throttle. Decoded strictly: 0 or 1 only.
    pub client_throttle_enabled: bool,
    pub client_throttle_threshold: u8,
    /// 32-bit float, carried bit for bit.
    pub client_throttle_scalar: f32,
}

impl NetworkSettings {
    pub const PACKET_ID: u16 = PACKET_ID_NETWORK_SETTINGS;
    pub const PAYLOAD_LEN: usize = NETWORK_SETTINGS_PAYLOAD_LEN;

    /// Write the payload in schema ordinal order, little-endian.
    pub fn encode_payload(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.compression_threshold.to_le_bytes());
        out.extend_from_slice(&self.compression_algorithm.wire_value().to_le_bytes());
        out.push(u8::from(self.client_throttle_enabled));
        out.push(self.client_throttle_threshold);
        out.extend_from_slice(&self.client_throttle_scalar.to_bits().to_le_bytes());
    }

    pub fn to_payload(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::PAYLOAD_LEN);
        self.encode_payload(&mut out);
        out
    }

    /// Read a payload, requiring exactly ten bytes.
    pub fn from_payload(payload: &[u8]) -> Result<Self, Error> {
        let mut reader = PayloadReader::new(payload, CTX_SETTINGS);
        let compression_threshold = reader.u16_le()?;
        let compression_algorithm = CompressionAlgorithm::from_wire_value(reader.u16_le()?)?;
        let client_throttle_enabled = reader.bool()?;
        let client_throttle_threshold = reader.u8()?;
        let client_throttle_scalar = reader.f32_le()?;
        reader.finish()?;
        Ok(Self {
            compression_threshold,
            compression_algorithm,
            client_throttle_enabled,
            client_throttle_threshold,
            client_throttle_scalar,
        })
    }
}

/// Bounds-checked reader over a fixed-length payload.
struct PayloadReader<'a> {
    input: &'a [u8],
    position: usize,
    context: &'static str,
}

impl<'a> PayloadReader<'a> {
    fn new(input: &'a [u8], context: &'static str) -> Self {
        Self {
            input,
            position: 0,
            context,
        }
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], Error> {
        let end = self.position.saturating_add(count);
        if end > self.input.len() {
            return Err(Error::Truncated {
                context: self.context,
                needed: end,
                available: self.input.len(),
            });
        }
        let slice = &self.input[self.position..end];
        self.position = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    fn bool(&mut self) -> Result<bool, Error> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(Error::InvalidBool { value: other }),
        }
    }

    fn u16_le(&mut self) -> Result<u16, Error> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn i32_be(&mut self) -> Result<i32, Error> {
        let bytes = self.take(4)?;
        Ok(i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn f32_le(&mut self) -> Result<f32, Error> {
        let bytes = self.take(4)?;
        Ok(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn finish(&self) -> Result<(), Error> {
        let extra = self.input.len() - self.position;
        if extra != 0 {
            return Err(Error::TrailingBytes {
                context: self.context,
                extra,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ids, the version and the algorithm values this module is pinned to. Changing the
    /// pin means changing these deliberately, with new byte expectations.
    #[test]
    fn pinned_constants_match_schema_v1_26_66() {
        assert_eq!(PROTOCOL_VERSION, 2225);
        assert_eq!(PACKET_ID_REQUEST_NETWORK_SETTINGS, 193);
        assert_eq!(PACKET_ID_NETWORK_SETTINGS, 143);
        assert_eq!(RequestNetworkSettings::PACKET_ID, 193);
        assert_eq!(NetworkSettings::PACKET_ID, 143);
        assert_eq!(CompressionAlgorithm::Zlib.wire_value(), 0);
        assert_eq!(CompressionAlgorithm::Snappy.wire_value(), 1);
        assert_eq!(CompressionAlgorithm::None.wire_value(), 65535);
        assert_eq!(RequestNetworkSettings::PAYLOAD_LEN, 4);
        assert_eq!(NetworkSettings::PAYLOAD_LEN, 10);
    }

    #[test]
    fn request_payload_exact_bytes() {
        // 2225 = 0x000008b1, big endian, four bytes, no header of any kind.
        let request = RequestNetworkSettings::for_pinned_protocol();
        assert_eq!(request.to_payload(), vec![0x00, 0x00, 0x08, 0xb1]);
        assert_eq!(request.to_payload().len(), 4);
        assert_eq!(
            RequestNetworkSettings::from_payload(&[0x00, 0x00, 0x08, 0xb1]).unwrap(),
            request
        );
    }

    #[test]
    fn request_payload_is_big_endian() {
        // 1 = 0x00000001 big endian; little endian would be 01 00 00 00.
        assert_eq!(
            RequestNetworkSettings::new(1).to_payload(),
            vec![0x00, 0x00, 0x00, 0x01]
        );
        // -1 is all ones either way, but pins sign handling.
        assert_eq!(
            RequestNetworkSettings::new(-1).to_payload(),
            vec![0xff, 0xff, 0xff, 0xff]
        );
        assert_eq!(
            RequestNetworkSettings::from_payload(&[0xff, 0xff, 0xff, 0xff])
                .unwrap()
                .client_network_version,
            -1
        );
    }

    #[test]
    fn request_payload_protocol_check() {
        // 2224 = 0x000008b0 must be refused before any login step.
        let decoded = RequestNetworkSettings::from_payload(&[0x00, 0x00, 0x08, 0xb0]).unwrap();
        assert_eq!(decoded.client_network_version, 2224);
        assert_eq!(
            decoded.verify_protocol(PROTOCOL_VERSION),
            Err(Error::UnsupportedProtocolVersion {
                found: 2224,
                expected: 2225
            })
        );
        assert!(
            RequestNetworkSettings::for_pinned_protocol()
                .verify_protocol(PROTOCOL_VERSION)
                .is_ok()
        );
    }

    #[test]
    fn request_payload_truncation_and_extra_bytes_rejected() {
        for cut in 0..4 {
            assert_eq!(
                RequestNetworkSettings::from_payload(&[0x00, 0x00, 0x08, 0xb1][..cut]),
                Err(Error::Truncated {
                    context: CTX_REQUEST,
                    needed: 4,
                    available: cut
                }),
                "prefix of {cut} byte(s)"
            );
        }
        assert_eq!(
            RequestNetworkSettings::from_payload(&[0x00, 0x00, 0x08, 0xb1, 0x00]),
            Err(Error::TrailingBytes {
                context: CTX_REQUEST,
                extra: 1
            })
        );
    }

    /// Field values chosen so the bytes can be reasoned about by hand. They are not observed
    /// server output, and no claim is made that a real server sends them.
    fn threshold_one_zlib() -> NetworkSettings {
        NetworkSettings {
            compression_threshold: 1,
            compression_algorithm: CompressionAlgorithm::Zlib,
            client_throttle_enabled: false,
            client_throttle_threshold: 0,
            client_throttle_scalar: 0.0,
        }
    }

    #[test]
    fn network_settings_payload_exact_bytes_zero_throttle() {
        // ordinal 0: threshold 1 -> 01 00
        // ordinal 1: ZLib 0    -> 00 00
        // ordinal 2: enabled false -> 00
        // ordinal 3: throttle threshold 0 -> 00
        // ordinal 4: scalar 0.0 -> 00 00 00 00
        let expected = vec![0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(threshold_one_zlib().to_payload(), expected);
        assert_eq!(threshold_one_zlib().to_payload().len(), 10);
        assert_eq!(
            NetworkSettings::from_payload(&expected).unwrap(),
            threshold_one_zlib()
        );
    }

    #[test]
    fn network_settings_payload_exact_bytes_non_zero_fields() {
        // threshold 256 -> 00 01; Snappy 1 -> 01 00; enabled true -> 01;
        // throttle threshold 255 -> ff; scalar 0.5 = 0x3f000000 -> 00 00 00 3f.
        let settings = NetworkSettings {
            compression_threshold: 256,
            compression_algorithm: CompressionAlgorithm::Snappy,
            client_throttle_enabled: true,
            client_throttle_threshold: 0xff,
            client_throttle_scalar: 0.5,
        };
        let expected = vec![0x00, 0x01, 0x01, 0x00, 0x01, 0xff, 0x00, 0x00, 0x00, 0x3f];
        assert_eq!(settings.to_payload(), expected);
        assert_eq!(NetworkSettings::from_payload(&expected).unwrap(), settings);
    }

    #[test]
    fn network_settings_none_algorithm_is_65535() {
        // None = 0xffff -> ff ff little endian.
        let settings = NetworkSettings {
            compression_algorithm: CompressionAlgorithm::None,
            ..threshold_one_zlib()
        };
        assert_eq!(
            settings.to_payload(),
            vec![0x01, 0x00, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
        );

        // 2 is what an enum-position reading of the older metadata would produce. It is not
        // None for 2225 and must be refused rather than mapped onto it.
        assert_eq!(
            NetworkSettings::from_payload(&[
                0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00
            ]),
            Err(Error::UnknownCompressionAlgorithm { value: 2 })
        );
    }

    #[test]
    fn network_settings_rejects_unknown_algorithms() {
        for value in [2u16, 3, 0x00ff, 0xfffe] {
            let mut payload = threshold_one_zlib().to_payload();
            payload[2..4].copy_from_slice(&value.to_le_bytes());
            assert_eq!(
                NetworkSettings::from_payload(&payload),
                Err(Error::UnknownCompressionAlgorithm { value }),
                "algorithm {value}"
            );
        }
    }

    #[test]
    fn network_settings_rejects_bad_bool_byte() {
        // Ordinal 2 must be 0 or 1. A throttle-threshold-first layout would put a non-zero
        // byte here, so this is the field that fails closed if the ordering is wrong.
        for value in [2u8, 0x7f, 0xff] {
            let mut payload = threshold_one_zlib().to_payload();
            payload[4] = value;
            assert_eq!(
                NetworkSettings::from_payload(&payload),
                Err(Error::InvalidBool { value }),
                "boolean byte {value}"
            );
        }
    }

    #[test]
    fn network_settings_truncation_and_extra_bytes_rejected() {
        let payload = threshold_one_zlib().to_payload();
        for cut in 0..payload.len() {
            assert!(
                NetworkSettings::from_payload(&payload[..cut]).is_err(),
                "prefix of {cut} byte(s) must not decode"
            );
        }
        // One byte short: the missing scalar byte.
        assert_eq!(
            NetworkSettings::from_payload(&payload[..9]),
            Err(Error::Truncated {
                context: CTX_SETTINGS,
                needed: 10,
                available: 9
            })
        );
        // One byte long: trailing data is an error, never ignored.
        let mut longer = payload.clone();
        longer.push(0x00);
        assert_eq!(
            NetworkSettings::from_payload(&longer),
            Err(Error::TrailingBytes {
                context: CTX_SETTINGS,
                extra: 1
            })
        );
    }

    #[test]
    fn network_settings_scalar_is_bit_preserving() {
        // 1.0 = 0x3f800000 -> 00 00 80 3f; -0.0 = 0x80000000 -> 00 00 00 80.
        let cases: &[(f32, [u8; 4])] = &[
            (1.0, [0x00, 0x00, 0x80, 0x3f]),
            (-0.0, [0x00, 0x00, 0x00, 0x80]),
            (-0.5, [0x00, 0x00, 0x00, 0xbf]),
        ];
        for (value, expected) in cases {
            let settings = NetworkSettings {
                client_throttle_scalar: *value,
                ..threshold_one_zlib()
            };
            let payload = settings.to_payload();
            assert_eq!(&payload[6..10], expected, "scalar {value}");
            let decoded = NetworkSettings::from_payload(&payload).unwrap();
            assert_eq!(
                decoded.client_throttle_scalar.to_bits(),
                value.to_bits(),
                "bits of {value} survive"
            );
        }
    }

    #[test]
    fn payload_round_trip_is_a_regression_check_only() {
        // Encoding then decoding with the same code proves nothing about a peer; it only catches
        // an asymmetric edit. The exact-byte tests above are the ones that pin the wire form.
        let settings = NetworkSettings {
            compression_threshold: 65_535,
            compression_algorithm: CompressionAlgorithm::Snappy,
            client_throttle_enabled: true,
            client_throttle_threshold: 7,
            client_throttle_scalar: -12.25,
        };
        assert_eq!(
            NetworkSettings::from_payload(&settings.to_payload()).unwrap(),
            settings
        );
        let request = RequestNetworkSettings::new(-2_147_483_648);
        assert_eq!(
            RequestNetworkSettings::from_payload(&request.to_payload()).unwrap(),
            request
        );
    }

    #[test]
    fn arbitrary_input_never_panics() {
        // Deterministic LCG, so the corpus is reproducible without a dev dependency.
        let mut state: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as u32
        };
        for _ in 0..2_000 {
            let length = (next() % 16) as usize;
            let mut buffer = Vec::with_capacity(length);
            for _ in 0..length {
                buffer.push((next() & 0xff) as u8);
            }
            let _ = RequestNetworkSettings::from_payload(&buffer);
            let _ = NetworkSettings::from_payload(&buffer);
        }
    }
}
