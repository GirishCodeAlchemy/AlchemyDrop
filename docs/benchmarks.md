# Benchmarks

Every number comes from `cargo xtask bench` (see the harness in `xtask/src/bench.rs`). Rows record hardware, OS, link type and the commit they were measured at.


## Loopback

| Date | Commit | Hardware | Scenario | Settings | MB/s | CPU % | Peak RSS (MiB) |
|---|---|---|---|---|---:|---:|---:|
| 2026-12-12 | 1c1e222 | Apple M4 (10 threads) | raw-loopback | std TcpStream, 1 MiB blocks, no HTTP | 484 | 0 | 0.0 |
| 2026-12-12 | 1c1e222 | Apple M4 (10 threads) | single-file | chunk=default depth=default sndbuf=default httpbuf=default | 553 | 69 | 28.4 |
| 2026-12-12 | 1c1e222 | Apple M4 (10 threads) | 4-parallel | chunk=default depth=default sndbuf=default httpbuf=default | 579 | 76 | 56.7 |
| 2026-12-12 | 1c1e222 | Apple M4 (10 threads) | zip-small | chunk=default depth=default sndbuf=default httpbuf=default | 411 | 98 | 26.0 |
| 2026-12-12 | 1c1e222 | Apple M4 (10 threads) | zip-large | chunk=default depth=default sndbuf=default httpbuf=default | 596 | 69 | 27.9 |
| 2026-12-12 | 1c1e222 | Apple M4 (10 threads) | memory | chunk=default depth=default sndbuf=default httpbuf=default | 548 | 76 | 122.0 |

## Stop latency (M4)

Time from "stop" to the last byte of three in-flight downloads (256 MiB sparse files, receivers reading slowly so the transfers stay running), 20 runs, loopback, debug build, Apple M4. Measured by `crates/server/tests/admin.rs::stop_latency_stays_under_one_second_from_terminal_and_dashboard_paths`, which fails if p95 reaches 1 s. Acceptance target: under 1 s.

| Date | Commit | Path | p50 (ms) | p95 (ms) |
|---|---|---|---:|---:|
| 2026-12-19 | M4 (feat commit) | terminal (`AdminService::stop_share`) | 23.2 | 29.2 |
| 2026-12-19 | M4 (feat commit) | dashboard (`DELETE /admin/api/shares/:id`) | 21.1 | 25.0 |

## TLS and `get` (M6)

Measured with `cargo xtask bench --tls --tls-gib 4 --no-build`: the release binary serves one sparse file, `alchemydrop get --quiet --parallel 4` downloads it to local disk (really written, then deleted), once over HTTP and once over HTTPS with the pin from the link. Loopback on one machine, so the receiver and the sender compete for the same CPU and the SSD; the CPU and RSS columns are the **sender's**. Run-to-run noise on this box is about 25 percent (three runs: HTTPS at 109 %, 75 % and 95 % of HTTP), so read the ratio as "TLS costs roughly 0 to 25 percent on a fast loopback", not as a precise figure.

| Date | Commit | Hardware | Scenario | Settings | MB/s | Sender CPU % | Sender peak RSS (MiB) |
|---|---|---|---|---|---:|---:|---:|
| 2026-12-19 | a6ef5fa + M6 | Apple M4 (10 threads) | get-http, 2 GiB | parallel=4 | 509 | 58 | 47.5 |
| 2026-12-19 | a6ef5fa + M6 | Apple M4 (10 threads) | get-https, 2 GiB | parallel=4 tls=on | 554 | 77 | 55.2 |
| 2026-12-19 | a6ef5fa + M6 | Apple M4 (10 threads) | get-http, 4 GiB | parallel=4 | 496 | 57 | 48.5 |
| 2026-12-19 | a6ef5fa + M6 | Apple M4 (10 threads) | get-https, 4 GiB | parallel=4 tls=on | 374 | 43 | 51.1 |
| 2026-12-19 | a6ef5fa + M6 | Apple M4 (10 threads) | get-http, 4 GiB | parallel=4 | 377 | 35 | 51.4 |
| 2026-12-19 | a6ef5fa + M6 | Apple M4 (10 threads) | get-https, 4 GiB | parallel=4 tls=on | 358 | 39 | 50.1 |

TLS handshake plus one `/healthz` request on a fresh connection (rustls client, loopback, release build, `crates/server/tests/tls.rs::second_connection_resumes_the_session`, five runs): full handshake 1.4 to 7.4 ms (median 1.7 ms), resumed 1.1 to 6.4 ms (median 1.4 ms). The first connection is always a full handshake, the second reuses the ticket (asserted by the test). On loopback the handshake is dominated by process noise, so the full-versus-resumed gap is small and not a reliable figure.

Not measured (needs a second machine or a long run): `get` of a 5 GB mixed folder over a real LAN, HTTP versus HTTPS on Wi-Fi, and `get` against a browser download of the same folder. The only large transfer exercised by the test suite is a 3 GiB sparse file (the whole `crates/client/tests/get.rs` file runs in about 9 s in a debug build).

## Windows (M9)

**Not measured.** M9 was written on a Mac with no Windows machine, no `iperf3` peer and no second device, so there are
no Windows numbers for wired or Wi-Fi links and the "at least 90 % of `iperf3` on wired 1 GbE from a Windows sender"
target is unverified. The transfer path was not changed for Windows except that file reads use positional reads
(`seek_read`) on the handle opened with `FILE_FLAG_OPEN_REPARSE_POINT` and the listener uses `SO_EXCLUSIVEADDRUSE`;
neither is expected to matter for throughput, but that is an expectation, not a measurement.

To fill this in on a Windows pair (wired and Wi-Fi): `iperf3 -s` on the receiver, `iperf3 -c <ip> -t 30` on the sender
(download iperf3 for Windows yourself; it is not part of this repository), then `cargo xtask bench --remote <ip>` with
the release exe, and append rows here (date, commit, Windows build, link, iperf3 MB/s, alchemydrop MB/s, ratio, sender
peak RSS). Also try the same transfer with Microsoft Defender real-time scanning on: it scans files as they are read
and can cost a large share of the throughput on a fast link, so note whether it was on.

## Linux (M8)

**Not measured.** M8 was written on a Mac with no Linux machine, no `iperf3` peer and no second device, so there are no
Linux numbers for wired or Wi-Fi links and the "at least 90 % of `iperf3`" target is unverified on Linux. Nothing in the
transfer path changed for Linux except the existing `posix_fadvise(SEQUENTIAL)` read hint (now covered by a test that
shows the kernel call is made and reports its result).

To fill this in on a Linux pair (wired and Wi-Fi), use the same procedure as macOS: `iperf3 -s` on the receiver,
`iperf3 -c <ip> -t 30` on the sender, then `cargo xtask bench --remote <url>` (or `bench` for loopback) with the release
binary of the GUI flavour and of the musl flavour, and append rows here (date, commit, kernel, link, iperf3 MB/s,
alchemydrop MB/s, ratio, sender peak RSS). Also compare the musl build with the glibc one: musl's allocator is slower
for many small allocations, so the many-small-files scenario is the one to watch.
