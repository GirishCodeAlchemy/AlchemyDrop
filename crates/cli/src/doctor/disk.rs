//! `doctor --disk`: sequential read speed of one existing file.
//!
//! The file is streamed through a fixed 1 MiB buffer for at most the given
//! time; nothing is ever loaded whole (AGENTS.md §2.1).

use super::model::DiskFacts;
use std::{
    fs::File,
    io::Read,
    path::Path,
    time::{Duration, Instant},
};

/// Longest read.
pub const BUDGET: Duration = Duration::from_secs(3);
const BUFFER: usize = 1 << 20;

/// Result of [`measure_reader`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measurement {
    /// Bytes read.
    pub bytes: u64,
    /// Time spent.
    pub secs: f64,
    /// The reader ended before the budget ran out.
    pub reached_end: bool,
}

/// Reads `reader` until it ends or `budget` has passed.
///
/// # Errors
/// Any read error.
pub fn measure_reader<R: Read>(reader: &mut R, budget: Duration) -> std::io::Result<Measurement> {
    let mut buf = vec![0u8; BUFFER];
    let started = Instant::now();
    let mut bytes = 0u64;
    let mut reached_end = false;
    while started.elapsed() < budget {
        let n = match reader.read(&mut buf) {
            Ok(0) => {
                reached_end = true;
                break;
            }
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        bytes += n as u64;
    }
    Ok(Measurement {
        bytes,
        secs: started.elapsed().as_secs_f64(),
        reached_end,
    })
}

/// Measures `path`, which must be an existing regular file.
pub fn measure(path: &Path) -> DiskFacts {
    let error = |message: String| DiskFacts::Error {
        path: path.to_path_buf(),
        message,
    };
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => return error(e.to_string()),
    };
    if !meta.is_file() {
        // Reading a directory fails and reading a FIFO would block forever.
        return error("not a regular file".to_string());
    }
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) => return error(e.to_string()),
    };
    match measure_reader(&mut file, BUDGET) {
        Ok(m) => DiskFacts::Measured {
            path: path.to_path_buf(),
            bytes: m.bytes,
            secs: m.secs,
            reached_end: m.reached_end,
        },
        Err(e) => error(e.to_string()),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    #[test]
    fn a_short_source_is_read_to_its_end() {
        let mut src = Cursor::new(vec![7u8; 3 * BUFFER + 5]);
        let m = measure_reader(&mut src, Duration::from_secs(5)).unwrap();
        assert_eq!(m.bytes, 3 * BUFFER as u64 + 5);
        assert!(m.reached_end);
    }

    #[test]
    fn an_endless_source_stops_at_the_budget() {
        let started = Instant::now();
        let mut src = std::io::repeat(0);
        let m = measure_reader(&mut src, Duration::from_millis(80)).unwrap();
        assert!(!m.reached_end);
        assert!(m.bytes > 0);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn read_errors_propagate() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("disk on fire"))
            }
        }
        assert!(measure_reader(&mut Broken, Duration::from_secs(1)).is_err());
    }

    #[test]
    fn measure_reads_a_real_file_and_refuses_directories_and_missing_paths() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f.bin");
        File::create(&file)
            .unwrap()
            .write_all(&vec![1u8; 2_000_000])
            .unwrap();
        match measure(&file) {
            DiskFacts::Measured {
                bytes, reached_end, ..
            } => {
                assert_eq!(bytes, 2_000_000);
                assert!(reached_end);
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(measure(dir.path()), DiskFacts::Error { .. }));
        assert!(matches!(
            measure(&dir.path().join("nope")),
            DiskFacts::Error { .. }
        ));
    }
}
