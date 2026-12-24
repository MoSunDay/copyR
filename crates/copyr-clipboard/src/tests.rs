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

#[test]
fn nonblocking_pipe_streams_large_payload_across_slow_xwayland_incr_reader() {
    use std::io::Read;
    use std::os::fd::AsRawFd;

    let (read_fd, write_fd) = crate::pipe::create_cloexec_pipe().expect("pipe");
    // Mirror wlroots xwayland/selection/outgoing.c:294 setting O_NONBLOCK on write_fd.
    let flags = unsafe { libc::fcntl(write_fd.as_raw_fd(), libc::F_GETFL) };
    assert!(flags >= 0);
    assert_eq!(
        unsafe {
            libc::fcntl(
                write_fd.as_raw_fd(),
                libc::F_SETFL,
                flags | libc::O_NONBLOCK,
            )
        },
        0
    );

    // 512 KiB (> 8x Linux pipe buffer) forces repeated EAGAIN/WouldBlock backpressure.
    let expected: Vec<u8> = (0..(512 * 1024)).map(|i| (i % 251) as u8).collect();
    crate::pipe::spawn_write_fd(write_fd, std::sync::Arc::new(expected.clone()));

    let mut reader = std::fs::File::from(read_fd);
    let mut received = Vec::with_capacity(expected.len());
    let mut chunk = [0u8; 32 * 1024];
    loop {
        let n = reader.read(&mut chunk).expect("read chunk");
        if n == 0 {
            break;
        }
        received.extend_from_slice(&chunk[..n]);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(received.len(), expected.len());
    assert_eq!(received, expected);
}

#[test]
fn xwayland_advertised_mimes_and_on_demand_bmp_jpeg_encoding_work() {
    let text_payload = make_text_payload(String::from("微信剪贴板测试"));
    let text_mimes = advertised_mimes_for_payload(&text_payload);
    assert!(text_mimes.contains(&"text/plain;charset=utf-8"));
    assert!(text_mimes.contains(&"UTF8_STRING"));
    assert!(text_mimes.contains(&"STRING"));
    assert!(text_mimes.contains(&"TEXT"));

    let png = sample_png(32, 24);
    let img_payload = make_image_payload(png.clone(), 32, 24);
    let img_mimes = advertised_mimes_for_payload(&img_payload);
    assert!(img_mimes.contains(&"image/png"));
    assert!(img_mimes.contains(&"image/bmp"));
    assert!(img_mimes.contains(&"image/jpeg"));

    assert_eq!(encode_payload_for_mime(&img_payload, "image/png"), png);
    let bmp = encode_payload_for_mime(&img_payload, "image/bmp");
    assert!(bmp.starts_with(b"BM"));
    let jpg = encode_payload_for_mime(&img_payload, "image/jpeg");
    assert!(jpg.starts_with(&[0xFF, 0xD8]));
}

#[test]
fn file_uri_payload_encodes_utf8_spaces_and_serves_uri_gnome_and_plain_mimes() {
    let path = String::from("/home/m/Videos/录屏 clip 01.mp4");
    let uri = path_to_file_uri(&path);
    assert_eq!(
        uri,
        "file:///home/m/Videos/%E5%BD%95%E5%B1%8F%20clip%2001.mp4"
    );

    let payload = make_file_uri_payload(path.clone(), String::from("abc123"));
    let mimes = advertised_mimes_for_payload(&payload);
    assert!(mimes.contains(&"text/uri-list"));
    assert!(mimes.contains(&"x-special/gnome-copied-files"));
    assert!(mimes.contains(&"text/plain;charset=utf-8"));
    assert!(mimes.contains(&INTERNAL_MARKER_MIME));

    assert_eq!(
        String::from_utf8(encode_payload_for_mime(&payload, "text/uri-list")).unwrap(),
        format!("{uri}\r\n")
    );
    assert_eq!(
        String::from_utf8(encode_payload_for_mime(
            &payload,
            "x-special/gnome-copied-files"
        ))
        .unwrap(),
        format!("copy\n{uri}")
    );
    assert_eq!(
        String::from_utf8(encode_payload_for_mime(
            &payload,
            "text/plain;charset=utf-8"
        ))
        .unwrap(),
        path
    );
    assert_eq!(
        encode_payload_for_mime(&payload, INTERNAL_MARKER_MIME),
        b"copyr"
    );
}

#[test]
fn png_ihdr_fast_path_text_fallback_and_blocking_pipe_timeout_work() {
    let png = sample_png(96, 64);
    assert_eq!(parse_png_ihdr(&png), Some((96, 64)));
    assert_eq!(parse_png_ihdr(b"not-a-png"), None);
    let norm = normalize_image_to_png("image/png", &png, DEFAULT_MAX_PAYLOAD_BYTES).expect("norm");
    assert!(matches!(
        norm,
        ClipboardPayload::ImagePng {
            width: 96,
            height: 64,
            ..
        }
    ));

    // Image + text offer keeps images first and retains text as fallback.
    let mixed = vec![
        String::from("image/png"),
        String::from("text/plain;charset=utf-8"),
    ];
    let chain = select_candidate_mimes(&mixed);
    assert_eq!(chain.len(), 2);
    assert!(matches!(chain[0], MimeChoice::Image { .. }));
    assert!(matches!(chain[1], MimeChoice::Text { .. }));

    // Blocking pipe with unread peer must enforce O_NONBLOCK and time out cleanly.
    let (_read_fd, write_fd) = crate::pipe::create_cloexec_pipe().expect("pipe");
    let big = vec![0x5Au8; 512 * 1024];
    let t0 = std::time::Instant::now();
    let res = crate::pipe::write_all_nonblocking_fd(write_fd, &big, Duration::from_millis(40));
    assert!(
        res.is_err(),
        "expected timeout error on stalled blocking peer"
    );
    assert!(t0.elapsed() < Duration::from_millis(500));
}
