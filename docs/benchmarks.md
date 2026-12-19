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

