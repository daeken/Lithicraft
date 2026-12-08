//! Bedrock protocol support.
//!
//! [`settings`] holds the protocol 2225 network-settings payloads: pure
//! encode/decode over the payload bytes, with no packet header, batch envelope,
//! compression tag, socket, or authentication. [`client_cache_status`] and
//! [`play_status`] decode single-packet payloads the same fixture-only way.
//! [`nethernet_fragment`] handles the independent data-channel fragment layer
//! described in Mojang's guide.
//! [`settings_driver`] exercises a bounded request/reply/close transaction
//! using an injected channel and a synthetic envelope, not a stock session.

pub mod client_cache_status;
pub mod nethernet_fragment;
pub mod play_status;
pub mod settings;
pub mod settings_driver;
