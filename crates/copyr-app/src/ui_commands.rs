//! Side-effect command dispatcher for the pure Wayland main history window.

use std::collections::{HashMap, VecDeque};
use std::sync::{mpsc, Arc, Mutex};

use copyr_config::save_config_atomic;
use copyr_core::{
    edit_text_item, empty_history, move_down, move_to_bottom, move_to_top, move_up, push_item,
    remove_items, text_draft, toggle_pin, FilterCache, ItemSource,
};
use copyr_hotkeys::AppShortcutTable;
use copyr_ui::{
    reduce_main_event, row_top_offset, visible_items, DecodedThumb, HitTarget, MainCommand,
    MainEvent, MainRenderCache, MainViewState, WindowControl,
};

use crate::daemon_ops::paste_clipboard_into_history;
use crate::daemon_state::{
    activate_item_by_id, build_live_clipboard_snapshot, copy_items_by_ids,
    export_item_png_to_pictures, persist_daemon_history, policy_from_config, set_daemon_storing,
    DaemonState,
};
use crate::screenshot_flow::now_epoch_ms;
use crate::video_flow::open_video_item_xdg;

pub(crate) struct MainWindowCtx {
    pub ui_state: MainViewState,
    pub app_table: AppShortcutTable,
    pub hits: Vec<HitTarget<MainEvent>>,
    pub thumbs: HashMap<String, DecodedThumb>,
    pub last_config_rev: u64,
    pub filter_cache: FilterCache,
    pub render_cache: MainRenderCache,
    pub full_images: HashMap<String, DecodedThumb>,
    pub full_image_order: VecDeque<String>,
    pub deferred_activate: Option<(u64, bool)>,
    pub deferred_screenshot: bool,
    pub deferred_record: bool,
    pub deferred_prefs: bool,
}

pub(crate) fn handle_main_command(
    shared: &Arc<Mutex<DaemonState>>,
    c: &mut MainWindowCtx,
    cmd: Option<MainCommand>,
    state_changed: bool,
    shutdown_tx: &mpsc::Sender<()>,
) -> WindowControl {
    let Some(cmd) = cmd else {
        return if state_changed {
            WindowControl::Redraw
        } else {
            WindowControl::Continue
        };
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
            mutate_history(shared, |h, _| remove_items(h, &ids, false).0);
            // Bug #13: immediately clamp selected_pos and scroll_y so deleting the last row never shows blank selection.
            if let Ok(st) = shared.lock() {
                let vis = visible_items(&c.ui_state, &st.history);
                if vis.is_empty() {
                    c.ui_state.selected_pos = 0;
                    c.ui_state.scroll_y = 0.0;
                } else {
                    c.ui_state.selected_pos = c.ui_state.selected_pos.min(vis.len() - 1);
                    let total_h = copyr_ui::total_list_height(&vis);
                    let view_h = (c.ui_state.window_height as f32 - 90.0).max(60.0);
                    c.ui_state.scroll_y =
                        c.ui_state.scroll_y.clamp(0.0, (total_h - view_h).max(0.0));
                }
            }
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
        MainCommand::MoveItemUp(id) => mutate_and_follow(shared, c, id, |h, _| move_up(h, id)),
        MainCommand::MoveItemDown(id) => mutate_and_follow(shared, c, id, |h, _| move_down(h, id)),
        MainCommand::MoveItemToTop(id) => {
            mutate_and_follow(shared, c, id, |h, _| move_to_top(h, id))
        }
        MainCommand::MoveItemToBottom(id) => {
            mutate_and_follow(shared, c, id, |h, _| move_to_bottom(h, id))
        }
        MainCommand::TogglePin(id) => mutate_history(shared, |h, _| toggle_pin(h, id)),
        MainCommand::ToggleStoring => {
            c.ui_state.storing_enabled = set_daemon_storing(shared, None);
        }
        MainCommand::ShowClipboardContent => {
            let snap = build_live_clipboard_snapshot(shared);
            let next_ui = shared
                .lock()
                .map(|st| {
                    reduce_main_event(
                        &c.ui_state,
                        &st.history,
                        MainEvent::OpenClipboardModal(snap.clone()),
                        &c.app_table,
                    )
                    .0
                })
                .unwrap_or_else(|_| {
                    reduce_main_event(
                        &c.ui_state,
                        &empty_history(),
                        MainEvent::OpenClipboardModal(snap),
                        &c.app_table,
                    )
                    .0
                });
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
        MainCommand::PasteClipboardAsNewItem => {
            if matches!(paste_clipboard_into_history(shared), Ok(true)) {
                c.ui_state.selected_pos = 0;
                c.ui_state.multi_selected_ids.clear();
                c.ui_state.status_notice = Some(String::from("已将系统剪贴板粘贴为新条目"));
            }
        }
        MainCommand::NewTextItem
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
        let _ = persist_daemon_history(&mut st, next);
    }
}

fn mutate_and_follow<F>(shared: &Arc<Mutex<DaemonState>>, c: &mut MainWindowCtx, id: u64, f: F)
where
    F: Fn(&copyr_core::HistoryState, &DaemonState) -> copyr_core::HistoryState,
{
    if let Ok(mut st) = shared.lock() {
        let next = f(&st.history, &st);
        if persist_daemon_history(&mut st, next).is_ok() {
            let vis = visible_items(&c.ui_state, &st.history);
            if let Some(pos) = vis.iter().position(|(_, it)| it.id == id) {
                c.ui_state.selected_pos = pos;
                c.ui_state.multi_selected_ids = vec![id];
                let top = row_top_offset(&vis, pos);
                let view_h = (c.ui_state.window_height as f32 - 90.0).max(60.0);
                if top < c.ui_state.scroll_y {
                    c.ui_state.scroll_y = top;
                } else if top + 86.0 > c.ui_state.scroll_y + view_h {
                    c.ui_state.scroll_y = (top + 86.0 - view_h).max(0.0);
                }
            }
        }
    }
}
