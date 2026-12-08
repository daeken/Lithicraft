//! Payload of the Bedrock **protocol 2225** `ClientCacheStatus` packet, cereal id 129.
//!
//! [`ClientCacheStatus`] is the packet's single required field, `Is cache supported?`: one
//! `boolean` byte. The client sends this packet once at login to say whether it supports the
//! client blob cache protocol. This module decodes and encodes that one payload and nothing
//! else. It has no packet header, batch envelope, compression tag, socket, authentication,
//! login state machine or cache transaction, and it makes no claim about any live server. A
//! caller supplies the framing, dispatches on [`PACKET_ID_CLIENT_CACHE_STATUS`], and hands the
//! remaining bytes here.
//!
//! # Where the numbers come from
//!
//! Read from Mojang's release tag `v1.26.66` of `Mojang/bedrock-protocol-docs`, asset
//! `metadata.zip`, SHA-256 `039b33d9b5d4610517a054637be35d17edc13c3071eb4ddc8412925b81830c8d`:
//!
//! * `ClientCacheStatusPacket.json` — `[cereal:packet]` is **129**; the description reads
//!   "It is sent by the Client once, at login, to communicate if it supports the cache or not."
//! * `ClientCacheStatusPacketPayload.json` — one required field `Is cache supported?`,
//!   `x-ordinal-index` 0, `x-underlying-type` `boolean`, and no `x-serialization-options`.
//!
//! The same release's generated reference renders packet 129's field as
//! `Is cache supported? boolean · 1 byte`
//! (<https://mojang.github.io/bedrock-protocol-docs/1.26.66/packets/client-cache-status-packet/>),
//! and the 1.26.66 primitives page defines that wire type as "1 byte" and "Written as one
//! byte: 0 for false and 1 for true. Readers accept any nonzero byte as true."
//! (<https://mojang.github.io/bedrock-protocol-docs/1.26.66/primitives/>).
//!
//! Two release quirks, the same ones the settings and play-status codecs record: every schema
//! file says `x-protocol-version: 2225` with `x-minecraft-version: "1.26.60-beta.0"`, while the
//! release tag is `v1.26.66`. The pin used here is the pair (tag `v1.26.66`, protocol integer
//! 2225). The packet id is read from `[cereal:packet]`, not from the position of a name in
//! `MinecraftPacketIds.json`.
//!
//! # Canonical byte only
//!
//! Mojang's primitives page says readers accept any nonzero byte as true. This decoder instead
//! accepts exactly the two bytes the schema's writer emits, `0x00` and `0x01`, and refuses
//! every other value as [`Error::NonCanonicalBool`] while reporting the exact byte. A payload
//! that is not exactly one byte long is [`Error::Truncated`] or [`Error::TrailingBytes`]. The
//! stricter rule is a deliberate diagnostic choice: an unexpected byte here means the caller's
//! framing is wrong, and refusing it loudly is cheaper than quietly treating `0x02` as true.
//! It is not a claim that a stock peer sends only canonical bytes.
//!
//! # Example
//!
//! ```
//! use lithicraft::bedrock::client_cache_status::ClientCacheStatus;
//! assert_eq!(ClientCacheStatus::new(true).to_payload(), vec![0x01]);
//! assert_eq!(ClientCacheStatus::new(false).to_payload(), vec![0x00]);
//!
//! let parsed = ClientCacheStatus::from_payload(&[0x01]).unwrap();
//! assert!(parsed.cache_supported);
//! assert!(!ClientCacheStatus::from_payload(&[0x00]).unwrap().cache_supported);
//!
//! // A non-canonical byte is refused, not read as true.
//! assert!(ClientCacheStatus::from_payload(&[0x02]).is_err());
//! ```

#![forbid(unsafe_code)]

use std::fmt;

/// `ClientCacheStatus`, client to server. From `[cereal:packet]`, not an enum position.
pub const PACKET_ID_CLIENT_CACHE_STATUS: u16 = 129;

/// `ClientCacheStatus` payload length: one `boolean` byte.
pub const CLIENT_CACHE_STATUS_PAYLOAD_LEN: usize = 1;

const CTX: &str = "client cache status payload";

/// Everything this payload decoder can refuse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The payload ended before the one boolean byte did.
    Truncated { needed: usize, available: usize },
    /// Bytes left over after the single fixed-width field.
    TrailingBytes { extra: usize },
    /// A boolean byte other than the canonical `0x00` or `0x01`.
    NonCanonicalBool { value: u8 },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Truncated { needed, available } => write!(
                f,
                "{CTX}: truncated, need {needed} byte(s) but only {available} available"
            ),
            Error::TrailingBytes { extra } => write!(f, "{CTX}: {extra} byte(s) left over"),
            Error::NonCanonicalBool { value } => {
                write!(f, "{CTX}: boolean byte {value} is neither 0 nor 1")
            }
        }
    }
}

impl std::error::Error for Error {}

/// The `ClientCacheStatus` payload: whether the client supports the blob cache.
///
/// The schema's field is `Is cache supported?`; [`cache_supported`](Self::cache_supported)
/// holds that boolean.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClientCacheStatus {
    /// The `Is cache supported?` field.
    pub cache_supported: bool,
}

impl ClientCacheStatus {
    pub const PAYLOAD_LEN: usize = CLIENT_CACHE_STATUS_PAYLOAD_LEN;

    pub const fn new(cache_supported: bool) -> Self {
        Self { cache_supported }
    }

    /// The byte the schema's writer emits: `0x01` for true, `0x00` for false.
    pub const fn wire_byte(self) -> u8 {
        if self.cache_supported { 0x01 } else { 0x00 }
    }

    /// Write the payload: one boolean byte.
    pub fn encode_payload(self, out: &mut Vec<u8>) {
        out.push(self.wire_byte());
    }

    pub fn to_payload(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::PAYLOAD_LEN);
        self.encode_payload(&mut out);
        out
    }

    /// Read a payload, requiring exactly one byte that is `0x00` or `0x01`.
    pub fn from_payload(payload: &[u8]) -> Result<Self, Error> {
        if payload.is_empty() {
            return Err(Error::Truncated {
                needed: Self::PAYLOAD_LEN,
                available: 0,
            });
        }
        if payload.len() > Self::PAYLOAD_LEN {
            return Err(Error::TrailingBytes {
                extra: payload.len() - Self::PAYLOAD_LEN,
            });
        }
        match payload[0] {
            0x00 => Ok(Self::new(false)),
            0x01 => Ok(Self::new(true)),
            value => Err(Error::NonCanonicalBool { value }),
        }
    }
}

impl fmt::Display for ClientCacheStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.cache_supported {
            "cache supported"
        } else {
            "cache not supported"
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_id_and_length_are_pinned() {
        assert_eq!(PACKET_ID_CLIENT_CACHE_STATUS, 129);
        assert_eq!(CLIENT_CACHE_STATUS_PAYLOAD_LEN, 1);
        assert_eq!(ClientCacheStatus::PAYLOAD_LEN, 1);
    }

    #[test]
    fn payload_is_one_canonical_boolean_byte() {
        assert_eq!(ClientCacheStatus::new(false).to_payload(), vec![0x00]);
        assert_eq!(ClientCacheStatus::new(true).to_payload(), vec![0x01]);
        assert_eq!(ClientCacheStatus::new(false).wire_byte(), 0x00);
        assert_eq!(ClientCacheStatus::new(true).wire_byte(), 0x01);
    }

    #[test]
    fn both_values_round_trip() {
        for supported in [false, true] {
            let status = ClientCacheStatus::new(supported);
            let payload = status.to_payload();
            assert_eq!(payload.len(), CLIENT_CACHE_STATUS_PAYLOAD_LEN);
            assert_eq!(ClientCacheStatus::from_payload(&payload), Ok(status));
            assert_eq!(status.cache_supported, supported);
        }
    }

    #[test]
    fn payload_length_must_be_exactly_one() {
        assert_eq!(
            ClientCacheStatus::from_payload(&[]),
            Err(Error::Truncated {
                needed: CLIENT_CACHE_STATUS_PAYLOAD_LEN,
                available: 0,
            })
        );
        for extra in 1..=4 {
            let mut payload = vec![0x00];
            payload.extend(std::iter::repeat_n(0x00, extra));
            assert_eq!(
                ClientCacheStatus::from_payload(&payload),
                Err(Error::TrailingBytes { extra })
            );
        }
    }

    #[test]
    fn non_canonical_bytes_are_refused_with_the_exact_value() {
        for value in [0x02, 0x03, 0x7f, 0x80, 0xff] {
            assert_eq!(
                ClientCacheStatus::from_payload(&[value]),
                Err(Error::NonCanonicalBool { value })
            );
        }
    }

    #[test]
    fn encode_appends_without_clearing_the_buffer() {
        let mut out = vec![0xAA];
        ClientCacheStatus::new(true).encode_payload(&mut out);
        assert_eq!(out, vec![0xAA, 0x01]);

        ClientCacheStatus::new(false).encode_payload(&mut out);
        assert_eq!(out, vec![0xAA, 0x01, 0x00]);
    }

    #[test]
    fn display_names_the_state_plainly() {
        assert_eq!(ClientCacheStatus::new(true).to_string(), "cache supported");
        assert_eq!(
            ClientCacheStatus::new(false).to_string(),
            "cache not supported"
        );
    }

    #[test]
    fn errors_read_plainly() {
        assert_eq!(
            Error::NonCanonicalBool { value: 0x02 }.to_string(),
            "client cache status payload: boolean byte 2 is neither 0 nor 1"
        );
        assert_eq!(
            Error::Truncated {
                needed: 1,
                available: 0
            }
            .to_string(),
            "client cache status payload: truncated, need 1 byte(s) but only 0 available"
        );
        assert_eq!(
            Error::TrailingBytes { extra: 2 }.to_string(),
            "client cache status payload: 2 byte(s) left over"
        );
    }
}
