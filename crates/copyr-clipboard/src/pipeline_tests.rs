use std::io::Cursor;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use copyr_core::{default_history_policy, empty_history, ItemContent, ItemSource};
use image::{ImageFormat, Rgba, RgbaImage};

use super::*;

fn make_unique_png(seed: u8, w: u32, h: u32) -> Vec<u8> {
    let mut img = RgbaImage::new(w, h);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = Rgba([
            (x as u8).wrapping_add(seed),
            (y as u8).wrapping_add(seed.wrapping_mul(5)),
            seed,
            255,
        ]);
    }
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png).expect("png");
    out.into_inner()
}

#[test]
fn captures_twenty_distinct_images_without_drops_or_duplicates() {
    let policy = default_history_policy();
    let cfg = default_pipeline_config();
    let mut pipe = init_pipeline(true);
    let mut hist = empty_history();

    for i in 0..20u8 {
        let png = make_unique_png(i, 64, 48);
        let ev = ClipboardEvent::Captured(make_image_payload(png, 64, 48));
        let out =
            ingest_clipboard_event(&pipe, &hist, ev, &policy, &cfg, 1_000 + u64::from(i) * 500);
        pipe = out.pipeline;
        hist = out.history;
        assert!(matches!(out.action, IngestAction::StoreImage { .. }));
    }

    assert_eq!(hist.items.len(), 20);
    assert_eq!(pipe.stats.captured_images, 20);
    assert_eq!(pipe.stats.suppressed_duplicates, 0);
}

#[test]
fn screenshot_arms_self_suppression_preventing_double_entry_from_echo() {
    let policy = default_history_policy();
    let cfg = default_pipeline_config();
    let pipe = init_pipeline(true);
    let hist = empty_history();

    let shot = make_unique_png(99, 300, 200);
    let out1 = ingest_screenshot_png(&pipe, &hist, shot.clone(), 300, 200, &policy, &cfg, 10_000);
    assert!(matches!(
        out1.action,
        IngestAction::StoreImage {
            id: 1,
            width: 300,
            height: 200,
            ..
        }
    ));
    assert_eq!(out1.history.items.len(), 1);
    assert_eq!(out1.history.items[0].source, ItemSource::Screenshot);

    // Simulated external bridge echoing the exact PNG 180ms later without INTERNAL_MARKER_MIME.
    let echo = ClipboardEvent::Captured(make_image_payload(shot, 300, 200));
    let out2 = ingest_clipboard_event(&out1.pipeline, &out1.history, echo, &policy, &cfg, 10_180);
    assert_eq!(out2.action, IngestAction::NoOp(SkipReason::SelfSuppressed));
    assert_eq!(out2.history.items.len(), 1);
    assert_eq!(out2.pipeline.stats.suppressed_duplicates, 1);
}

#[test]
fn debounces_burst_events_and_respects_pause_toggle_and_sensitivity() {
    let policy = default_history_policy();
    let cfg = default_pipeline_config();
    let pipe = init_pipeline(true);
    let hist = empty_history();

    // First text capture succeeds.
    let o1 = ingest_clipboard_event(
        &pipe,
        &hist,
        ClipboardEvent::Captured(make_text_payload("burst".into())),
        &policy,
        &cfg,
        1_000,
    );
    assert!(matches!(o1.action, IngestAction::StoreText { id: 1, .. }));

    // Identical burst 40ms later (< 150ms debounce) is ignored.
    let o2 = ingest_clipboard_event(
        &o1.pipeline,
        &o1.history,
        ClipboardEvent::Captured(make_text_payload("burst".into())),
        &policy,
        &cfg,
        1_040,
    );
    assert_eq!(o2.action, IngestAction::NoOp(SkipReason::Debounced));

    // Sensitive event is skipped cleanly.
    let o3 = ingest_clipboard_event(
        &o2.pipeline,
        &o2.history,
        ClipboardEvent::SkippedSensitive,
        &policy,
        &cfg,
        1_200,
    );
    assert_eq!(o3.action, IngestAction::NoOp(SkipReason::Sensitive));
    assert_eq!(o3.pipeline.stats.skipped_sensitive, 1);

    // Pause recording (Ctrl+Shift+X): external clipboard ignored, explicit screenshot still saved.
    let paused = toggle_storing(&o3.pipeline);
    assert!(!paused.storing_enabled);
    let o4 = ingest_clipboard_event(
        &paused,
        &o3.history,
        ClipboardEvent::Captured(make_text_payload("while-paused".into())),
        &policy,
        &cfg,
        2_000,
    );
    assert_eq!(o4.action, IngestAction::NoOp(SkipReason::Paused));
    assert_eq!(o4.history.items.len(), 1);

    let shot = make_unique_png(7, 120, 80);
    let o5 = ingest_screenshot_png(
        &o4.pipeline,
        &o4.history,
        shot,
        120,
        80,
        &policy,
        &cfg,
        2_100,
    );
    assert!(matches!(o5.action, IngestAction::StoreImage { id: 2, .. }));
    assert_eq!(o5.history.items.len(), 2);

    // Resume recording: external clipboard is captured again.
    let resumed = toggle_storing(&o5.pipeline);
    let o6 = ingest_clipboard_event(
        &resumed,
        &o5.history,
        ClipboardEvent::Captured(make_text_payload("after-resume".into())),
        &policy,
        &cfg,
        3_000,
    );
    assert!(matches!(o6.action, IngestAction::StoreText { id: 3, .. }));
    assert_eq!(o6.history.items.len(), 3);
}

#[test]
fn fallback_mime_chain_keeps_all_image_formats_before_text() {
    let mimes = vec![
        String::from("text/html"),
        String::from("text/uri-list"),
        String::from("image/x-png"),
        String::from("image/jpeg"),
        String::from("image/bmp"),
    ];
    let chain = select_candidate_mimes(&mimes);
    assert_eq!(
        chain,
        vec![
            MimeChoice::Image {
                mime: String::from("image/x-png")
            },
            MimeChoice::Image {
                mime: String::from("image/jpeg")
            },
            MimeChoice::Image {
                mime: String::from("image/bmp")
            },
        ]
    );
}

#[test]
#[ignore = "runs grim | wl-copy against live Wayland compositor"]
fn live_wayland_grim_screenshot_captured_into_history_once() {
    let (tx, rx) = mpsc::channel();
    let handle = spawn_wayland_clipboard(default_monitor_options(), tx).expect("spawn monitor");
    let prev = read_current_payload(&handle).ok().flatten();
    while rx.try_recv().is_ok() {}

    // Capture a real 120x90 region with `grim` and pipe directly to `wl-copy --type image/png`.
    let status = std::process::Command::new("sh")
        .args(["-c", "grim -g '0,0 120x90' - | wl-copy --type image/png"])
        .status()
        .expect("run grim | wl-copy");
    assert!(status.success(), "grim | wl-copy must succeed");

    let policy = default_history_policy();
    let cfg = default_pipeline_config();
    let mut pipe = init_pipeline(true);
    let mut hist = empty_history();

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Ok(ev) = rx.recv_timeout(Duration::from_millis(200)) {
            let out = ingest_clipboard_event(&pipe, &hist, ev, &policy, &cfg, 50_000);
            pipe = out.pipeline;
            hist = out.history;
            if matches!(out.action, IngestAction::StoreImage { .. }) {
                break;
            }
        }
    }

    assert_eq!(hist.items.len(), 1, "expected grim screenshot in history");
    match &hist.items[0].content {
        ItemContent::Image { meta } => {
            assert!(meta.width >= 120 && meta.height >= 90);
            assert_eq!(meta.mime, "image/png");
            assert!(meta.byte_len > 100);
        }
        other => panic!("expected Image item, got {other:?}"),
    }

    if let Some(prior) = prev {
        let _ = set_clipboard_payload(&handle, prior);
    }
    shutdown_clipboard(handle);
}

#[test]
fn video_ingest_records_once_and_suppresses_path_and_uri_clipboard_echoes() {
    let policy = default_history_policy();
    let cfg = default_pipeline_config();
    let pipe = init_pipeline(true);
    let hist = empty_history();

    let path = String::from("/home/m/Videos/copyr-video-demo 1.mp4");
    let hash = copyr_core::hash_video_mp4(b"mp4-content-demo");
    let meta = copyr_core::VideoMeta {
        width: 1280,
        height: 720,
        duration_ms: 3_000,
        frame_count: 90,
        fps: 30,
        byte_len: 350_000,
        mime: copyr_core::SharedStr::from("video/mp4"),
        file_path: copyr_core::SharedStr::from(path.as_str()),
    };

    let out = ingest_video_mp4(
        &pipe,
        &hist,
        hash.clone(),
        meta,
        vec![1, 2, 3, 4],
        &policy,
        &cfg,
        5_000,
    );
    assert!(matches!(out.action, IngestAction::StoreVideo { id: 1, .. }));
    assert_eq!(out.history.items.len(), 1);
    assert_eq!(out.pipeline.stats.captured_videos, 1);

    // Simulated XWayland bridge echoing plain path text must be suppressed.
    let echo_path = ClipboardEvent::Captured(make_text_payload(path.clone()));
    let after_path =
        ingest_clipboard_event(&out.pipeline, &out.history, echo_path, &policy, &cfg, 5_100);
    assert_eq!(
        after_path.action,
        IngestAction::NoOp(SkipReason::SelfSuppressed)
    );
    assert_eq!(after_path.history.items.len(), 1);

    // Simulated bridge echoing file:// URI text must also be suppressed.
    let echo_uri = ClipboardEvent::Captured(make_text_payload(path_to_file_uri(&path)));
    let after_uri = ingest_clipboard_event(
        &after_path.pipeline,
        &after_path.history,
        echo_uri,
        &policy,
        &cfg,
        5_200,
    );
    assert_eq!(
        after_uri.action,
        IngestAction::NoOp(SkipReason::SelfSuppressed)
    );
    assert_eq!(after_uri.history.items.len(), 1);
}
