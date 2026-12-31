//! Receiver engine behind `alchemydrop get`.
//!
//! * [`url`] parses share links (`#k=` token, `#fp=` SPKI pin);
//! * [`pin`] is the certificate verifier that trusts exactly the pinned key;
//! * [`api`] talks to one share (session, manifest, ranged reads, hashes);
//! * [`engine`] schedules parallel, segmented, resumable, verified downloads;
//! * [`state`] is the crash-safe resume file;
//! * [`sanitize`] makes the sender's (untrusted) paths safe to write.
//!
//! The crate never writes outside the output directory and never creates
//! symlinks. Progress is reported through [`report::Reporter`].

#![forbid(unsafe_code)]
#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)
)]

pub mod api;
pub mod engine;
pub mod error;
mod fsutil;
pub mod pin;
pub mod report;
pub mod sanitize;
pub mod state;
pub mod url;

pub use engine::{run, GetOptions};
pub use error::{exit, GetError};
pub use report::{Event, Failure, NullReporter, Reporter, Summary};
pub use url::ShareUrl;
