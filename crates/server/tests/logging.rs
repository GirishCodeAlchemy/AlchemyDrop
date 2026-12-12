//! Secrets must never reach the logs (AGENTS.md §2.5). This file is its own
//! test binary so it can install a global tracing subscriber that captures
//! everything at TRACE level.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

mod common;

use common::{Harness, Options};
use std::{
    io,
    sync::{Arc, Mutex},
};
use tracing_subscriber::fmt::MakeWriter;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

struct Writer(Arc<Mutex<Vec<u8>>>);

impl io::Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Capture {
    type Writer = Writer;
    fn make_writer(&'a self) -> Writer {
        Writer(Arc::clone(&self.0))
    }
}

#[tokio::test]
async fn tokens_passwords_and_cookies_never_appear_in_logs() {
    let capture = Capture::default();
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(capture.clone())
            .finish(),
    )
    .unwrap();

    let password = "hunter2-very-secret";
    let h = Harness::start(Options {
        password: Some(password),
        ..Options::default()
    })
    .await;

    // a full flow: failed + successful logins, listing, download, bad requests
    let _ = h
        .post_json(
            &h.api("session"),
            r#"{"token":"wrong-token-value","password":"wrong-password-value"}"#,
            &[],
        )
        .await;
    let cookie = h.login_with(Some(password)).await;
    let session_value = cookie.split_once('=').unwrap().1.to_string();
    let _ = h.get_authed(&cookie, &h.api("list?path=share")).await;
    let _ = h
        .get_authed(
            &cookie,
            &format!("{}&dl=1", h.api("file?path=share/hello.txt")),
        )
        .await;
    let _ = h
        .get_authed(&cookie, &h.api("file?path=../../etc/passwd"))
        .await;
    let _ = h
        .get(
            &h.api("list"),
            &[("Cookie", "ad_sid_x=forged-cookie-value")],
        )
        .await;

    // let spawned tasks flush their log lines
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap()).to_string();
    assert!(
        !logs.is_empty(),
        "the capture subscriber saw nothing; the test proves nothing"
    );
    assert!(
        logs.contains("request"),
        "expected request logs, got: {logs}"
    );
    for secret in [
        h.token.as_str(),
        password,
        "wrong-token-value",
        "wrong-password-value",
        session_value.as_str(),
        "forged-cookie-value",
    ] {
        assert!(
            !logs.contains(secret),
            "secret {secret:?} leaked into the logs:\n{logs}"
        );
    }
    // query strings (which carry paths) are not logged either
    assert!(
        !logs.contains("passwd"),
        "request query leaked into the logs"
    );
}
