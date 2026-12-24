//! Atomic MP4 persistence (poster thumb + SQLite + URI clipboard), standalone CLI, and xdg-open.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use copyr_clipboard::{
    default_pipeline_config, ingest_video_mp4, init_pipeline, make_file_uri_payload,
    set_clipboard_payload, ClipboardHandle, IngestAction, PipelineConfig, PipelineState,
};
use copyr_config::{default_config_path, load_config_or_default, VideoConfig};
use copyr_core::{HistoryPolicy, HistoryState, ItemContent, VideoMeta};
use copyr_store::{
    default_data_dir, load_history, save_history_and_gc, store_paths, store_video_poster_thumb,
    sync_history_incremental, HistoryDb, StorePaths,
};
use copyr_video::{
    default_video_output_path, parse_encoder_backend, resolve_video_output_dir,
    start_video_recording, wait_video_recording, RecordedVideo, RecordingOutcome,
    VideoRecordOptions,
};

use crate::daemon_state::{arm_video_self_suppression, DaemonState};
use crate::screenshot_flow::now_epoch_ms;
use crate::video_flow::{resolve_capture_mode, RecordRequestParams};

/// Result of committing a recorded MP4 video into history and/or the Wayland clipboard.
#[derive(Clone, Debug)]
pub struct VideoCommitResult {
    pub item_id: Option<u64>,
    pub file_path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub duration_ms: u64,
    pub frame_count: u32,
    pub byte_len: u64,
    pub content_hash: String,
    pub history: HistoryState,
    pub pipeline: PipelineState,
}

/// Build [`VideoRecordOptions`] merging persisted `[video]` config with per-call CLI overrides.
pub fn build_record_options(
    vcfg: &VideoConfig,
    params: &RecordRequestParams,
) -> VideoRecordOptions {
    let output_path = match &params.output_path {
        Some(p) => PathBuf::from(p),
        None => default_video_output_path(&resolve_video_output_dir(&vcfg.output_dir)),
    };
    VideoRecordOptions {
        output_path,
        output_name: None,
        fps: params.fps.unwrap_or(vcfg.fps).clamp(5, 60),
        crf: vcfg.crf.clamp(14, 35),
        max_duration_secs: params
            .max_secs
            .unwrap_or(vcfg.max_duration_secs)
            .clamp(1, 3600),
        include_cursor: params.include_cursor.unwrap_or(vcfg.include_cursor),
        show_hud: vcfg.show_hud,
        encoder: parse_encoder_backend(&vcfg.encoder),
    }
}

/// Atomically persist a recorded MP4 into copyR history (`thumbs/` + SQLite) using incremental
/// WAL sync when `db` is provided and 4-hash self-suppression for URI clipboard echoes.
#[allow(clippy::too_many_arguments)]
pub fn commit_recorded_video_with_db(
    recorded: RecordedVideo,
    store_paths: &StorePaths,
    db: Option<&mut HistoryDb>,
    history: &HistoryState,
    pipeline: &PipelineState,
    history_policy: &HistoryPolicy,
    pipeline_cfg: &PipelineConfig,
    clip_handle: Option<&ClipboardHandle>,
    video_cfg: &VideoConfig,
    now_ms: u64,
) -> Result<VideoCommitResult> {
    let file_path_str = recorded.file_path.to_string_lossy().into_owned();
    let meta = VideoMeta {
        width: recorded.width,
        height: recorded.height,
        duration_ms: recorded.duration_ms,
        frame_count: recorded.frame_count,
        fps: recorded.fps,
        byte_len: recorded.byte_len,
        mime: copyr_core::SharedStr::from("video/mp4"),
        file_path: copyr_core::SharedStr::from(file_path_str.as_str()),
    };

    let (next_history, next_pipeline, item_id) = if video_cfg.record_to_history {
        let outcome = ingest_video_mp4(
            pipeline,
            history,
            recorded.content_hash.clone(),
            meta,
            recorded.poster_png.clone(),
            history_policy,
            pipeline_cfg,
            now_ms,
        );
        let id = match &outcome.action {
            IngestAction::StoreVideo {
                id,
                content_hash,
                poster_png,
                ..
            } => {
                if !poster_png.is_empty() {
                    let _ = store_video_poster_thumb(store_paths, content_hash, poster_png);
                }
                persist_video_history(store_paths, db, history, &outcome.history)?;
                Some(*id)
            }
            IngestAction::Promoted { id } => {
                persist_video_history(store_paths, db, history, &outcome.history)?;
                Some(*id)
            }
            _ => None,
        };
        (outcome.history, outcome.pipeline, id)
    } else {
        let next_pipe = if video_cfg.copy_to_clipboard {
            arm_video_self_suppression(
                pipeline,
                &recorded.content_hash,
                &file_path_str,
                now_ms,
                pipeline_cfg.self_suppress_ms,
            )
        } else {
            pipeline.clone()
        };
        (history.clone(), next_pipe, None)
    };

    if video_cfg.copy_to_clipboard {
        if let Some(handle) = clip_handle {
            let payload =
                make_file_uri_payload(file_path_str.clone(), recorded.content_hash.clone());
            set_clipboard_payload(handle, payload)?;
        }
    }
    if video_cfg.notify_on_capture {
        notify_video_recorded(&recorded, video_cfg.record_to_history);
    }

    Ok(VideoCommitResult {
        item_id,
        file_path: recorded.file_path,
        width: recorded.width,
        height: recorded.height,
        duration_ms: recorded.duration_ms,
        frame_count: recorded.frame_count,
        byte_len: recorded.byte_len,
        content_hash: recorded.content_hash,
        history: next_history,
        pipeline: next_pipeline,
    })
}

/// Convenience wrapper persisting a recorded MP4 via a fresh SQLite connection.
#[allow(clippy::too_many_arguments)]
pub fn commit_recorded_video(
    recorded: RecordedVideo,
    store_paths: &StorePaths,
    history: &HistoryState,
    pipeline: &PipelineState,
    history_policy: &HistoryPolicy,
    pipeline_cfg: &PipelineConfig,
    clip_handle: Option<&ClipboardHandle>,
    video_cfg: &VideoConfig,
    now_ms: u64,
) -> Result<VideoCommitResult> {
    commit_recorded_video_with_db(
        recorded,
        store_paths,
        None,
        history,
        pipeline,
        history_policy,
        pipeline_cfg,
        clip_handle,
        video_cfg,
        now_ms,
    )
}

fn persist_video_history(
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

/// Launch the desktop default media player (`xdg-open`) for a recorded video history item.
pub fn open_video_item_xdg(shared: &Arc<Mutex<DaemonState>>, item_id: u64) -> Option<String> {
    let path = shared.lock().ok().and_then(|st| {
        st.history.items.iter().find_map(|it| {
            if it.id == item_id {
                match &it.content {
                    ItemContent::Video { meta } => Some(meta.file_path.to_string()),
                    _ => None,
                }
            } else {
                None
            }
        })
    })?;
    let _ = Command::new("xdg-open")
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    Some(path)
}

/// Standalone CLI recording mode when the copyR daemon is not running.
pub fn run_standalone_record(params: RecordRequestParams) -> Result<()> {
    let cfg_path = default_config_path()?;
    let (cfg, _) = load_config_or_default(&cfg_path);
    let paths = store_paths(default_data_dir()?);
    let history = load_history(&paths)?;
    let policy = HistoryPolicy {
        max_items: cfg.history.max_items,
        move_to_top: cfg.history.move_to_top,
    };
    let pipeline = init_pipeline(cfg.history.store_enabled);
    let pcfg = default_pipeline_config();

    let options = build_record_options(&cfg.video, &params);
    let mode = resolve_capture_mode(&params, &cfg.screenshot)?;
    let Some(handle) = start_video_recording(mode, options)? else {
        println!("recording cancelled");
        return Ok(());
    };
    match wait_video_recording(handle)? {
        RecordingOutcome::Cancelled => println!("recording cancelled"),
        RecordingOutcome::Finished(video) => {
            let committed = commit_recorded_video(
                video,
                &paths,
                &history,
                &pipeline,
                &policy,
                &pcfg,
                None,
                &cfg.video,
                now_epoch_ms(),
            )?;
            println!("{}", format_recorded_summary(&committed));
        }
    }
    Ok(())
}

/// Format a concise single-line CLI summary for a completed MP4 recording.
pub fn format_recorded_summary(c: &VideoCommitResult) -> String {
    format!(
        "recorded {}x{} MP4 ({:.1}s, {}f, {} bytes) -> {}",
        c.width,
        c.height,
        (c.duration_ms as f64) / 1000.0,
        c.frame_count,
        c.byte_len,
        c.file_path.display()
    )
}

fn notify_video_recorded(video: &RecordedVideo, recorded: bool) {
    let body = if recorded {
        format!(
            "已录屏 {}×{} ({:.1}s) 并写入剪贴板与历史\n{}",
            video.width,
            video.height,
            (video.duration_ms as f64) / 1000.0,
            video.file_path.display()
        )
    } else {
        format!("已保存 MP4: {}", video.file_path.display())
    };
    let _ = Command::new("notify-send")
        .args(["-a", "copyR", "-t", "2500", "copyR 录屏", &body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}
