//! Windows implementation (M9): file identity, reparse-point policy, open
//! semantics and positional reads.
//!
//! Only the thin OS calls live here; every decision (which attributes hide an
//! entry, which reparse tags are cloud tags, which names are refused) is made
//! by the pure functions in [`super::winrules`], which are tested on every OS.
//!
//! `unsafe` is confined to the three Win32 information calls below, each with
//! a `// SAFETY:` comment; everything else uses the standard library
//! (`OpenOptionsExt`, `MetadataExt`, `FileExt`).
//!
//! Security model (plan 10.2/10.3, ADR 0008):
//!
//! * an entry is excluded when it is hidden, system, a device, or a reparse
//!   point whose tag is not a cloud tag (symlinks, junctions, mount points,
//!   AppExecLinks, WSL links, dedup stubs, ...);
//! * a file is opened with `FILE_FLAG_OPEN_REPARSE_POINT` so a link in the
//!   last component is opened as itself, then `FileAttributeTagInfo` on the
//!   handle decides; a swap between resolve and open is caught by comparing
//!   `(VolumeSerialNumber, FileId)` of the handle with the resolve-time
//!   identity.
//!
//! **Not verified on a real Windows machine** (this module was written and
//! cross-compiled on macOS): see `docs/PROGRESS.md` and
//! `docs/manual-tests/windows.md`.

use super::winrules::{self, AttrVerdict};
use std::{
    ffi::{c_void, OsString},
    fs::{File, Metadata, OpenOptions},
    io,
    net::SocketAddr,
    os::windows::{
        ffi::OsStringExt,
        fs::{FileExt, MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, AsRawSocket},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use windows::Win32::{
    Foundation::HANDLE,
    Networking::WinSock::{setsockopt, SOCKET, SOL_SOCKET, SO_EXCLUSIVEADDRUSE},
    Storage::FileSystem::{
        FileAttributeTagInfo, FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        GetFinalPathNameByHandleW, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_TAG_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
        FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES,
    },
};

/// `FILE_SHARE_READ`.
const SHARE_READ: u32 = 0x1;
/// `FILE_SHARE_WRITE`.
const SHARE_WRITE: u32 = 0x2;
/// `FILE_SHARE_DELETE`.
const SHARE_DELETE: u32 = 0x4;

/// Identity of a file on its volume: the volume serial number and the file ID.
/// Used to detect swaps between "check" and "open" (TOCTOU) and as the inode
/// component of ETags.
///
/// `ino` is the 64-bit NTFS file ID (record number and sequence number). ReFS
/// has 128-bit IDs; they are folded into 64 bits (`low ^ rotl(high, 32)`),
/// which is the same value for NTFS (high part zero).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FileId {
    /// Volume serial number.
    pub dev: u64,
    /// File ID.
    pub ino: u64,
}

fn size_of_u32<T>() -> u32 {
    u32::try_from(std::mem::size_of::<T>()).unwrap_or(u32::MAX)
}

fn handle_of(file: &File) -> HANDLE {
    HANDLE(file.as_raw_handle())
}

/// Folds a 128-bit file ID into the 64-bit `ino` (see [`FileId`]).
fn fold_file_id(id: [u8; 16]) -> u64 {
    let mut lo = [0u8; 8];
    let mut hi = [0u8; 8];
    lo.copy_from_slice(&id[..8]);
    hi.copy_from_slice(&id[8..]);
    u64::from_le_bytes(lo) ^ u64::from_le_bytes(hi).rotate_left(32)
}

/// `(VolumeSerialNumber, FileId)` of an open handle: `FileIdInfo` first (all
/// volumes since Windows 8), `GetFileInformationByHandle` as the fallback.
fn query_id(file: &File) -> io::Result<FileId> {
    let mut info = FILE_ID_INFO::default();
    // SAFETY: `info` is a live, writable `FILE_ID_INFO` and the size passed is
    // exactly its size; the handle belongs to `file`, which is borrowed for
    // the whole call, so it cannot be closed meanwhile.
    let first = unsafe {
        GetFileInformationByHandleEx(
            handle_of(file),
            FileIdInfo,
            (&raw mut info).cast::<c_void>(),
            size_of_u32::<FILE_ID_INFO>(),
        )
    };
    if first.is_ok() {
        return Ok(FileId {
            dev: info.VolumeSerialNumber,
            ino: fold_file_id(info.FileId.Identifier),
        });
    }
    let mut old = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `old` is a live, writable `BY_HANDLE_FILE_INFORMATION`; the
    // handle is valid for the duration of the call as above.
    unsafe { GetFileInformationByHandle(handle_of(file), &raw mut old) }
        .map_err(io::Error::from)?;
    Ok(FileId {
        dev: u64::from(old.dwVolumeSerialNumber),
        ino: (u64::from(old.nFileIndexHigh) << 32) | u64::from(old.nFileIndexLow),
    })
}

/// `(FileAttributes, ReparseTag)` of an open handle (`FileAttributeTagInfo`).
/// The tag is only meaningful when the reparse-point attribute is set.
fn query_attribute_tag(file: &File) -> io::Result<(u32, u32)> {
    let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
    // SAFETY: `info` is a live, writable `FILE_ATTRIBUTE_TAG_INFO` of the size
    // passed; the handle is valid because `file` is borrowed during the call.
    unsafe {
        GetFileInformationByHandleEx(
            handle_of(file),
            FileAttributeTagInfo,
            (&raw mut info).cast::<c_void>(),
            size_of_u32::<FILE_ATTRIBUTE_TAG_INFO>(),
        )
    }
    .map_err(io::Error::from)?;
    Ok((info.FileAttributes, info.ReparseTag))
}

/// Opens `path` itself (never its target) for attribute queries only: no data
/// access, so nothing is hydrated and sharing violations cannot occur.
fn open_entry(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .share_mode(SHARE_READ | SHARE_WRITE | SHARE_DELETE)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(path)
}

fn refused() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "reparse point or swapped file")
}

/// Identity of the entry at `path` (files and directories). The metadata is
/// not used: the standard library does not expose the file ID, so the entry is
/// opened for attribute queries.
///
/// # Errors
/// The OS error when the entry cannot be opened or queried.
pub fn path_id(path: &Path, _meta: &Metadata) -> io::Result<FileId> {
    query_id(&open_entry(path)?)
}

/// Identity of an open file.
///
/// # Errors
/// The OS error when the handle cannot be queried.
pub fn file_id(file: &File, _meta: &Metadata) -> io::Result<FileId> {
    query_id(file)
}

/// True when the OS attributes say the entry must not be shared: hidden,
/// system, device, symlink/junction, or a reparse point without a cloud
/// attribute (see [`winrules::judge_attributes`]).
#[must_use]
pub fn has_hidden_flag(meta: &Metadata) -> bool {
    matches!(
        winrules::judge_attributes(meta.file_attributes(), meta.file_type().is_symlink()),
        AttrVerdict::Exclude
    )
}

/// True for OneDrive-style placeholders (not fully stored locally).
#[must_use]
pub fn is_cloud(meta: &Metadata) -> bool {
    meta.file_attributes() & winrules::CLOUD_ATTRS != 0
}

/// Exact reparse-point check for an entry that passed the attribute policy:
/// entries without the reparse attribute pass at once; the others are opened
/// and their tag must be a cloud tag. Any failure means "not shareable".
#[must_use]
pub fn reparse_ok(path: &Path, meta: &Metadata) -> bool {
    if meta.file_attributes() & winrules::ATTR_REPARSE_POINT == 0 {
        return true;
    }
    let verdict = open_entry(path)
        .and_then(|f| query_attribute_tag(&f))
        .map(|(attrs, tag)| {
            winrules::reparse_allowed((attrs & winrules::ATTR_REPARSE_POINT != 0).then_some(tag))
        });
    verdict.unwrap_or(false)
}

/// True when the name Windows stores for the entry at `path` is `requested`
/// (case-insensitive). Used to refuse 8.3 short names (`PROGRA~1`): the long
/// name of such an alias is a different name. Any failure counts as "no".
#[must_use]
pub fn is_long_name(path: &Path, requested: &str) -> bool {
    let Ok(file) = open_entry(path) else {
        return false;
    };
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: `buf` is a live, writable slice and the wrapper passes its
        // length; the handle is valid because `file` outlives the call.
        let n =
            unsafe { GetFinalPathNameByHandleW(handle_of(&file), &mut buf, FILE_NAME_NORMALIZED) }
                as usize;
        if n == 0 {
            return false;
        }
        if n > buf.len() {
            buf.resize(n + 1, 0);
            continue;
        }
        let full = OsString::from_wide(&buf[..n]);
        let full = full.to_string_lossy();
        let last = full.rsplit('\\').next().unwrap_or_default();
        return winrules::long_name_matches(requested, last);
    }
}

/// Opens `path` read-only for serving.
///
/// The last component is opened with `FILE_FLAG_OPEN_REPARSE_POINT` (a link
/// is opened as itself) and `FILE_SHARE_READ | FILE_SHARE_DELETE`; the
/// handle's attribute tag then decides: a plain file is returned, a reparse
/// point with a cloud tag is re-opened normally (so reading can hydrate it)
/// after checking that it is still the same file, anything else is refused.
///
/// # Errors
/// Any I/O error; `NotFound` when the entry is a non-cloud reparse point, was
/// swapped, or is a directory.
pub fn open_read_nofollow(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(SHARE_READ | SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let (attrs, tag) = query_attribute_tag(&file)?;
    if attrs & winrules::ATTR_DIRECTORY != 0 {
        return Err(refused());
    }
    if attrs & winrules::ATTR_REPARSE_POINT == 0 {
        return Ok(file);
    }
    if !winrules::reparse_allowed(Some(tag)) {
        return Err(refused());
    }
    // Cloud placeholder: read it through the normal open so the sync provider
    // can bring the data down. The identity check closes the window in which
    // the entry could be replaced by a link to something else.
    let before = query_id(&file)?;
    drop(file);
    let again = OpenOptions::new()
        .read(true)
        .share_mode(SHARE_READ | SHARE_DELETE)
        .open(path)?;
    if query_id(&again)? != before || again.metadata()?.is_dir() {
        return Err(refused());
    }
    Ok(again)
}

/// Binds a TCP listener that no other program can share the port with.
///
/// On Windows a plain `bind` lets a later socket that sets `SO_REUSEADDR`
/// take over the port, and lets one program listen on a specific address
/// while another holds `0.0.0.0` on the same port. `SO_EXCLUSIVEADDRUSE`
/// (set before `bind`) refuses both: the port is ours alone, and a busy port is
/// reported as `AddrInUse` like on other systems. The returned listener is
/// non-blocking, ready for `tokio::net::TcpListener::from_std`.
///
/// # Errors
/// The socket error (`AddrInUse` when the port is taken).
pub fn bind_exclusive(addr: SocketAddr) -> io::Result<std::net::TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    let on = 1_i32.to_ne_bytes();
    let raw = usize::try_from(socket.as_raw_socket()).map_err(io::Error::other)?;
    // SAFETY: `raw` is the live socket owned by `socket`, which outlives the
    // call; `on` is a 4-byte buffer holding the `BOOL` option value, the length
    // `setsockopt` is given.
    let rc = unsafe { setsockopt(SOCKET(raw), SOL_SOCKET, SO_EXCLUSIVEADDRUSE, Some(&on)) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    socket.bind(&addr.into())?;
    socket.listen(1024)?;
    socket.set_nonblocking(true)?;
    Ok(socket.into())
}

/// Path of a Windows system tool (`netsh`, `reg`, `icacls`, `ipconfig`),
/// taken from `%SystemRoot%\System32` so a program of the same name earlier
/// on `PATH` (or in the current directory) is never run instead.
#[must_use]
pub fn system_tool(name: &str) -> PathBuf {
    std::env::var_os("SystemRoot")
        .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
        .join("System32")
        .join(format!("{name}.exe"))
}

/// Version of the installed WebView2 runtime (`reg query`, read-only), or
/// `None` when it is not installed. Needed by `--ui` and `doctor`.
#[must_use]
pub fn webview2_version() -> Option<String> {
    winrules::webview2_registry_keys().iter().find_map(|key| {
        let out = Command::new(system_tool("reg"))
            .args(["query", key, "/v", "pv"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| winrules::parse_reg_pv(&String::from_utf8_lossy(&out.stdout)))
            .flatten()
    })
}

/// The principals that grant access to every local user (`Everyone`,
/// `BUILTIN\Users`, ...) on `path`, from a read-only `icacls` query. Empty when
/// the ACL is private or cannot be read.
#[must_use]
pub fn broad_acl_principals_of(path: &Path) -> Vec<String> {
    Command::new(system_tool("icacls"))
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|out| winrules::broad_acl_principals(&String::from_utf8_lossy(&out.stdout)))
        .unwrap_or_default()
}

/// Reads exactly `buf.len()` bytes at `offset` (positional, `ReadFile` with an
/// explicit offset).
///
/// # Errors
/// `UnexpectedEof` if the file is shorter than requested.
pub fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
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

/// Read-ahead hint: Windows has no per-handle hint that can be set after the
/// open (`FILE_FLAG_SEQUENTIAL_SCAN` is an open flag), so this is a no-op.
pub fn advise_sequential(_file: &File) {}

/// Like [`advise_sequential`]; always `Ok` on Windows.
///
/// # Errors
/// Never.
pub fn advise_sequential_checked(_file: &File) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_keeps_ntfs_ids() {
        let mut id = [0u8; 16];
        id[..8].copy_from_slice(&0x0001_0000_0000_1234_u64.to_le_bytes());
        assert_eq!(fold_file_id(id), 0x0001_0000_0000_1234);
        id[8] = 1;
        assert_ne!(fold_file_id(id), 0x0001_0000_0000_1234);
    }

    #[test]
    fn plain_file_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, b"0123456789").unwrap();
        let meta = std::fs::symlink_metadata(&path).unwrap();
        assert!(!has_hidden_flag(&meta));
        assert!(!is_cloud(&meta));
        assert!(reparse_ok(&path, &meta));
        let id = path_id(&path, &meta).unwrap();
        let f = open_read_nofollow(&path).unwrap();
        assert_eq!(file_id(&f, &meta).unwrap(), id);
        let mut buf = [0u8; 4];
        read_exact_at(&f, &mut buf, 3).unwrap();
        assert_eq!(&buf, b"3456");
        assert_eq!(
            read_exact_at(&f, &mut buf, 8).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert!(is_long_name(&path, "A.TXT"));
        assert!(!is_long_name(&path, "b.txt"));
    }

    #[test]
    fn open_refuses_directories_and_replacements_change_identity() {
        let dir = tempfile::tempdir().unwrap();
        assert!(open_read_nofollow(dir.path()).is_err());
        let a = dir.path().join("a");
        std::fs::write(&a, "1").unwrap();
        let before = path_id(&a, &std::fs::symlink_metadata(&a).unwrap()).unwrap();
        let b = dir.path().join("b");
        std::fs::write(&b, "2").unwrap();
        std::fs::rename(&b, &a).unwrap();
        let after = path_id(&a, &std::fs::symlink_metadata(&a).unwrap()).unwrap();
        assert_ne!(before, after);
    }
}
