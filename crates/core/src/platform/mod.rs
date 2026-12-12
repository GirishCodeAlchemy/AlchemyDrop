//! Platform-specific file-system helpers (hidden flags, file identity,
//! `O_NOFOLLOW` opens, positional reads).
//!
//! This is the only module in the workspace where `unsafe` may appear, and
//! every `unsafe` block must carry a `// SAFETY:` comment. Everything here is
//! currently implemented with safe std/libc-constant APIs.

#![allow(unsafe_code)]

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::{has_hidden_flag, open_read_nofollow, read_exact_at, FileId};

#[cfg(not(unix))]
mod fallback;
#[cfg(not(unix))]
pub use fallback::{has_hidden_flag, open_read_nofollow, read_exact_at, FileId};
