//! Atomic CopyQ-aligned screenshot workflow: capture -> PNG -> history top -> Wayland clipboard.

use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use copyr_clipboard::{
    arm_self_suppression, ingest_screenshot_png_with_hash, make_image_payload_with_hash,
    set_clipboard_payload, ClipboardHandle, IngestAction, PipelineConfig, PipelineState,
};
use copyr_config::ScreenshotConfig;
use copyr_core::{HistoryPolicy, HistoryState};
use copyr_screenshot::{
    capture_screenshot, default_overlay_options, EncodedScreenshot, OverlayOptions, ScreenshotMode,
};
use copyr_store::{
    save_history_and_gc, store_image_blob, store_image_blob_with_thumb, sync_history_incremental,
    HistoryDb, StorePaths,
};

/// Result of committing an encoded screenshot into history and/or the Wayland clipboard.
#[derive(Clone, Debug)]
pub struct ScreenshotCommitResult {
    pub item_id: Option<u64>,
    pub width: u32,
    pub height: u32,
    pub byte_len: usize,
    pub content_hash: String,
    pub history: HistoryState,
    pub pipeline: PipelineState,
}

/// Build [`OverlayOptions`] from persisted [`ScreenshotConfig`].
pub fn overlay_options_from_config(cfg: &ScreenshotConfig) -> OverlayOptions {
    let mut opts = default_overlay_options();
    opts.dim_background = cfg.dim_background;
    opts.show_size_badge = cfg.show_size_badge;
    opts
}

/// Current wall-clock timestamp in milliseconds since Unix epoch.
pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Atomically persist an encoded screenshot into copyR history (`blobs/` + `thumbs/` + SQLite)
/// using incremental WAL persistence when `db` is provided and zero redundant SHA-256 hashing.
#[allow(clippy::too_many_arguments)]
pub fn commit_encoded_screenshot_with_db(
    encoded: EncodedScreenshot,
    store_paths: &StorePaths,
    db: Option<&mut HistoryDb>,
    history: &HistoryState,
    pipeline: &PipelineState,
    history_policy: &HistoryPolicy,
    pipeline_cfg: &PipelineConfig,
    clip_handle: Option<&ClipboardHandle>,
    screenshot_cfg: &ScreenshotConfig,
    now_ms: u64,
) -> Result<ScreenshotCommitResult> {
    let width = encoded.width;
    let height = encoded.height;
    let byte_len = encoded.png_bytes.len();
    let content_hash = encoded.content_hash.clone();
    let prebuilt_thumb = encoded.thumb_png;

    let (next_history, next_pipeline, item_id) = if screenshot_cfg.record_to_history {
        let outcome = ingest_screenshot_png_with_hash(
            pipeline,
            history,
            encoded.png_bytes.clone(),
            content_hash.clone(),
            width,
            height,
            history_policy,
            pipeline_cfg,
            now_ms,
        );
        let id = match &outcome.action {
            IngestAction::StoreImage {
                id,
                content_hash: hash,
                png_bytes,
                ..
            } => {
                if let Some(thumb) = prebuilt_thumb.as_deref() {
                    store_image_blob_with_thumb(
                        store_paths,
                        hash,
                        png_bytes,
                        thumb,
                        width,
                        height,
                    )?;
                } else {
                    store_image_blob(store_paths, hash, png_bytes)?;
                }
                persist_screenshot_history(store_paths, db, history, &outcome.history)?;
                Some(*id)
            }
            IngestAction::Promoted { id }
            | IngestAction::StoreText { id, .. }
            | IngestAction::StoreVideo { id, .. } => {
                persist_screenshot_history(store_paths, db, history, &outcome.history)?;
                Some(*id)
            }
            IngestAction::NoOp(_) => None,
        };
        (outcome.history, outcome.pipeline, id)
    } else {
        let next_pipe = if screenshot_cfg.copy_to_clipboard {
            arm_self_suppression(
                pipeline,
                content_hash.clone(),
                now_ms,
                pipeline_cfg.self_suppress_ms,
            )
        } else {
            pipeline.clone()
        };
        (history.clone(), next_pipe, None)
    };

    if screenshot_cfg.copy_to_clipboard {
        if let Some(handle) = clip_handle {
            set_clipboard_payload(
                handle,
                make_image_payload_with_hash(
                    encoded.png_bytes,
                    width,
                    height,
                    content_hash.clone(),
                ),
            )?;
        }
    }

    if screenshot_cfg.notify_on_capture {
        notify_screenshot_captured(width, height, screenshot_cfg.record_to_history);
    }

    Ok(ScreenshotCommitResult {
        item_id,
        width,
        height,
        byte_len,
        content_hash,
        history: next_history,
        pipeline: next_pipeline,
    })
}

/// Convenience wrapper persisting an encoded screenshot via a fresh SQLite connection.
#[allow(clippy::too_many_arguments)]
pub fn commit_encoded_screenshot(
    encoded: EncodedScreenshot,
    store_paths: &StorePaths,
    history: &HistoryState,
    pipeline: &PipelineState,
    history_policy: &HistoryPolicy,
    pipeline_cfg: &PipelineConfig,
    clip_handle: Option<&ClipboardHandle>,
    screenshot_cfg: &ScreenshotConfig,
    now_ms: u64,
) -> Result<ScreenshotCommitResult> {
    commit_encoded_screenshot_with_db(
        encoded,
        store_paths,
        None,
        history,
        pipeline,
        history_policy,
        pipeline_cfg,
        clip_handle,
        screenshot_cfg,
        now_ms,
    )
}

fn persist_screenshot_history(
    store_paths: &StorePaths,
    db: Option<&mut HistoryDb>,
    prev: &HistoryState,
    next: &HistoryState,
) -> Result<()> {
    if let Some(conn) = db {
        sync_history_incremental(conn, store_paths, prev, next)?;
    } else {
        save_history_and_gc(store_paths, next)?;
    }
    Ok(())
}

/// Capture (region or full-screen) and commit atomically in one call.
/// Returns `Ok(None)` if the user cancelled the selection overlay.
#[allow(clippy::too_many_arguments)]
pub fn run_screenshot_workflow(
    full_screen: bool,
    output_name: Option<&str>,
    store_paths: &StorePaths,
    history: &HistoryState,
    pipeline: &PipelineState,
    history_policy: &HistoryPolicy,
    pipeline_cfg: &PipelineConfig,
    clip_handle: Option<&ClipboardHandle>,
    screenshot_cfg: &ScreenshotConfig,
) -> Result<Option<ScreenshotCommitResult>> {
    let mode = if full_screen {
        ScreenshotMode::FullScreen
    } else {
        ScreenshotMode::Region(overlay_options_from_config(screenshot_cfg))
    };
    let Some(encoded) = capture_screenshot(mode, output_name, false)? else {
        return Ok(None);
    };
    let committed = commit_encoded_screenshot(
        encoded,
        store_paths,
        history,
        pipeline,
        history_policy,
        pipeline_cfg,
        clip_handle,
        screenshot_cfg,
        now_epoch_ms(),
    )?;
    Ok(Some(committed))
}

fn notify_screenshot_captured(width: u32, height: u32, recorded: bool) {
    let body = if recorded {
        format!("已截图 {width}×{height} 并写入剪贴板与历史")
    } else {
        format!("已截图 {width}×{height} 并写入剪贴板")
    };
    let _ = Command::new("notify-send")
        .args(["-a", "copyR", "-t", "2000", "copyR 截图", &body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    use copyr_clipboard::{
        default_monitor_options, default_pipeline_config, ingest_clipboard_event, init_pipeline,
        make_image_payload, read_current_payload, shutdown_clipboard, spawn_wayland_clipboard,
        ClipboardEvent, SkipReason,
    };
    use copyr_config::default_screenshot_config;
    use copyr_core::{default_history_policy, empty_history, ItemContent, ItemSource};
    use copyr_screenshot::{
        encode_rgba_to_png_fast, CaptureProtocol, EncodedScreenshot, ScreenshotMode,
    };
    use copyr_store::{load_history, load_image_bytes, load_thumbnail_bytes, store_paths};

    use super::*;

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_store(label: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "copyr-shot-flow-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn commits_screenshot_atomically_persists_blob_thumb_and_suppresses_echo() {
        let root = temp_store("atomic");
        let paths = store_paths(root.clone());
        let policy = default_history_policy();
        let pcfg = default_pipeline_config();
        let mut scfg = default_screenshot_config();
        scfg.notify_on_capture = false;

        let rgba = vec![90u8; 64 * 48 * 4];
        let png = encode_rgba_to_png_fast(&rgba, 64, 48).expect("fast png");
        let encoded = EncodedScreenshot {
            content_hash: copyr_core::hash_image_png(&png),
            png_bytes: png.clone(),
            thumb_png: Some(png.clone()),
            width: 64,
            height: 48,
            output_name: String::from("eDP-1"),
            protocol: CaptureProtocol::ExtImageCopyCaptureV1,
        };

        let res = commit_encoded_screenshot(
            encoded,
            &paths,
            &empty_history(),
            &init_pipeline(true),
            &policy,
            &pcfg,
            None,
            &scfg,
            10_000,
        )
        .expect("commit screenshot");

        assert_eq!(res.item_id, Some(1));
        assert_eq!(res.history.items.len(), 1);
        assert_eq!(res.history.items[0].source, ItemSource::Screenshot);

        // Reload from disk verifies SQLite + blob + thumbnail persistence.
        let reloaded = load_history(&paths).expect("reload history");
        assert_eq!(reloaded, res.history);
        assert_eq!(
            load_image_bytes(&paths, &res.content_hash).expect("blob"),
            png
        );
        assert!(!load_thumbnail_bytes(&paths, &res.content_hash)
            .expect("thumb")
            .is_empty());

        // Simulated clipboard echo must be suppressed (strictly 1 history item).
        let echo = ClipboardEvent::Captured(make_image_payload(png, 64, 48));
        let after_echo =
            ingest_clipboard_event(&res.pipeline, &res.history, echo, &policy, &pcfg, 10_200);
        assert_eq!(
            after_echo.action,
            IngestAction::NoOp(SkipReason::SelfSuppressed)
        );
        assert_eq!(after_echo.history.items.len(), 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    #[ignore = "captures real live Wayland screen and verifies clipboard + history"]
    fn live_wayland_fullscreen_screenshot_commits_to_history_and_clipboard() {
        let root = temp_store("live");
        let paths = store_paths(root.clone());
        let (tx, rx) = mpsc::channel();
        let handle = spawn_wayland_clipboard(default_monitor_options(), tx).expect("clip");
        let prev = read_current_payload(&handle).ok().flatten();
        while rx.try_recv().is_ok() {}

        let encoded = capture_screenshot(ScreenshotMode::FullScreen, None, false)
            .expect("capture")
            .expect("fullscreen returns Some");

        let mut scfg = default_screenshot_config();
        scfg.notify_on_capture = false;
        let committed = commit_encoded_screenshot(
            encoded.clone(),
            &paths,
            &empty_history(),
            &init_pipeline(true),
            &default_history_policy(),
            &default_pipeline_config(),
            Some(&handle),
            &scfg,
            now_epoch_ms(),
        )
        .expect("commit live screenshot");

        // Verify Wayland clipboard serves the exact encoded PNG bytes.
        let pasted = Command::new("wl-paste")
            .args(["--type", "image/png"])
            .output()
            .expect("wl-paste");
        assert!(pasted.status.success());
        assert_eq!(pasted.stdout, encoded.png_bytes);

        // Verify no duplicate self-capture event emitted.
        assert!(rx.recv_timeout(Duration::from_millis(120)).is_err());

        // Verify restart reload preserves the exact screenshot entry.
        let reloaded = load_history(&paths).expect("reload");
        assert_eq!(reloaded.items.len(), 1);
        match &reloaded.items[0].content {
            ItemContent::Image { meta } => {
                assert_eq!(meta.width, committed.width);
                assert_eq!(meta.height, committed.height);
            }
            other => panic!("expected Image item, got {other:?}"),
        }

        if let Some(prior) = prev {
            let _ = set_clipboard_payload(&handle, prior);
        }
        shutdown_clipboard(handle);
        let _ = fs::remove_dir_all(&root);
    }
}
