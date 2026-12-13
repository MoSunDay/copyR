//! CopyQ-compatible shortcut models, conflict detection, action routing, and Wayfire sync.

pub mod actions;
pub mod dispatch;
pub mod key;

#[cfg(test)]
mod tests;

pub const CRATE_NAME: &str = "copyr-hotkeys";

pub use actions::{
    app_action_catalog, app_table_from_config, app_table_to_config, default_app_shortcut_table,
    detect_conflicts, set_action_shortcuts, AppAction, AppActionMeta, AppShortcutTable,
    ShortcutConflict,
};
pub use dispatch::{resolve_app_action, DispatchResult, UiInputMode};
pub use key::{
    format_shortcut, key_from_xkb_keysym, modifiers_empty, parse_shortcut, HotkeyError, KeyCode,
    Modifiers, Shortcut, MOD_ALT, MOD_CTRL, MOD_NONE, MOD_SHIFT, MOD_SUPER,
};
