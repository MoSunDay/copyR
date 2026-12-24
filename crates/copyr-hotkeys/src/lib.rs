//! CopyQ-compatible shortcut models, conflict detection, action routing, and Wayfire sync.

pub mod actions;
pub mod backend;
pub mod dispatch;
pub mod global;
pub mod key;
pub mod wayfire;
mod wayfire_tokens;

#[cfg(test)]
mod global_tests;
#[cfg(test)]
mod tests;

pub const CRATE_NAME: &str = "copyr-hotkeys";

pub use actions::{
    app_action_catalog, app_table_from_config, app_table_to_config, default_app_shortcut_table,
    detect_conflicts, set_action_shortcuts, AppAction, AppActionMeta, AppShortcutTable,
    ShortcutConflict,
};
pub use backend::{
    apply_global_shortcuts, backend_status_label, detect_global_hotkey_backend,
    probe_xdg_global_shortcuts_portal, GlobalHotkeyBackend, GlobalSyncOutcome,
};
pub use dispatch::{resolve_app_action, DispatchResult, UiInputMode};
pub use global::{
    default_global_shortcut_table, global_action_catalog, global_table_from_config,
    global_table_to_config, manual_compositor_hints, GlobalAction, GlobalActionMeta,
    GlobalShortcutTable, ManualBindingHint,
};
pub use key::{
    format_shortcut, key_from_xkb_keysym, modifiers_empty, parse_shortcut, HotkeyError, KeyCode,
    Modifiers, Shortcut, MOD_ALT, MOD_CTRL, MOD_NONE, MOD_SHIFT, MOD_SUPER,
};
pub use wayfire::{
    default_wayfire_ini_path, detect_wayfire_external_conflicts, merge_wayfire_ini,
    remove_wayfire_managed_block, render_wayfire_managed_block, shortcut_to_wayfire_binding,
    sync_wayfire_ini_file, WayfireExternalConflict, WayfireSyncReport, MANAGED_BEGIN, MANAGED_END,
};
