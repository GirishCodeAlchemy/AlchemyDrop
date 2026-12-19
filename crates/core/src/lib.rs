//! AlchemyDrop engine.
//!
//! This crate contains everything that is not a UI or an HTTP framework:
//!
//! * [`admin`] — [`admin::AdminService`], the single control API of every sender front-end;
//! * [`power`] — keep-awake while transfers run;
//! * [`net`] — LAN interface discovery;
//! * [`vfs`] — the sandboxed virtual file system (the only way to touch files);
//! * [`share`] — shares, roots, tokens and passwords;
//! * [`auth`] — receiver sessions, cookies, login rate limiting;
//! * [`config`] — the persistent user configuration (`config get|set`);
//! * [`transfer`] — range parsing, validators and the bounded-memory streamer;
//! * [`zip_stream`] — streaming ZIP writer with an exact precomputed size;
//! * [`events`] / [`meter`] — event bus and transfer metering;
//! * [`hash`] — lazy cached SHA-256;
//! * [`context`] — shared receiver state and request guards' policy;
//! * `tls` (feature `tls`) — device identity, fingerprints and the rustls server config;
//! * [`redact`] — secret wrapper that keeps tokens out of logs.
//!
//! `unsafe` is denied crate-wide and only allowed inside [`platform`], where
//! every block must carry a `// SAFETY:` comment (AGENTS.md §5).

#![deny(unsafe_code)]
#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)
)]

pub mod admin;
pub mod auth;
pub mod config;
pub mod context;
pub mod events;
pub mod hash;
pub mod meter;
pub mod net;
pub mod platform;
pub mod power;
pub mod redact;
pub mod share;
#[cfg(feature = "tls")]
pub mod tls;
pub mod transfer;
pub mod util;
pub mod vfs;
pub mod zip_stream;
