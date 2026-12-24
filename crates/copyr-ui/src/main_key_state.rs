//! Keyboard routing, CopyQ action dispatch, inline-edit transitions, and viewport scroll math.

use copyr_core::{ClipboardItem, HistoryState, ItemContent};
use copyr_hotkeys::{
    modifiers_empty, resolve_app_action, AppAction, AppShortcutTable, DispatchResult, KeyCode,
    Shortcut, UiInputMode,
};

use crate::main_model::{
    is_inline_editing, row_height_for_item, row_top_offset, total_list_height, visible_items,
    MainCommand, MainViewState,
};
use crate::main_overlays::{ContextMenuState, DetailModal};

pub(crate) fn reduce_key_press(
    mut state: MainViewState,
    history: &HistoryState,
    shortcut: Shortcut,
    typed_char: Option<char>,
    table: &AppShortcutTable,
) -> (MainViewState, Option<MainCommand>) {
    if state.detail_modal.is_some() {
        if modifiers_empty(shortcut.modifiers)
            && matches!(shortcut.key, KeyCode::Esc | KeyCode::Enter | KeyCode::F4)
        {
            state.detail_modal = None;
        }
        return (state, None);
    }
    // Bug #23: dismiss open context menu on any keyboard input so it never floats over mutated rows.
    if state.context_menu.take().is_some()
        && modifiers_empty(shortcut.modifiers)
        && shortcut.key == KeyCode::Esc
    {
        return (state, None);
    }

    let mode = if is_inline_editing(&state) {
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
            // Bug #3: exit search focus when clearing filter so keyboard-only users can use 1..9/list shortcuts.
            state.filter_query.clear();
            state.filter_focused = false;
            state.multi_selected_ids.clear();
            state.selected_pos = 0;
            state.scroll_y = 0.0;
            state.preview_scroll_y = 0.0;
            (state, None)
        }
        DispatchResult::StartTypeToSearch(ch) => {
            state.filter_focused = true;
            state.filter_query.push(ch);
            state.multi_selected_ids.clear();
            state.selected_pos = 0;
            state.scroll_y = 0.0;
            state.preview_scroll_y = 0.0;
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
    let has_cmd_mod =
        shortcut.modifiers.ctrl || shortcut.modifiers.alt || shortcut.modifiers.super_key;
    if is_inline_editing(state) {
        if modifiers_empty(shortcut.modifiers) && shortcut.key == KeyCode::Backspace {
            state.edit_buffer.pop();
        } else if modifiers_empty(shortcut.modifiers) && shortcut.key == KeyCode::Enter {
            state.edit_buffer.push('\n');
        } else if !has_cmd_mod {
            // Bug #13: ignore Alt/Super/Ctrl chords so they never insert stray characters.
            if let Some(ch) = typed_char {
                if !ch.is_control() {
                    state.edit_buffer.push(ch);
                }
            }
        }
        return;
    }

    if state.filter_focused {
        if modifiers_empty(shortcut.modifiers) && shortcut.key == KeyCode::Backspace {
            state.filter_query.pop();
            if state.filter_query.is_empty() {
                state.filter_focused = false;
            }
            state.multi_selected_ids.clear();
            state.selected_pos = 0;
            state.scroll_y = 0.0;
            state.preview_scroll_y = 0.0;
        } else if !has_cmd_mod {
            if let Some(ch) = typed_char {
                if !ch.is_control() {
                    state.filter_query.push(ch);
                    state.multi_selected_ids.clear();
                    state.selected_pos = 0;
                    state.scroll_y = 0.0;
                    state.preview_scroll_y = 0.0;
                }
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
    let prev = state.selected_pos;
    match shortcut.key {
        KeyCode::Up => state.selected_pos = state.selected_pos.saturating_sub(1),
        KeyCode::Down => state.selected_pos = (state.selected_pos + 1).min(len - 1),
        KeyCode::PageUp => state.selected_pos = state.selected_pos.saturating_sub(6),
        KeyCode::PageDown => state.selected_pos = (state.selected_pos + 6).min(len - 1),
        KeyCode::Home => state.selected_pos = 0,
        KeyCode::End => state.selected_pos = len - 1,
        _ => return,
    }
    if state.selected_pos != prev {
        state.preview_scroll_y = 0.0;
    }
    if let Some((_, item)) = filtered.get(state.selected_pos) {
        state.multi_selected_ids = vec![item.id];
    }
    ensure_selected_visible(state, &filtered);
}

fn dispatch_app_action(
    mut state: MainViewState,
    history: &HistoryState,
    action: AppAction,
) -> (MainViewState, Option<MainCommand>) {
    let filtered = visible_items(&state, history);
    let current_id = filtered.get(state.selected_pos).map(|(_, item)| item.id);
    // Intersect multi-selection with currently visible items so hidden/deleted IDs are never targeted.
    let visible_selected: Vec<u64> = state
        .multi_selected_ids
        .iter()
        .copied()
        .filter(|id| filtered.iter().any(|(_, it)| it.id == *id))
        .collect();
    let selected_ids: Vec<u64> = if visible_selected.is_empty() {
        current_id.into_iter().collect()
    } else {
        visible_selected
    };

    match action {
        AppAction::ActivateItem => (state, current_id.map(MainCommand::ActivateItem)),
        AppAction::CancelOrHide => {
            if is_inline_editing(&state) {
                (cancel_inline_edit(state), None)
            } else {
                (state, Some(MainCommand::HideWindow))
            }
        }
        AppAction::SaveEdit => commit_inline_edit(state),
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
            state.multi_selected_ids.clear();
            let cmd = (!selected_ids.is_empty()).then_some(MainCommand::DeleteItems(selected_ids));
            (state, cmd)
        }
        AppAction::NewItem => (enter_new_item_editor(state), None),
        AppAction::EditItem => (enter_row_editor(state, &filtered), None),
        AppAction::ShowItemContent => {
            state.context_menu = None;
            state.detail_modal = current_id.map(DetailModal::ItemMetadata);
            (state, None)
        }
        AppAction::ShowItemPreview => {
            state.show_preview = !state.show_preview;
            state.preview_scroll_y = 0.0;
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
            if let Some(id) = current_id {
                let y = (56.0 + row_top_offset(&filtered, state.selected_pos) - state.scroll_y)
                    .clamp(56.0, (state.window_height as f32 - 220.0).max(56.0));
                state.context_menu = Some(ContextMenuState {
                    item_id: id,
                    x: 84.0,
                    y,
                });
            }
            (state, None)
        }
        AppAction::Exit => (state, Some(MainCommand::ExitApp)),
    }
}

pub(crate) fn enter_new_item_editor(mut state: MainViewState) -> MainViewState {
    state.context_menu = None;
    state.detail_modal = None;
    state.creating_new_item = true;
    state.editing_item_id = None;
    state.edit_buffer.clear();
    state.filter_focused = false;
    state.scroll_y = 0.0;
    state
}

pub(crate) fn enter_row_editor(
    mut state: MainViewState,
    filtered: &[(usize, &ClipboardItem)],
) -> MainViewState {
    if let Some((_, item)) = filtered.get(state.selected_pos) {
        if let ItemContent::Text { body, .. } = &item.content {
            state.context_menu = None;
            state.creating_new_item = false;
            state.editing_item_id = Some(item.id);
            state.edit_buffer = body.to_string();
            state.filter_focused = false;
            // Bug #13: scroll bottom-row F2 inline editor cleanly into view.
            ensure_selected_visible(&mut state, filtered);
        }
    }
    state
}

pub(crate) fn cancel_inline_edit(mut state: MainViewState) -> MainViewState {
    state.creating_new_item = false;
    state.editing_item_id = None;
    state.edit_buffer.clear();
    state
}

pub(crate) fn commit_inline_edit(mut state: MainViewState) -> (MainViewState, Option<MainCommand>) {
    let text = std::mem::take(&mut state.edit_buffer);
    if state.creating_new_item {
        state.creating_new_item = false;
        let cmd = (!text.is_empty()).then_some(MainCommand::CreateTextItem { text });
        return (state, cmd);
    }
    if let Some(id) = state.editing_item_id.take() {
        let cmd = (!text.is_empty()).then_some(MainCommand::SaveEditItem { id, text });
        return (state, cmd);
    }
    (state, None)
}

pub(crate) fn max_scroll_for_viewport(
    state: &MainViewState,
    filtered: &[(usize, &ClipboardItem)],
) -> f32 {
    // Bug #24: account for inline editor extra height so bottom-row F2 / Ctrl+N editor is scrollable.
    let editor_extra = if state.creating_new_item {
        142.0
    } else if state.editing_item_id.is_some() {
        72.0
    } else {
        0.0
    };
    (total_list_height(filtered) + editor_extra - viewport_list_height(state)).max(0.0)
}

fn viewport_list_height(state: &MainViewState) -> f32 {
    let base = (state.window_height as f32 - 50.0 - 28.0 - 12.0).max(60.0);
    if state.show_preview && (state.window_width as f32) < 760.0 {
        (base * 0.56).max(60.0)
    } else {
        base
    }
}

pub(crate) fn ensure_selected_visible(
    state: &mut MainViewState,
    filtered: &[(usize, &ClipboardItem)],
) {
    let Some((_, item)) = filtered.get(state.selected_pos) else {
        state.scroll_y = 0.0;
        return;
    };
    let top = row_top_offset(filtered, state.selected_pos)
        + if state.creating_new_item { 142.0 } else { 0.0 };
    let row_h = if state.editing_item_id == Some(item.id) {
        row_height_for_item(item).max(136.0)
    } else {
        row_height_for_item(item)
    };
    let bottom = top + row_h;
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
