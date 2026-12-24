//! Daemon cursor stepping, hot config reload, plain-text paste, and Ctrl+V clipboard ingestion.

use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::Result;
use copyr_clipboard::{
    arm_self_suppression, clipboard_client, default_paste_plan, execute_wayland_paste,
    make_text_payload, read_current_payload_via, set_clipboard_payload_via, set_storing_enabled,
    ClipboardPayload,
};
use copyr_config::CopyrConfig;
use copyr_core::{
    hash_text, image_draft_with_hash, push_item, text_draft, ItemContent, ItemSource,
};
use copyr_ipc::IpcResponse;
use copyr_store::store_image_blob;
use copyr_ui::{
    request_window_close, shutdown_sni_tray, spawn_sni_tray, update_sni_storing_state, TrayAction,
};

use crate::daemon_state::{
    arm_video_self_suppression, item_to_payload, notify_main_window_redraw, persist_daemon_history,
    policy_from_config, DaemonState,
};
use crate::screenshot_flow::now_epoch_ms;

/// Close the currently open main history window if one is active; returns `true` if closed.
pub fn close_main_window_if_open(shared: &Arc<Mutex<DaemonState>>) -> bool {
    let handle = shared.lock().ok().and_then(|st| st.main_close.clone());
    if let Some(h) = handle {
        request_window_close(&h);
        return true;
    }
    false
}

/// Apply a freshly loaded or saved [`CopyrConfig`] live to [`DaemonState`] (storing + SNI tray).
pub fn apply_reloaded_config(st: &mut DaemonState, new_cfg: CopyrConfig) {
    let want_storing = new_cfg.history.store_enabled;
    let want_tray = new_cfg.tray.enabled;
    st.config = new_cfg;
    st.config_rev = st.config_rev.wrapping_add(1);
    st.pipeline = set_storing_enabled(&st.pipeline, want_storing);

    if want_tray {
        if st.sni_handle.is_none() {
            if let Some(tx) = st.tray_tx.clone() {
                if let Ok(handle) = spawn_sni_tray(want_storing, tx) {
                    st.sni_handle = Some(handle);
                }
            }
        }
        if let Some(sni) = st.sni_handle.as_ref() {
            update_sni_storing_state(sni, want_storing);
        }
    } else if let Some(sni) = st.sni_handle.take() {
        shutdown_sni_tray(sni);
    }
    notify_main_window_redraw(st);
}

/// Step the daemon history cursor (`CopyNext`/`CopyPrevious`/`PasteCopyNext`/`PasteCopyPrevious`)
/// without resetting `cursor_idx` or reordering items, so repeated calls walk the full history.
pub fn step_history_cursor(
    shared: &Arc<Mutex<DaemonState>>,
    delta: isize,
    auto_paste: bool,
) -> IpcResponse {
    let prepared = {
        let Ok(mut st) = shared.lock() else {
            return daemon_lock_err();
        };
        let len = st.history.items.len();
        if len == 0 {
            return IpcResponse::Error {
                code: String::from("empty"),
                message: String::from("history is empty"),
            };
        }
        let cur = st.cursor_idx.min(len - 1);
        let next_idx = if delta >= 0 {
            (cur + delta as usize).min(len - 1)
        } else {
            cur.saturating_sub((-delta) as usize)
        };
        st.cursor_idx = next_idx;
        let item = st.history.items[next_idx].clone();
        let payload = match item_to_payload(&st.store_paths, &item) {
            Ok(p) => p,
            Err(err) => {
                return IpcResponse::Error {
                    code: String::from("activate_failed"),
                    message: err.to_string(),
                };
            }
        };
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
        (
            st.clip_handle.as_ref().map(clipboard_client),
            payload,
            st.config.behavior.window_wait_after_raised_ms,
            st.config.behavior.paste_ctrl_shift_v_apps.clone(),
            auto_paste && st.config.behavior.activate_pastes,
        )
    };

    let (client, payload, wait_ms, apps, do_paste) = prepared;
    if let Some(c) = client.as_ref() {
        if let Err(err) = set_clipboard_payload_via(c, payload) {
            return IpcResponse::Error {
                code: String::from("activate_failed"),
                message: err.to_string(),
            };
        }
    }
    if do_paste {
        if wait_ms > 0 {
            thread::sleep(Duration::from_millis(wait_ms));
        }
        let mut plan = default_paste_plan();
        plan.activate_pastes = true;
        plan.wait_after_raised_ms = 0;
        plan.paste_ctrl_shift_v_apps = apps;
        let _ = execute_wayland_paste(&plan);
    }
    IpcResponse::Ok { message: None }
}

/// Convert the current clipboard payload to plain text, arm self-suppression, and auto-paste.
pub fn paste_current_as_plain(shared: &Arc<Mutex<DaemonState>>) -> IpcResponse {
    let (client, apps, wait_ms) = {
        let Ok(st) = shared.lock() else {
            return daemon_lock_err();
        };
        (
            st.clip_handle.as_ref().map(clipboard_client),
            st.config.behavior.paste_ctrl_shift_v_apps.clone(),
            st.config.behavior.window_wait_after_raised_ms,
        )
    };
    let plain = client.as_ref().and_then(|c| {
        read_current_payload_via(c)
            .ok()
            .flatten()
            .and_then(|p| match p {
                ClipboardPayload::Text { text, .. } => Some(text),
                ClipboardPayload::FileUri { path, .. } => Some(path),
                ClipboardPayload::ImagePng { .. } => None,
            })
    });
    if let (Some(client), Some(text)) = (client, plain) {
        if let Ok(mut st) = shared.lock() {
            let suppress_ms = st.pipeline_cfg.self_suppress_ms;
            st.pipeline =
                arm_self_suppression(&st.pipeline, hash_text(&text), now_epoch_ms(), suppress_ms);
        }
        let _ = set_clipboard_payload_via(&client, make_text_payload(text));
        let mut plan = default_paste_plan();
        plan.activate_pastes = true;
        plan.wait_after_raised_ms = wait_ms;
        plan.paste_ctrl_shift_v_apps = apps;
        let _ = execute_wayland_paste(&plan);
    }
    IpcResponse::Ok { message: None }
}

/// Read the live Wayland clipboard outside lock and insert it as a new history item (`Ctrl+V`).
pub fn paste_clipboard_into_history(shared: &Arc<Mutex<DaemonState>>) -> Result<bool> {
    let client = shared
        .lock()
        .ok()
        .and_then(|st| st.clip_handle.as_ref().map(clipboard_client));
    let Some(payload) = client.and_then(|c| read_current_payload_via(&c).ok().flatten()) else {
        return Ok(false);
    };
    let mut st = shared
        .lock()
        .map_err(|_| anyhow::anyhow!("daemon lock poisoned"))?;
    let policy = policy_from_config(&st.config);
    let now = now_epoch_ms();
    let next_history = match payload {
        ClipboardPayload::Text { text, .. } => {
            push_item(
                &st.history,
                text_draft(text, ItemSource::Manual),
                &policy,
                now,
            )
            .state
        }
        ClipboardPayload::FileUri { path, .. } => {
            push_item(
                &st.history,
                text_draft(path, ItemSource::Manual),
                &policy,
                now,
            )
            .state
        }
        ClipboardPayload::ImagePng {
            png_bytes,
            width,
            height,
            content_hash,
        } => {
            store_image_blob(&st.store_paths, &content_hash, &png_bytes)?;
            let draft = image_draft_with_hash(
                content_hash,
                png_bytes.len() as u64,
                width,
                height,
                ItemSource::Manual,
            );
            push_item(&st.history, draft, &policy, now).state
        }
    };
    persist_daemon_history(&mut st, next_history)?;
    st.cursor_idx = 0;
    Ok(true)
}

/// Spawn a detached background helper thread for tray-triggered blocking flows (screenshot/record).
pub fn spawn_tray_background<F>(name: &str, f: F)
where
    F: FnOnce() + Send + 'static,
{
    let _ = thread::Builder::new().name(name.to_string()).spawn(f);
}

/// Store the SNI tray action channel in [`DaemonState`] for hot-reloading tray enablement.
pub fn attach_tray_sender(shared: &Arc<Mutex<DaemonState>>, tx: mpsc::Sender<TrayAction>) {
    if let Ok(mut st) = shared.lock() {
        st.tray_tx = Some(tx);
    }
}

pub fn daemon_lock_err() -> IpcResponse {
    IpcResponse::Error {
        code: String::from("internal"),
        message: String::from("daemon state lock poisoned"),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use copyr_config::default_config;
    use copyr_core::{default_history_policy, empty_history, push_item, text_draft, ItemSource};
    use copyr_store::store_paths;

    use super::*;
    use crate::daemon_state::init_daemon_state;

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "copyr-daemon-ops-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn step_history_cursor_walks_full_history_without_resetting_to_zero() {
        let root = temp_dir("step");
        let cfg_path = root.join("config.toml");
        let mut st = init_daemon_state(cfg_path, store_paths(root.clone()), None).expect("init");
        let policy = default_history_policy();
        let mut h = empty_history();
        for i in 1..=4u64 {
            h = push_item(
                &h,
                text_draft(format!("item-{i}"), ItemSource::Clipboard),
                &policy,
                i * 100,
            )
            .state;
        }
        st.history = Arc::new(h);
        let shared = Arc::new(Mutex::new(st));

        assert_eq!(
            step_history_cursor(&shared, 1, false),
            IpcResponse::Ok { message: None }
        );
        assert_eq!(shared.lock().unwrap().cursor_idx, 1);

        assert_eq!(
            step_history_cursor(&shared, 1, false),
            IpcResponse::Ok { message: None }
        );
        assert_eq!(shared.lock().unwrap().cursor_idx, 2);

        assert_eq!(
            step_history_cursor(&shared, 1, false),
            IpcResponse::Ok { message: None }
        );
        assert_eq!(shared.lock().unwrap().cursor_idx, 3);

        assert_eq!(
            step_history_cursor(&shared, -1, false),
            IpcResponse::Ok { message: None }
        );
        assert_eq!(shared.lock().unwrap().cursor_idx, 2);

        // Bug #1: shrinking history below cursor_idx then stepping backwards must NOT panic
        {
            let mut st = shared.lock().unwrap();
            let mut tiny = empty_history();
            tiny = push_item(
                &tiny,
                text_draft("only", ItemSource::Clipboard),
                &policy,
                900,
            )
            .state;
            st.history = Arc::new(tiny);
            st.cursor_idx = 10;
        }
        assert_eq!(
            step_history_cursor(&shared, -1, false),
            IpcResponse::Ok { message: None }
        );
        assert_eq!(shared.lock().unwrap().cursor_idx, 0);

        // Bug #16: video 4-hash suppression includes text/uri-list CRLF echo
        let pipe = arm_video_self_suppression(
            &copyr_clipboard::init_pipeline(true),
            "mp4hash",
            "/tmp/clip 1.mp4",
            1_000,
            2_000,
        );
        let crlf_uri = format!(
            "{}\r\n",
            copyr_clipboard::path_to_file_uri("/tmp/clip 1.mp4")
        );
        let crlf_hash = hash_text(&crlf_uri);
        assert!(pipe.suppressed.iter().any(|s| s.content_hash == crlf_hash));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn apply_reloaded_config_syncs_storing_enabled_flag() {
        let root = temp_dir("reload");
        let cfg_path = root.join("config.toml");
        let mut st = init_daemon_state(cfg_path, store_paths(root.clone()), None).expect("init");
        assert!(st.pipeline.storing_enabled);

        let mut next = default_config();
        next.history.store_enabled = false;
        next.tray.enabled = false;
        apply_reloaded_config(&mut st, next);
        assert!(!st.pipeline.storing_enabled);
        assert!(!st.config.history.store_enabled);

        let _ = fs::remove_dir_all(&root);
    }
}
