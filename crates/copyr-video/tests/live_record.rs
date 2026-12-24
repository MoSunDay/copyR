//! Headless HUD / CFR pacer tests and live Wayland desktop MP4 recording integration test.

use std::fs;
use std::process::Command;
use std::thread;
use std::time::Duration;

use copyr_screenshot::encode_rgba_to_png_fast;
use copyr_video::{
    cfr_frames_due, finish_video_encoder, hit_test_hud, inspect_mp4_bytes, inspect_mp4_file,
    open_video_encoder, push_encoder_duplicate_frame, push_encoder_rgba_frame, recording_status,
    render_hud_rgba, start_video_recording, stop_video_recording, try_acquire_recording_slot,
    wait_video_recording, EncoderBackendKind, HudHitAction, RecordingOutcome, VideoCaptureMode,
    VideoError, VideoRecordOptions, HUD_BUFFER_SCALE, HUD_LOGICAL_HEIGHT, HUD_LOGICAL_WIDTH,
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
fn builtin_static_frame_dedup_exact_60fps_and_seek_probe_equivalence() {
    let tmp = std::env::temp_dir().join(format!("copyr-dedup-60fps-{}.mp4", std::process::id()));
    let _ = fs::remove_file(&tmp);

    let (w, h, fps) = (160u32, 120u32, 60u32);
    let mut enc =
        open_video_encoder(&tmp, w, h, fps, 23, EncoderBackendKind::Builtin).expect("open");
    let frame = vec![128u8; (w * h * 4) as usize];
    push_encoder_rgba_frame(&mut enc, &frame).expect("frame 0");
    for _ in 1..60 {
        push_encoder_duplicate_frame(&mut enc, &frame).expect("dup frame");
    }
    let res = finish_video_encoder(enc).expect("finish");
    assert_eq!(res.frame_count, 60);
    assert_eq!(
        res.duration_ms, 1000,
        "exact 60fps duration with zero drift"
    );
    assert_eq!(res.probe.sample_count, 1, "static frames collapsed in stts");

    let raw = fs::read(&tmp).expect("read mp4");
    assert_eq!(
        inspect_mp4_file(&tmp).expect("seek"),
        inspect_mp4_bytes(&raw).expect("bytes")
    );
    assert_eq!(res.content_hash, copyr_core::hash_video_mp4(&raw));

    if Command::new("gst-inspect-1.0")
        .arg("avdec_h264")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let dec = Command::new("gst-launch-1.0")
            .args([
                "-q",
                "filesrc",
                &format!("location={}", tmp.display()),
                "!",
                "qtdemux",
                "!",
                "avdec_h264",
                "!",
                "fakesink",
            ])
            .output()
            .expect("decode");
        assert!(
            dec.status.success(),
            "avdec_h264 decode failed on stts-dedup MP4"
        );
    }
    let _ = fs::remove_file(&tmp);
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
