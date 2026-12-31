//! Command logic, drop handling and the close lifecycle, against a real
//! `AdminService` and no window.
#![allow(
    missing_docs,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods
)]

mod common;

use alchemydrop_gui::{
    active_transfers, close_prompt,
    dnd::handle_drop,
    ops::{self, check_path_text, CmdError},
    shutdown_all, GuiContext, GuiError, NO_WINDOW_ENV,
};
use alchemydrop_server::dto::{CreateShareBody, ShareSettingsPatchBody};
use common::fixture;
use std::fs;
use tokio_util::sync::CancellationToken;

fn body(paths: &[&std::path::Path]) -> CreateShareBody {
    CreateShareBody {
        paths: paths
            .iter()
            .map(|p| p.to_str().unwrap().to_string())
            .collect(),
        password: None,
        expires_in_secs: None,
        max_downloads: None,
        label: None,
    }
}

fn patch(json: &str) -> ShareSettingsPatchBody {
    serde_json::from_str(json).unwrap()
}

#[tokio::test]
async fn create_update_status_log_stop_and_kick() {
    let f = fixture();
    let created = ops::create_share(&f.admin, body(&[&f.docs])).await.unwrap();
    assert!(created.url.contains("#k="));
    assert_eq!(ops::list_shares(&f.admin).len(), 1);
    assert_eq!(ops::info(&f.admin).host, "test-host");

    // Update: set a password and a limit, then clear the limit.
    let status = ops::update_share(
        &f.admin,
        &created.id,
        patch(r#"{"password":"hunter2","max_downloads":3}"#),
    )
    .await
    .unwrap();
    assert!(status.summary.password_set);
    assert_eq!(status.summary.max_downloads, Some(3));
    let status = ops::update_share(&f.admin, &created.id, patch(r#"{"max_downloads":null}"#))
        .await
        .unwrap();
    assert_eq!(status.summary.max_downloads, None);
    assert!(status.summary.password_set, "absent fields stay unchanged");

    // Status and access log.
    assert_eq!(
        ops::status(&f.admin, &created.id).unwrap().summary.id,
        created.id
    );
    assert!(ops::access_log(&f.admin, &created.id, Some(10))
        .unwrap()
        .is_empty());
    assert!(
        ops::access_log(&f.admin, &created.id, Some(0)).is_ok(),
        "limit is clamped"
    );

    // Kick a receiver.
    let id = alchemydrop_core::admin::ShareId::from_text(created.id.clone());
    let session = f.connect(&id);
    ops::kick(&f.admin, &session.id).await.unwrap();
    assert!(session.cancel.is_cancelled());
    assert_eq!(
        ops::kick(&f.admin, "no-such-session")
            .await
            .unwrap_err()
            .code,
        "not_found"
    );

    // Stop.
    ops::stop_share(&f.admin, &created.id).await.unwrap();
    assert!(ops::list_shares(&f.admin).is_empty());
    assert_eq!(
        ops::stop_share(&f.admin, &created.id)
            .await
            .unwrap_err()
            .code,
        "not_found"
    );
    assert_eq!(
        ops::status(&f.admin, &created.id).unwrap_err().code,
        "not_found"
    );
}

#[tokio::test]
async fn invalid_paths_are_rejected_before_and_by_the_core() {
    let f = fixture();

    // Rejected by the window layer.
    for bad in [
        String::new(),
        "relative/dir".to_string(),
        "./docs".to_string(),
        format!("{}/../docs", f.docs.display()),
        format!("{}/a\0b", f.docs.display()),
        "x".repeat(5000),
    ] {
        let err = ops::create_share(
            &f.admin,
            CreateShareBody {
                paths: vec![bad.clone()],
                ..body(&[])
            },
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "bad_request", "{bad:?}");
    }
    assert_eq!(
        ops::create_share(&f.admin, body(&[]))
            .await
            .unwrap_err()
            .code,
        "bad_request",
        "no paths"
    );

    // Rejected by the core's checks (the same as the CLI).
    let hidden = f.base.join(".ssh");
    fs::create_dir(&hidden).unwrap();
    let missing = f.base.join("nope");
    for (path, code) in [
        (&hidden, "hidden_or_symlink_root"),
        (&missing, "invalid_path"),
    ] {
        let err = ops::create_share(&f.admin, body(&[path]))
            .await
            .unwrap_err();
        assert_eq!(&err.code, code, "{path:?}");
    }
    #[cfg(unix)]
    {
        let link = f.base.join("link");
        std::os::unix::fs::symlink(&f.docs, &link).unwrap();
        let err = ops::create_share(&f.admin, body(&[&link]))
            .await
            .unwrap_err();
        assert_eq!(err.code, "hidden_or_symlink_root");
    }
    assert!(ops::list_shares(&f.admin).is_empty(), "nothing was shared");

    // Limits.
    let too_long = CreateShareBody {
        password: Some("p".repeat(2000)),
        ..body(&[&f.docs])
    };
    assert_eq!(
        ops::create_share(&f.admin, too_long)
            .await
            .unwrap_err()
            .code,
        "bad_request"
    );
    let far = CreateShareBody {
        expires_in_secs: Some(u64::MAX),
        ..body(&[&f.docs])
    };
    assert_eq!(
        ops::create_share(&f.admin, far).await.unwrap_err().code,
        "bad_request"
    );
    let zero = CreateShareBody {
        max_downloads: Some(0),
        ..body(&[&f.docs])
    };
    assert_eq!(
        ops::create_share(&f.admin, zero).await.unwrap_err().code,
        "bad_request"
    );
}

#[test]
fn path_text_checks() {
    assert!(check_path_text("/Users/me/Documents").is_ok());
    for bad in ["", "docs", "../x", "/a/../b", "/a\0"] {
        assert!(check_path_text(bad).is_err(), "{bad:?}");
    }
}

#[tokio::test]
async fn open_receiver_url_only_serves_urls_the_server_built() {
    let f = fixture();
    let created = ops::create_share(&f.admin, body(&[&f.docs])).await.unwrap();

    let url = ops::receiver_url(&f.admin, &created.id).unwrap();
    assert_eq!(url, created.url, "exactly the link the server built");
    assert!(url.starts_with("http://192.168.1.20:47800/s/"));

    // Unknown ids and anything that merely looks like a URL are refused.
    for bad in [
        "unknown",
        "",
        "http://evil.example/",
        "../etc",
        "file:///etc/passwd",
    ] {
        let err: CmdError = ops::receiver_url(&f.admin, bad).unwrap_err();
        assert_eq!(err.code, "not_found", "{bad:?}");
    }

    // An ended share has no link any more.
    ops::stop_share(&f.admin, &created.id).await.unwrap();
    assert_eq!(
        ops::receiver_url(&f.admin, &created.id).unwrap_err().code,
        "not_found"
    );
}

#[test]
fn copy_text_is_size_limited() {
    assert!(ops::check_copy_text("http://192.168.1.20:47800/s/x#k=y").is_ok());
    assert!(ops::check_copy_text(&"x".repeat(ops::MAX_COPY_BYTES + 1)).is_err());
}

#[test]
fn errors_serialize_as_code_and_message() {
    let json = serde_json::to_value(CmdError::from(
        alchemydrop_core::admin::AdminError::NotFound,
    ))
    .unwrap();
    assert_eq!(
        json,
        serde_json::json!({ "code": "not_found", "message": "not found" })
    );
}

#[tokio::test]
async fn dropping_files_reports_each_bad_path_and_shares_the_rest() {
    let f = fixture();
    let hidden = f.base.join(".ssh");
    fs::create_dir(&hidden).unwrap();
    let missing = f.base.join("gone.txt");
    let file = f.docs.join("a.txt");

    let report = handle_drop(
        &f.admin,
        vec![hidden.clone(), f.docs.clone(), missing, file],
    )
    .await;
    assert!(report.created.is_some());
    assert_eq!(report.errors.len(), 2);
    let ssh = report.errors.iter().find(|e| e.name == ".ssh").unwrap();
    assert_eq!(ssh.code, "hidden_or_symlink_root");
    assert!(ssh.message.contains("hidden"), "{}", ssh.message);
    assert!(report
        .errors
        .iter()
        .any(|e| e.name == "gone.txt" && e.code == "invalid_path"));
    let shares = ops::list_shares(&f.admin);
    assert_eq!(shares.len(), 1);
    assert_eq!(shares[0].roots.len(), 2, "folder and file were shared");

    // Nothing usable: no share, every path reported.
    let report = handle_drop(&f.admin, vec![hidden, "relative".into()]).await;
    assert!(report.created.is_none());
    assert_eq!(report.errors.len(), 2);
    assert_eq!(ops::list_shares(&f.admin).len(), 1);

    // An empty drop does nothing.
    assert_eq!(
        handle_drop(&f.admin, vec![]).await,
        alchemydrop_gui::dnd::DropReport::default()
    );
}

#[tokio::test]
async fn closing_stops_every_share_and_cancels_the_program() {
    let f = fixture();
    let a = ops::create_share(&f.admin, body(&[&f.docs])).await.unwrap();
    let _b = ops::create_share(&f.admin, body(&[&f.docs.join("a.txt")]))
        .await
        .unwrap();
    assert_eq!(active_transfers(&f.admin), 0);

    let id = alchemydrop_core::admin::ShareId::from_text(a.id.clone());
    let session = f.connect(&id);
    let _download = f.start_transfer(&id, &session);
    assert_eq!(active_transfers(&f.admin), 1, "the confirmation is needed");
    assert!(close_prompt(1).starts_with("1 download is"));
    assert!(close_prompt(3).starts_with("3 downloads are"));

    let token = CancellationToken::new();
    let started = std::time::Instant::now();
    shutdown_all(&f.admin, &token).await;
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert!(token.is_cancelled());
    assert!(ops::list_shares(&f.admin).is_empty());
    assert!(session.cancel.is_cancelled(), "the download was cut");
}

#[tokio::test]
async fn run_reports_unavailable_when_no_window_can_be_made() {
    // The only test that touches this variable.
    std::env::set_var(NO_WINDOW_ENV, "1");
    let f = fixture();
    let handle = tokio::runtime::Handle::current();
    let result = alchemydrop_gui::run(GuiContext {
        admin: f.admin.clone(),
        runtime: handle,
        shutdown: CancellationToken::new(),
        initial_share: None,
    });
    std::env::remove_var(NO_WINDOW_ENV);
    match result {
        Err(GuiError::Unavailable(reason)) => assert!(reason.contains(NO_WINDOW_ENV), "{reason}"),
        other => panic!("expected Unavailable, got {other:?}"),
    }
}
