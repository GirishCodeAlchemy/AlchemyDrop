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

