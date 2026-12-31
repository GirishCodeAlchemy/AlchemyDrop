//! Local file-system helpers: safe directory creation, positional writes,
//! hashing and atomic JSON writes.

use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
    time::{Duration, SystemTime},
};

/// Writes all of `buf` at `offset` without moving a shared cursor.
#[cfg(unix)]
pub fn write_all_at(file: &File, buf: &[u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, buf, offset)
}

/// Writes all of `buf` at `offset` without relying on a shared cursor.
#[cfg(windows)]
pub fn write_all_at(file: &File, mut buf: &[u8], mut offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = file.seek_write(buf, offset)?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        buf = &buf[n..];
        offset += n as u64;
    }
    Ok(())
}

/// Creates `root/<components[..n-1]>` one level at a time, refusing to pass
/// through a symlink (a pre-existing link must never redirect a write).
pub fn ensure_parents(root: &Path, components: &[String]) -> io::Result<()> {
    let mut dir = root.to_path_buf();
    for c in &components[..components.len().saturating_sub(1)] {
        dir.push(c);
        ensure_real_dir(&dir)?;
    }
    Ok(())
}

/// Creates `root/<components>` as a directory (same rules as [`ensure_parents`]).
pub fn ensure_dir_path(root: &Path, components: &[String]) -> io::Result<()> {
    let mut dir = root.to_path_buf();
    for c in components {
        dir.push(c);
        ensure_real_dir(&dir)?;
    }
    Ok(())
}

fn ensure_real_dir(dir: &Path) -> io::Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() => Ok(()),
        Ok(m) if m.file_type().is_symlink() => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} is a symbolic link; refusing to write through it",
                dir.display()
            ),
        )),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} exists and is not a directory", dir.display()),
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => match fs::create_dir(dir) {
            Ok(()) => Ok(()),
            // Another file task created it in the meantime.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => ensure_real_dir(dir),
            Err(e) => Err(e),
        },
        Err(e) => Err(e),
    }
}

/// True when `path` is a regular file (not a symlink).
pub fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

/// SHA-256 of a file, read in 1 MiB steps. Blocking.
pub fn sha256_file(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().into())
}

/// Lower-case hex.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Milliseconds since the Unix epoch → `SystemTime` (negative values clamp to the epoch).
pub fn from_unix_ms(ms: i64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_millis(u64::try_from(ms).unwrap_or(0))
}

/// `SystemTime` → milliseconds since the Unix epoch.
pub fn unix_ms(t: SystemTime) -> i64 {
    t.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Writes `bytes` to `path` atomically: temporary file, `fsync`, rename, then
/// a best-effort `fsync` of the directory.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let result = (|| {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
        return result;
    }
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        if let Ok(d) = File::open(dir) {
            let _ = d.sync_all();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positional_writes_land_at_their_offsets() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("f");
        let f = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        f.set_len(10).unwrap();
        write_all_at(&f, b"CD", 2).unwrap();
        write_all_at(&f, b"AB", 0).unwrap();
        write_all_at(&f, b"YZ", 8).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"ABCD\0\0\0\0YZ");
    }

    #[cfg(unix)]
    #[test]
    fn directories_are_never_created_through_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), tmp.path().join("link")).unwrap();
        let err = ensure_parents(
            tmp.path(),
            &["link".to_string(), "sub".to_string(), "f.txt".to_string()],
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(!outside.path().join("sub").exists());

        ensure_parents(tmp.path(), &["a".into(), "b".into(), "f.txt".into()]).unwrap();
        assert!(tmp.path().join("a/b").is_dir());
        assert!(
            !tmp.path().join("a/b/f.txt").exists(),
            "the file itself is not created"
        );
        // A file where a directory is needed.
        fs::write(tmp.path().join("plain"), b"x").unwrap();
        assert!(ensure_parents(tmp.path(), &["plain".into(), "f".into()]).is_err());
    }

    #[test]
    fn sha256_and_hex() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("f");
        fs::write(&p, b"abc").unwrap();
        assert_eq!(
            hex(&sha256_file(&p).unwrap()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn atomic_write_replaces_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("state.json");
        write_atomic(&p, b"one").unwrap();
        write_atomic(&p, b"two").unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"two");
        assert!(!tmp.path().join("state.json.tmp").exists());
    }
}
