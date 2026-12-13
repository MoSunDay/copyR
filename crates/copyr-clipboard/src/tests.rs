use std::io::Cursor;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use image::{ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};

use super::*;
use crate::pipe::{create_cloexec_pipe, read_fd_with_timeout, spawn_write_fd};

fn sample_png(w: u32, h: u32) -> Vec<u8> {
    let mut img = RgbaImage::new(w, h);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = Rgba([x as u8, y as u8, 200, 255]);
    }
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png).expect("png");
    out.into_inner()
}

fn sample_bmp(w: u32, h: u32) -> Vec<u8> {
    let mut img = RgbImage::new(w, h);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = Rgb([x as u8, 120, y as u8]);
    }
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Bmp).expect("bmp");
    out.into_inner()
}

#[test]
fn image_mime_takes_priority_over_html_and_plain_text() {
    let mimes = vec![
        String::from("text/html"),
        String::from("text/plain;charset=utf-8"),
        String::from("image/jpeg"),
        String::from("image/png"),
    ];
    assert_eq!(
        select_preferred_mime(&mimes),
        Some(MimeChoice::Image {
            mime: String::from("image/png")
        })
    );

    let text_only = vec![String::from("text/plain"), String::from("UTF8_STRING")];
    assert_eq!(
        select_preferred_mime(&text_only),
        Some(MimeChoice::Text {
            mime: String::from("UTF8_STRING")
        })
    );
}

#[test]
fn detects_internal_offers_and_password_manager_hints() {
    assert!(is_internal_offer(&[
        String::from("image/png"),
        String::from(INTERNAL_MARKER_MIME),
    ]));
    assert!(!is_internal_offer(&[String::from("image/png")]));
    assert!(has_unconditional_secret_mime(&[String::from(
        KEEPASS_SECRET_MIME
    )]));
    assert!(has_password_hint_mime(&[String::from(PASSWORD_HINT_MIME)]));
    assert!(is_secret_hint_bytes(b"secret\n"));
    assert!(!is_secret_hint_bytes(b"public"));
}

#[test]
fn normalizes_bmp_and_preserves_lossless_png() {
    let png = sample_png(32, 24);
    let out_png = normalize_image_to_png("image/png", &png, DEFAULT_MAX_PAYLOAD_BYTES)
        .expect("png passthrough");
    match out_png {
        ClipboardPayload::ImagePng {
            png_bytes,
            width,
            height,
            ..
        } => {
            assert_eq!((width, height), (32, 24));
            assert_eq!(png_bytes, png);
        }
        other => panic!("expected ImagePng, got {other:?}"),
    }

    let bmp = sample_bmp(40, 20);
    let out_from_bmp = normalize_image_to_png("image/bmp", &bmp, DEFAULT_MAX_PAYLOAD_BYTES)
        .expect("bmp normalized to png");
    match out_from_bmp {
        ClipboardPayload::ImagePng {
            png_bytes,
            width,
            height,
            ..
        } => {
            assert_eq!((width, height), (40, 20));
            assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        }
        other => panic!("expected ImagePng, got {other:?}"),
    }

    assert!(matches!(
        normalize_image_to_png("image/png", &png, 10),
        Err(ClipboardError::PayloadTooLarge(10))
    ));
}

#[test]
fn pipe_roundtrip_enforces_limits_and_timeouts() {
    let payload: Vec<u8> = (0..128 * 1024).map(|i| (i % 251) as u8).collect();
    let (r, w) = create_cloexec_pipe().expect("pipe");
    spawn_write_fd(w, Arc::new(payload.clone()));
    let got = read_fd_with_timeout(r, 256 * 1024, Duration::from_secs(2)).expect("read pipe");
    assert_eq!(got, payload);

    // Timeout when write end remains open without data.
    let (r2, _keep_open) = create_cloexec_pipe().expect("pipe2");
    let err = read_fd_with_timeout(r2, 1024, Duration::from_millis(60));
    assert!(matches!(err, Err(ClipboardError::ReadTimeout(_))));

    // Size cap enforcement.
    let (r3, w3) = create_cloexec_pipe().expect("pipe3");
    spawn_write_fd(w3, Arc::new(vec![7u8; 4096]));
    let err_cap = read_fd_with_timeout(r3, 512, Duration::from_secs(1));
    assert!(matches!(err_cap, Err(ClipboardError::PayloadTooLarge(512))));
}

#[test]
#[ignore = "interacts with live Wayland desktop clipboard"]
fn live_wayland_monitor_and_serve_text_and_png() {
    let (tx, rx) = mpsc::channel();
    let handle = spawn_wayland_clipboard(default_monitor_options(), tx)
        .expect("connect to live Wayland compositor");
    let proto = active_protocol(&handle);
    eprintln!("live Wayland negotiated protocol: {proto:?}");
    assert!(matches!(
        proto,
        DataControlProtocol::ExtV1 | DataControlProtocol::WlrV1
    ));

    // Preserve previous clipboard and drain any startup initial-selection event.
    let prev = read_current_payload(&handle).ok().flatten();
    while rx.try_recv().is_ok() {}

    // 1. Set text via copyR and verify via `wl-paste` (no self-capture loop).
    let expected_text = String::from("copyR-live-wayland-text-测试-02-1");
    set_clipboard_payload(&handle, make_text_payload(expected_text.clone())).expect("set text");
    let out = std::process::Command::new("wl-paste")
        .arg("--no-newline")
        .output()
        .expect("run wl-paste");
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected_text);
    // Internal marker prevents copyR from capturing its own selection.
    assert!(
        rx.recv_timeout(Duration::from_millis(80)).is_err(),
        "expected no self-capture event after set_clipboard_payload"
    );

    // 2. Set PNG via copyR and verify exact PNG bytes via `wl-paste --type image/png`.
    let png = sample_png(48, 32);
    set_clipboard_payload(&handle, make_image_payload(png.clone(), 48, 32)).expect("set png");
    let out_png = std::process::Command::new("wl-paste")
        .args(["--type", "image/png"])
        .output()
        .expect("run wl-paste image/png");
    assert!(out_png.status.success());
    assert_eq!(out_png.stdout, png);

    // 3. External `wl-copy` text must be captured by our monitor.
    while rx.try_recv().is_ok() {}
    let ext_text = "copyR-external-capture-02-1";
    let status = std::process::Command::new("wl-copy")
        .arg(ext_text)
        .status()
        .expect("run wl-copy");
    assert!(status.success());
    let mut got_text = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        if let Ok(ClipboardEvent::Captured(ClipboardPayload::Text { text, .. })) =
            rx.recv_timeout(Duration::from_millis(200))
        {
            if text == ext_text {
                got_text = true;
                break;
            }
        }
    }
    assert!(got_text, "expected external wl-copy text to be captured");

    // 4. External `wl-copy --type image/png` must be captured with exact bytes and dimensions.
    let ext_png = sample_png(64, 40);
    let mut child = std::process::Command::new("wl-copy")
        .args(["--type", "image/png"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("spawn wl-copy png");
    {
        use std::io::Write;
        child
            .stdin
            .as_mut()
            .expect("stdin")
            .write_all(&ext_png)
            .expect("write png");
    }
    assert!(child.wait().expect("wait wl-copy png").success());
    let mut got_png = false;
    let deadline_png = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < deadline_png {
        if let Ok(ClipboardEvent::Captured(ClipboardPayload::ImagePng {
            png_bytes,
            width,
            height,
            ..
        })) = rx.recv_timeout(Duration::from_millis(200))
        {
            if png_bytes == ext_png && width == 64 && height == 40 {
                got_png = true;
                break;
            }
        }
    }
    assert!(got_png, "expected external wl-copy PNG to be captured");

    // Restore prior clipboard if present.
    if let Some(prior) = prev {
        let _ = set_clipboard_payload(&handle, prior);
    }
    shutdown_clipboard(handle);
}
