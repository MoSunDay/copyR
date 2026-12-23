//! Headless HUD / CFR pacer tests and live Wayland desktop MP4 recording integration test.

use std::fs;
use std::process::Command;
use std::thread;
use std::time::Duration;

use copyr_screenshot::encode_rgba_to_png_fast;
use copyr_video::{
    cfr_frames_due, hit_test_hud, inspect_mp4_file, recording_status, render_hud_rgba,
    start_video_recording, stop_video_recording, try_acquire_recording_slot, wait_video_recording,
    EncoderBackendKind, HudHitAction, RecordingOutcome, VideoCaptureMode, VideoError,
    VideoRecordOptions, HUD_BUFFER_SCALE, HUD_LOGICAL_HEIGHT, HUD_LOGICAL_WIDTH,
};

#[test]
fn hud_render_hit_testing_cfr_pacer_and_reentrancy_guard_work() {
    let (w, h, rgba) = render_hud_rgba(12_500, 1280, 720, HUD_BUFFER_SCALE);
    assert_eq!(w, HUD_LOGICAL_WIDTH * HUD_BUFFER_SCALE);
    assert_eq!(h, HUD_LOGICAL_HEIGHT * HUD_BUFFER_SCALE);
    assert_eq!(rgba.len(), (w * h * 4) as usize);

    // Optional PNG dump for visual review.
    if let Ok(dump) = std::env::var("COPYR_DUMP_HUD_PNG") {
        let png = encode_rgba_to_png_fast(&rgba, w, h).expect("encode hud png");
        fs::write(dump, png).expect("write hud png");
    }

    assert_eq!(hit_test_hud(210.0, 20.0), Some(HudHitAction::Stop));
    assert_eq!(hit_test_hud(266.0, 20.0), Some(HudHitAction::Cancel));
    assert_eq!(hit_test_hud(50.0, 20.0), None);

    // CFR pacer emits exact frames matching elapsed wall-clock time.
    assert_eq!(cfr_frames_due(0, 0, 30), 1);
    assert_eq!(cfr_frames_due(100_000_000, 1, 30), 3); // 100ms @ 30fps -> 4 total, 3 due
    assert_eq!(cfr_frames_due(5_000_000_000, 0, 30), 30); // capped to <= fps

    // Reentrancy guard blocks overlapping recording sessions.
    let guard = try_acquire_recording_slot().expect("acquire first");
    assert!(matches!(
        try_acquire_recording_slot(),
        Err(VideoError::AlreadyRecording)
    ));
    drop(guard);
    assert!(try_acquire_recording_slot().is_ok());
}

#[test]
#[ignore = "records real live Wayland screen into MP4 and verifies avdec_h264 decode"]
fn live_wayland_fullscreen_recording_produces_playable_mp4_with_hud() {
    let out_mp4 = std::env::var("COPYR_DUMP_LIVE_MP4")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::env::temp_dir().join(format!("copyr-live-rec-{}.mp4", std::process::id()))
        });
    let _ = fs::remove_file(&out_mp4);

    let opts = VideoRecordOptions {
        output_path: out_mp4.clone(),
        output_name: None,
        fps: 20,
        crf: 24,
        max_duration_secs: 10,
        include_cursor: true,
        show_hud: true,
        encoder: EncoderBackendKind::Auto,
    };

    let handle = start_video_recording(VideoCaptureMode::FullScreen, opts)
        .expect("start live recording")
        .expect("fullscreen returns Some");

    thread::sleep(Duration::from_millis(1_500));
    let st = recording_status(&handle);
    assert!(st.active);
    assert!(
        st.frame_count >= 5,
        "expected live frames, got {}",
        st.frame_count
    );

    stop_video_recording(&handle);
    let outcome = wait_video_recording(handle).expect("wait finish");
    let video = match outcome {
        RecordingOutcome::Finished(v) => v,
        RecordingOutcome::Cancelled => panic!("unexpected cancellation"),
    };
    println!(
        "LIVE_MP4: {} ({}x{}, {}ms, {} frames @ {}fps, {} bytes, backend={:?}, poster={}B)",
        video.file_path.display(),
        video.width,
        video.height,
        video.duration_ms,
        video.frame_count,
        video.fps,
        video.byte_len,
        video.encoder_used,
        video.poster_png.len()
    );
    assert!(video.file_path.exists());
    assert!(video.width >= 320 && video.height >= 240);
    assert!(video.duration_ms >= 900);
    assert!(video.byte_len > 2_000);
    assert!(!video.poster_png.is_empty());

    let probe = inspect_mp4_file(&video.file_path).expect("inspect live mp4");
    assert_eq!(probe.codec, "avc1");
    assert!(probe.has_avcc);
    assert!(probe.faststart);
    assert_eq!(probe.width, video.width);
    assert_eq!(probe.height, video.height);

    let dec = Command::new("gst-launch-1.0")
        .args([
            "-q",
            "filesrc",
            &format!("location={}", video.file_path.display()),
            "!",
            "qtdemux",
            "!",
            "avdec_h264",
            "!",
            "fakesink",
        ])
        .output()
        .expect("decode live mp4");
    assert!(
        dec.status.success(),
        "avdec_h264 decode failed: {}",
        String::from_utf8_lossy(&dec.stderr)
    );

    if std::env::var("COPYR_DUMP_LIVE_MP4").is_err() {
        let _ = fs::remove_file(&out_mp4);
    }
}
