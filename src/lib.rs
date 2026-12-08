//! Lithicraft client library.
//!
//! [`bedrock`] contains protocol codecs and a fixture-only settings driver;
//! it does not establish live connections or authenticate. [`resource_pack`]
//! reads local pack metadata without loading pack content. [`pack_ui`] previews
//! one static, pack-defined JSON UI screen offscreen. [`ui`] provides an offline
//! menu model independent of rendering and networking.

#![forbid(unsafe_code)]

pub mod bedrock;
pub mod offline_collision;
pub mod offline_grounding;
pub mod offline_motion;
pub mod pack_localization;
pub mod pack_texture;
pub mod pack_ui;
pub mod resource_pack;
pub mod ui;
