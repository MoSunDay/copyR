//! Headless unit tests for atomic MP4 video commit, poster persistence, and zero-echo suppression.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use copyr_clipboard::{
    default_pipeline_config, ingest_clipboard_event, init_pipeline, make_text_payload,
    path_to_file_uri, ClipboardEvent, IngestAction, SkipReason,
};
use copyr_config::default_video_config;
use copyr_core::{default_history_policy, empty_history, hash_video_mp4, ItemContent, ItemSource};
use copyr_screenshot::encode_rgba_to_png_fast;
use copyr_store::{load_history, load_thumbnail_bytes, store_paths};
use copyr_video::{EncoderBackendKind, RecordedVideo};

use crate::video_flow::commit_recorded_video;

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_store(label: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("copyr-vid-flow-{label}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[test]
fn commits_recorded_video_atomically_persists_poster_thumb_and_suppresses_echo() {
    let root = temp_store("atomic");
    let paths = store_paths(root.clone());
    let policy = default_history_policy();
    let pcfg = default_pipeline_config();
    let mut vcfg = default_video_config();
    vcfg.notify_on_capture = false;

    let poster_png = encode_rgba_to_png_fast(&vec![110u8; 64 * 48 * 4], 64, 48).expect("poster");
    let mp4_path = root.join("copyr-video-demo.mp4");
    let content_hash = hash_video_mp4(b"synthetic-mp4-bytes");

    let recorded = RecordedVideo {
        file_path: mp4_path.clone(),
        width: 1280,
        height: 720,
        duration_ms: 3_200,
        frame_count: 96,
        fps: 30,
        byte_len: 420_000,
        content_hash: content_hash.clone(),
        poster_png,
        encoder_used: EncoderBackendKind::Gstreamer,
    };

    let res = commit_recorded_video(
        recorded,
        &paths,
        &empty_history(),
        &init_pipeline(true),
        &policy,
        &pcfg,
        None,
        &vcfg,
        20_000,
    )
    .expect("commit recorded video");

    assert_eq!(res.item_id, Some(1));
    assert_eq!(res.history.items.len(), 1);
    assert_eq!(res.history.items[0].source, ItemSource::VideoCapture);

    // Reload from SQLite and verify poster thumbnail is preserved through GC.
    let reloaded = load_history(&paths).expect("reload history");
    assert_eq!(reloaded, res.history);
    assert!(matches!(
        &reloaded.items[0].content,
        ItemContent::Video { meta } if meta.width == 1280 && meta.height == 720 && meta.duration_ms == 3_200
    ));
    assert!(!load_thumbnail_bytes(&paths, &content_hash)
        .expect("poster thumb")
        .is_empty());

    // Simulated clipboard echoes of plain path and file:// URI must both be suppressed.
    let path_str = mp4_path.to_string_lossy().into_owned();
    let after_path = ingest_clipboard_event(
        &res.pipeline,
        &res.history,
        ClipboardEvent::Captured(make_text_payload(path_str.clone())),
        &policy,
        &pcfg,
        20_100,
    );
    assert_eq!(
        after_path.action,
        IngestAction::NoOp(SkipReason::SelfSuppressed)
    );
    assert_eq!(after_path.history.items.len(), 1);

    let after_uri = ingest_clipboard_event(
        &after_path.pipeline,
        &after_path.history,
        ClipboardEvent::Captured(make_text_payload(path_to_file_uri(&path_str))),
        &policy,
        &pcfg,
        20_200,
    );
    assert_eq!(
        after_uri.action,
        IngestAction::NoOp(SkipReason::SelfSuppressed)
    );
    assert_eq!(after_uri.history.items.len(), 1);

    let _ = fs::remove_dir_all(&root);
}
