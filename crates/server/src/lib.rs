//! AlchemyDrop HTTP layer.
//!
//! * [`router::receiver_router`] — the LAN-facing receiver API and web UI;
//! * [`router::admin_router`] — the loopback-only sender dashboard API;
//! * [`listen`] — socket binding rules (private-interface LAN bind, loopback
//!   assertion for the admin listener) and graceful serving;
//! * [`dto`] — wire types, exported to TypeScript with `ts-rs`.

#![forbid(unsafe_code)]
#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)
)]

pub mod admin_api;
mod admin_fs;
pub mod api;
mod assets;
pub mod dto;
mod guards;
pub mod listen;
mod receiver;
pub mod router;
mod transfers;

pub use alchemydrop_core as core;
#[cfg(feature = "tls")]
pub use rustls;
