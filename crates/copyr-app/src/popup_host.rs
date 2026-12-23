//! Pure Wayland hosts for the `Alt+S` quick history popup and `Ctrl+P` preferences window.

use std::cell::RefCell;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use copyr_config::{default_copyq_paths, import_from_copyq_files, save_config_atomic};
use copyr_core::clear_unpinned;
use copyr_hotkeys::{
    app_table_from_config, backend_status_label, default_wayfire_ini_path,
    detect_global_hotkey_backend, global_table_from_config, modifiers_empty, sync_wayfire_ini_file,
    KeyCode,
};
use copyr_store::{save_history_and_gc, store_disk_usage};
use copyr_ui::{
    format_byte_size, hit_test, init_prefs_state, init_tray_menu_state, reduce_prefs_event,
    reduce_tray_menu_event, render_prefs_window, render_tray_menu, run_wayland_popup,
    run_wayland_window, tray_popup_height, tray_visible_items, HitTarget, PrefsCommand, PrefsEvent,
    PrefsState, TrayMenuCommand, TrayMenuEvent, TrayMenuState, WindowControl, WindowInputEvent,
};

use crate::daemon_state::{
    activate_item_by_id, load_thumb_map_limited, run_daemon_screenshot, set_daemon_storing,
    DaemonState,
};
use crate::ui_host::spawn_main_window;
use crate::video_flow::{start_or_toggle_daemon_recording, RecordRequestParams};

struct TrayMenuCtx {
    state: TrayMenuState,
    hits: Vec<HitTarget<TrayMenuEvent>>,
    pending_cmd: Option<TrayMenuCommand>,
}

struct PrefsWindowCtx {
    state: PrefsState,
    hits: Vec<HitTarget<PrefsEvent>>,
}

/// Open the borderless `Alt+S` quick history popup via `zwlr_layer_shell_v1`.
pub fn spawn_tray_quick_menu(shared: Arc<Mutex<DaemonState>>, shutdown_tx: mpsc::Sender<()>) {
    {
        let Ok(mut st) = shared.lock() else {
            return;
        };
        if st.menu_open {
            return;
        }
        st.menu_open = true;
    }

    let _ = thread::Builder::new()
        .name(String::from("copyr-tray-menu"))
        .spawn(move || {
            let (cfg, history, thumbs, rec_active) = {
                let Ok(st) = shared.lock() else {
                    return;
                };
                let t =
                    load_thumb_map_limited(&st.store_paths, &st.history, st.config.tray.tray_items);
                (
                    st.config.clone(),
                    st.history.clone(),
                    t,
                    st.active_recording.is_some(),
                )
            };
            let mut init_state = init_tray_menu_state(&cfg);
            init_state.recording_active = rec_active;
            let vis = tray_visible_items(&init_state, &history);
            let pop_h = tray_popup_height(&vis, init_state.show_images);
            let (table, _) = app_table_from_config(&cfg.shortcuts.app);
            let ctx = RefCell::new(TrayMenuCtx {
                state: init_state,
                hits: Vec::new(),
                pending_cmd: None,
            });

            let _ = run_wayland_popup(
                "copyr-quick-menu",
                380,
                pop_h,
                |pixmap, w, h, scale| {
                    let mut c = ctx.borrow_mut();
                    c.hits = render_tray_menu(pixmap, w, h, scale, &c.state, &history, &thumbs);
                },
                |win_ev| {
                    let mut c = ctx.borrow_mut();
                    let ev = match win_ev {
                        WindowInputEvent::CloseRequested | WindowInputEvent::Unfocused => {
                            return WindowControl::Close;
                        }
                        WindowInputEvent::KeyPress {
                            shortcut,
                            typed_char,
                        } => TrayMenuEvent::KeyPressed {
                            shortcut,
                            typed_char,
                        },
                        WindowInputEvent::TextInputCommit(text) => TrayMenuEvent::ImeCommit(text),
                        WindowInputEvent::PointerLeftClick { x, y, .. } => {
                            match hit_test(&c.hits, x, y) {
                                Some(hit_ev) => hit_ev,
                                None => return WindowControl::Close,
                            }
                        }
                        _ => return WindowControl::Continue,
                    };
                    let (next, cmd) = reduce_tray_menu_event(&c.state, &history, ev, &table);
                    c.state = next;
                    if let Some(action) = cmd {
                        c.pending_cmd = Some(action);
                        return WindowControl::Close;
                    }
                    WindowControl::Redraw
                },
            );

            if let Ok(mut st) = shared.lock() {
                st.menu_open = false;
            }
            match ctx.into_inner().pending_cmd {
                Some(TrayMenuCommand::ActivateItem { item_id, paste }) => {
                    thread::sleep(Duration::from_millis(35));
                    let _ = activate_item_by_id(&shared, item_id, paste);
                }
                Some(TrayMenuCommand::TriggerScreenshot) => {
                    thread::sleep(Duration::from_millis(50));
                    let _ = run_daemon_screenshot(&shared, false);
                }
                Some(TrayMenuCommand::ToggleVideoRecord) => {
                    thread::sleep(Duration::from_millis(50));
                    let _ =
                        start_or_toggle_daemon_recording(&shared, RecordRequestParams::default());
                }
                Some(TrayMenuCommand::ShowMainWindow) => {
                    spawn_main_window(Arc::clone(&shared), shutdown_tx);
                }
                Some(TrayMenuCommand::ToggleStoring) => {
                    set_daemon_storing(&shared, None);
                }
                Some(TrayMenuCommand::Close) | None => {}
            }
        });
}

/// Open the CopyQ-style 3-tab Preferences & Shortcuts window (`Ctrl+P`).
pub fn spawn_prefs_window(shared: Arc<Mutex<DaemonState>>) {
    {
        let Ok(mut st) = shared.lock() else {
            return;
        };
        if st.prefs_open {
            return;
        }
        st.prefs_open = true;
    }

    let _ = thread::Builder::new()
        .name(String::from("copyr-prefs-ui"))
        .spawn(move || {
            let (cfg, disk_label) = match shared.lock() {
                Ok(st) => {
                    let usage = store_disk_usage(&st.store_paths).ok();
                    let label = match usage {
                        Some(u) => format!(
                            "{}（{} 个图片 Blob）",
                            format_byte_size(u.db_bytes + u.blob_bytes + u.thumb_bytes),
                            u.blob_files
                        ),
                        None => String::from("未知"),
                    };
                    (st.config.clone(), label)
                }
                Err(_) => return,
            };
            let backend = detect_global_hotkey_backend(cfg.shortcuts.sync_wayfire);
            let backend_label = backend_status_label(&backend);
            let ctx = RefCell::new(PrefsWindowCtx {
                state: init_prefs_state(&cfg, backend_label, disk_label),
                hits: Vec::new(),
            });

            let _ = run_wayland_window(
                "copyR-prefs",
                "copyR 偏好设置",
                760,
                560,
                |pixmap, w, h, scale| {
                    let mut c = ctx.borrow_mut();
                    c.hits = render_prefs_window(pixmap, w, h, scale, &c.state);
                },
                |win_ev| {
                    let mut c = ctx.borrow_mut();
                    let ev = match map_prefs_window_event(&c.state, &c.hits, win_ev) {
                        Ok(Some(ev)) => ev,
                        Ok(None) => return WindowControl::Continue,
                        Err(ctrl) => return ctrl,
                    };
                    let (next, cmd) = reduce_prefs_event(&c.state, ev);
                    c.state = next;
                    handle_prefs_command(&shared, &mut c.state, cmd)
                },
            );

            if let Ok(mut st) = shared.lock() {
                st.prefs_open = false;
            }
        });
}

fn map_prefs_window_event(
    state: &PrefsState,
    hits: &[HitTarget<PrefsEvent>],
    win_ev: WindowInputEvent,
) -> Result<Option<PrefsEvent>, WindowControl> {
    match win_ev {
        WindowInputEvent::CloseRequested => Err(WindowControl::Close),
        WindowInputEvent::ScrollVertical(delta) => Ok(Some(PrefsEvent::ScrollBy(delta))),
        WindowInputEvent::PointerLeftClick { x, y, .. } => Ok(hit_test(hits, x, y)),
        WindowInputEvent::KeyPress {
            shortcut,
            typed_char,
        } => {
            if state.capture.is_some() {
                if modifiers_empty(shortcut.modifiers) && shortcut.key == KeyCode::Esc {
                    return Ok(Some(PrefsEvent::CaptureCancel));
                }
                if modifiers_empty(shortcut.modifiers) && shortcut.key == KeyCode::Enter {
                    return Ok(Some(PrefsEvent::CaptureConfirm));
                }
                return Ok(Some(PrefsEvent::CaptureKey(shortcut)));
            }
            if modifiers_empty(shortcut.modifiers) && shortcut.key == KeyCode::Esc {
                return Ok(Some(PrefsEvent::RequestCancel));
            }
            if state.filter_focused {
                if modifiers_empty(shortcut.modifiers) && shortcut.key == KeyCode::Backspace {
                    return Ok(Some(PrefsEvent::FilterBackspace));
                }
                if let Some(ch) = typed_char {
                    if !ch.is_control() {
                        return Ok(Some(PrefsEvent::FilterPushChar(ch)));
                    }
                }
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}

fn handle_prefs_command(
    shared: &Arc<Mutex<DaemonState>>,
    state: &mut PrefsState,
    cmd: Option<PrefsCommand>,
) -> WindowControl {
    let Some(cmd) = cmd else {
        return WindowControl::Redraw;
    };
    match cmd {
        PrefsCommand::CloseWithoutSaving => WindowControl::Close,
        PrefsCommand::SaveAndApply(saved_cfg) => {
            let saved_cfg = *saved_cfg;
            if let Ok(mut st) = shared.lock() {
                let _ = save_config_atomic(&st.config_path, &saved_cfg);
                if saved_cfg.shortcuts.sync_wayfire {
                    let (global_tbl, _) = global_table_from_config(&saved_cfg.shortcuts.global);
                    if let Some(wf_path) = default_wayfire_ini_path() {
                        if wf_path.exists() {
                            let _ = sync_wayfire_ini_file(&wf_path, &global_tbl, "copyr");
                        }
                    }
                }
                st.config = saved_cfg;
            }
            WindowControl::Close
        }
        PrefsCommand::ImportFromCopyq => {
            if let Some((conf_path, cmds_path)) = default_copyq_paths() {
                if let Ok(imported) =
                    import_from_copyq_files(&state.draft_config, &conf_path, &cmds_path)
                {
                    let summary = format!(
                        "已导入 {} 项全局 / {} 项应用快捷键",
                        imported.report.imported_global_shortcuts.len(),
                        imported.report.imported_app_shortcuts.len()
                    );
                    let (next, _) = reduce_prefs_event(
                        state,
                        PrefsEvent::ApplyImportedConfig {
                            config: Box::new(imported.config),
                            summary,
                        },
                    );
                    *state = next;
                }
            }
            WindowControl::Redraw
        }
        PrefsCommand::ClearUnpinnedHistory => {
            if let Ok(mut st) = shared.lock() {
                let (next_h, _) = clear_unpinned(&st.history);
                if save_history_and_gc(&st.store_paths, &next_h).is_ok() {
                    st.history = next_h;
                }
            }
            WindowControl::Redraw
        }
    }
}
