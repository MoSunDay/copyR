//! Shared daemon state, clipboard ingestion, item activation/auto-paste, and store helpers.

use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::Result;
use copyr_clipboard::{
    arm_self_suppression, clipboard_client, default_paste_plan, default_pipeline_config,
    execute_wayland_paste, ingest_clipboard_event, init_pipeline, make_image_payload_with_hash,
    make_text_payload, set_clipboard_payload_via, set_storing_enabled, ClipboardEvent,
    ClipboardHandle, IngestAction, PipelineConfig, PipelineState,
};
use copyr_config::{load_config_or_default, save_config_atomic, CopyrConfig};
use copyr_core::{activate_item, hash_text, HistoryPolicy, HistoryState, ItemContent};
use copyr_screenshot::{capture_screenshot, ScreenshotMode};
use copyr_store::{
    open_history_db, save_history_and_gc, store_image_blob, sync_history_incremental, HistoryDb,
    StorePaths,
};
use copyr_ui::{
    request_window_redraw, update_sni_storing_state, SniTrayHandle, TrayAction, WindowCloseHandle,
};

pub use crate::daemon_helpers::{
    arm_video_self_suppression, build_live_clipboard_snapshot, export_item_png_to_pictures,
    get_or_decode_lru_thumb, item_to_payload, load_thumb_map_limited, load_thumbs_from_lru_cache,
    payload_to_snapshot_view, summarize_history, sync_thumb_map, ThumbLruCache,
};
use crate::screenshot_flow::{
    commit_encoded_screenshot_with_db, now_epoch_ms, overlay_options_from_config,
};
use crate::video_flow::ActiveDaemonRecording;

/// Mutable runtime state coordinated across IPC, clipboard monitor, SNI tray, and UI threads.
pub struct DaemonState {
    pub config: CopyrConfig,
    pub config_path: PathBuf,
    pub config_rev: u64,
    pub store_paths: StorePaths,
    pub db: Option<HistoryDb>,
    pub history: Arc<HistoryState>,
    pub history_rev: u64,
    pub pipeline: PipelineState,
    pub pipeline_cfg: PipelineConfig,
    pub cursor_idx: usize,
    pub clip_handle: Option<ClipboardHandle>,
    pub sni_handle: Option<SniTrayHandle>,
    pub tray_tx: Option<mpsc::Sender<TrayAction>>,
    pub active_recording: Option<ActiveDaemonRecording>,
    pub main_open: bool,
    pub main_close: Option<WindowCloseHandle>,
    pub menu_open: bool,
    pub prefs_open: bool,
    pub thumb_cache: ThumbLruCache,
}

/// Derive a [`HistoryPolicy`] from persisted [`CopyrConfig`].
pub fn policy_from_config(cfg: &CopyrConfig) -> HistoryPolicy {
    HistoryPolicy {
        max_items: cfg.history.max_items,
        move_to_top: cfg.history.move_to_top,
    }
}

/// Construct initial [`DaemonState`] from disk config and persistent WAL SQLite history.
pub fn init_daemon_state(
    config_path: PathBuf,
    store_paths: StorePaths,
    clip_handle: Option<ClipboardHandle>,
) -> Result<DaemonState> {
    let (config, _) = load_config_or_default(&config_path);
    init_daemon_state_with_config(config_path, config, store_paths, clip_handle)
}

/// Construct initial [`DaemonState`] using an already-loaded [`CopyrConfig`].
pub fn init_daemon_state_with_config(
    config_path: PathBuf,
    config: CopyrConfig,
    store_paths: StorePaths,
    clip_handle: Option<ClipboardHandle>,
) -> Result<DaemonState> {
    let (db, history) = open_history_db(&store_paths)?;
    let pipeline = init_pipeline(config.history.store_enabled);
    Ok(DaemonState {
        config,
        config_path,
        config_rev: 1,
        store_paths,
        db: Some(db),
        history: Arc::new(history),
        history_rev: 1,
        pipeline,
        pipeline_cfg: default_pipeline_config(),
        cursor_idx: 0,
        clip_handle,
        sni_handle: None,
        tray_tx: None,
        active_recording: None,
        main_open: false,
        main_close: None,
        menu_open: false,
        prefs_open: false,
        thumb_cache: ThumbLruCache::default(),
    })
}

/// Wake an open Main Window to redraw after background history, config, or recording changes.
pub fn notify_main_window_redraw(st: &DaemonState) {
    if let Some(handle) = st.main_close.as_ref() {
        request_window_redraw(handle);
    }
}

/// Persist `st.history -> next` incrementally on the persistent WAL connection and commit in-memory.
pub fn persist_daemon_history(st: &mut DaemonState, next: HistoryState) -> Result<()> {
    if let Some(db) = st.db.as_mut() {
        sync_history_incremental(db, &st.store_paths, &st.history, &next)?;
    } else {
        save_history_and_gc(&st.store_paths, &next)?;
    }
    st.history = Arc::new(next);
    st.history_rev = st.history_rev.wrapping_add(1);
    if st.history.items.is_empty() {
        st.cursor_idx = 0;
    } else if st.cursor_idx >= st.history.items.len() {
        st.cursor_idx = st.history.items.len() - 1;
    }
    notify_main_window_redraw(st);
    Ok(())
}

/// Ingest a live Wayland clipboard event into history and persist text/PNG/thumbnail atomically.
pub fn apply_clipboard_event(shared: &Arc<Mutex<DaemonState>>, event: ClipboardEvent) {
    let Ok(mut st) = shared.lock() else {
        return;
    };
    let policy = policy_from_config(&st.config);
    let outcome = ingest_clipboard_event(
        &st.pipeline,
        &st.history,
        event,
        &policy,
        &st.pipeline_cfg,
        now_epoch_ms(),
    );
    st.pipeline = outcome.pipeline;
    match outcome.action {
        IngestAction::StoreImage {
            content_hash,
            png_bytes,
            ..
        } => {
            if store_image_blob(&st.store_paths, &content_hash, &png_bytes).is_ok()
                && persist_daemon_history(&mut st, outcome.history).is_ok()
            {
                st.cursor_idx = 0;
            }
        }
        IngestAction::StoreText { .. } | IngestAction::Promoted { .. } => {
            if persist_daemon_history(&mut st, outcome.history).is_ok() {
                st.cursor_idx = 0;
            }
        }
        IngestAction::StoreVideo { .. } => {}
        IngestAction::NoOp(_) => {}
    }
}

/// Publish a history item (text or PNG) to the Wayland clipboard, persist ordering, and
/// optionally trigger pure-Wayland virtual-keyboard auto-paste.
pub fn activate_item_by_id(
    shared: &Arc<Mutex<DaemonState>>,
    item_id: u64,
    auto_paste: bool,
) -> Result<()> {
    let (clip_client, payload, wait_ms, apps, enable_paste) = {
        let mut st = shared
            .lock()
            .map_err(|_| anyhow::anyhow!("daemon lock poisoned"))?;
        let Some(item) = st.history.items.iter().find(|it| it.id == item_id).cloned() else {
            return Ok(());
        };
        let payload = item_to_payload(&st.store_paths, &item)?;
        let now = now_epoch_ms();
        let suppress_ms = st.pipeline_cfg.self_suppress_ms;
        if let ItemContent::Video { meta } = &item.content {
            st.pipeline = arm_video_self_suppression(
                &st.pipeline,
                &item.content_hash,
                &meta.file_path,
                now,
                suppress_ms,
            );
        } else {
            st.pipeline = arm_self_suppression(
                &st.pipeline,
                item.content_hash.to_string(),
                now,
                suppress_ms,
            );
        }
        let move_top = st.config.history.move_to_top;
        let (next_hist, activated) = activate_item(&st.history, item_id, move_top, now);
        if activated.is_some() {
            persist_daemon_history(&mut st, next_hist)?;
            st.cursor_idx = 0;
        }
        (
            st.clip_handle.as_ref().map(clipboard_client),
            payload,
            st.config.behavior.window_wait_after_raised_ms,
            st.config.behavior.paste_ctrl_shift_v_apps.clone(),
            auto_paste && st.config.behavior.activate_pastes,
        )
    };
    if let Some(client) = clip_client.as_ref() {
        set_clipboard_payload_via(client, payload)?;
    }
    if enable_paste {
        if wait_ms > 0 {
            thread::sleep(Duration::from_millis(wait_ms));
        }
        let mut plan = default_paste_plan();
        plan.activate_pastes = true;
        plan.wait_after_raised_ms = 0;
        plan.paste_ctrl_shift_v_apps = apps;
        let _ = execute_wayland_paste(&plan);
    }
    Ok(())
}

/// Copy one or more history items to Wayland clipboard without closing or auto-pasting.
pub fn copy_items_by_ids(shared: &Arc<Mutex<DaemonState>>, ids: &[u64]) -> Result<()> {
    let outbound = {
        let mut st = shared
            .lock()
            .map_err(|_| anyhow::anyhow!("daemon lock poisoned"))?;
        let client = st.clip_handle.as_ref().map(clipboard_client);
        if ids.len() == 1 {
            if let Some(item) = st.history.items.iter().find(|it| it.id == ids[0]).cloned() {
                let payload = item_to_payload(&st.store_paths, &item)?;
                let suppress_ms = st.pipeline_cfg.self_suppress_ms;
                let now = now_epoch_ms();
                if let ItemContent::Video { meta } = &item.content {
                    st.pipeline = arm_video_self_suppression(
                        &st.pipeline,
                        &item.content_hash,
                        &meta.file_path,
                        now,
                        suppress_ms,
                    );
                } else {
                    st.pipeline = arm_self_suppression(
                        &st.pipeline,
                        item.content_hash.to_string(),
                        now,
                        suppress_ms,
                    );
                }
                client.map(|c| (c, payload))
            } else {
                None
            }
        } else {
            let joined: Vec<String> = ids
                .iter()
                .filter_map(|id| st.history.items.iter().find(|it| it.id == *id))
                .filter_map(|it| match &it.content {
                    ItemContent::Text { body, .. } => Some(body.to_string()),
                    ItemContent::Video { meta } => Some(meta.file_path.to_string()),
                    ItemContent::Image { .. } => None,
                })
                .collect();
            if joined.is_empty() {
                None
            } else {
                let text = joined.join("\n");
                let hash = hash_text(&text);
                let suppress_ms = st.pipeline_cfg.self_suppress_ms;
                st.pipeline = arm_self_suppression(&st.pipeline, hash, now_epoch_ms(), suppress_ms);
                client.map(|c| (c, make_text_payload(text)))
            }
        }
    };
    if let Some((client, payload)) = outbound {
        set_clipboard_payload_via(&client, payload)?;
    }
    Ok(())
}

/// Pause, resume, or toggle clipboard monitoring, syncing config + SNI tray icon immediately.
pub fn set_daemon_storing(shared: &Arc<Mutex<DaemonState>>, desired: Option<bool>) -> bool {
    let Ok(mut st) = shared.lock() else {
        return true;
    };
    let next_enabled = desired.unwrap_or(!st.pipeline.storing_enabled);
    st.pipeline = set_storing_enabled(&st.pipeline, next_enabled);
    st.config.history.store_enabled = next_enabled;
    let _ = save_config_atomic(&st.config_path, &st.config);
    if let Some(sni) = st.sni_handle.as_ref() {
        update_sni_storing_state(sni, next_enabled);
    }
    notify_main_window_redraw(&st);
    next_enabled
}

/// Run the atomic CopyQ-aligned screenshot workflow without holding `DaemonState` lock during capture or clipboard I/O.
pub fn run_daemon_screenshot(
    shared: &Arc<Mutex<DaemonState>>,
    full_screen: bool,
) -> Result<String> {
    let scfg = shared
        .lock()
        .map_err(|_| anyhow::anyhow!("daemon lock poisoned"))?
        .config
        .screenshot
        .clone();
    let mode = if full_screen {
        ScreenshotMode::FullScreen
    } else {
        ScreenshotMode::Region(overlay_options_from_config(&scfg))
    };
    let Some(encoded) = capture_screenshot(mode, None, false)? else {
        return Ok(String::from("screenshot cancelled"));
    };

    let clip_png = encoded.png_bytes.clone();
    let width = encoded.width;
    let height = encoded.height;
    let (committed, clip_client, copy_to_clip) = {
        let mut st = shared
            .lock()
            .map_err(|_| anyhow::anyhow!("daemon lock poisoned"))?;
        let policy = policy_from_config(&st.config);
        let pcfg = st.pipeline_cfg;
        let live_scfg = st.config.screenshot.clone();
        let now = now_epoch_ms();
        let store_paths = st.store_paths.clone();
        let prev_history = Arc::clone(&st.history);
        let prev_pipeline = st.pipeline.clone();
        let committed = commit_encoded_screenshot_with_db(
            encoded,
            &store_paths,
            st.db.as_mut(),
            &prev_history,
            &prev_pipeline,
            &policy,
            &pcfg,
            None,
            &live_scfg,
            now,
        )?;
        if committed.item_id.is_some() {
            st.history = Arc::new(committed.history.clone());
            st.history_rev = st.history_rev.wrapping_add(1);
            st.cursor_idx = 0;
            notify_main_window_redraw(&st);
        }
        st.pipeline = committed.pipeline.clone();
        if live_scfg.copy_to_clipboard {
            st.pipeline = arm_self_suppression(
                &st.pipeline,
                committed.content_hash.clone(),
                now,
                pcfg.self_suppress_ms,
            );
        }
        (
            committed,
            st.clip_handle.as_ref().map(clipboard_client),
            live_scfg.copy_to_clipboard,
        )
    };

    if copy_to_clip {
        if let Some(client) = clip_client.as_ref() {
            set_clipboard_payload_via(
                client,
                make_image_payload_with_hash(
                    clip_png,
                    width,
                    height,
                    committed.content_hash.clone(),
                ),
            )?;
        }
    }
    Ok(format!(
        "captured {}x{} PNG ({} bytes)",
        committed.width, committed.height, committed.byte_len
    ))
}
