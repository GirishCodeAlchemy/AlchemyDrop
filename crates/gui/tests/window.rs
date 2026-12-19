//! Navigation guard and remembered window geometry.
#![allow(
    missing_docs,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods
)]

use alchemydrop_gui::window::{
    is_allowed_navigation, load, save, MonitorRect, SavedGeometry, DEFAULT_SIZE, MIN_SIZE,
};
use tauri::Url;

fn url(text: &str) -> Url {
    Url::parse(text).unwrap()
}

#[test]
fn only_the_bundled_origin_may_be_loaded() {
    for ok in [
        "tauri://localhost/index.html",
        "tauri://localhost/",
        "http://tauri.localhost/index.html",
        "https://tauri.localhost/",
    ] {
        assert!(is_allowed_navigation(&url(ok)), "{ok}");
    }
    for bad in [
        "https://example.com/",
        "http://192.168.1.20:47800/s/abc",
        "http://127.0.0.1:47801/admin",
        "http://localhost:1420/",
        "https://tauri.localhost.evil.example/",
        "http://evil.example/tauri.localhost",
        "tauri://evil/",
        "file:///etc/passwd",
        "about:blank",
        "javascript:alert(1)",
        "data:text/html,hi",
        "blob:tauri://localhost/x",
        "ftp://tauri.localhost/",
    ] {
        assert!(!is_allowed_navigation(&url(bad)), "{bad}");
    }
}

fn monitor(x: i32, y: i32, w: u32, h: u32) -> MonitorRect {
    MonitorRect {
        x,
        y,
        width: w,
        height: h,
    }
}

#[test]
fn saved_geometry_is_restored_only_when_it_still_fits() {
    let screens = [monitor(0, 0, 2560, 1440)];
    let good = SavedGeometry {
        width: 1200.0,
        height: 800.0,
        x: Some(100),
        y: Some(80),
    };
    assert_eq!(good.sanitized(&screens), good);

    // The monitor it was on is gone: size is kept, position is dropped (the window centers).
    let gone = SavedGeometry {
        x: Some(4000),
        y: Some(100),
        ..good
    };
    let fixed = gone.sanitized(&screens);
    assert_eq!((fixed.x, fixed.y), (None, None));
    assert_eq!((fixed.width, fixed.height), (1200.0, 800.0));

    // A second monitor to the left (negative coordinates) is honored when present.
    let left = SavedGeometry {
        x: Some(-1500),
        y: Some(50),
        ..good
    };
    assert_eq!(
        left.sanitized(&[monitor(-1920, 0, 1920, 1080), screens[0]])
            .x,
        Some(-1500)
    );
    assert_eq!(left.sanitized(&screens).x, None);

    // Garbage sizes are brought back into range.
    let tiny = SavedGeometry {
        width: 10.0,
        height: -5.0,
        x: None,
        y: None,
    }
    .sanitized(&screens);
    assert_eq!((tiny.width, tiny.height), MIN_SIZE);
    let huge = SavedGeometry {
        width: 1e9,
        height: 1e9,
        x: None,
        y: None,
    }
    .sanitized(&screens);
    assert!(huge.width <= 10_000.0 && huge.height <= 10_000.0);
    let nan = SavedGeometry {
        width: f64::NAN,
        height: f64::INFINITY,
        x: None,
        y: None,
    }
    .sanitized(&screens);
    assert_eq!((nan.width, nan.height), DEFAULT_SIZE);
}

#[test]
fn geometry_round_trips_through_the_state_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested").join("window.json");
    assert_eq!(load(&path), None, "no file yet");
    let g = SavedGeometry {
        width: 1000.5,
        height: 700.0,
        x: Some(-20),
        y: Some(40),
    };
    save(&path, &g).unwrap();
    assert_eq!(load(&path), Some(g));
    // Overwrites cleanly and leaves no temporary file behind.
    let g2 = SavedGeometry { width: 900.0, ..g };
    save(&path, &g2).unwrap();
    assert_eq!(load(&path), Some(g2));
    let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["window.json"]);
}

#[test]
fn corrupt_or_oversized_state_files_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("window.json");
    std::fs::write(&path, "{ not json").unwrap();
    assert_eq!(load(&path), None);
    std::fs::write(&path, vec![b' '; 1024 * 1024]).unwrap();
    assert_eq!(load(&path), None);
    std::fs::write(
        &path,
        r#"{"width":1,"height":2,"x":null,"y":null,"extra":1}"#,
    )
    .unwrap();
    assert!(load(&path).is_some(), "unknown fields do not break loading");
}
