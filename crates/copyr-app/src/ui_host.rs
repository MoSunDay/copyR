//! Pure Wayland main history window host wired to copyR daemon state.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use copyr_config::save_config_atomic;
use copyr_core::{
    edit_text_item, empty_history, move_down, move_to_bottom, move_to_top, move_up, push_item,
    remove_items, text_draft, toggle_pin, ItemContent, ItemSource,
};
use copyr_hotkeys::{app_table_from_config, default_app_shortcut_table};
use copyr_store::{load_image_bytes, save_history_and_gc};
use copyr_ui::{
    decode_png_thumb, hit_test, init_main_view_state, reduce_main_event,
    render_main_window_with_previews, run_wayland_window, visible_items, DecodedThumb, HitTarget,
    MainCommand, MainEvent, MainViewState, WindowControl, WindowInputEvent,
};

use crate::daemon_state::{
    activate_item_by_id, build_live_clipboard_snapshot, copy_items_by_ids,
    export_item_png_to_pictures, policy_from_config, run_daemon_screenshot, set_daemon_storing,
    sync_thumb_map, DaemonState,
};
use crate::popup_host::spawn_prefs_window;
use crate::screenshot_flow::now_epoch_ms;
use crate::video_flow::{
    open_video_item_xdg, start_or_toggle_daemon_recording, RecordRequestParams,
};

struct MainWindowCtx {
    ui_state: MainViewState,
    hits: Vec<HitTarget<MainEvent>>,
    thumbs: HashMap<String, DecodedThumb>,
    full_images: HashMap<String, DecodedThumb>,
    deferred_activate: Option<(u64, bool)>,
    deferred_screenshot: bool,
    deferred_record: bool,
    deferred_prefs: bool,
}

/// Open the CopyQ-style pure Wayland main history window on a dedicated UI thread.
pub fn spawn_main_window(shared: Arc<Mutex<DaemonState>>, shutdown_tx: mpsc::Sender<()>) {
    {
        let Ok(mut st) = shared.lock() else {
            return;
        };
        if st.main_open {
            return;
        }
        st.main_open = true;
    }

    let _ = thread::Builder::new()
        .name(String::from("copyr-main-ui"))
        .spawn(move || {
            let (cfg, init_w, init_h) = {
                let Ok(st) = shared.lock() else {
                    return;
                };
                (
                    st.config.clone(),
                    st.config.behavior.window_width,
                    st.config.behavior.window_height,
                )
            };
            let ctx = RefCell::new(MainWindowCtx {
                ui_state: init_main_view_state(&cfg),
                hits: Vec::new(),
                thumbs: HashMap::new(),
                full_images: HashMap::new(),
                deferred_activate: None,
                deferred_screenshot: false,
                deferred_record: false,
                deferred_prefs: false,
            });

            let shared_render = Arc::clone(&shared);
            let shared_ev = Arc::clone(&shared);
            let shutdown_ev = shutdown_tx.clone();

            let _ = run_wayland_window(
                "copyR",
                "copyR",
                init_w,
                init_h,
                |pixmap, w, h, scale| {
                    let Ok(st) = shared_render.lock() else {
                        return;
                    };
                    let mut c = ctx.borrow_mut();
                    c.ui_state.storing_enabled = st.pipeline.storing_enabled;
                    c.ui_state.recording_active = st.active_recording.is_some();
                    sync_thumb_map(&st.store_paths, &st.history, &mut c.thumbs, None);
                    if c.ui_state.show_preview {
                        let vis = visible_items(&c.ui_state, &st.history);
                        if let Some((_, item)) = vis.get(c.ui_state.selected_pos) {
                            if matches!(item.content, ItemContent::Image { .. }) {
                                if !c.full_images.contains_key(&item.content_hash) {
                                    c.full_images.clear();
                                    if let Ok(png) =
                                        load_image_bytes(&st.store_paths, &item.content_hash)
                                    {
                                        if let Some(dec) = decode_png_thumb(&png) {
                                            c.full_images.insert(item.content_hash.clone(), dec);
                                        }
                                    }
                                }
                            } else {
                                c.full_images.clear();
                            }
                        } else {
                            c.full_images.clear();
                        }
                    } else if !c.full_images.is_empty() {
                        c.full_images.clear();
                    }
                    c.hits = render_main_window_with_previews(
                        pixmap,
                        w,
                        h,
                        scale,
                        &c.ui_state,
                        &st.history,
                        &c.thumbs,
                        &c.full_images,
                    );
                },
                |win_ev| {
                    let mut c = ctx.borrow_mut();
                    let ev = match win_ev {
                        WindowInputEvent::CloseRequested => return WindowControl::Close,
                        WindowInputEvent::KeyPress {
                            shortcut,
                            typed_char,
                        } => MainEvent::KeyPressed {
                            shortcut,
                            typed_char,
                        },
                        WindowInputEvent::TextInputCommit(text) => MainEvent::ImeCommit(text),
                        WindowInputEvent::ScrollVertical(delta) => MainEvent::ScrollBy(delta),
                        WindowInputEvent::Resized { width, height } => {
                            MainEvent::WindowResized { width, height }
                        }
                        WindowInputEvent::Unfocused => MainEvent::WindowUnfocused,
                        WindowInputEvent::PointerLeftClick {
                            x,
                            y,
                            ctrl_held,
                            shift_held,
                            double_click,
                        } => match hit_test(&c.hits, x, y) {
                            Some(MainEvent::ClickRow { filtered_idx, .. }) => MainEvent::ClickRow {
                                filtered_idx,
                                ctrl_held,
                                shift_held,
                                double_click,
                            },
                            Some(other) => other,
                            None => return WindowControl::Continue,
                        },
                        WindowInputEvent::PointerRightClick { x, y } => {
                            match hit_test(&c.hits, x, y) {
                                Some(MainEvent::ClickRow { filtered_idx, .. }) => {
                                    MainEvent::RightClickRow { filtered_idx, x, y }
                                }
                                _ => return WindowControl::Continue,
                            }
                        }
                    };

                    let (history, table) = {
                        let Ok(st) = shared_ev.lock() else {
                            return WindowControl::Close;
                        };
                        (
                            st.history.clone(),
                            app_table_from_config(&st.config.shortcuts.app).0,
                        )
                    };
                    let (next_ui, cmd) = reduce_main_event(&c.ui_state, &history, ev, &table);
                    c.ui_state = next_ui;
                    handle_main_command(&shared_ev, &mut c, cmd, &shutdown_ev)
                },
            );

            if let Ok(mut st) = shared.lock() {
                st.main_open = false;
            }
            let c = ctx.into_inner();
            if let Some((item_id, paste)) = c.deferred_activate {
                thread::sleep(Duration::from_millis(35));
                let _ = activate_item_by_id(&shared, item_id, paste);
            }
            if c.deferred_screenshot {
                thread::sleep(Duration::from_millis(50));
                let _ = run_daemon_screenshot(&shared, false);
            }
            if c.deferred_record {
                thread::sleep(Duration::from_millis(50));
                let _ = start_or_toggle_daemon_recording(&shared, RecordRequestParams::default());
            }
            if c.deferred_prefs {
                spawn_prefs_window(Arc::clone(&shared));
            }
        });
}

fn handle_main_command(
    shared: &Arc<Mutex<DaemonState>>,
    c: &mut MainWindowCtx,
    cmd: Option<MainCommand>,
    shutdown_tx: &mpsc::Sender<()>,
) -> WindowControl {
    let Some(cmd) = cmd else {
        return WindowControl::Redraw;
    };
    match cmd {
        MainCommand::HideWindow => return WindowControl::Close,
        MainCommand::ExitApp => {
            let _ = shutdown_tx.send(());
            return WindowControl::Close;
        }
        MainCommand::ActivateItem(id) => {
            let (closes, pastes) = shared
                .lock()
                .map(|st| {
                    (
                        st.config.behavior.activate_closes,
                        st.config.behavior.activate_pastes,
                    )
                })
                .unwrap_or((true, true));
            if closes {
                c.deferred_activate = Some((id, pastes));
                return WindowControl::Close;
            }
            let _ = activate_item_by_id(shared, id, pastes);
        }
        MainCommand::CopySelected(ids) => {
            let _ = copy_items_by_ids(shared, &ids);
            c.ui_state.status_notice = Some(String::from("已复制到系统剪贴板"));
        }
        MainCommand::DeleteItems(ids) => {
            mutate_history(shared, |h, _| remove_items(h, &ids, false).0)
        }
        MainCommand::CreateTextItem { text } => mutate_history(shared, |h, st| {
            push_item(
                h,
                text_draft(text.clone(), ItemSource::Manual),
                &policy_from_config(&st.config),
                now_epoch_ms(),
            )
            .state
        }),
        MainCommand::SaveEditItem { id, text } => mutate_history(shared, |h, _| {
            edit_text_item(h, id, text.clone(), now_epoch_ms()).unwrap_or_else(|| h.clone())
        }),
        MainCommand::MoveItemUp(id) => mutate_history(shared, |h, _| move_up(h, id)),
        MainCommand::MoveItemDown(id) => mutate_history(shared, |h, _| move_down(h, id)),
        MainCommand::MoveItemToTop(id) => mutate_history(shared, |h, _| move_to_top(h, id)),
        MainCommand::MoveItemToBottom(id) => mutate_history(shared, |h, _| move_to_bottom(h, id)),
        MainCommand::TogglePin(id) => mutate_history(shared, |h, _| toggle_pin(h, id)),
        MainCommand::ToggleStoring => {
            c.ui_state.storing_enabled = set_daemon_storing(shared, None);
        }
        MainCommand::ShowClipboardContent => {
            let snap = build_live_clipboard_snapshot(shared);
            let (h, table) = shared
                .lock()
                .map(|st| {
                    (
                        st.history.clone(),
                        app_table_from_config(&st.config.shortcuts.app).0,
                    )
                })
                .unwrap_or_else(|_| (empty_history(), default_app_shortcut_table()));
            let (next_ui, _) =
                reduce_main_event(&c.ui_state, &h, MainEvent::OpenClipboardModal(snap), &table);
            c.ui_state = next_ui;
        }
        MainCommand::SaveImageAsPng(id) => {
            if let Ok(st) = shared.lock() {
                if let Some(item) = st.history.items.iter().find(|it| it.id == id) {
                    if let Ok(dest) = export_item_png_to_pictures(&st.store_paths, item) {
                        c.ui_state.status_notice = Some(format!("已导出 PNG: {}", dest.display()));
                    }
                }
            }
        }
        MainCommand::TriggerScreenshot => {
            c.deferred_screenshot = true;
            return WindowControl::Close;
        }
        MainCommand::ToggleVideoRecord => {
            c.deferred_record = true;
            return WindowControl::Close;
        }
        MainCommand::OpenVideoFile(id) => {
            if let Some(path) = open_video_item_xdg(shared, id) {
                c.ui_state.status_notice = Some(format!("已调用播放器打开: {path}"));
            }
        }
        MainCommand::OpenPreferences => {
            c.deferred_prefs = true;
            return WindowControl::Close;
        }
        MainCommand::PersistWindowGeometry { width, height } => {
            if let Ok(mut st) = shared.lock() {
                st.config.behavior.window_width = width;
                st.config.behavior.window_height = height;
                let _ = save_config_atomic(&st.config_path, &st.config);
            }
        }
        MainCommand::PasteClipboardAsNewItem
        | MainCommand::NewTextItem
        | MainCommand::ShowItemContent(_)
        | MainCommand::OpenItemContextMenu { .. } => {}
    }
    WindowControl::Redraw
}

fn mutate_history<F>(shared: &Arc<Mutex<DaemonState>>, f: F)
where
    F: Fn(&copyr_core::HistoryState, &DaemonState) -> copyr_core::HistoryState,
{
    if let Ok(mut st) = shared.lock() {
        let next = f(&st.history, &st);
        if save_history_and_gc(&st.store_paths, &next).is_ok() {
            st.history = next;
        }
    }
}
