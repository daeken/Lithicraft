//! Lithicraft client library.
//!
//! Protocol work lives under [`bedrock`]. At this stage that is only the
//! transport-agnostic, schema-level payload codec for the two protocol 2225
//! network-settings packets; see [`bedrock::settings`]. Nothing here opens a
//! connection, frames a packet, or authenticates.

#![forbid(unsafe_code)]

pub mod bedrock;
pub mod ui;
