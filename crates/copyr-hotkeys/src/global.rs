//! CopyQ-aligned global shortcut action catalog, config conversion, and compositor hints.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::key::{format_shortcut, parse_shortcut, Shortcut};

/// Core retained CopyQ global shortcut actions (all routed through Wayland compositor / IPC).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GlobalAction {
    ShowTrayMenu,
    ToggleMainWindow,
    TakeScreenshot,
    TakeFullScreenshot,
    RecordVideo,
    RecordFullVideo,
    ShowUnderMouse,
    CopyNext,
    CopyPrevious,
    PasteCopyNext,
    PasteCopyPrevious,
    PastePlainText,
    ToggleClipboardStoring,
}

/// Static display & Wayfire/CLI command metadata for each [`GlobalAction`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlobalActionMeta {
    pub action: GlobalAction,
    pub config_key: &'static str,
    pub wayfire_suffix: &'static str,
    pub cli_subcommand: &'static str,
    pub label_zh: &'static str,
    pub defaults: &'static [&'static str],
}

/// Immutable map from [`GlobalAction`] to 0..N bound [`Shortcut`]s.
pub type GlobalShortcutTable = BTreeMap<GlobalAction, Vec<Shortcut>>;

/// Copyable hint row for non-Wayfire / non-Portal Wayland compositors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManualBindingHint {
    pub action: GlobalAction,
    pub label_zh: &'static str,
    pub shortcuts: Vec<String>,
    pub command: String,
}

/// Complete catalog of global shortcut actions aligned with CopyQ + Wayfire daily habits.
pub fn global_action_catalog() -> &'static [GlobalActionMeta] {
    &[
        GlobalActionMeta {
            action: GlobalAction::ShowTrayMenu,
            config_key: "menu",
            wayfire_suffix: "copyr_menu",
            cli_subcommand: "menu --autostart",
            label_zh: "显示快捷历史菜单",
            defaults: &["Alt+S"],
        },
        GlobalActionMeta {
            action: GlobalAction::ToggleMainWindow,
            config_key: "toggle",
            wayfire_suffix: "copyr_toggle",
            cli_subcommand: "toggle --autostart",
            label_zh: "显示 / 隐藏主窗口",
            defaults: &["Super+V"],
        },
        GlobalActionMeta {
            action: GlobalAction::TakeScreenshot,
            config_key: "screenshot",
            wayfire_suffix: "copyr_screenshot",
            cli_subcommand: "screenshot --autostart",
            label_zh: "区域截图并入历史",
            defaults: &["Ctrl+Alt+A"],
        },
        GlobalActionMeta {
            action: GlobalAction::TakeFullScreenshot,
            config_key: "screenshot_full",
            wayfire_suffix: "copyr_screenshot_full",
            cli_subcommand: "screenshot --full --autostart",
            label_zh: "全屏截图并入历史",
            defaults: &[],
        },
        GlobalActionMeta {
            action: GlobalAction::RecordVideo,
            config_key: "record",
            wayfire_suffix: "copyr_record",
            cli_subcommand: "record --autostart",
            label_zh: "区域录屏 (MP4) 启停",
            defaults: &["Ctrl+Alt+R"],
        },
        GlobalActionMeta {
            action: GlobalAction::RecordFullVideo,
            config_key: "record_full",
            wayfire_suffix: "copyr_record_full",
            cli_subcommand: "record --full --autostart",
            label_zh: "全屏录屏 (MP4) 启停",
            defaults: &[],
        },
        GlobalActionMeta {
            action: GlobalAction::ShowUnderMouse,
            config_key: "show_under_mouse",
            wayfire_suffix: "copyr_show_under_mouse",
            cli_subcommand: "show-at-cursor --autostart",
            label_zh: "在鼠标处显示主窗口",
            defaults: &[],
        },
        GlobalActionMeta {
            action: GlobalAction::CopyNext,
            config_key: "copy_next",
            wayfire_suffix: "copyr_copy_next",
            cli_subcommand: "next",
            label_zh: "复制下一条历史",
            defaults: &[],
        },
        GlobalActionMeta {
            action: GlobalAction::CopyPrevious,
            config_key: "copy_previous",
            wayfire_suffix: "copyr_copy_previous",
            cli_subcommand: "previous",
            label_zh: "复制上一条历史",
            defaults: &[],
        },
        GlobalActionMeta {
            action: GlobalAction::PasteCopyNext,
            config_key: "paste_copy_next",
            wayfire_suffix: "copyr_paste_next",
            cli_subcommand: "paste-next",
            label_zh: "粘贴并复制下一条",
            defaults: &[],
        },
        GlobalActionMeta {
            action: GlobalAction::PasteCopyPrevious,
            config_key: "paste_copy_previous",
            wayfire_suffix: "copyr_paste_previous",
            cli_subcommand: "paste-previous",
            label_zh: "粘贴并复制上一条",
            defaults: &[],
        },
        GlobalActionMeta {
            action: GlobalAction::PastePlainText,
            config_key: "paste_clipboard_plain",
            wayfire_suffix: "copyr_paste_plain",
            cli_subcommand: "paste-plain",
            label_zh: "以纯文本粘贴剪贴板",
            defaults: &[],
        },
        GlobalActionMeta {
            action: GlobalAction::ToggleClipboardStoring,
            config_key: "toggle_clipboard_storing",
            wayfire_suffix: "copyr_toggle_storing",
            cli_subcommand: "toggle-storing",
            label_zh: "暂停 / 恢复剪贴板监控",
            defaults: &[],
        },
    ]
}

/// Build the default global shortcut table (`Alt+S` menu, `Super+V` toggle, `Ctrl+Alt+A` screenshot).
pub fn default_global_shortcut_table() -> GlobalShortcutTable {
    let mut table = BTreeMap::new();
    for meta in global_action_catalog() {
        let parsed = meta
            .defaults
            .iter()
            .filter_map(|raw| parse_shortcut(raw).ok())
            .collect();
        table.insert(meta.action, parsed);
    }
    table
}

/// Convert `copyr-config` string map `[shortcuts.global]` into a validated [`GlobalShortcutTable`].
pub fn global_table_from_config(
    raw_map: &BTreeMap<String, Vec<String>>,
) -> (GlobalShortcutTable, Vec<String>) {
    let mut table = default_global_shortcut_table();
    let mut warnings = Vec::new();

    for meta in global_action_catalog() {
        let Some(raw_list) = raw_map.get(meta.config_key) else {
            continue;
        };
        let mut parsed = Vec::new();
        for entry in raw_list {
            match parse_shortcut(entry) {
                Ok(sc) => {
                    if !parsed.contains(&sc) {
                        parsed.push(sc);
                    }
                }
                Err(err) => warnings.push(format!("global.{}: {err}", meta.config_key)),
            }
        }
        table.insert(meta.action, parsed);
    }
    (table, warnings)
}

/// Serialize a [`GlobalShortcutTable`] back into the canonical TOML `[shortcuts.global]` map.
pub fn global_table_to_config(table: &GlobalShortcutTable) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for meta in global_action_catalog() {
        let list = table
            .get(&meta.action)
            .map(|items| items.iter().map(format_shortcut).collect())
            .unwrap_or_default();
        out.insert(meta.config_key.to_string(), list);
    }
    out
}

/// Generate copyable CLI binding commands for generic Wayland compositors (Sway/Hyprland/Niri).
pub fn manual_compositor_hints(
    table: &GlobalShortcutTable,
    copyr_bin: &str,
) -> Vec<ManualBindingHint> {
    global_action_catalog()
        .iter()
        .map(|meta| {
            let shortcuts = table
                .get(&meta.action)
                .map(|list| list.iter().map(format_shortcut).collect())
                .unwrap_or_default();
            ManualBindingHint {
                action: meta.action,
                label_zh: meta.label_zh,
                shortcuts,
                command: format!("{copyr_bin} {}", meta.cli_subcommand),
            }
        })
        .collect()
}
