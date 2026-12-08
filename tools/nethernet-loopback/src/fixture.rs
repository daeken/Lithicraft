//! Synthetic protocol-2225 packets for the loopback proof.
//!
//! The two payloads come from the pinned schema in
//! `src/bedrock/settings.rs` (release tag `v1.26.66`, protocol 2225) and are reused
//! directly, not re-implemented. Everything this module adds around them is a
//! **fixture choice**, not stock Bedrock Dedicated Server evidence:
//!
//! * one unsigned LEB128 packet id immediately followed by the payload, which is
//!   the form Mojang's per-packet references document (id + body);
//! * no batch length prefix, no compression tag, no RakNet `0xFE` frame id. The
//!   batch envelope for NetherNet is not settled across implementations
//!   (gophertunnel gives `nethernet` a nil `BatchHeader`; Pumpkin's docs claim
//!   `0xFE` batches), so this tool deliberately sends one packet per data-channel
//!   message and makes no claim about the envelope a stock peer expects.
//!
//! No packet here is `Login` (id 1), and nothing authenticates.

use crate::settings::{self, CompressionAlgorithm, NetworkSettings, RequestNetworkSettings};

/// Bedrock packet id of `Login`. This tool never sends it; the driver asserts that.
pub const PACKET_ID_LOGIN: u16 = 1;

/// The complete reply payload the synthetic server sends: threshold 1, ZLib,
/// throttling off. Ten bytes, schema ordinal order, little-endian.
pub fn network_settings() -> NetworkSettings {
    NetworkSettings {
        compression_threshold: 1,
        compression_algorithm: CompressionAlgorithm::Zlib,
        client_throttle_enabled: false,
        client_throttle_threshold: 0,
        client_throttle_scalar: 0.0,
    }
}

/// `RequestNetworkSettings` as one data-channel message body (before fragment framing).
///
/// Expected bytes: `c1 01` (LEB128 193) then `00 00 08 b1` (protocol 2225, big endian).
pub fn request_network_settings() -> Vec<u8> {
    encode_packet(
        RequestNetworkSettings::PACKET_ID,
        &RequestNetworkSettings::for_pinned_protocol().to_payload(),
    )
}

/// `NetworkSettings` reply as one data-channel message body (before fragment framing).
pub fn network_settings_packet() -> Vec<u8> {
    encode_packet(NetworkSettings::PACKET_ID, &network_settings().to_payload())
}

/// The exact data-channel message expected on the wire for the request: one fragment
/// header byte `0` (complete message) then the packet body.
pub fn expected_request_frame() -> Vec<u8> {
    let mut out = vec![0u8];
    out.extend_from_slice(&request_network_settings());
    out
}

/// The exact data-channel message expected on the wire for the reply.
pub fn expected_reply_frame() -> Vec<u8> {
    let mut out = vec![0u8];
    out.extend_from_slice(&network_settings_packet());
    out
}

/// A short synthetic probe for the unreliable channel. Not a Bedrock packet.
pub fn unreliable_probe() -> Vec<u8> {
    b"NetherNet loopback unreliable channel probe".to_vec()
}

/// A deterministic oversized payload used to walk the multi-fragment path on the
/// reliable channel. Not a Bedrock packet; byte `i` is `i as u8`.
pub fn oversized_probe(len: usize) -> Vec<u8> {
    (0..len).map(|i| i as u8).collect()
}

/// Encode `packet id || payload` with a minimal unsigned LEB128 id.
pub fn encode_packet(id: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(3 + payload.len());
    write_varuint(u32::from(id), &mut out);
    out.extend_from_slice(payload);
    out
}

/// Split a message body into packet id and payload, refusing a truncated id.
pub fn decode_packet(body: &[u8]) -> anyhow::Result<(u16, &[u8])> {
    let (id, used) =
        read_varuint(body).ok_or_else(|| anyhow::anyhow!("packet id varint truncated"))?;
    let id = u16::try_from(id).map_err(|_| anyhow::anyhow!("packet id {id} exceeds u16"))?;
    Ok((id, &body[used..]))
}

/// Minimal unsigned LEB128, at most five bytes, as Bedrock uses for packet ids.
pub fn write_varuint(mut value: u32, out: &mut Vec<u8>) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// Decode at most five LEB128 bytes; returns the value and the bytes consumed.
pub fn read_varuint(input: &[u8]) -> Option<(u32, usize)> {
    let mut value: u32 = 0;
    for (index, byte) in input.iter().copied().take(5).enumerate() {
        value |= u32::from(byte & 0x7f) << (7 * index);
        if byte & 0x80 == 0 {
            return Some((value, index + 1));
        }
    }
    None
}

/// The typed request fields a peer is expected to decode from [`request_network_settings`].
pub fn expected_request_version() -> i32 {
    settings::PROTOCOL_VERSION
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_has_exact_documented_bytes() {
        // LEB128 193 = c1 01, then the big-endian pinned protocol version 2225.
        assert_eq!(
            request_network_settings(),
            vec![0xc1, 0x01, 0x00, 0x00, 0x08, 0xb1]
        );
        let body = request_network_settings();
        let (id, payload) = decode_packet(&body).unwrap();
        assert_eq!(id, RequestNetworkSettings::PACKET_ID);
        let decoded = RequestNetworkSettings::from_payload(payload).unwrap();
        assert_eq!(decoded.client_network_version, 2_225);
    }

    #[test]
    fn reply_has_exact_fixture_bytes() {
        // LEB128 143 = 8f 01, then threshold 1, ZLib 0, throttle off, zeroed throttle.
        assert_eq!(
            network_settings_packet(),
            vec![0x8f, 0x01, 0x01, 0x00, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        let body = network_settings_packet();
        let (id, payload) = decode_packet(&body).unwrap();
        assert_eq!(id, NetworkSettings::PACKET_ID);
        assert_eq!(
            NetworkSettings::from_payload(payload).unwrap(),
            network_settings()
        );
    }

    #[test]
    fn ids_decode_both_ways() {
        for id in [0u16, 1, 143, 193, 16_383, 65_535] {
            let mut encoded = Vec::new();
            write_varuint(u32::from(id), &mut encoded);
            let (decoded, used) = read_varuint(&encoded).unwrap();
            assert_eq!((decoded as u16, used), (id, encoded.len()));
        }
        assert_eq!(read_varuint(&[0x80, 0x80, 0x80, 0x80, 0x80]), None);
    }

    #[test]
    fn expected_frames_are_exact() {
        assert_eq!(
            expected_request_frame(),
            vec![0x00, 0xc1, 0x01, 0x00, 0x00, 0x08, 0xb1]
        );
        assert_eq!(
            expected_reply_frame(),
            vec![0x00, 0x8f, 0x01, 0x01, 0x00, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(expected_request_frame()[0], 0);
        assert_eq!(expected_reply_frame()[0], 0);
    }

    #[test]
    fn login_is_representable_but_never_built_here() {
        // The id codec can carry Login; only the packets above are produced by this
        // fixture, and the driver rejects any id 1 that appears in a summary.
        assert_eq!(decode_packet(&[0x01]).unwrap().0, PACKET_ID_LOGIN);
    }
}
