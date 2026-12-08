//! Bedrock protocol support.
//!
//! [`settings`] holds the protocol 2225 network-settings payloads: pure
//! encode/decode over the payload bytes, with no packet header, batch envelope,
//! compression tag, socket, or authentication. Whatever transport is chosen
//! later wraps this payload API.

pub mod settings;
