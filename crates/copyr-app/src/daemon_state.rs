//! Shared daemon state, clipboard ingestion, item activation/auto-paste, and store helpers.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::Result;
use copyr_clipboard::{
    arm_self_suppression, default_paste_plan, default_pipeline_config, execute_wayland_paste,
    ingest_clipboard_event, init_pipeline, make_image_payload, make_text_payload,
    read_current_payload, set_clipboard_payload, set_storing_enabled, ClipboardEvent,
    ClipboardHandle, ClipboardPayload, IngestAction, PipelineConfig, PipelineState,
};
use copyr_config::{load_config_or_default, save_config_atomic, CopyrConfig};
use copyr_core::{
    activate_item, hash_text, ClipboardItem, HistoryPolicy, HistoryState, ItemContent, ItemSource,
};
use copyr_ipc::HistorySummary;
use copyr_store::{
    load_history, load_image_bytes, load_thumbnail_bytes, save_history_and_gc, store_image_blob,
    StorePaths,
};
use copyr_ui::{
    decode_png_thumb, default_png_export_name, export_png_atomically, update_sni_storing_state,
    ClipboardSnapshotView, DecodedThumb, SniTrayHandle,
};

use crate::screenshot_flow::{now_epoch_ms, run_screenshot_workflow};

/// Mutable runtime state coordinated across IPC, clipboard monitor, SNI tray, and UI threads.
pub struct DaemonState {
    pub config: CopyrConfig,
    pub config_path: PathBuf,
    pub store_paths: StorePaths,
    pub history: HistoryState,
    pub pipeline: PipelineState,
    pub pipeline_cfg: PipelineConfig,
    pub cursor_idx: usize,
    pub clip_handle: Option<ClipboardHandle>,
    pub sni_handle: Option<SniTrayHandle>,
    pub main_open: bool,
    pub menu_open: bool,
    pub prefs_open: bool,
}

/// Derive a [`HistoryPolicy`] from persisted [`CopyrConfig`].
pub fn policy_from_config(cfg: &CopyrConfig) -> HistoryPolicy {
    HistoryPolicy {
        max_items: cfg.history.max_items,
        move_to_top: cfg.history.move_to_top,
    }
}

/// Construct initial [`DaemonState`] from disk config and SQLite history.
pub fn init_daemon_state(
    config_path: PathBuf,
    store_paths: StorePaths,
    clip_handle: Option<ClipboardHandle>,
) -> Result<DaemonState> {
    let (config, _) = load_config_or_default(&config_path);
    let history = load_history(&store_paths)?;
    let pipeline = init_pipeline(config.history.store_enabled);
    Ok(DaemonState {
        config,
        config_path,
        store_paths,
        history,
        pipeline,
        pipeline_cfg: default_pipeline_config(),
        cursor_idx: 0,
        clip_handle,
        sni_handle: None,
        main_open: false,
        menu_open: false,
        prefs_open: false,
    })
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
                && save_history_and_gc(&st.store_paths, &outcome.history).is_ok()
            {
                st.history = outcome.history;
                st.cursor_idx = 0;
            }
        }
        IngestAction::StoreText { .. } | IngestAction::Promoted { .. } => {
            if save_history_and_gc(&st.store_paths, &outcome.history).is_ok() {
                st.history = outcome.history;
                st.cursor_idx = 0;
            }
        }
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
    let (wait_ms, apps, enable_paste) = {
        let mut st = shared
            .lock()
            .map_err(|_| anyhow::anyhow!("daemon lock poisoned"))?;
        let Some(item) = st.history.items.iter().find(|it| it.id == item_id).cloned() else {
            return Ok(());
        };
        let payload = item_to_payload(&st.store_paths, &item)?;
        let hash = item.content_hash.clone();
        let now = now_epoch_ms();
        let suppress_ms = st.pipeline_cfg.self_suppress_ms;
        st.pipeline = arm_self_suppression(&st.pipeline, hash, now, suppress_ms);
        if let Some(handle) = st.clip_handle.as_ref() {
            set_clipboard_payload(handle, payload)?;
        }
        let move_top = st.config.history.move_to_top;
        let (next_hist, activated) = activate_item(&st.history, item_id, move_top, now);
        if activated.is_some() {
            save_history_and_gc(&st.store_paths, &next_hist)?;
            st.history = next_hist;
            st.cursor_idx = 0;
        }
        (
            st.config.behavior.window_wait_after_raised_ms,
            st.config.behavior.paste_ctrl_shift_v_apps.clone(),
            auto_paste && st.config.behavior.activate_pastes,
        )
    };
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
    let mut st = shared
        .lock()
        .map_err(|_| anyhow::anyhow!("daemon lock poisoned"))?;
    if ids.len() == 1 {
        if let Some(item) = st.history.items.iter().find(|it| it.id == ids[0]).cloned() {
            let payload = item_to_payload(&st.store_paths, &item)?;
            let suppress_ms = st.pipeline_cfg.self_suppress_ms;
            st.pipeline =
                arm_self_suppression(&st.pipeline, item.content_hash, now_epoch_ms(), suppress_ms);
            if let Some(handle) = st.clip_handle.as_ref() {
                set_clipboard_payload(handle, payload)?;
            }
        }
        return Ok(());
    }
    let joined: Vec<String> = ids
        .iter()
        .filter_map(|id| st.history.items.iter().find(|it| it.id == *id))
        .filter_map(|it| match &it.content {
            ItemContent::Text { body, .. } => Some(body.clone()),
            ItemContent::Image { .. } => None,
        })
        .collect();
    if !joined.is_empty() {
        let text = joined.join("\n");
        let hash = hash_text(&text);
        let suppress_ms = st.pipeline_cfg.self_suppress_ms;
        st.pipeline = arm_self_suppression(&st.pipeline, hash, now_epoch_ms(), suppress_ms);
        if let Some(handle) = st.clip_handle.as_ref() {
            set_clipboard_payload(handle, make_text_payload(text))?;
        }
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
    next_enabled
}

/// Run the atomic CopyQ-aligned screenshot workflow using the daemon's live clipboard handle.
pub fn run_daemon_screenshot(
    shared: &Arc<Mutex<DaemonState>>,
    full_screen: bool,
) -> Result<String> {
    let (paths, history, pipeline, policy, pcfg, scfg, clip_opt) = {
        let st = shared
            .lock()
            .map_err(|_| anyhow::anyhow!("daemon lock poisoned"))?;
        (
            st.store_paths.clone(),
            st.history.clone(),
            st.pipeline.clone(),
            policy_from_config(&st.config),
            st.pipeline_cfg,
            st.config.screenshot.clone(),
            st.clip_handle.as_ref().is_some(),
        )
    };
    let _ = clip_opt;
    // Acquire live clipboard handle only for publishing after overlay finishes.
    let res = {
        let st = shared
            .lock()
            .map_err(|_| anyhow::anyhow!("daemon lock poisoned"))?;
        run_screenshot_workflow(
            full_screen,
            None,
            &paths,
            &history,
            &pipeline,
            &policy,
            &pcfg,
            st.clip_handle.as_ref(),
            &scfg,
        )?
    };
    if let Some(committed) = res {
        if let Ok(mut st) = shared.lock() {
            st.history = committed.history;
            st.pipeline = committed.pipeline;
            st.cursor_idx = 0;
        }
        return Ok(format!(
            "captured {}x{} PNG ({} bytes)",
            committed.width, committed.height, committed.byte_len
        ));
    }
    Ok(String::from("screenshot cancelled"))
}

/// Read the live Wayland clipboard and map it into a UI [`ClipboardSnapshotView`].
pub fn build_live_clipboard_snapshot(shared: &Arc<Mutex<DaemonState>>) -> ClipboardSnapshotView {
    let payload = shared.lock().ok().and_then(|st| {
        st.clip_handle
            .as_ref()
            .and_then(|h| read_current_payload(h).ok().flatten())
    });
    match payload {
        None => ClipboardSnapshotView::Empty,
        Some(ClipboardPayload::Text { text, content_hash }) => ClipboardSnapshotView::Text {
            digest: content_hash,
            byte_len: text.len(),
            text,
            mime: String::from("text/plain; charset=utf-8"),
        },
        Some(ClipboardPayload::ImagePng {
            png_bytes,
            width,
            height,
            content_hash,
        }) => ClipboardSnapshotView::Image {
            digest: content_hash,
            byte_len: png_bytes.len() as u64,
            thumb: decode_png_thumb(&png_bytes),
            width,
            height,
            mime: String::from("image/png"),
        },
    }
}

/// Incrementally synchronize decoded PNG thumbnails for `history`, pruning evicted entries
/// and loading only newly added image hashes (zero disk I/O on steady-state redraws).
pub fn sync_thumb_map(
    paths: &StorePaths,
    history: &HistoryState,
    cache: &mut HashMap<String, DecodedThumb>,
    limit: Option<usize>,
) {
    let mut active_hashes = std::collections::HashSet::new();
    let iter = history
        .items
        .iter()
        .take(limit.unwrap_or(history.items.len()));
    for item in iter {
        if matches!(item.content, ItemContent::Image { .. }) {
            active_hashes.insert(item.content_hash.as_str());
            if !cache.contains_key(&item.content_hash) {
                if let Ok(bytes) = load_thumbnail_bytes(paths, &item.content_hash) {
                    if let Some(thumb) = decode_png_thumb(&bytes) {
                        cache.insert(item.content_hash.clone(), thumb);
                    }
                }
            }
        }
    }
    cache.retain(|k, _| active_hashes.contains(k.as_str()));
}

/// Load decoded PNG thumbnails for up to `limit` leading items (fast path for `Alt+S` popup).
pub fn load_thumb_map_limited(
    paths: &StorePaths,
    history: &HistoryState,
    limit: usize,
) -> HashMap<String, DecodedThumb> {
    let mut map = HashMap::new();
    sync_thumb_map(paths, history, &mut map, Some(limit));
    map
}

/// Export an image history item to `$XDG_PICTURES_DIR` (or `~/Pictures`).
pub fn export_item_png_to_pictures(paths: &StorePaths, item: &ClipboardItem) -> Result<PathBuf> {
    let png = load_image_bytes(paths, &item.content_hash)?;
    let base = std::env::var_os("XDG_PICTURES_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Pictures")))
        .unwrap_or_else(std::env::temp_dir);
    let dest = base.join(default_png_export_name(item));
    export_png_atomically(&png, &dest)?;
    Ok(dest)
}

/// Build compact IPC history summaries for `copyr list`.
pub fn summarize_history(history: &HistoryState, limit: usize) -> Vec<HistorySummary> {
    history
        .items
        .iter()
        .take(limit)
        .enumerate()
        .map(|(index, item)| match &item.content {
            ItemContent::Text { preview, .. } => HistorySummary {
                index,
                id: item.id,
                kind: String::from("text"),
                preview: preview.lines().next().unwrap_or("").to_string(),
                pinned: item.pinned,
                source: source_tag(item.source),
                width: None,
                height: None,
            },
            ItemContent::Image { meta } => HistorySummary {
                index,
                id: item.id,
                kind: String::from("image"),
                preview: format!("{}x{} ({} B)", meta.width, meta.height, meta.byte_len),
                pinned: item.pinned,
                source: source_tag(item.source),
                width: Some(meta.width),
                height: Some(meta.height),
            },
        })
        .collect()
}

fn source_tag(src: ItemSource) -> String {
    match src {
        ItemSource::Clipboard => String::from("clipboard"),
        ItemSource::Screenshot => String::from("screenshot"),
        ItemSource::Manual => String::from("manual"),
    }
}

fn item_to_payload(paths: &StorePaths, item: &ClipboardItem) -> Result<ClipboardPayload> {
    match &item.content {
        ItemContent::Text { body, .. } => Ok(make_text_payload(body.clone())),
        ItemContent::Image { meta } => {
            let png = load_image_bytes(paths, &item.content_hash)?;
            Ok(make_image_payload(png, meta.width, meta.height))
        }
    }
}
