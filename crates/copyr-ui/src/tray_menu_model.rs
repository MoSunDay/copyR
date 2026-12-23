//! Pure state model and reducer for the CopyQ-style `Alt+S` quick history popup menu.

use copyr_config::CopyrConfig;
use copyr_core::{filter_items, ClipboardItem, HistoryState, ItemContent};
use copyr_hotkeys::{
    modifiers_empty, resolve_app_action, AppAction, AppShortcutTable, DispatchResult, KeyCode,
    Shortcut, UiInputMode,
};

/// Immutable state snapshot for the `Alt+S` quick history popup menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayMenuState {
    pub filter_query: String,
    pub selected_pos: usize,
    pub max_items: usize,
    pub show_images: bool,
    pub row_index_from_one: bool,
    pub filter_case_insensitive: bool,
    pub storing_enabled: bool,
    pub recording_active: bool,
    pub paste_on_activate: bool,
}

/// Input events accepted by [`reduce_tray_menu_event`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayMenuEvent {
    KeyPressed {
        shortcut: Shortcut,
        typed_char: Option<char>,
    },
    ImeCommit(String),
    ClickRow(usize),
    ActionScreenshot,
    ActionRecord,
    ActionShowMain,
    ActionToggleStoring,
    Unfocused,
}

/// Side-effect command emitted by the `Alt+S` quick popup menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayMenuCommand {
    ActivateItem { item_id: u64, paste: bool },
    TriggerScreenshot,
    ToggleVideoRecord,
    ShowMainWindow,
    ToggleStoring,
    Close,
}

/// Initialize [`TrayMenuState`] from persisted [`CopyrConfig`].
pub fn init_tray_menu_state(cfg: &CopyrConfig) -> TrayMenuState {
    TrayMenuState {
        filter_query: String::new(),
        selected_pos: 0,
        max_items: cfg.tray.tray_items.clamp(1, 30),
        show_images: cfg.tray.tray_images,
        row_index_from_one: cfg.behavior.row_index_from_one,
        filter_case_insensitive: cfg.behavior.filter_case_insensitive,
        storing_enabled: cfg.history.store_enabled,
        recording_active: false,
        paste_on_activate: cfg.tray.tray_item_paste,
    }
}

/// Return up to `state.max_items` filtered history items for the quick popup menu.
pub fn tray_visible_items<'a>(
    state: &TrayMenuState,
    history: &'a HistoryState,
) -> Vec<(usize, &'a ClipboardItem)> {
    filter_items(history, &state.filter_query, state.filter_case_insensitive)
        .into_iter()
        .take(state.max_items)
        .collect()
}

/// Row height inside the compact `Alt+S` quick history popup.
pub fn tray_row_height(item: &ClipboardItem, show_images: bool) -> f32 {
    match item.content {
        ItemContent::Image { .. } | ItemContent::Video { .. } if show_images => 52.0,
        _ => 34.0,
    }
}

/// Compute compact logical height for the `Alt+S` popup menu given its visible items.
pub fn tray_popup_height(items: &[(usize, &ClipboardItem)], show_images: bool) -> u32 {
    let list_h: f32 = if items.is_empty() {
        44.0
    } else {
        items
            .iter()
            .map(|(_, it)| tray_row_height(it, show_images) + 4.0)
            .sum()
    };
    let total = 44.0 + list_h + 46.0 + 16.0;
    (total.round() as u32).clamp(160, 620)
}

/// Pure state transition for the `Alt+S` quick history popup menu.
pub fn reduce_tray_menu_event(
    state: &TrayMenuState,
    history: &HistoryState,
    event: TrayMenuEvent,
    table: &AppShortcutTable,
) -> (TrayMenuState, Option<TrayMenuCommand>) {
    let mut next = state.clone();
    let visible = tray_visible_items(&next, history);
    if !visible.is_empty() && next.selected_pos >= visible.len() {
        next.selected_pos = visible.len() - 1;
    }

    match event {
        TrayMenuEvent::Unfocused => (next, Some(TrayMenuCommand::Close)),
        TrayMenuEvent::ActionScreenshot => (next, Some(TrayMenuCommand::TriggerScreenshot)),
        TrayMenuEvent::ActionRecord => (next, Some(TrayMenuCommand::ToggleVideoRecord)),
        TrayMenuEvent::ActionShowMain => (next, Some(TrayMenuCommand::ShowMainWindow)),
        TrayMenuEvent::ActionToggleStoring => (next, Some(TrayMenuCommand::ToggleStoring)),
        TrayMenuEvent::ClickRow(idx) => {
            let cmd = visible
                .get(idx)
                .map(|(_, it)| TrayMenuCommand::ActivateItem {
                    item_id: it.id,
                    paste: next.paste_on_activate,
                });
            (next, cmd)
        }
        TrayMenuEvent::ImeCommit(text) => {
            if !text.is_empty() {
                next.filter_query.push_str(&text);
                next.selected_pos = 0;
            }
            (next, None)
        }
        TrayMenuEvent::KeyPressed {
            shortcut,
            typed_char,
        } => reduce_tray_key(next, &visible, shortcut, typed_char, table),
    }
}

fn reduce_tray_key(
    mut state: TrayMenuState,
    visible: &[(usize, &ClipboardItem)],
    shortcut: Shortcut,
    typed_char: Option<char>,
    table: &AppShortcutTable,
) -> (TrayMenuState, Option<TrayMenuCommand>) {
    if modifiers_empty(shortcut.modifiers) {
        match shortcut.key {
            KeyCode::Up => {
                state.selected_pos = state.selected_pos.saturating_sub(1);
                return (state, None);
            }
            KeyCode::Down => {
                if !visible.is_empty() {
                    state.selected_pos = (state.selected_pos + 1).min(visible.len() - 1);
                }
                return (state, None);
            }
            KeyCode::Backspace => {
                state.filter_query.pop();
                state.selected_pos = 0;
                return (state, None);
            }
            KeyCode::Esc if !state.filter_query.is_empty() => {
                state.filter_query.clear();
                state.selected_pos = 0;
                return (state, None);
            }
            _ => {}
        }
    }

    match resolve_app_action(shortcut, typed_char, UiInputMode::TrayMenu, table) {
        DispatchResult::Action(AppAction::CancelOrHide) => (state, Some(TrayMenuCommand::Close)),
        DispatchResult::Action(AppAction::ActivateItem) => {
            let cmd =
                visible
                    .get(state.selected_pos)
                    .map(|(_, it)| TrayMenuCommand::ActivateItem {
                        item_id: it.id,
                        paste: state.paste_on_activate,
                    });
            (state, cmd)
        }
        DispatchResult::Action(AppAction::QuickSelect(n)) if state.filter_query.is_empty() => {
            let idx = (n as usize).saturating_sub(1);
            let cmd = visible
                .get(idx)
                .map(|(_, it)| TrayMenuCommand::ActivateItem {
                    item_id: it.id,
                    paste: state.paste_on_activate,
                });
            (state, cmd)
        }
        DispatchResult::Action(AppAction::ToggleClipboardStoring) => {
            (state, Some(TrayMenuCommand::ToggleStoring))
        }
        _ => {
            if !shortcut.modifiers.ctrl && !shortcut.modifiers.alt && !shortcut.modifiers.super_key
            {
                if let Some(ch) = typed_char {
                    if !ch.is_control() {
                        state.filter_query.push(ch);
                        state.selected_pos = 0;
                    }
                }
            }
            (state, None)
        }
    }
}
