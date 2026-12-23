//! Single-instance copyR pure Wayland daemon orchestrating clipboard, SNI tray, IPC, and UI.

use std::sync::{mpsc, Arc, Mutex};
use std::thread;

use anyhow::Result;
use copyr_clipboard::{
    default_monitor_options, default_paste_plan, execute_wayland_paste, make_text_payload,
    read_current_payload, set_clipboard_payload, shutdown_clipboard, spawn_wayland_clipboard,
    ClipboardEvent, ClipboardPayload,
};
use copyr_config::{default_config_path, load_config_or_default};
use copyr_core::ItemContent;
use copyr_ipc::{
    default_ipc_paths, send_ipc_request, shutdown_ipc_server, spawn_ipc_server, IpcError,
    IpcRequest, IpcResponse, DEFAULT_IPC_TIMEOUT,
};
use copyr_store::{default_data_dir, store_paths};
use copyr_ui::{shutdown_sni_tray, spawn_sni_tray, TrayAction};

use crate::daemon_state::{
    activate_item_by_id, apply_clipboard_event, init_daemon_state, run_daemon_screenshot,
    set_daemon_storing, summarize_history, DaemonState,
};
use crate::popup_host::{spawn_prefs_window, spawn_tray_quick_menu};
use crate::ui_host::spawn_main_window;
use crate::video_flow::{
    cancel_daemon_recording, daemon_recording_status, start_or_toggle_daemon_recording,
    stop_daemon_recording, RecordRequestParams,
};

/// Run the single-instance copyR pure Wayland daemon (or raise the existing instance's window).
pub fn run_daemon() -> Result<()> {
    let ipc_paths = default_ipc_paths()?;
    let cfg_path = default_config_path()?;
    let store_paths = store_paths(default_data_dir()?);

    let (clip_tx, clip_rx) = mpsc::channel::<ClipboardEvent>();
    let clip_handle = spawn_wayland_clipboard(default_monitor_options(), clip_tx).ok();

    let state = init_daemon_state(cfg_path, store_paths, clip_handle)?;
    let initial_storing = state.pipeline.storing_enabled;
    let initial_tray_enabled = state.config.tray.enabled;
    let shared = Arc::new(Mutex::new(state));
    let (shutdown_tx, shutdown_rx) = mpsc::channel::<()>();

    // Acquire single-instance lock and bind Unix IPC socket before spawning background loops.
    let shared_ipc = Arc::clone(&shared);
    let shutdown_ipc = shutdown_tx.clone();
    let (_lock, ipc_server) = match spawn_ipc_server(&ipc_paths, move |req| {
        handle_ipc_request(&shared_ipc, &shutdown_ipc, req)
    }) {
        Ok(pair) => pair,
        Err(IpcError::AlreadyRunning) => {
            if let Ok(mut st) = shared.lock() {
                if let Some(clip) = st.clip_handle.take() {
                    shutdown_clipboard(clip);
                }
            }
            let _ = send_ipc_request(
                &ipc_paths.socket_path,
                &IpcRequest::Show,
                DEFAULT_IPC_TIMEOUT,
            );
            return Ok(());
        }
        Err(err) => {
            if let Ok(mut st) = shared.lock() {
                if let Some(clip) = st.clip_handle.take() {
                    shutdown_clipboard(clip);
                }
            }
            return Err(err.into());
        }
    };

    // Start background clipboard ingestion consumer.
    let shared_clip = Arc::clone(&shared);
    let _clip_worker = thread::Builder::new()
        .name(String::from("copyr-clip-ingest"))
        .spawn(move || {
            while let Ok(ev) = clip_rx.recv() {
                apply_clipboard_event(&shared_clip, ev);
            }
        });

    // Start SNI + DBusMenu system tray service (m0-panel / XFCE / KDE).
    let (tray_tx, tray_rx) = mpsc::channel::<TrayAction>();
    if initial_tray_enabled {
        match spawn_sni_tray(initial_storing, tray_tx) {
            Ok(sni_handle) => {
                if let Ok(mut st) = shared.lock() {
                    st.sni_handle = Some(sni_handle);
                }
            }
            Err(err) => {
                eprintln!("copyr: SNI tray init failed: {err}");
            }
        }
    }
    let shared_tray = Arc::clone(&shared);
    let shutdown_tray = shutdown_tx.clone();
    let _tray_worker = thread::Builder::new()
        .name(String::from("copyr-tray-events"))
        .spawn(move || {
            while let Ok(action) = tray_rx.recv() {
                match action {
                    TrayAction::ToggleMainWindow => {
                        spawn_main_window(Arc::clone(&shared_tray), shutdown_tray.clone());
                    }
                    TrayAction::ShowQuickMenu => {
                        spawn_tray_quick_menu(Arc::clone(&shared_tray), shutdown_tray.clone());
                    }
                    TrayAction::Screenshot => {
                        let _ = run_daemon_screenshot(&shared_tray, false);
                    }
                    TrayAction::RecordVideo => {
                        let _ = start_or_toggle_daemon_recording(
                            &shared_tray,
                            RecordRequestParams::default(),
                        );
                    }
                    TrayAction::CancelRecording => {
                        let _ = cancel_daemon_recording(&shared_tray);
                    }
                    TrayAction::ToggleStoring => {
                        set_daemon_storing(&shared_tray, None);
                    }
                    TrayAction::OpenPreferences => {
                        spawn_prefs_window(Arc::clone(&shared_tray));
                    }
                    TrayAction::Exit => {
                        let _ = shutdown_tray.send(());
                        break;
                    }
                }
            }
        });

    let _ = shutdown_rx.recv();

    let _ = cancel_daemon_recording(&shared);
    shutdown_ipc_server(ipc_server);
    if let Ok(mut st) = shared.lock() {
        if let Some(sni) = st.sni_handle.take() {
            shutdown_sni_tray(sni);
        }
        if let Some(clip) = st.clip_handle.take() {
            shutdown_clipboard(clip);
        }
    }
    Ok(())
}

/// Dispatch a single [`IpcRequest`] against the live [`DaemonState`].
pub fn handle_ipc_request(
    shared: &Arc<Mutex<DaemonState>>,
    shutdown_tx: &mpsc::Sender<()>,
    req: IpcRequest,
) -> IpcResponse {
    match req {
        IpcRequest::Ping => IpcResponse::Ok {
            message: Some(String::from("pong")),
        },
        IpcRequest::Toggle | IpcRequest::Show | IpcRequest::ShowAtCursor => {
            spawn_main_window(Arc::clone(shared), shutdown_tx.clone());
            IpcResponse::Ok { message: None }
        }
        IpcRequest::Hide => IpcResponse::Ok { message: None },
        IpcRequest::Menu => {
            spawn_tray_quick_menu(Arc::clone(shared), shutdown_tx.clone());
            IpcResponse::Ok { message: None }
        }
        IpcRequest::Screenshot { full_screen } => {
            match run_daemon_screenshot(shared, full_screen) {
                Ok(msg) => IpcResponse::Ok { message: Some(msg) },
                Err(err) => IpcResponse::Error {
                    code: String::from("screenshot_failed"),
                    message: err.to_string(),
                },
            }
        }
        IpcRequest::Record {
            full_screen,
            region,
            fps,
            max_secs,
            output_path,
            include_cursor,
        } => {
            let params = RecordRequestParams {
                full_screen,
                region,
                fps,
                max_secs,
                output_path,
                include_cursor,
            };
            match start_or_toggle_daemon_recording(shared, params) {
                Ok(msg) => IpcResponse::Ok { message: Some(msg) },
                Err(err) => IpcResponse::Error {
                    code: String::from("record_failed"),
                    message: err.to_string(),
                },
            }
        }
        IpcRequest::RecordStop => match stop_daemon_recording(shared) {
            Ok(msg) => IpcResponse::Ok { message: Some(msg) },
            Err(err) => IpcResponse::Error {
                code: String::from("record_stop_failed"),
                message: err.to_string(),
            },
        },
        IpcRequest::RecordCancel => match cancel_daemon_recording(shared) {
            Ok(msg) => IpcResponse::Ok { message: Some(msg) },
            Err(err) => IpcResponse::Error {
                code: String::from("record_cancel_failed"),
                message: err.to_string(),
            },
        },
        IpcRequest::RecordStatus => daemon_recording_status(shared),
        IpcRequest::CopyNext => step_history_cursor(shared, 1, false),
        IpcRequest::CopyPrevious => step_history_cursor(shared, -1, false),
        IpcRequest::PasteCopyNext => step_history_cursor(shared, 1, true),
        IpcRequest::PasteCopyPrevious => step_history_cursor(shared, -1, true),
        IpcRequest::PastePlain => paste_current_as_plain(shared),
        IpcRequest::DisableStoring => {
            set_daemon_storing(shared, Some(false));
            IpcResponse::Ok {
                message: Some(String::from("storing disabled")),
            }
        }
        IpcRequest::EnableStoring => {
            set_daemon_storing(shared, Some(true));
            IpcResponse::Ok {
                message: Some(String::from("storing enabled")),
            }
        }
        IpcRequest::ToggleStoring => {
            let enabled = set_daemon_storing(shared, None);
            IpcResponse::Ok {
                message: Some(String::from(if enabled {
                    "storing enabled"
                } else {
                    "storing disabled"
                })),
            }
        }
        IpcRequest::List { limit } => {
            let Ok(st) = shared.lock() else {
                return lock_err();
            };
            IpcResponse::HistoryList {
                items: summarize_history(&st.history, limit),
                storing_enabled: st.pipeline.storing_enabled,
            }
        }
        IpcRequest::Read { index } => {
            let Ok(st) = shared.lock() else {
                return lock_err();
            };
            match st.history.items.get(index) {
                Some(item) => match &item.content {
                    ItemContent::Text { body, .. } => IpcResponse::ItemText { text: body.clone() },
                    ItemContent::Image { meta } => IpcResponse::ItemImage {
                        width: meta.width,
                        height: meta.height,
                        byte_len: meta.byte_len,
                        content_hash: item.content_hash.clone(),
                    },
                    ItemContent::Video { meta } => IpcResponse::ItemVideo {
                        width: meta.width,
                        height: meta.height,
                        duration_ms: meta.duration_ms,
                        fps: meta.fps,
                        frame_count: meta.frame_count,
                        byte_len: meta.byte_len,
                        content_hash: item.content_hash.clone(),
                        file_path: meta.file_path.clone(),
                    },
                },
                None => IpcResponse::Error {
                    code: String::from("out_of_range"),
                    message: format!("no item at index {index}"),
                },
            }
        }
        IpcRequest::Select { index } => {
            let item_id = shared
                .lock()
                .ok()
                .and_then(|st| st.history.items.get(index).map(|it| it.id));
            match item_id {
                Some(id) => match activate_item_by_id(shared, id, false) {
                    Ok(()) => IpcResponse::Ok { message: None },
                    Err(e) => IpcResponse::Error {
                        code: String::from("select_failed"),
                        message: e.to_string(),
                    },
                },
                None => IpcResponse::Error {
                    code: String::from("out_of_range"),
                    message: format!("no item at index {index}"),
                },
            }
        }
        IpcRequest::ReloadConfig => {
            if let Ok(mut st) = shared.lock() {
                let (cfg, _) = load_config_or_default(&st.config_path);
                st.config = cfg;
            }
            IpcResponse::Ok {
                message: Some(String::from("config reloaded")),
            }
        }
        IpcRequest::Exit => {
            let _ = shutdown_tx.send(());
            IpcResponse::Ok {
                message: Some(String::from("exiting")),
            }
        }
    }
}

fn step_history_cursor(
    shared: &Arc<Mutex<DaemonState>>,
    delta: isize,
    auto_paste: bool,
) -> IpcResponse {
    let item_id = {
        let Ok(mut st) = shared.lock() else {
            return lock_err();
        };
        let len = st.history.items.len();
        if len == 0 {
            return IpcResponse::Error {
                code: String::from("empty"),
                message: String::from("history is empty"),
            };
        }
        let next_idx = if delta >= 0 {
            (st.cursor_idx + delta as usize).min(len - 1)
        } else {
            st.cursor_idx.saturating_sub((-delta) as usize)
        };
        st.cursor_idx = next_idx;
        st.history.items[next_idx].id
    };
    match activate_item_by_id(shared, item_id, auto_paste) {
        Ok(()) => IpcResponse::Ok { message: None },
        Err(err) => IpcResponse::Error {
            code: String::from("activate_failed"),
            message: err.to_string(),
        },
    }
}

fn paste_current_as_plain(shared: &Arc<Mutex<DaemonState>>) -> IpcResponse {
    let plain = shared.lock().ok().and_then(|st| {
        st.clip_handle.as_ref().and_then(|h| {
            read_current_payload(h)
                .ok()
                .flatten()
                .and_then(|p| match p {
                    ClipboardPayload::Text { text, .. } => Some(text),
                    ClipboardPayload::FileUri { path, .. } => Some(path),
                    ClipboardPayload::ImagePng { .. } => None,
                })
        })
    });
    if let Some(text) = plain {
        if let Ok(st) = shared.lock() {
            if let Some(h) = st.clip_handle.as_ref() {
                let _ = set_clipboard_payload(h, make_text_payload(text));
            }
        }
        let mut plan = default_paste_plan();
        plan.activate_pastes = true;
        let _ = execute_wayland_paste(&plan);
    }
    IpcResponse::Ok { message: None }
}

fn lock_err() -> IpcResponse {
    IpcResponse::Error {
        code: String::from("internal"),
        message: String::from("daemon state lock poisoned"),
    }
}
