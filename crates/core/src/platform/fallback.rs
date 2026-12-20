//! Conservative fallback for non-Unix targets.
//!
//! M9 replaces this with real Windows semantics (hidden/system/reparse-point
//! attributes, `FILE_FLAG_OPEN_REPARSE_POINT`, file IDs).

use std::{
    fs::{File, Metadata, OpenOptions},
    io,
    path::Path,
};

/// Identity of a file. M9: use volume serial + file index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileId {
    /// Device number (unused until M9).
    pub dev: u64,
    /// File index (unused until M9).
    pub ino: u64,
}

impl FileId {
    /// Identity of the file described by `meta`. M9: real file IDs.
    #[must_use]
    pub fn of(_meta: &Metadata) -> Self {
        Self { dev: 0, ino: 0 }
    }
}

/// M9: check `FILE_ATTRIBUTE_HIDDEN | SYSTEM | REPARSE_POINT`.
#[must_use]
pub fn has_hidden_flag(_meta: &Metadata) -> bool {
    false
}

/// M9: open with `FILE_FLAG_OPEN_REPARSE_POINT` and re-check attributes.
///
/// # Errors
/// Any I/O error.
pub fn open_read_nofollow(path: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).open(path)
}

/// Reads exactly `buf.len()` bytes at `offset`.
///
/// # Errors
/// `UnexpectedEof` if the file is shorter than requested.
pub fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut done = 0;
    while done < buf.len() {
        let n = file.seek_read(&mut buf[done..], offset + done as u64)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        done += n;
    }
    Ok(())
}

/// Read-ahead hint; a no-op until M9.
pub fn advise_sequential(_file: &File) {}

/// Read-ahead hint that reports failure; always `Ok` until M9.
///
/// # Errors
/// Never, until M9.
pub fn advise_sequential_checked(_file: &File) -> io::Result<()> {
    Ok(())
}
