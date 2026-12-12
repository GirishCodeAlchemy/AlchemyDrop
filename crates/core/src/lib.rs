//! AlchemyDrop engine.
//!
//! This crate contains everything that is not a UI or an HTTP framework:
//!
//! * [`net`] — LAN interface discovery;
//! * [`vfs`] — the sandboxed virtual file system (the only way to touch files);
//! * [`share`] — shares, roots, tokens and passwords;
//! * [`auth`] — receiver sessions, cookies, login rate limiting;
//! * [`transfer`] — range parsing, validators and the bounded-memory streamer;
//! * [`context`] — shared receiver state and request guards' policy;
//! * [`redact`] — secret wrapper that keeps tokens out of logs.
//!
//! `unsafe` is denied crate-wide and only allowed inside [`platform`], where
//! every block must carry a `// SAFETY:` comment (AGENTS.md §5).

#![deny(unsafe_code)]
#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)
)]

pub mod auth;
pub mod context;
pub mod net;
pub mod platform;
pub mod redact;
pub mod share;
pub mod transfer;
pub mod util;
pub mod vfs;
