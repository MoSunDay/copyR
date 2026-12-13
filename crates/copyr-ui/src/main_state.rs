//! Pure functional reducer for CopyQ-style main history window navigation, search, and shortcuts.

use copyr_core::{HistoryState, ItemContent};
use copyr_hotkeys::{
    modifiers_empty, resolve_app_action, AppAction, AppShortcutTable, DispatchResult, KeyCode,
    Shortcut, UiInputMode,
};

use crate::main_model::{
    row_height_for_item, row_top_offset, total_list_height, visible_items, MainCommand, MainEvent,
    MainViewState,
};

/// Pure state transition for the main history window.
pub fn reduce_main_event(
    state: &MainViewState,
    history: &HistoryState,
    event: MainEvent,
    table: &AppShortcutTable,
) -> (MainViewState, Option<MainCommand>) {
    let mut next = state.clone();
    let filtered = visible_items(&next, history);
    if !filtered.is_empty() && next.selected_pos >= filtered.len() {
        next.selected_pos = filtered.len() - 1;
    }

    match event {
        MainEvent::KeyPressed {
            shortcut,
            typed_char,
        } => reduce_key_press(next, history, shortcut, typed_char, table),
        MainEvent::ClickRow {
            filtered_idx,
            ctrl_held,
            shift_held,
            double_click,
        } => {
            let Some((_, item)) = filtered.get(filtered_idx) else {
                return (next, None);
            };
            let prev_pos = next.selected_pos.min(filtered.len().saturating_sub(1));
            next.selected_pos = filtered_idx;
            next.filter_focused = false;
            if shift_held {
                let (lo, hi) = if prev_pos <= filtered_idx {
                    (prev_pos, filtered_idx)
                } else {
                    (filtered_idx, prev_pos)
                };
                next.multi_selected_ids = filtered[lo..=hi].iter().map(|(_, it)| it.id).collect();
            } else if ctrl_held {
                if let Some(pos) = next.multi_selected_ids.iter().position(|&id| id == item.id) {
                    next.multi_selected_ids.remove(pos);
                } else {
                    next.multi_selected_ids.push(item.id);
                }
            } else {
                next.multi_selected_ids = vec![item.id];
            }
            if double_click || (next.activate_single_click && !ctrl_held && !shift_held) {
                return (next, Some(MainCommand::ActivateItem(item.id)));
            }
            (next, None)
        }
        MainEvent::ImeCommit(text) => {
            if text.is_empty() {
                return (next, None);
            }
            if next.editing_item_id.is_some() {
                next.edit_buffer.push_str(&text);
            } else {
                next.filter_focused = true;
                next.filter_query.push_str(&text);
                next.selected_pos = 0;
                next.scroll_y = 0.0;
            }
            (next, None)
        }
        MainEvent::RightClickRow { filtered_idx, x, y } => {
            let Some((_, item)) = filtered.get(filtered_idx) else {
                return (next, None);
            };
            next.selected_pos = filtered_idx;
            next.multi_selected_ids = vec![item.id];
            (
                next,
                Some(MainCommand::OpenItemContextMenu {
                    item_id: item.id,
                    x,
                    y,
                }),
            )
        }
        MainEvent::FocusSearch(focused) => {
            next.filter_focused = focused;
            (next, None)
        }
        MainEvent::ClearSearch => {
            next.filter_query.clear();
            next.selected_pos = 0;
            next.scroll_y = 0.0;
            (next, None)
        }
        MainEvent::ScrollBy(delta) => {
            let max_scroll = max_scroll_for_viewport(&next, &filtered);
            next.scroll_y = (next.scroll_y + delta).clamp(0.0, max_scroll);
            (next, None)
        }
        MainEvent::ToolbarScreenshot => (next, Some(MainCommand::TriggerScreenshot)),
        MainEvent::ToolbarToggleStoring => (next, Some(MainCommand::ToggleStoring)),
        MainEvent::ToolbarNewItem => (next, Some(MainCommand::NewTextItem)),
        MainEvent::ToolbarPreferences => (next, Some(MainCommand::OpenPreferences)),
        MainEvent::WindowResized { width, height } => {
            let w = width.clamp(320, 3840);
            let h = height.clamp(240, 2160);
            let changed = w != next.window_width || h != next.window_height;
            next.window_width = w;
            next.window_height = h;
            let cmd = if changed {
                Some(MainCommand::PersistWindowGeometry {
                    width: w,
                    height: h,
                })
            } else {
                None
            };
            (next, cmd)
        }
        MainEvent::WindowUnfocused => {
            if next.close_on_unfocus && next.editing_item_id.is_none() {
                (next, Some(MainCommand::HideWindow))
            } else {
                (next, None)
            }
        }
    }
}

fn reduce_key_press(
    mut state: MainViewState,
    history: &HistoryState,
    shortcut: Shortcut,
    typed_char: Option<char>,
    table: &AppShortcutTable,
) -> (MainViewState, Option<MainCommand>) {
    let mode = if state.editing_item_id.is_some() {
        UiInputMode::InlineEdit
    } else if state.filter_focused {
        UiInputMode::SearchInput {
            has_filter_text: !state.filter_query.is_empty(),
        }
    } else {
        UiInputMode::ListBrowse {
            has_filter_text: !state.filter_query.is_empty(),
            number_search: false,
        }
    };

    match resolve_app_action(shortcut, typed_char, mode, table) {
        DispatchResult::ClearFilter => {
            state.filter_query.clear();
            state.selected_pos = 0;
            state.scroll_y = 0.0;
            (state, None)
        }
        DispatchResult::StartTypeToSearch(ch) => {
            state.filter_focused = true;
            state.filter_query.push(ch);
            state.selected_pos = 0;
            state.scroll_y = 0.0;
            (state, None)
        }
        DispatchResult::PassToInput => {
            handle_text_input(&mut state, shortcut, typed_char);
            (state, None)
        }
        DispatchResult::Action(action) => dispatch_app_action(state, history, action),
        DispatchResult::Unhandled => {
            handle_list_navigation(&mut state, history, shortcut);
            (state, None)
        }
        DispatchResult::CaptureShortcut(_) => (state, None),
    }
}

fn handle_text_input(state: &mut MainViewState, shortcut: Shortcut, typed_char: Option<char>) {
    if state.editing_item_id.is_some() {
        if modifiers_empty(shortcut.modifiers) && shortcut.key == KeyCode::Backspace {
            state.edit_buffer.pop();
        } else if modifiers_empty(shortcut.modifiers) && shortcut.key == KeyCode::Enter {
            state.edit_buffer.push('\n');
        } else if let Some(ch) = typed_char {
            if !ch.is_control() {
                state.edit_buffer.push(ch);
            }
        }
        return;
    }

    if state.filter_focused {
        if modifiers_empty(shortcut.modifiers) && shortcut.key == KeyCode::Backspace {
            state.filter_query.pop();
            state.selected_pos = 0;
            state.scroll_y = 0.0;
        } else if let Some(ch) = typed_char {
            if !ch.is_control() {
                state.filter_query.push(ch);
                state.selected_pos = 0;
                state.scroll_y = 0.0;
            }
        }
    }
}

fn handle_list_navigation(state: &mut MainViewState, history: &HistoryState, shortcut: Shortcut) {
    if !modifiers_empty(shortcut.modifiers) {
        return;
    }
    let filtered = visible_items(state, history);
    let len = filtered.len();
    if len == 0 {
        state.selected_pos = 0;
        state.scroll_y = 0.0;
        return;
    }
    match shortcut.key {
        KeyCode::Up => state.selected_pos = state.selected_pos.saturating_sub(1),
        KeyCode::Down => state.selected_pos = (state.selected_pos + 1).min(len - 1),
        KeyCode::PageUp => state.selected_pos = state.selected_pos.saturating_sub(6),
        KeyCode::PageDown => state.selected_pos = (state.selected_pos + 6).min(len - 1),
        KeyCode::Home => state.selected_pos = 0,
        KeyCode::End => state.selected_pos = len - 1,
        _ => return,
    }
    if let Some((_, item)) = filtered.get(state.selected_pos) {
        state.multi_selected_ids = vec![item.id];
    }
    ensure_selected_visible(state, &filtered);
}

fn viewport_list_height(state: &MainViewState) -> f32 {
    (state.window_height as f32 - 50.0 - 28.0 - 12.0).max(60.0)
}

fn max_scroll_for_viewport(
    state: &MainViewState,
    filtered: &[(usize, &copyr_core::ClipboardItem)],
) -> f32 {
    (total_list_height(filtered) - viewport_list_height(state)).max(0.0)
}

fn ensure_selected_visible(
    state: &mut MainViewState,
    filtered: &[(usize, &copyr_core::ClipboardItem)],
) {
    let Some((_, item)) = filtered.get(state.selected_pos) else {
        state.scroll_y = 0.0;
        return;
    };
    let top = row_top_offset(filtered, state.selected_pos);
    let bottom = top + row_height_for_item(item);
    let view_h = viewport_list_height(state);
    if top < state.scroll_y {
        state.scroll_y = top;
    } else if bottom > state.scroll_y + view_h {
        state.scroll_y = (bottom - view_h).max(0.0);
    }
    state.scroll_y = state
        .scroll_y
        .clamp(0.0, max_scroll_for_viewport(state, filtered));
}

fn dispatch_app_action(
    mut state: MainViewState,
    history: &HistoryState,
    action: AppAction,
) -> (MainViewState, Option<MainCommand>) {
    let filtered = visible_items(&state, history);
    let current_id = filtered.get(state.selected_pos).map(|(_, item)| item.id);
    let selected_ids = if state.multi_selected_ids.is_empty() {
        current_id.into_iter().collect()
    } else {
        state.multi_selected_ids.clone()
    };

    match action {
        AppAction::ActivateItem => (state, current_id.map(MainCommand::ActivateItem)),
        AppAction::CancelOrHide => {
            if state.editing_item_id.is_some() {
                state.editing_item_id = None;
                state.edit_buffer.clear();
                (state, None)
            } else {
                (state, Some(MainCommand::HideWindow))
            }
        }
        AppAction::SaveEdit => {
            if let Some(id) = state.editing_item_id.take() {
                let text = std::mem::take(&mut state.edit_buffer);
                if !text.is_empty() {
                    return (state, Some(MainCommand::SaveEditItem { id, text }));
                }
            }
            (state, None)
        }
        AppAction::QuickSelect(n) => {
            let idx = (n as usize).saturating_sub(1);
            let cmd = filtered
                .get(idx)
                .map(|(_, item)| MainCommand::ActivateItem(item.id));
            (state, cmd)
        }
        AppAction::CopySelectedItems => {
            let cmd = (!selected_ids.is_empty()).then_some(MainCommand::CopySelected(selected_ids));
            (state, cmd)
        }
        AppAction::PasteSelectedItems => (state, Some(MainCommand::PasteClipboardAsNewItem)),
        AppAction::DeleteItem => {
            let cmd = (!selected_ids.is_empty()).then_some(MainCommand::DeleteItems(selected_ids));
            (state, cmd)
        }
        AppAction::NewItem => (state, Some(MainCommand::NewTextItem)),
        AppAction::EditItem => {
            if let Some((_, item)) = filtered.get(state.selected_pos) {
                if let ItemContent::Text { body, .. } = &item.content {
                    state.editing_item_id = Some(item.id);
                    state.edit_buffer = body.clone();
                    state.filter_focused = false;
                }
            }
            (state, None)
        }
        AppAction::ShowItemContent => (state, current_id.map(MainCommand::ShowItemContent)),
        AppAction::ShowItemPreview => {
            state.show_preview = !state.show_preview;
            (state, None)
        }
        AppAction::FindItems => {
            state.filter_focused = true;
            (state, None)
        }
        AppAction::MoveUp => (state, current_id.map(MainCommand::MoveItemUp)),
        AppAction::MoveDown => (state, current_id.map(MainCommand::MoveItemDown)),
        AppAction::MoveToTop => (state, current_id.map(MainCommand::MoveItemToTop)),
        AppAction::MoveToBottom => (state, current_id.map(MainCommand::MoveItemToBottom)),
        AppAction::TogglePin => (state, current_id.map(MainCommand::TogglePin)),
        AppAction::ToggleClipboardStoring => (state, Some(MainCommand::ToggleStoring)),
        AppAction::ShowClipboardContent => (state, Some(MainCommand::ShowClipboardContent)),
        AppAction::Preferences => (state, Some(MainCommand::OpenPreferences)),
        AppAction::ItemMenu => {
            let cmd = current_id.map(|id| MainCommand::OpenItemContextMenu {
                item_id: id,
                x: 80.0,
                y: 80.0,
            });
            (state, cmd)
        }
        AppAction::Exit => (state, Some(MainCommand::ExitApp)),
    }
}
