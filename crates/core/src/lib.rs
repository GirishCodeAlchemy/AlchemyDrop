//! AlchemyDrop engine.
//!
//! This crate contains everything that is not a UI or an HTTP framework:
//! interface discovery ([`net`]), secret handling ([`redact`]) and, in later
//! phases, shares, the virtual file system, auth, transfer and the admin
//! service.
//!
//! `unsafe` is denied crate-wide and only allowed inside [`platform`], where
//! every block must carry a `// SAFETY:` comment (AGENTS.md §5).

#![deny(unsafe_code)]
#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)
)]

pub mod net;
pub mod platform;
pub mod redact;
