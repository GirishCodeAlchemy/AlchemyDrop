//! Platform-specific file-system helpers (hidden flags, file identity,
//! `O_NOFOLLOW` opens, positional reads, read-ahead hints).
//!
//! This is the only module in the workspace where `unsafe` may appear, and
//! every `unsafe` block must carry a `// SAFETY:` comment. Read-ahead hints
//! (`fcntl`/`posix_fadvise`) are the only raw libc calls.

#![allow(unsafe_code)]

pub mod linux;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::{
    advise_sequential, advise_sequential_checked, has_hidden_flag, open_read_nofollow,
    read_exact_at, FileId,
};

#[cfg(not(unix))]
mod fallback;
#[cfg(not(unix))]
pub use fallback::{
    advise_sequential, advise_sequential_checked, has_hidden_flag, open_read_nofollow,
    read_exact_at, FileId,
};
