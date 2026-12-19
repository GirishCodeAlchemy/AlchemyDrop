//! Unix implementation (macOS and Linux).

use std::{
    fs::{File, Metadata, OpenOptions},
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
    },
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

/// Tells the OS that `file` will be read sequentially (best effort, errors
/// ignored): `fcntl(F_RDAHEAD)` on macOS, `posix_fadvise(SEQUENTIAL)` on Linux.
pub fn advise_sequential(file: &File) {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: `fcntl(F_RDAHEAD, 1)` only reads its integer argument, and the
        // descriptor stays valid for the whole call because `file` is borrowed.
        let _ = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_RDAHEAD, 1) };
    }
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `posix_fadvise` takes plain integers; the descriptor is valid
        // because `file` is borrowed for the duration of the call.
        let _ = unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_SEQUENTIAL) };
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = file.as_raw_fd();
    }
}
