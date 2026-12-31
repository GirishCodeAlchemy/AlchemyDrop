//! `doctor --probe`: does another device reach this computer?
//!
//! A tiny listener on the LAN address answers `GET /probe/<nonce>`. The user
//! opens the printed link (or scans the QR code) on a second device. A
//! connection from an address that is **not one of this computer's own** proves
//! that peer-to-peer traffic works on the network; if nobody shows up, the
//! network probably isolates clients. The probe only observes: it never
//! changes the firewall or tries to get around isolation.
//!
//! The listener speaks just enough HTTP for a browser, answers only the exact
//! nonce path, bounds request size and time, and caps concurrent connections.

use alchemydrop_core::{auth::canonical_ip, util};
use std::{
    collections::HashSet,
    io,
    net::{IpAddr, SocketAddr},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;

/// How long a hit is awaited.
pub const WAIT: Duration = Duration::from_mins(2);
/// Time a client gets to send its request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// Largest request we read.
const MAX_REQUEST: usize = 4096;
/// Concurrent connections served.
const MAX_CONNECTIONS: usize = 16;

/// A bound probe.
#[derive(Debug)]
pub struct Probe {
    listener: TcpListener,
    nonce: String,
    addr: SocketAddr,
}

/// How a wait ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// A different device opened the link.
    Hit(IpAddr),
    /// Nobody did in time.
    Timeout,
    /// Cancelled (Ctrl+C).
    Cancelled,
}

impl Probe {
    /// Binds on `ip`: the default share port when free, otherwise any free port.
    ///
    /// # Errors
    /// If no port can be bound.
    pub async fn bind(ip: IpAddr, preferred_port: u16) -> io::Result<Self> {
        let listener = match TcpListener::bind(SocketAddr::new(ip, preferred_port)).await {
            Ok(l) => l,
            Err(_) => TcpListener::bind(SocketAddr::new(ip, 0)).await?,
        };
        let addr = listener.local_addr()?;
        Ok(Self {
            listener,
            nonce: util::random_alnum(16),
            addr,
        })
    }

    /// The link the other device must open.
    pub fn url(&self) -> String {
        match self.addr.ip() {
            IpAddr::V4(ip) => format!("http://{ip}:{}/probe/{}", self.addr.port(), self.nonce),
            IpAddr::V6(ip) => format!("http://[{ip}]:{}/probe/{}", self.addr.port(), self.nonce),
        }
    }

    /// Serves until a device outside `own_ips` opens the link, `wait` passes or
    /// `cancel` fires. Requests from this computer itself are answered but do
    /// not count.
    pub async fn wait_for_peer(
        self,
        own_ips: &HashSet<IpAddr>,
        wait: Duration,
        cancel: &CancellationToken,
    ) -> Outcome {
        let (tx, mut rx) = mpsc::channel::<IpAddr>(4);
        let active = Arc::new(AtomicUsize::new(0));
        let own: Arc<HashSet<IpAddr>> =
            Arc::new(own_ips.iter().copied().map(canonical_ip).collect());
        let accept = {
            let nonce = self.nonce.clone();
            let cancel = cancel.clone();
            tokio::spawn(async move {
                loop {
                    let accepted = tokio::select! {
                        a = self.listener.accept() => a,
                        () = cancel.cancelled() => return,
                    };
                    let Ok((stream, peer)) = accepted else {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    };
                    if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                        active.fetch_sub(1, Ordering::SeqCst);
                        continue; // drop the stream: closes it
                    }
                    let (nonce, own, tx, active) = (
                        nonce.clone(),
                        Arc::clone(&own),
                        tx.clone(),
                        Arc::clone(&active),
                    );
                    tokio::spawn(async move {
                        if serve_one(stream, &nonce).await {
                            let ip = canonical_ip(peer.ip());
                            if !own.contains(&ip) {
                                let _ = tx.send(ip).await;
                            }
                        }
                        active.fetch_sub(1, Ordering::SeqCst);
                    });
                }
            })
        };
        let outcome = tokio::select! {
            hit = rx.recv() => hit.map_or(Outcome::Timeout, Outcome::Hit),
            () = tokio::time::sleep(wait) => Outcome::Timeout,
            () = cancel.cancelled() => Outcome::Cancelled,
        };
        accept.abort();
        outcome
    }
}

/// Answers one connection. Returns true when it asked for the right path.
async fn serve_one(mut stream: TcpStream, nonce: &str) -> bool {
    let Ok(Ok(request)) = tokio::time::timeout(REQUEST_TIMEOUT, read_head(&mut stream)).await
    else {
        return false;
    };
    let matched = request_path(&request).is_some_and(|p| p == format!("/probe/{nonce}"));
    let (status, body) = if matched {
        (
            "200 OK",
            "AlchemyDrop probe: this device can reach the computer running `alchemydrop doctor`.\n",
        )
    } else {
        ("404 Not Found", "not found\n")
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = tokio::time::timeout(REQUEST_TIMEOUT, async {
        stream.write_all(response.as_bytes()).await?;
        stream.shutdown().await
    })
    .await;
    matched
}

/// Reads up to the end of the request head (or [`MAX_REQUEST`] bytes).
async fn read_head(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(512);
    let mut chunk = [0u8; 512];
    while buf.len() < MAX_REQUEST && !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Ok(buf)
}

/// The path of a `GET` request line, if that is what `head` starts with.
fn request_path(head: &[u8]) -> Option<String> {
    let line_end = head.iter().position(|b| *b == b'\r' || *b == b'\n')?;
    let line = std::str::from_utf8(&head[..line_end]).ok()?;
    let mut parts = line.split(' ');
    (parts.next()? == "GET").then_some(())?;
    let target = parts.next()?;
    // Only HTTP/1.x, and nothing after the version.
    parts.next()?.starts_with("HTTP/1.").then_some(())?;
    parts.next().is_none().then_some(())?;
    Some(target.split(['?', '#']).next()?.to_string())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]
mod tests {
    use super::*;

    #[test]
    fn request_lines_are_parsed_strictly() {
        let p = |s: &str| request_path(s.as_bytes());
        assert_eq!(
            p("GET /probe/abc HTTP/1.1\r\nHost: x\r\n\r\n").as_deref(),
            Some("/probe/abc")
        );
        assert_eq!(
            p("GET /probe/abc?x=1 HTTP/1.0\r\n\r\n").as_deref(),
            Some("/probe/abc")
        );
        assert_eq!(p("POST /probe/abc HTTP/1.1\r\n\r\n"), None);
        assert_eq!(p("GET /probe/abc\r\n\r\n"), None);
        assert_eq!(p("GET /a b HTTP/1.1\r\n\r\n"), None);
        assert_eq!(p("garbage"), None);
        assert_eq!(p(""), None);
    }

    async fn fetch(addr: SocketAddr, path: &str) -> String {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(
            format!("GET {path} HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n").as_bytes(),
        )
        .await
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
    }

    fn loopback() -> IpAddr {
        "127.0.0.1".parse().unwrap()
    }

    #[tokio::test]
    async fn a_connection_from_another_address_is_a_hit() {
        let probe = Probe::bind(loopback(), 0).await.unwrap();
        let addr = probe.addr;
        let url = probe.url();
        assert!(url.starts_with(&format!("http://127.0.0.1:{}/probe/", addr.port())));
        let path = url
            .split_once(&addr.port().to_string())
            .unwrap()
            .1
            .to_string();
        // This computer's own address list does not contain loopback here, so the
        // test client counts as "a different device".
        let own: HashSet<IpAddr> = ["192.0.2.1".parse().unwrap()].into();
        let waiter = tokio::spawn(async move {
            probe
                .wait_for_peer(&own, Duration::from_secs(10), &CancellationToken::new())
                .await
        });
        let reply = fetch(addr, &path).await;
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        assert!(reply.contains("nosniff"));
        assert_eq!(waiter.await.unwrap(), Outcome::Hit(loopback()));
    }

    #[tokio::test]
    async fn this_computers_own_requests_and_wrong_paths_do_not_count() {
        let probe = Probe::bind(loopback(), 0).await.unwrap();
        let addr = probe.addr;
        let url = probe.url();
        let path = url
            .split_once(&addr.port().to_string())
            .unwrap()
            .1
            .to_string();
        let own: HashSet<IpAddr> = [loopback()].into();
        let waiter = tokio::spawn(async move {
            probe
                .wait_for_peer(&own, Duration::from_millis(600), &CancellationToken::new())
                .await
        });
        // a request from "ourselves" for the right path is answered but ignored
        assert!(fetch(addr, &path).await.starts_with("HTTP/1.1 200"));
        // a request for another path is a 404
        assert!(fetch(addr, "/probe/wrong")
            .await
            .starts_with("HTTP/1.1 404"));
        assert!(fetch(addr, "/").await.starts_with("HTTP/1.1 404"));
        assert_eq!(waiter.await.unwrap(), Outcome::Timeout);
    }

    #[tokio::test]
    async fn the_wrong_nonce_from_another_device_is_not_a_hit() {
        let probe = Probe::bind(loopback(), 0).await.unwrap();
        let addr = probe.addr;
        let own: HashSet<IpAddr> = HashSet::new();
        let waiter = tokio::spawn(async move {
            probe
                .wait_for_peer(&own, Duration::from_millis(500), &CancellationToken::new())
                .await
        });
        assert!(fetch(addr, "/probe/guess")
            .await
            .starts_with("HTTP/1.1 404"));
        assert_eq!(waiter.await.unwrap(), Outcome::Timeout);
    }

    #[tokio::test]
    async fn cancelling_ends_the_wait() {
        let probe = Probe::bind(loopback(), 0).await.unwrap();
        let cancel = CancellationToken::new();
        let c = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            c.cancel();
        });
        let out = probe
            .wait_for_peer(&HashSet::new(), Duration::from_secs(30), &cancel)
            .await;
        assert_eq!(out, Outcome::Cancelled);
    }

    #[tokio::test]
    async fn the_listener_is_gone_after_the_wait() {
        let probe = Probe::bind(loopback(), 0).await.unwrap();
        let addr = probe.addr;
        let _ = probe
            .wait_for_peer(
                &HashSet::new(),
                Duration::from_millis(50),
                &CancellationToken::new(),
            )
            .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(TcpStream::connect(addr).await.is_err());
    }

    #[tokio::test]
    async fn a_silent_client_cannot_hold_the_probe_open() {
        let probe = Probe::bind(loopback(), 0).await.unwrap();
        let addr = probe.addr;
        let _idle = TcpStream::connect(addr).await.unwrap();
        let out = probe
            .wait_for_peer(
                &HashSet::new(),
                Duration::from_millis(200),
                &CancellationToken::new(),
            )
            .await;
        assert_eq!(out, Outcome::Timeout);
    }
}
