//! Platform-specific file-system helpers (hidden flags, file identity,
//! no-follow opens, positional reads, read-ahead hints).
//!
//! This is the only module in the workspace where `unsafe` may appear, and
//! every `unsafe` block must carry a `// SAFETY:` comment. Unix uses raw libc
//! calls for read-ahead hints (`fcntl`/`posix_fadvise`); Windows uses the
//! `windows` crate for file-information queries (see [`windows`]).
//!
//! [`linux`] and [`winrules`] are compiled on every OS on purpose: they hold
//! the *pure* parts (parsers, naming and attribute rules) so the logic is
//! unit-tested with fixtures wherever the tests run.

#![allow(unsafe_code)]

pub mod linux;
pub mod winrules;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::{
    advise_sequential, advise_sequential_checked, file_id, has_hidden_flag, is_cloud, is_long_name,
    open_read_nofollow, path_id, read_exact_at, reparse_ok, FileId,
};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{
    advise_sequential, advise_sequential_checked, bind_exclusive, broad_acl_principals_of, file_id,
    has_hidden_flag, is_cloud, is_long_name, open_read_nofollow, path_id, read_exact_at,
    reparse_ok, system_tool, webview2_version, FileId,
};

#[cfg(not(any(unix, windows)))]
compile_error!("AlchemyDrop supports macOS, Linux and Windows only");
