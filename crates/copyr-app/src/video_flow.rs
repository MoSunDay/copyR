//! Daemon-coordinated video recording lifecycle (toggle start/stop, cancel, status, watcher).

use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::Result;
use copyr_clipboard::{clipboard_client, make_file_uri_payload, set_clipboard_payload_via};
use copyr_ipc::IpcResponse;
use copyr_ui::update_sni_recording_state;
use copyr_video::{
    cancel_controller, controller_status, parse_region_spec, recording_controller,
    start_video_recording, stop_controller, wait_video_recording, RecordedVideo,
    RecordingController, RecordingOutcome, VideoCaptureMode,
};

use crate::daemon_state::{
    arm_video_self_suppression, notify_main_window_redraw, policy_from_config, DaemonState,
};
use crate::screenshot_flow::{now_epoch_ms, overlay_options_from_config};
pub use crate::video_commit::{
    build_record_options, commit_recorded_video, commit_recorded_video_with_db,
    format_recorded_summary, open_video_item_xdg, run_standalone_record, VideoCommitResult,
};

/// Request parameters overriding persisted `[video]` defaults for one recording session.
#[derive(Clone, Debug, Default)]
pub struct RecordRequestParams {
    pub full_screen: bool,
    pub region: Option<String>,
    pub fps: Option<u32>,
    pub max_secs: Option<u64>,
    pub output_path: Option<String>,
    pub include_cursor: Option<bool>,
}

/// Shared condvar slot delivering the finalized recording summary or error.
pub type CompletionSlot = Arc<(Mutex<Option<Result<String, String>>>, Condvar)>;

/// Active background daemon recording controller + condvar completion slot.
#[derive(Clone)]
pub struct ActiveDaemonRecording {
    pub ctrl: RecordingController,
    pub completion: CompletionSlot,
}

/// Start a new recording if idle, OR toggle-stop the active recording and return the saved MP4 summary.
pub fn start_or_toggle_daemon_recording(
    shared: &Arc<Mutex<DaemonState>>,
    params: RecordRequestParams,
) -> Result<String> {
    let existing = shared
        .lock()
        .map_err(|_| anyhow::anyhow!("daemon lock poisoned"))?
        .active_recording
        .clone();
    if existing.is_some() {
        return stop_daemon_recording(shared);
    }

    let (vcfg, scfg) = {
        let st = shared
            .lock()
            .map_err(|_| anyhow::anyhow!("daemon lock poisoned"))?;
        (st.config.video.clone(), st.config.screenshot.clone())
    };
    let options = build_record_options(&vcfg, &params);
    let out_display = options.output_path.display().to_string();
    let mode = resolve_capture_mode(&params, &scfg)?;

    let Some(handle) = start_video_recording(mode, options)? else {
        return Ok(String::from("recording cancelled"));
    };
    let ctrl = recording_controller(&handle);
    let st_snap = controller_status(&ctrl);
    let completion = Arc::new((Mutex::new(None), Condvar::new()));
    let active = ActiveDaemonRecording {
        ctrl,
        completion: Arc::clone(&completion),
    };

    if let Ok(mut st) = shared.lock() {
        st.active_recording = Some(active);
        if let Some(sni) = st.sni_handle.as_ref() {
            update_sni_recording_state(sni, true);
        }
        notify_main_window_redraw(&st);
    }

    let shared_bg = Arc::clone(shared);
    let _ = thread::Builder::new()
        .name(String::from("copyr-vid-commit"))
        .spawn(move || {
            let result = match wait_video_recording(handle) {
                Ok(RecordingOutcome::Finished(video)) => finalize_daemon_video(&shared_bg, video),
                Ok(RecordingOutcome::Cancelled) => {
                    clear_daemon_recording_state(&shared_bg);
                    Ok(String::from("recording cancelled"))
                }
                Err(err) => {
                    clear_daemon_recording_state(&shared_bg);
                    Err(err.to_string())
                }
            };
            let (lock, cvar) = &*completion;
            if let Ok(mut slot) = lock.lock() {
                *slot = Some(result);
                cvar.notify_all();
            }
        });

    Ok(format!(
        "recording started {}x{} @ {}fps -> {out_display}",
        st_snap.width, st_snap.height, st_snap.fps
    ))
}

/// Stop the active daemon recording, wait for atomic MP4 commit, and return the saved summary.
pub fn stop_daemon_recording(shared: &Arc<Mutex<DaemonState>>) -> Result<String> {
    let active = shared
        .lock()
        .map_err(|_| anyhow::anyhow!("daemon lock poisoned"))?
        .active_recording
        .clone();
    let Some(active) = active else {
        anyhow::bail!("no active video recording");
    };
    stop_controller(&active.ctrl);
    wait_completion(&active.completion)
}

/// Cancel the active daemon recording, discard temporary files, and restore idle state.
pub fn cancel_daemon_recording(shared: &Arc<Mutex<DaemonState>>) -> Result<String> {
    let active = shared
        .lock()
        .map_err(|_| anyhow::anyhow!("daemon lock poisoned"))?
        .active_recording
        .clone();
    let Some(active) = active else {
        return Ok(String::from("idle"));
    };
    cancel_controller(&active.ctrl);
    wait_completion(&active.completion)
}

/// Build an [`IpcResponse::RecordStatus`] describing the live daemon recording state.
pub fn daemon_recording_status(shared: &Arc<Mutex<DaemonState>>) -> IpcResponse {
    let active = shared.lock().ok().and_then(|st| {
        st.active_recording
            .as_ref()
            .map(|a| controller_status(&a.ctrl))
    });
    match active {
        Some(s) => IpcResponse::RecordStatus {
            active: s.active,
            width: s.width,
            height: s.height,
            elapsed_ms: s.elapsed_ms,
            frame_count: s.frame_count,
            output_path: s.output_path.map(|p| p.to_string_lossy().into_owned()),
        },
        None => IpcResponse::RecordStatus {
            active: false,
            width: 0,
            height: 0,
            elapsed_ms: 0,
            frame_count: 0,
            output_path: None,
        },
    }
}

/// Resolve interactive drag-region, fixed CLI `-g`/`--region`, or full-screen capture mode.
pub fn resolve_capture_mode(
    params: &RecordRequestParams,
    scfg: &copyr_config::ScreenshotConfig,
) -> Result<VideoCaptureMode> {
    if let Some(raw) = &params.region {
        return Ok(VideoCaptureMode::FixedRegion(parse_region_spec(raw)?));
    }
    if params.full_screen {
        return Ok(VideoCaptureMode::FullScreen);
    }
    let mut opts = overlay_options_from_config(scfg);
    opts.recording_mode = true;
    Ok(VideoCaptureMode::Region(opts))
}

fn finalize_daemon_video(
    shared: &Arc<Mutex<DaemonState>>,
    video: RecordedVideo,
) -> Result<String, String> {
    let (summary, clip_publish) = {
        let mut st = shared
            .lock()
            .map_err(|_| String::from("daemon lock poisoned"))?;
        st.active_recording = None;
        if let Some(sni) = st.sni_handle.as_ref() {
            update_sni_recording_state(sni, false);
        }
        let paths = st.store_paths.clone();
        let history = Arc::clone(&st.history);
        let pipeline = st.pipeline.clone();
        let policy = policy_from_config(&st.config);
        let pcfg = st.pipeline_cfg;
        let vcfg = st.config.video.clone();
        let now = now_epoch_ms();
        let committed = commit_recorded_video_with_db(
            video,
            &paths,
            st.db.as_mut(),
            &history,
            &pipeline,
            &policy,
            &pcfg,
            None,
            &vcfg,
            now,
        )
        .map_err(|e| e.to_string())?;
        if committed.item_id.is_some() {
            st.history = Arc::new(committed.history.clone());
            st.history_rev = st.history_rev.wrapping_add(1);
            st.cursor_idx = 0;
        }
        notify_main_window_redraw(&st);
        st.pipeline = committed.pipeline.clone();
        let publish = if vcfg.copy_to_clipboard {
            let path_str = committed.file_path.to_string_lossy().into_owned();
            st.pipeline = arm_video_self_suppression(
                &st.pipeline,
                &committed.content_hash,
                &path_str,
                now,
                pcfg.self_suppress_ms,
            );
            st.clip_handle.as_ref().map(clipboard_client).map(|c| {
                (
                    c,
                    make_file_uri_payload(path_str, committed.content_hash.clone()),
                )
            })
        } else {
            None
        };
        (format_recorded_summary(&committed), publish)
    };
    if let Some((client, payload)) = clip_publish {
        set_clipboard_payload_via(&client, payload).map_err(|e| e.to_string())?;
    }
    Ok(summary)
}

fn clear_daemon_recording_state(shared: &Arc<Mutex<DaemonState>>) {
    if let Ok(mut st) = shared.lock() {
        st.active_recording = None;
        if let Some(sni) = st.sni_handle.as_ref() {
            update_sni_recording_state(sni, false);
        }
        notify_main_window_redraw(&st);
    }
}

fn wait_completion(completion: &CompletionSlot) -> Result<String> {
    let (lock, cvar) = &**completion;
    let mut guard = lock
        .lock()
        .map_err(|_| anyhow::anyhow!("completion lock poisoned"))?;
    while guard.is_none() {
        let (next, timeout) = cvar
            .wait_timeout(guard, Duration::from_secs(30))
            .map_err(|_| anyhow::anyhow!("completion condvar poisoned"))?;
        guard = next;
        if timeout.timed_out() && guard.is_none() {
            anyhow::bail!("timed out waiting for MP4 finalization");
        }
    }
    match guard.clone().unwrap() {
        Ok(msg) => Ok(msg),
        Err(err) => anyhow::bail!("{err}"),
    }
}
