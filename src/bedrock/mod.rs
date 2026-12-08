//! Bedrock protocol support.
//!
//! [`settings`] holds the protocol 2225 network-settings payloads: pure
//! encode/decode over the payload bytes, with no packet header, batch envelope,
//! compression tag, socket, or authentication. [`nethernet_fragment`] handles
//! the independent data-channel fragment layer described in Mojang's guide.
//! Neither module establishes a live session.

pub mod nethernet_fragment;
pub mod settings;
