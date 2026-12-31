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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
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

/// Identity of the entry at `path` whose `lstat` result is `meta`. Unix reads
/// it from the metadata, so this never fails; the path is only used on Windows.
///
/// # Errors
/// Never on Unix.
pub fn path_id(_path: &Path, meta: &Metadata) -> io::Result<FileId> {
    Ok(FileId::of(meta))
}

/// Identity of an open file (`meta` is its `fstat`). Never fails on Unix.
///
/// # Errors
/// Never on Unix.
pub fn file_id(_file: &File, meta: &Metadata) -> io::Result<FileId> {
    Ok(FileId::of(meta))
}

/// Unix has no reparse points: always true. (Windows verifies the tag.)
#[must_use]
pub fn reparse_ok(_path: &Path, _meta: &Metadata) -> bool {
    true
}

/// Unix has no cloud placeholders: always false.
#[must_use]
pub fn is_cloud(_meta: &Metadata) -> bool {
    false
}

/// Unix has no 8.3 short names: every name is its own long name.
#[must_use]
pub fn is_long_name(_path: &Path, _requested: &str) -> bool {
    true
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
    if let Err(e) = advise_sequential_checked(file) {
        tracing::debug!(error = %e, "read-ahead hint was not accepted");
    }
}

/// Like [`advise_sequential`] but reports whether the kernel accepted the hint
/// (`Ok` on platforms without such a hint).
///
/// # Errors
/// The OS error of `fcntl`/`posix_fadvise` (for example `ESPIPE` on a pipe).
pub fn advise_sequential_checked(file: &File) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: `fcntl(F_RDAHEAD, 1)` only reads its integer argument, and the
        // descriptor stays valid for the whole call because `file` is borrowed.
        let rc = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_RDAHEAD, 1) };
        if rc == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `posix_fadvise` takes plain integers; the descriptor is valid
        // because `file` is borrowed for the duration of the call.
        let rc =
            unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_SEQUENTIAL) };
        // Unlike most libc calls it returns the error number itself (0 = success).
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(rc))
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = file.as_raw_fd();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, os::unix::fs::symlink};

    #[test]
    fn nofollow_refuses_a_symlink_but_opens_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("real.txt");
        std::fs::write(&file, "data").unwrap();
        let link = dir.path().join("link.txt");
        symlink(&file, &link).unwrap();
        assert!(open_read_nofollow(&file).is_ok());
        let err = open_read_nofollow(&link).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(libc::ELOOP), "{err}");
    }

    #[test]
    fn file_identity_tracks_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        std::fs::write(&a, "1").unwrap();
        let before = FileId::of(&std::fs::symlink_metadata(&a).unwrap());
        assert_eq!(before, FileId::of(&std::fs::symlink_metadata(&a).unwrap()));
        let b = dir.path().join("b");
        std::fs::write(&b, "2").unwrap();
        std::fs::rename(&b, &a).unwrap(); // atomic swap, as a TOCTOU attacker would do
        assert_ne!(before, FileId::of(&std::fs::symlink_metadata(&a).unwrap()));
    }

    #[test]
    fn positional_reads_do_not_move_a_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        std::fs::File::create(&path)
            .unwrap()
            .write_all(b"0123456789")
            .unwrap();
        let f = open_read_nofollow(&path).unwrap();
        let mut buf = [0u8; 4];
        read_exact_at(&f, &mut buf, 3).unwrap();
        assert_eq!(&buf, b"3456");
        read_exact_at(&f, &mut buf, 0).unwrap();
        assert_eq!(&buf, b"0123");
        assert_eq!(
            read_exact_at(&f, &mut buf, 8).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    /// The hint is accepted by the kernel on a regular file (Linux:
    /// `posix_fadvise(POSIX_FADV_SEQUENTIAL)`, macOS: `F_RDAHEAD`) and refused
    /// on something that is not seekable, which proves the call is really made.
    #[test]
    fn the_sequential_read_hint_reaches_the_kernel() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big");
        std::fs::write(&path, vec![0u8; 1 << 20]).unwrap();
        let f = open_read_nofollow(&path).unwrap();
        advise_sequential_checked(&f).expect("regular files accept the hint");
        advise_sequential(&f);
        #[cfg(target_os = "linux")]
        {
            let (r, _w) = std::io::pipe().unwrap();
            let err = advise_sequential_checked(&File::from(std::os::fd::OwnedFd::from(r)))
                .expect_err("posix_fadvise on a pipe fails with ESPIPE");
            assert_eq!(err.raw_os_error(), Some(libc::ESPIPE));
        }
    }
}
