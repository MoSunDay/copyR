//! Pure multi-mode CopyQ-compatible keyboard action dispatcher.

use crate::actions::{AppAction, AppShortcutTable};
use crate::key::{modifiers_empty, KeyCode, Shortcut};

/// Active UI focus mode governing shortcut precedence and text-input isolation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiInputMode {
    ListBrowse {
        has_filter_text: bool,
        number_search: bool,
    },
    SearchInput {
        has_filter_text: bool,
    },
    InlineEdit,
    TrayMenu,
    ShortcutCapture,
}

/// Pure routing decision returned by [`resolve_app_action`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DispatchResult {
    Action(AppAction),
    ClearFilter,
    StartTypeToSearch(char),
    PassToInput,
    CaptureShortcut(Shortcut),
    Unhandled,
}

/// Resolve a keyboard press into a CopyQ-aligned UI action, text-input pass-through,
/// type-to-search trigger, or shortcut capture event.
pub fn resolve_app_action(
    shortcut: Shortcut,
    typed_char: Option<char>,
    mode: UiInputMode,
    table: &AppShortcutTable,
) -> DispatchResult {
    match mode {
        UiInputMode::ShortcutCapture => DispatchResult::CaptureShortcut(shortcut),
        UiInputMode::InlineEdit => dispatch_inline_edit(shortcut),
        UiInputMode::TrayMenu => dispatch_tray_menu(shortcut, table),
        UiInputMode::SearchInput { has_filter_text } => {
            dispatch_search_input(shortcut, has_filter_text, table)
        }
        UiInputMode::ListBrowse {
            has_filter_text,
            number_search,
        } => dispatch_list_browse(shortcut, typed_char, has_filter_text, number_search, table),
    }
}

fn dispatch_inline_edit(shortcut: Shortcut) -> DispatchResult {
    if modifiers_empty(shortcut.modifiers) && shortcut.key == KeyCode::Esc {
        return DispatchResult::Action(AppAction::CancelOrHide);
    }
    if (modifiers_empty(shortcut.modifiers) && shortcut.key == KeyCode::F2)
        || (shortcut.modifiers.ctrl
            && !shortcut.modifiers.alt
            && !shortcut.modifiers.super_key
            && shortcut.key == KeyCode::Enter)
    {
        return DispatchResult::Action(AppAction::SaveEdit);
    }
    DispatchResult::PassToInput
}

fn dispatch_tray_menu(shortcut: Shortcut, table: &AppShortcutTable) -> DispatchResult {
    if modifiers_empty(shortcut.modifiers) {
        match shortcut.key {
            KeyCode::Esc => return DispatchResult::Action(AppAction::CancelOrHide),
            KeyCode::Enter => return DispatchResult::Action(AppAction::ActivateItem),
            KeyCode::Char(c) if ('1'..='9').contains(&c) => {
                return DispatchResult::Action(AppAction::QuickSelect((c as u8) - b'0'));
            }
            _ => {}
        }
    }
    if let Some(action) = lookup_bound_action(shortcut, table) {
        return DispatchResult::Action(action);
    }
    DispatchResult::Unhandled
}

fn dispatch_search_input(
    shortcut: Shortcut,
    has_filter_text: bool,
    table: &AppShortcutTable,
) -> DispatchResult {
    if modifiers_empty(shortcut.modifiers) {
        match shortcut.key {
            KeyCode::Esc => {
                return if has_filter_text {
                    DispatchResult::ClearFilter
                } else {
                    DispatchResult::Action(AppAction::CancelOrHide)
                };
            }
            KeyCode::Enter => return DispatchResult::Action(AppAction::ActivateItem),
            KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown => {
                return DispatchResult::Unhandled;
            }
            KeyCode::Backspace
            | KeyCode::Del
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::Space
            | KeyCode::Char(_) => return DispatchResult::PassToInput,
            _ => {}
        }
    }

    // Shift + printable char goes into search query.
    if shortcut.modifiers.shift
        && !shortcut.modifiers.ctrl
        && !shortcut.modifiers.alt
        && !shortcut.modifiers.super_key
        && matches!(shortcut.key, KeyCode::Char(_) | KeyCode::Space)
    {
        return DispatchResult::PassToInput;
    }

    // Preserve standard text-box Ctrl+C / Ctrl+V / Ctrl+A / Ctrl+X while typing a search query.
    if shortcut.modifiers.ctrl
        && !shortcut.modifiers.alt
        && !shortcut.modifiers.shift
        && !shortcut.modifiers.super_key
        && matches!(
            shortcut.key,
            KeyCode::Char('A') | KeyCode::Char('C') | KeyCode::Char('V') | KeyCode::Char('X')
        )
    {
        return DispatchResult::PassToInput;
    }

    if let Some(action) = lookup_bound_action(shortcut, table) {
        return DispatchResult::Action(action);
    }
    DispatchResult::Unhandled
}

fn dispatch_list_browse(
    shortcut: Shortcut,
    typed_char: Option<char>,
    has_filter_text: bool,
    number_search: bool,
    table: &AppShortcutTable,
) -> DispatchResult {
    if modifiers_empty(shortcut.modifiers) {
        match shortcut.key {
            KeyCode::Esc => {
                return if has_filter_text {
                    DispatchResult::ClearFilter
                } else {
                    DispatchResult::Action(AppAction::CancelOrHide)
                };
            }
            KeyCode::Enter => return DispatchResult::Action(AppAction::ActivateItem),
            KeyCode::Char(c) if !number_search && ('1'..='9').contains(&c) => {
                return DispatchResult::Action(AppAction::QuickSelect((c as u8) - b'0'));
            }
            _ => {}
        }
    }

    if let Some(action) = lookup_bound_action(shortcut, table) {
        return DispatchResult::Action(action);
    }

    // CopyQ type-to-search: typing any printable character in list mode opens/appends search.
    if !shortcut.modifiers.ctrl && !shortcut.modifiers.alt && !shortcut.modifiers.super_key {
        if let Some(ch) = typed_char {
            if !ch.is_control() {
                return DispatchResult::StartTypeToSearch(ch);
            }
        }
    }
    DispatchResult::Unhandled
}

fn lookup_bound_action(shortcut: Shortcut, table: &AppShortcutTable) -> Option<AppAction> {
    table
        .iter()
        .find(|(_, bindings)| bindings.contains(&shortcut))
        .map(|(action, _)| *action)
}
