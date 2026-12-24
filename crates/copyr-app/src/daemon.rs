//! Single-instance copyR pure Wayland daemon orchestrating clipboard, SNI tray, IPC, and UI.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

use anyhow::Result;
use copyr_clipboard::{
    default_monitor_options, shutdown_clipboard, spawn_wayland_clipboard, ClipboardEvent,
};
use copyr_config::{default_config_path, load_config_or_default};
use copyr_core::ItemContent;
use copyr_ipc::{
    default_ipc_paths, send_ipc_request, shutdown_ipc_server, spawn_ipc_server_with_lock,
    try_acquire_instance_lock, IpcRequest, IpcResponse, DEFAULT_IPC_TIMEOUT,
};
use copyr_store::{default_data_dir, store_paths};
use copyr_ui::{shutdown_sni_tray, spawn_sni_tray, TrayAction};

use crate::daemon_ops::{
    apply_reloaded_config, attach_tray_sender, close_main_window_if_open, daemon_lock_err,
    paste_current_as_plain, spawn_tray_background, step_history_cursor,
};
use crate::daemon_state::{
    activate_item_by_id, apply_clipboard_event, init_daemon_state_with_config,
    run_daemon_screenshot, set_daemon_storing, summarize_history, DaemonState,
};
use crate::popup_host::{spawn_prefs_window, spawn_tray_quick_menu};
use crate::ui_host::spawn_main_window;
use crate::video_flow::{
    cancel_daemon_recording, daemon_recording_status, start_or_toggle_daemon_recording,
    stop_daemon_recording, RecordRequestParams,
};

static SIGNAL_WAKE_WRITE_FD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn handle_termination_signal(_sig: libc::c_int) {
    let fd = SIGNAL_WAKE_WRITE_FD.load(Ordering::Acquire);
    if fd >= 0 {
        let b = [1u8; 1];
        // SAFETY: async-signal-safe write to non-blocking self-pipe.
        let _ = unsafe { libc::write(fd, b.as_ptr().cast(), 1) };
    }
}

fn install_shutdown_signal_watcher(shutdown_tx: mpsc::Sender<()>) {
    let mut fds = [-1i32; 2];
    // SAFETY: valid 2-int buffer passed to Linux `pipe2`.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
        return;
    }
    // SAFETY: freshly created owned pipe fds.
    let rx_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let tx_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    SIGNAL_WAKE_WRITE_FD.store(tx_fd.as_raw_fd(), Ordering::Release);
    // SAFETY: installing async-signal-safe C handler for SIGINT/SIGTERM.
    unsafe {
        let handler = handle_termination_signal as *const () as libc::sighandler_t;
        libc::signal(libc::SIGINT, handler);
        libc::signal(libc::SIGTERM, handler);
    }
    let _ = thread::Builder::new()
        .name(String::from("copyr-sig-watch"))
        .spawn(move || {
            let _keep_tx_alive = tx_fd;
            let mut pfd = libc::pollfd {
                fd: rx_fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            loop {
                // SAFETY: valid pollfd on owned self-pipe read end.
                let rc = unsafe { libc::poll(&mut pfd, 1, -1) };
                if rc > 0 {
                    let _ = shutdown_tx.send(());
                    break;
                }
            }
        });
}

/// Run the single-instance copyR pure Wayland daemon (or raise the existing instance's window).
pub fn run_daemon() -> Result<()> {
    let ipc_paths = default_ipc_paths()?;
    // Bug #11: acquire single-instance lock BEFORE spawning Wayland clipboard or opening SQLite WAL.
    let Some(instance_lock) = try_acquire_instance_lock(&ipc_paths)? else {
        let _ = send_ipc_request(
            &ipc_paths.socket_path,
            &IpcRequest::Show,
            DEFAULT_IPC_TIMEOUT,
        );
        return Ok(());
    };

    let cfg_path = default_config_path()?;
    let store_paths = store_paths(default_data_dir()?);
    // Bug #14: load config BEFORE spawning Wayland clipboard so `max_image_bytes` takes effect.
    let (initial_cfg, _) = load_config_or_default(&cfg_path);
    let mut monitor_opts = default_monitor_options();
    monitor_opts.max_payload_bytes = initial_cfg.history.max_image_bytes as usize;

    let (clip_tx, clip_rx) = mpsc::channel::<ClipboardEvent>();
    let clip_handle = spawn_wayland_clipboard(monitor_opts, clip_tx).ok();

    let state = init_daemon_state_with_config(cfg_path, initial_cfg, store_paths, clip_handle)?;
    let initial_storing = state.pipeline.storing_enabled;
    let initial_tray_enabled = state.config.tray.enabled;
    let shared = Arc::new(Mutex::new(state));
    let (shutdown_tx, shutdown_rx) = mpsc::channel::<()>();
    install_shutdown_signal_watcher(shutdown_tx.clone());

    let shared_ipc = Arc::clone(&shared);
    let shutdown_ipc = shutdown_tx.clone();
    let (_lock, ipc_server) =
        match spawn_ipc_server_with_lock(instance_lock, &ipc_paths, move |req| {
            handle_ipc_request(&shared_ipc, &shutdown_ipc, req)
        }) {
            Ok(pair) => pair,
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
    attach_tray_sender(&shared, tray_tx.clone());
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
                        if !close_main_window_if_open(&shared_tray) {
                            spawn_main_window(Arc::clone(&shared_tray), shutdown_tray.clone());
                        }
                    }
                    TrayAction::ShowQuickMenu => {
                        spawn_tray_quick_menu(Arc::clone(&shared_tray), shutdown_tray.clone());
                    }
                    TrayAction::Screenshot => {
                        let s = Arc::clone(&shared_tray);
                        spawn_tray_background("copyr-tray-shot", move || {
                            let _ = run_daemon_screenshot(&s, false);
                        });
                    }
                    TrayAction::RecordVideo => {
                        let s = Arc::clone(&shared_tray);
                        spawn_tray_background("copyr-tray-rec", move || {
                            let _ = start_or_toggle_daemon_recording(
                                &s,
                                RecordRequestParams::default(),
                            );
                        });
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
        IpcRequest::Toggle => {
            if !close_main_window_if_open(shared) {
                spawn_main_window(Arc::clone(shared), shutdown_tx.clone());
            }
            IpcResponse::Ok { message: None }
        }
        IpcRequest::Show | IpcRequest::ShowAtCursor => {
            spawn_main_window(Arc::clone(shared), shutdown_tx.clone());
            IpcResponse::Ok { message: None }
        }
        IpcRequest::Hide => {
            close_main_window_if_open(shared);
            IpcResponse::Ok { message: None }
        }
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
                return daemon_lock_err();
            };
            IpcResponse::HistoryList {
                items: summarize_history(&st.history, limit),
                storing_enabled: st.pipeline.storing_enabled,
            }
        }
        IpcRequest::Read { index } => {
            let Ok(st) = shared.lock() else {
                return daemon_lock_err();
            };
            match st.history.items.get(index) {
                Some(item) => match &item.content {
                    ItemContent::Text { body, .. } => IpcResponse::ItemText {
                        text: body.to_string(),
                    },
                    ItemContent::Image { meta } => IpcResponse::ItemImage {
                        width: meta.width,
                        height: meta.height,
                        byte_len: meta.byte_len,
                        content_hash: item.content_hash.to_string(),
                    },
                    ItemContent::Video { meta } => IpcResponse::ItemVideo {
                        width: meta.width,
                        height: meta.height,
                        duration_ms: meta.duration_ms,
                        fps: meta.fps,
                        frame_count: meta.frame_count,
                        byte_len: meta.byte_len,
                        content_hash: item.content_hash.to_string(),
                        file_path: meta.file_path.to_string(),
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
                apply_reloaded_config(&mut st, cfg);
            }
            IpcResponse::Ok {
                message: Some(String::from("config reloaded")),
            }
        }
        IpcRequest::Exit => {
            close_main_window_if_open(shared);
            let _ = shutdown_tx.send(());
            IpcResponse::Ok {
                message: Some(String::from("exiting")),
            }
        }
    }
}
