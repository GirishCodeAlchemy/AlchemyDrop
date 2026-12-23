//! `get` over plain http must not need a system CA bundle (found in a bare
//! Debian 12 container, which has no `/etc/ssl/certs`: the HTTP client
//! failed to build with "builder error" even though no TLS is involved).
//!
//! This file holds a single test on purpose: it points the root-store
//! variables at nothing for the whole process, which is only safe when no
//! other test shares the process.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::format_collect,
    clippy::semicolon_if_nothing_returned,
    clippy::duration_suboptimal_units,
    clippy::unnecessary_debug_formatting,
    missing_docs
)]

mod common;

use alchemydrop_client::{run, Event, GetOptions, Reporter, ShareUrl};
use common::{expected_hashes, tree_hashes, Server, ServerOptions};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

struct Quiet;
impl Reporter for Quiet {
    fn event(&self, _event: Event) {}
}

#[tokio::test]
async fn plain_http_get_works_without_any_system_root_certificates() {
    // rustls' native-roots loader (used on Linux and by default by reqwest)
    // honours these; both point to nothing, like a machine without
    // `ca-certificates`. Nothing else runs in this process.
    std::env::set_var("SSL_CERT_FILE", "/nonexistent/ca-bundle.pem");
    std::env::set_var("SSL_CERT_DIR", "/nonexistent/certs");

    let s = Server::start(ServerOptions::default()).await;
    let out = tempfile::tempdir().unwrap();
    let mut o = GetOptions::new(ShareUrl::parse(&s.url()).unwrap(), out.path().to_path_buf());
    o.segment_min = 1024 * 1024;
    let summary = run(o, Arc::new(Quiet), CancellationToken::new())
        .await
        .expect("http get must not depend on system roots");
    assert_eq!(summary.files_failed, 0, "{:?}", summary.failures);
    let got: std::collections::BTreeMap<_, _> = tree_hashes(out.path())
        .into_iter()
        .filter(|(k, _)| !k.starts_with(".alchemydrop/"))
        .collect();
    assert_eq!(got, expected_hashes(&s.root));
}
