//! Payload of the Bedrock **protocol 2225** `PlayStatus` packet, cereal id 2.
//!
//! [`PlayStatus`] is the packet's single `Status` field: a big-endian `int32` whose value names
//! one of ten enum members. The server sends it after login to say whether admission succeeded
//! (`LoginSuccess`), that the player should spawn (`PlayerSpawn`), or why it failed. This module
//! decodes and encodes that one payload and nothing else. It has no packet header, batch
//! envelope, compression tag, socket, authentication or login exchange, and it makes no claim
//! about any live server. A caller supplies the framing, dispatches on
//! [`PACKET_ID_PLAY_STATUS`], and hands the remaining bytes here.
//!
//! # Where the numbers come from
//!
//! Read from Mojang's release tag `v1.26.66` of `Mojang/bedrock-protocol-docs`, asset
//! `metadata.zip`, SHA-256 `039b33d9b5d4610517a054637be35d17edc13c3071eb4ddc8412925b81830c8d`:
//!
//! * `PlayStatusPacket.json` — `[cereal:packet]` is **2**.
//! * `PlayStatusPacketPayload.json` — one required field `Status`, `x-ordinal-index` 0,
//!   `x-underlying-type` `int32`, `x-serialization-options` `["Big Endian", "Enum-as-Value"]`.
//! * `PlayStatus.json` — ten names with explicit `x-enum-binary-value` **0 through 9**.
//!
//! Two release quirks, the same ones the settings codec records: every file says
//! `x-protocol-version: 2225` with `x-minecraft-version: "1.26.60-beta.0"`, while the release tag
//! is `v1.26.66`. The pin used here is the pair (tag `v1.26.66`, protocol integer 2225). The
//! packet id is read from `[cereal:packet]`, not from the position of a name in
//! `MinecraftPacketIds.json`; for this packet both happen to be 2.
//!
//! # Enum values
//!
//! The `v1.26.66` schema lists the binary values explicitly, and they are exactly the enum
//! ordinals 0–9, so the old ordinal-derived reading gives the same answer here — unlike
//! `PacketCompressionAlgorithm`, where it would not. The `v1.26.40` (protocol 2168) metadata has
//! no `x-enum-binary-value` for `PlayStatus` but the same ten names in the same order. Values
//! outside 0–9 are refused as [`Error::UnknownStatus`] rather than guessed or clamped; that is
//! the point of a strict decoder for diagnostics.
//!
//! # Example
//!
//! ```
//! use lithicraft::bedrock::play_status::PlayStatus;
//! assert_eq!(PlayStatus::LoginSuccess.to_payload(), vec![0x00, 0x00, 0x00, 0x00]);
//! assert_eq!(PlayStatus::LoginFailedClientOld.to_payload(), vec![0x00, 0x00, 0x00, 0x01]);
//!
//! let parsed = PlayStatus::from_payload(&[0x00, 0x00, 0x00, 0x03]).unwrap();
//! assert_eq!(parsed, PlayStatus::PlayerSpawn);
//! assert_eq!(parsed.name(), "PlayerSpawn");
//! ```

#![forbid(unsafe_code)]

use std::fmt;

/// `PlayStatus`, server to client. From `[cereal:packet]`, not an enum position.
pub const PACKET_ID_PLAY_STATUS: u16 = 2;

/// `PlayStatus` payload length: one `int32`.
pub const PLAY_STATUS_PAYLOAD_LEN: usize = 4;

const CTX: &str = "play status payload";

/// Everything this payload decoder can refuse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The payload ended before the four-byte status did.
    Truncated { needed: usize, available: usize },
    /// Bytes left over after the single fixed-width field.
    TrailingBytes { extra: usize },
    /// A status value the pinned schema does not define (outside 0–9).
    UnknownStatus { value: i32 },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Truncated { needed, available } => write!(
                f,
                "{CTX}: truncated, need {needed} byte(s) but only {available} available"
            ),
            Error::TrailingBytes { extra } => write!(f, "{CTX}: {extra} byte(s) left over"),
            Error::UnknownStatus { value } => {
                write!(f, "{CTX}: status value {value} is not one of 0..=9")
            }
        }
    }
}

impl std::error::Error for Error {}

/// The `Status` field of a `PlayStatus` packet.
///
/// Variant names are the schema's enum names with underscores removed; [`name`](Self::name)
/// returns the exact schema spelling. Wire values are 0–9, in schema order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlayStatus {
    /// 0: login succeeded, the connection continues to start-game.
    LoginSuccess,
    /// 1: the client is older than the server.
    LoginFailedClientOld,
    /// 2: the server is older than the client.
    LoginFailedServerOld,
    /// 3: the client should spawn.
    PlayerSpawn,
    /// 4: the player's tenant is not allowed.
    LoginFailedInvalidTenant,
    /// 5: an education-edition client tried a vanilla server.
    LoginFailedEditionMismatchEduToVanilla,
    /// 6: a vanilla client tried an education-edition server.
    LoginFailedEditionMismatchVanillaToEdu,
    /// 7: a sub-client was refused because the server is full.
    LoginFailedServerFullSubClient,
    /// 8: an editor client tried a vanilla server.
    LoginFailedEditorMismatchEditorToVanilla,
    /// 9: a vanilla client tried an editor server.
    LoginFailedEditorMismatchVanillaToEditor,
}

impl PlayStatus {
    pub const PAYLOAD_LEN: usize = PLAY_STATUS_PAYLOAD_LEN;

    /// The ten defined values, in wire order.
    pub const ALL: [Self; 10] = [
        Self::LoginSuccess,
        Self::LoginFailedClientOld,
        Self::LoginFailedServerOld,
        Self::PlayerSpawn,
        Self::LoginFailedInvalidTenant,
        Self::LoginFailedEditionMismatchEduToVanilla,
        Self::LoginFailedEditionMismatchVanillaToEdu,
        Self::LoginFailedServerFullSubClient,
        Self::LoginFailedEditorMismatchEditorToVanilla,
        Self::LoginFailedEditorMismatchVanillaToEditor,
    ];

    /// The `int32` the schema assigns to this value.
    pub const fn wire_value(self) -> i32 {
        match self {
            Self::LoginSuccess => 0,
            Self::LoginFailedClientOld => 1,
            Self::LoginFailedServerOld => 2,
            Self::PlayerSpawn => 3,
            Self::LoginFailedInvalidTenant => 4,
            Self::LoginFailedEditionMismatchEduToVanilla => 5,
            Self::LoginFailedEditionMismatchVanillaToEdu => 6,
            Self::LoginFailedServerFullSubClient => 7,
            Self::LoginFailedEditorMismatchEditorToVanilla => 8,
            Self::LoginFailedEditorMismatchVanillaToEditor => 9,
        }
    }

    /// The schema's exact enum spelling, for diagnostics.
    pub const fn name(self) -> &'static str {
        match self {
            Self::LoginSuccess => "LoginSuccess",
            Self::LoginFailedClientOld => "LoginFailed_ClientOld",
            Self::LoginFailedServerOld => "LoginFailed_ServerOld",
            Self::PlayerSpawn => "PlayerSpawn",
            Self::LoginFailedInvalidTenant => "LoginFailed_InvalidTenant",
            Self::LoginFailedEditionMismatchEduToVanilla => {
                "LoginFailed_EditionMismatchEduToVanilla"
            }
            Self::LoginFailedEditionMismatchVanillaToEdu => {
                "LoginFailed_EditionMismatchVanillaToEdu"
            }
            Self::LoginFailedServerFullSubClient => "LoginFailed_ServerFullSubClient",
            Self::LoginFailedEditorMismatchEditorToVanilla => {
                "LoginFailed_EditorMismatchEditorToVanilla"
            }
            Self::LoginFailedEditorMismatchVanillaToEditor => {
                "LoginFailed_EditorMismatchVanillaToEditor"
            }
        }
    }

    /// Map a wire value, refusing anything outside 0–9.
    pub const fn from_wire_value(value: i32) -> Result<Self, Error> {
        match value {
            0 => Ok(Self::LoginSuccess),
            1 => Ok(Self::LoginFailedClientOld),
            2 => Ok(Self::LoginFailedServerOld),
            3 => Ok(Self::PlayerSpawn),
            4 => Ok(Self::LoginFailedInvalidTenant),
            5 => Ok(Self::LoginFailedEditionMismatchEduToVanilla),
            6 => Ok(Self::LoginFailedEditionMismatchVanillaToEdu),
            7 => Ok(Self::LoginFailedServerFullSubClient),
            8 => Ok(Self::LoginFailedEditorMismatchEditorToVanilla),
            9 => Ok(Self::LoginFailedEditorMismatchVanillaToEditor),
            other => Err(Error::UnknownStatus { value: other }),
        }
    }

    /// Write the payload: one big-endian `int32`.
    pub fn encode_payload(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.wire_value().to_be_bytes());
    }

    pub fn to_payload(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::PAYLOAD_LEN);
        self.encode_payload(&mut out);
        out
    }

    /// Read a payload, requiring exactly four big-endian bytes defining a known status.
    pub fn from_payload(payload: &[u8]) -> Result<Self, Error> {
        if payload.len() < Self::PAYLOAD_LEN {
            return Err(Error::Truncated {
                needed: Self::PAYLOAD_LEN,
                available: payload.len(),
            });
        }
        if payload.len() > Self::PAYLOAD_LEN {
            return Err(Error::TrailingBytes {
                extra: payload.len() - Self::PAYLOAD_LEN,
            });
        }
        let value = i32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
        Self::from_wire_value(value)
    }
}

impl fmt::Display for PlayStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_id_and_length_are_pinned() {
        assert_eq!(PACKET_ID_PLAY_STATUS, 2);
        assert_eq!(PLAY_STATUS_PAYLOAD_LEN, 4);
        assert_eq!(PlayStatus::PAYLOAD_LEN, 4);
    }

    #[test]
    fn wire_values_are_zero_through_nine_in_schema_order() {
        for (expected, status) in PlayStatus::ALL.iter().copied().enumerate() {
            assert_eq!(status.wire_value(), expected as i32);
            assert_eq!(PlayStatus::from_wire_value(expected as i32), Ok(status));
        }
    }

    #[test]
    fn names_match_the_schema_spelling() {
        let expected = [
            "LoginSuccess",
            "LoginFailed_ClientOld",
            "LoginFailed_ServerOld",
            "PlayerSpawn",
            "LoginFailed_InvalidTenant",
            "LoginFailed_EditionMismatchEduToVanilla",
            "LoginFailed_EditionMismatchVanillaToEdu",
            "LoginFailed_ServerFullSubClient",
            "LoginFailed_EditorMismatchEditorToVanilla",
            "LoginFailed_EditorMismatchVanillaToEditor",
        ];
        for (name, status) in expected.iter().zip(PlayStatus::ALL) {
            assert_eq!(status.name(), *name);
            assert_eq!(status.to_string(), *name);
        }
    }

    #[test]
    fn payload_is_big_endian_int32() {
        assert_eq!(
            PlayStatus::LoginSuccess.to_payload(),
            vec![0x00, 0x00, 0x00, 0x00]
        );
        assert_eq!(
            PlayStatus::LoginFailedClientOld.to_payload(),
            vec![0x00, 0x00, 0x00, 0x01]
        );
        assert_eq!(
            PlayStatus::PlayerSpawn.to_payload(),
            vec![0x00, 0x00, 0x00, 0x03]
        );
        // The little-endian reading of this payload would be 0x0100_0000, not 1.
        assert_eq!(
            PlayStatus::from_payload(&[0x00, 0x00, 0x00, 0x01]),
            Ok(PlayStatus::LoginFailedClientOld)
        );
    }

    #[test]
    fn every_defined_value_round_trips() {
        for status in PlayStatus::ALL {
            let payload = status.to_payload();
            assert_eq!(payload.len(), PLAY_STATUS_PAYLOAD_LEN);
            assert_eq!(PlayStatus::from_payload(&payload), Ok(status));
        }
    }

    #[test]
    fn payload_length_must_be_exactly_four() {
        for len in 0..PLAY_STATUS_PAYLOAD_LEN {
            let payload = vec![0u8; len];
            assert_eq!(
                PlayStatus::from_payload(&payload),
                Err(Error::Truncated {
                    needed: PLAY_STATUS_PAYLOAD_LEN,
                    available: len,
                })
            );
        }
        for extra in 1..=4 {
            let payload = vec![0u8; PLAY_STATUS_PAYLOAD_LEN + extra];
            assert_eq!(
                PlayStatus::from_payload(&payload),
                Err(Error::TrailingBytes { extra })
            );
        }
    }

    #[test]
    fn unknown_status_values_are_refused_with_the_exact_value() {
        for value in [10, 11, 255, 256, -1, i32::MIN, i32::MAX] {
            let payload = value.to_be_bytes();
            assert_eq!(
                PlayStatus::from_payload(&payload),
                Err(Error::UnknownStatus { value })
            );
            assert_eq!(
                PlayStatus::from_wire_value(value),
                Err(Error::UnknownStatus { value })
            );
        }
    }

    #[test]
    fn encode_appends_without_clearing_the_buffer() {
        let mut out = vec![0xAA];
        PlayStatus::PlayerSpawn.encode_payload(&mut out);
        assert_eq!(out, vec![0xAA, 0x00, 0x00, 0x00, 0x03]);
    }

    #[test]
    fn errors_read_plainly() {
        assert_eq!(
            Error::UnknownStatus { value: 10 }.to_string(),
            "play status payload: status value 10 is not one of 0..=9"
        );
        assert_eq!(
            Error::Truncated {
                needed: 4,
                available: 2
            }
            .to_string(),
            "play status payload: truncated, need 4 byte(s) but only 2 available"
        );
    }
}
