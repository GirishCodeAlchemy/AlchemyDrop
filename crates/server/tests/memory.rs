//! Memory smoke test. Its own test binary so no other test's allocations
//! pollute the process RSS measurement.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

mod common;

use common::{read_head, rss_kib, send, Harness, Options};
use std::{fs, time::Instant};
use tokio::{io::AsyncReadExt, net::TcpStream};

#[tokio::test]
async fn streaming_a_huge_file_does_not_grow_memory() {
    let h = Harness::start(Options::default()).await;
    let size: u64 = 2 * 1024 * 1024 * 1024;
    let f = fs::File::create(h.root.join("huge.bin")).unwrap();
    f.set_len(size).unwrap(); // sparse
    drop(f);
    let cookie = h.login().await;
    let url = h.api("file?path=share/huge.bin");

    let before = rss_kib();
    let mut peak = before;
    let mut conn = TcpStream::connect(h.addr).await.unwrap();
    send(&mut conn, h.addr, "GET", &url, &[("Cookie", &cookie)], None).await;
    let (head, rest) = read_head(&mut conn).await;
    assert_eq!(
        head.header("content-length"),
        Some(size.to_string().as_str())
    );
    let mut received = rest.len() as u64;
    let mut buf = vec![0u8; 256 * 1024];
    let started = Instant::now();
    let mut ticks = 0u32;
    while received < size {
        let n = conn.read(&mut buf).await.unwrap();
        assert!(n > 0, "connection closed early at {received}");
        received += n as u64;
        ticks += 1;
        if ticks.is_multiple_of(512) {
            peak = peak.max(rss_kib());
        }
    }
    peak = peak.max(rss_kib());
    let growth_mib = peak.saturating_sub(before) / 1024;
    eprintln!(
        "streamed {} MiB in {:.1}s; RSS before {} MiB, peak {} MiB (growth {growth_mib} MiB)",
        size >> 20,
        started.elapsed().as_secs_f64(),
        before / 1024,
        peak / 1024
    );
    assert!(
        growth_mib < 32,
        "RSS grew by {growth_mib} MiB while streaming 2 GiB"
    );
}
