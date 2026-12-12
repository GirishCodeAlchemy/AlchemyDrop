//! Unix implementation (macOS and Linux).

use std::{
    fs::{File, Metadata, OpenOptions},
    io,
    os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
    path::Path,
};

/// Identity of a file on its device. Used to detect swaps between "check" and
/// "open" (TOCTOU).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileId {
    /// Device number.
    pub dev: u64,
    /// Inode number.
    pub ino: u64,
}

impl FileId {
    /// Identity of the file described by `meta`.
    #[must_use]
    pub fn of(meta: &Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }
}

/// True if the OS marks the file hidden (macOS `UF_HIDDEN`; Linux has no such flag).
#[must_use]
pub fn has_hidden_flag(meta: &Metadata) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt as _;
        /// `UF_HIDDEN` from `<sys/stat.h>`.
        const UF_HIDDEN: u32 = 0x0000_8000;
        meta.st_flags() & UF_HIDDEN != 0
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = meta;
        false
    }
}

/// Opens `path` read-only and **refuses to follow a symlink** in the final
/// component (`O_NOFOLLOW`).
///
/// # Errors
/// Any I/O error, including `ELOOP` when `path` is a symlink.
pub fn open_read_nofollow(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

/// Reads exactly `buf.len()` bytes at `offset` without moving a cursor.
///
/// # Errors
/// `UnexpectedEof` if the file is shorter than requested.
pub fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    file.read_exact_at(buf, offset)
}
