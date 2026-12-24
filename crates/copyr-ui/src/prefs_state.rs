//! Pure event reducer for the CopyQ-style Preferences & Shortcuts dialog.

use copyr_config::{default_config, CopyrConfig};
use copyr_hotkeys::{
    app_table_from_config, default_app_shortcut_table, default_global_shortcut_table,
    format_shortcut, global_table_from_config, set_action_shortcuts, Shortcut,
};

use crate::prefs_model::{
    build_saved_config, filtered_app_rows, filtered_global_rows, BoolOption, CaptureModal,
    NumericStep, PrefsCommand, PrefsEvent, PrefsState, PrefsTab, ShortcutTarget,
};

/// Pure reducer processing any [`PrefsEvent`] into `(next_state, optional_command)`.
pub fn reduce_prefs_event(
    state: &PrefsState,
    event: PrefsEvent,
) -> (PrefsState, Option<PrefsCommand>) {
    let mut next = state.clone();
    match event {
        PrefsEvent::SelectTab(tab) => {
            next.tab = tab;
            next.scroll_y = 0.0;
            next.filter_focused = false;
            (next, None)
        }
        PrefsEvent::ToggleBool(opt) => {
            toggle_bool_option(&mut next.draft_config, opt);
            next.dirty = true;
            (next, None)
        }
        PrefsEvent::StepNumber(step) => {
            apply_numeric_step(&mut next.draft_config, step);
            next.dirty = true;
            (next, None)
        }
        PrefsEvent::FocusFilter(focused) => {
            next.filter_focused = focused;
            (next, None)
        }
        PrefsEvent::FilterPushChar(ch) => {
            if !ch.is_control() {
                next.shortcut_filter.push(ch);
                next.scroll_y = 0.0;
            }
            (next, None)
        }
        PrefsEvent::FilterPushStr(text) => {
            if !text.is_empty() {
                next.shortcut_filter.push_str(&text);
                next.scroll_y = 0.0;
            }
            (next, None)
        }
        PrefsEvent::FilterBackspace => {
            next.shortcut_filter.pop();
            next.scroll_y = 0.0;
            (next, None)
        }
        PrefsEvent::FilterClear => {
            next.shortcut_filter.clear();
            next.scroll_y = 0.0;
            (next, None)
        }
        PrefsEvent::WindowResized { height } => {
            next.window_height = height.max(240.0);
            next.scroll_y = next.scroll_y.clamp(0.0, max_prefs_scroll(&next));
            (next, None)
        }
        PrefsEvent::ScrollBy(delta) => {
            let max_s = max_prefs_scroll(&next);
            next.scroll_y = (next.scroll_y + delta).clamp(0.0, max_s);
            (next, None)
        }
        PrefsEvent::OpenCapture { target, slot_index } => {
            next.filter_focused = false;
            next.capture = Some(CaptureModal {
                target,
                slot_index,
                pending: None,
            });
            (next, None)
        }
        PrefsEvent::CaptureKey(sc) => {
            if let Some(modal) = &mut next.capture {
                modal.pending = Some(sc);
            }
            (next, None)
        }
        PrefsEvent::CaptureClearPending => {
            if let Some(modal) = &mut next.capture {
                modal.pending = None;
            }
            (next, None)
        }
        PrefsEvent::CaptureCancel => {
            next.capture = None;
            (next, None)
        }
        PrefsEvent::CaptureConfirm => {
            if let Some(modal) = next.capture.take() {
                if let Some(sc) = modal.pending {
                    apply_captured_shortcut(&mut next, modal.target, modal.slot_index, sc);
                    next.dirty = true;
                    next.status_banner = Some((
                        true,
                        format!("已录制快捷键：{}（点击保存生效）", format_shortcut(&sc)),
                    ));
                } else if let Some(idx) = modal.slot_index {
                    // Bug #8: confirming after Backspace-clear removes the existing binding.
                    remove_binding_slot(&mut next, modal.target, idx);
                    next.dirty = true;
                    next.status_banner =
                        Some((true, String::from("已移除该快捷键绑定（点击保存生效）")));
                }
            }
            (next, None)
        }
        PrefsEvent::RemoveBinding { target, slot_index } => {
            remove_binding_slot(&mut next, target, slot_index);
            next.dirty = true;
            (next, None)
        }
        PrefsEvent::ClearActionBindings(target) => {
            clear_target_bindings(&mut next, target);
            next.dirty = true;
            (next, None)
        }
        PrefsEvent::RestoreCopyqDefaults => {
            next.draft_config = default_config();
            next.app_table = default_app_shortcut_table();
            next.global_table = default_global_shortcut_table();
            next.dirty = true;
            next.status_banner = Some((true, String::from("已恢复 CopyQ 默认配置与快捷键")));
            (next, None)
        }
        PrefsEvent::RequestImportCopyq => (next, Some(PrefsCommand::ImportFromCopyq)),
        PrefsEvent::ApplyImportedConfig { config, summary } => {
            let config = *config;
            let (app_t, _) = app_table_from_config(&config.shortcuts.app);
            let (glob_t, _) = global_table_from_config(&config.shortcuts.global);
            next.draft_config = config;
            next.app_table = app_t;
            next.global_table = glob_t;
            next.dirty = true;
            next.status_banner = Some((true, summary));
            (next, None)
        }
        PrefsEvent::RequestClearHistory => (next, Some(PrefsCommand::ClearUnpinnedHistory)),
        PrefsEvent::RequestSave => {
            let saved = build_saved_config(&next);
            next.draft_config = saved.clone();
            next.dirty = false;
            next.status_banner = Some((true, String::from("配置已保存并热生效")));
            (next, Some(PrefsCommand::SaveAndApply(Box::new(saved))))
        }
        PrefsEvent::RequestCancel => (next, Some(PrefsCommand::CloseWithoutSaving)),
    }
}

fn apply_captured_shortcut(
    state: &mut PrefsState,
    target: ShortcutTarget,
    slot_index: Option<usize>,
    sc: Shortcut,
) {
    match target {
        ShortcutTarget::App(action) => {
            let mut list = state.app_table.get(&action).cloned().unwrap_or_default();
            update_slot(&mut list, slot_index, sc);
            state.app_table = set_action_shortcuts(&state.app_table, action, list);
        }
        ShortcutTarget::Global(action) => {
            let mut list = state.global_table.get(&action).cloned().unwrap_or_default();
            update_slot(&mut list, slot_index, sc);
            state.global_table = set_action_shortcuts(&state.global_table, action, list);
        }
    }
}

fn update_slot(list: &mut Vec<Shortcut>, slot_index: Option<usize>, sc: Shortcut) {
    if let Some(idx) = slot_index {
        if idx < list.len() {
            list[idx] = sc;
            return;
        }
    }
    if !list.contains(&sc) {
        list.push(sc);
    }
}

fn remove_binding_slot(state: &mut PrefsState, target: ShortcutTarget, slot_index: usize) {
    match target {
        ShortcutTarget::App(action) => {
            let mut list = state.app_table.get(&action).cloned().unwrap_or_default();
            if slot_index < list.len() {
                list.remove(slot_index);
            }
            state.app_table = set_action_shortcuts(&state.app_table, action, list);
        }
        ShortcutTarget::Global(action) => {
            let mut list = state.global_table.get(&action).cloned().unwrap_or_default();
            if slot_index < list.len() {
                list.remove(slot_index);
            }
            state.global_table = set_action_shortcuts(&state.global_table, action, list);
        }
    }
}

fn clear_target_bindings(state: &mut PrefsState, target: ShortcutTarget) {
    match target {
        ShortcutTarget::App(action) => {
            state.app_table = set_action_shortcuts(&state.app_table, action, Vec::new());
        }
        ShortcutTarget::Global(action) => {
            state.global_table = set_action_shortcuts(&state.global_table, action, Vec::new());
        }
    }
}

fn toggle_bool_option(cfg: &mut CopyrConfig, opt: BoolOption) {
    match opt {
        BoolOption::MoveToTop => cfg.history.move_to_top = !cfg.history.move_to_top,
        BoolOption::ActivateCloses => cfg.behavior.activate_closes = !cfg.behavior.activate_closes,
        BoolOption::ActivateFocuses => {
            cfg.behavior.activate_focuses = !cfg.behavior.activate_focuses;
        }
        BoolOption::ActivatePastes => cfg.behavior.activate_pastes = !cfg.behavior.activate_pastes,
        BoolOption::ActivateSingleClick => {
            cfg.behavior.activate_single_click = !cfg.behavior.activate_single_click;
        }
        BoolOption::CloseOnUnfocus => {
            cfg.behavior.close_on_unfocus = !cfg.behavior.close_on_unfocus;
        }
        BoolOption::RowIndexFromOne => {
            cfg.behavior.row_index_from_one = !cfg.behavior.row_index_from_one;
        }
        BoolOption::FilterCaseInsensitive => {
            cfg.behavior.filter_case_insensitive = !cfg.behavior.filter_case_insensitive;
        }
        BoolOption::SyncWayfire => cfg.shortcuts.sync_wayfire = !cfg.shortcuts.sync_wayfire,
        BoolOption::TrayEnabled => cfg.tray.enabled = !cfg.tray.enabled,
        BoolOption::TrayImages => cfg.tray.tray_images = !cfg.tray.tray_images,
        BoolOption::TrayItemPaste => cfg.tray.tray_item_paste = !cfg.tray.tray_item_paste,
        BoolOption::ScreenshotRecordHistory => {
            cfg.screenshot.record_to_history = !cfg.screenshot.record_to_history;
        }
        BoolOption::ScreenshotCopyClipboard => {
            cfg.screenshot.copy_to_clipboard = !cfg.screenshot.copy_to_clipboard;
        }
        BoolOption::ScreenshotDimBackground => {
            cfg.screenshot.dim_background = !cfg.screenshot.dim_background;
        }
        BoolOption::ScreenshotShowSizeBadge => {
            cfg.screenshot.show_size_badge = !cfg.screenshot.show_size_badge;
        }
        BoolOption::ScreenshotNotify => {
            cfg.screenshot.notify_on_capture = !cfg.screenshot.notify_on_capture;
        }
        BoolOption::VideoIncludeCursor => {
            cfg.video.include_cursor = !cfg.video.include_cursor;
        }
        BoolOption::VideoShowHud => {
            cfg.video.show_hud = !cfg.video.show_hud;
        }
        BoolOption::VideoRecordHistory => {
            cfg.video.record_to_history = !cfg.video.record_to_history;
        }
        BoolOption::VideoCopyClipboard => {
            cfg.video.copy_to_clipboard = !cfg.video.copy_to_clipboard;
        }
        BoolOption::VideoNotify => {
            cfg.video.notify_on_capture = !cfg.video.notify_on_capture;
        }
    }
}

fn apply_numeric_step(cfg: &mut CopyrConfig, step: NumericStep) {
    match step {
        NumericStep::MaxItems(delta) => {
            cfg.history.max_items =
                (cfg.history.max_items as isize + delta).clamp(10, 10_000) as usize;
        }
        NumericStep::TrayItems(delta) => {
            cfg.tray.tray_items = (cfg.tray.tray_items as isize + delta).clamp(1, 50) as usize;
        }
        NumericStep::UnfocusDelayMs(delta) => {
            cfg.behavior.close_on_unfocus_delay_ms =
                (cfg.behavior.close_on_unfocus_delay_ms as isize + delta).clamp(0, 5_000) as u64;
        }
        NumericStep::VideoFps(delta) => {
            cfg.video.fps = (cfg.video.fps as isize + delta).clamp(5, 60) as u32;
        }
        NumericStep::VideoMaxSecs(delta) => {
            cfg.video.max_duration_secs =
                (cfg.video.max_duration_secs as isize + delta).clamp(5, 3600) as u64;
        }
    }
}

fn max_prefs_scroll(state: &PrefsState) -> f32 {
    // Bug #28: compute scroll limit against actual window height so short windows never clip bottom controls.
    let viewport_h = (state.window_height - 150.0).max(120.0);
    let content_h = match state.tab {
        PrefsTab::General => 540.0,
        PrefsTab::HistoryAndScreenshot => 740.0,
        PrefsTab::Shortcuts => {
            let rows = filtered_global_rows(state).len() + filtered_app_rows(state).len();
            (rows as f32) * 48.0 + 120.0
        }
    };
    (content_h - viewport_h).max(0.0)
}
