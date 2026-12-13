//! CopyQ-aligned in-app action catalog, binding tables, config conversion, and conflict detection.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::key::{format_shortcut, parse_shortcut, Shortcut};

/// Core retained CopyQ in-app actions (simplified: no script engine, tabs, or plugin actions).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppAction {
    ActivateItem,
    CancelOrHide,
    SaveEdit,
    QuickSelect(u8),
    CopySelectedItems,
    PasteSelectedItems,
    DeleteItem,
    NewItem,
    EditItem,
    ShowItemContent,
    ShowItemPreview,
    FindItems,
    MoveUp,
    MoveDown,
    MoveToTop,
    MoveToBottom,
    TogglePin,
    ToggleClipboardStoring,
    ShowClipboardContent,
    Preferences,
    ItemMenu,
    Exit,
}

/// Static display metadata used by the CopyQ-style Shortcuts settings panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppActionMeta {
    pub action: AppAction,
    pub config_key: &'static str,
    pub label_zh: &'static str,
    pub defaults: &'static [&'static str],
}

/// Same-scope duplicate shortcut conflict detected across two or more actions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutConflict<K> {
    pub shortcut: Shortcut,
    pub actions: Vec<K>,
}

/// Immutable map from configurable [`AppAction`] to 0..N bound [`Shortcut`]s.
pub type AppShortcutTable = BTreeMap<AppAction, Vec<Shortcut>>;

/// Complete catalog of configurable CopyQ-aligned in-app actions.
pub fn app_action_catalog() -> &'static [AppActionMeta] {
    &[
        AppActionMeta {
            action: AppAction::CopySelectedItems,
            config_key: "copy_selected_items",
            label_zh: "复制选中项",
            defaults: &["Ctrl+C"],
        },
        AppActionMeta {
            action: AppAction::PasteSelectedItems,
            config_key: "paste_selected_items",
            label_zh: "粘贴剪贴板为新项",
            defaults: &["Ctrl+V"],
        },
        AppActionMeta {
            action: AppAction::DeleteItem,
            config_key: "delete_item",
            label_zh: "删除选中项",
            defaults: &["Del"],
        },
        AppActionMeta {
            action: AppAction::NewItem,
            config_key: "new",
            label_zh: "新建文本项",
            defaults: &["Ctrl+N"],
        },
        AppActionMeta {
            action: AppAction::EditItem,
            config_key: "edit",
            label_zh: "内联编辑项",
            defaults: &["F2"],
        },
        AppActionMeta {
            action: AppAction::ShowItemContent,
            config_key: "show_item_content",
            label_zh: "显示条目内容详情",
            defaults: &["F4"],
        },
        AppActionMeta {
            action: AppAction::ShowItemPreview,
            config_key: "show_item_preview",
            label_zh: "开关预览面板",
            defaults: &["F7"],
        },
        AppActionMeta {
            action: AppAction::FindItems,
            config_key: "find_items",
            label_zh: "搜索历史",
            defaults: &["Ctrl+F", "Ctrl+G"],
        },
        AppActionMeta {
            action: AppAction::MoveUp,
            config_key: "move_up",
            label_zh: "上移条目",
            defaults: &["Ctrl+Up"],
        },
        AppActionMeta {
            action: AppAction::MoveDown,
            config_key: "move_down",
            label_zh: "下移条目",
            defaults: &["Ctrl+Down"],
        },
        AppActionMeta {
            action: AppAction::MoveToTop,
            config_key: "move_to_top",
            label_zh: "移到顶部",
            defaults: &["Ctrl+Home"],
        },
        AppActionMeta {
            action: AppAction::MoveToBottom,
            config_key: "move_to_bottom",
            label_zh: "移到底部",
            defaults: &["Ctrl+End"],
        },
        AppActionMeta {
            action: AppAction::TogglePin,
            config_key: "toggle_pin",
            label_zh: "置顶 / 取消置顶",
            defaults: &["Ctrl+Shift+P"],
        },
        AppActionMeta {
            action: AppAction::ToggleClipboardStoring,
            config_key: "toggle_clipboard_storing",
            label_zh: "暂停 / 恢复剪贴板监控",
            defaults: &["Ctrl+Shift+X"],
        },
        AppActionMeta {
            action: AppAction::ShowClipboardContent,
            config_key: "show_clipboard_content",
            label_zh: "查看当前系统剪贴板",
            defaults: &["Ctrl+Shift+C"],
        },
        AppActionMeta {
            action: AppAction::Preferences,
            config_key: "preferences",
            label_zh: "偏好设置与快捷键",
            defaults: &["Ctrl+P"],
        },
        AppActionMeta {
            action: AppAction::ItemMenu,
            config_key: "item_menu",
            label_zh: "打开条目上下文菜单",
            defaults: &["Shift+F10"],
        },
        AppActionMeta {
            action: AppAction::Exit,
            config_key: "exit",
            label_zh: "退出 copyR",
            defaults: &["Ctrl+Q"],
        },
    ]
}

/// Build the default CopyQ-aligned [`AppShortcutTable`].
pub fn default_app_shortcut_table() -> AppShortcutTable {
    let mut table = BTreeMap::new();
    for meta in app_action_catalog() {
        let parsed = meta
            .defaults
            .iter()
            .filter_map(|raw| parse_shortcut(raw).ok())
            .collect();
        table.insert(meta.action, parsed);
    }
    table
}

/// Convert `copyr-config` string map `[shortcuts.app]` into a validated [`AppShortcutTable`],
/// returning non-fatal warnings for any malformed binding strings.
pub fn app_table_from_config(
    raw_map: &BTreeMap<String, Vec<String>>,
) -> (AppShortcutTable, Vec<String>) {
    let mut table = default_app_shortcut_table();
    let mut warnings = Vec::new();

    for meta in app_action_catalog() {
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
                Err(err) => warnings.push(format!("{}: {err}", meta.config_key)),
            }
        }
        table.insert(meta.action, parsed);
    }
    (table, warnings)
}

/// Serialize an [`AppShortcutTable`] back into the canonical TOML `[shortcuts.app]` map.
pub fn app_table_to_config(table: &AppShortcutTable) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for meta in app_action_catalog() {
        let list = table
            .get(&meta.action)
            .map(|items| items.iter().map(format_shortcut).collect())
            .unwrap_or_default();
        out.insert(meta.config_key.to_string(), list);
    }
    out
}

/// Pure function detecting duplicate shortcuts bound to multiple distinct actions in the same scope.
pub fn detect_conflicts<K: Ord + Clone>(
    bindings: &BTreeMap<K, Vec<Shortcut>>,
) -> Vec<ShortcutConflict<K>> {
    let mut reverse: BTreeMap<Shortcut, Vec<K>> = BTreeMap::new();
    for (action, shortcuts) in bindings {
        for &sc in shortcuts {
            let slot = reverse.entry(sc).or_default();
            if !slot.contains(action) {
                slot.push(action.clone());
            }
        }
    }
    reverse
        .into_iter()
        .filter(|(_, actions)| actions.len() > 1)
        .map(|(shortcut, actions)| ShortcutConflict { shortcut, actions })
        .collect()
}

/// Replace bindings for a single action immutably (returns updated table).
pub fn set_action_shortcuts<K: Ord + Clone>(
    bindings: &BTreeMap<K, Vec<Shortcut>>,
    action: K,
    shortcuts: Vec<Shortcut>,
) -> BTreeMap<K, Vec<Shortcut>> {
    let mut next = bindings.clone();
    let mut deduped = Vec::new();
    for sc in shortcuts {
        if !deduped.contains(&sc) {
            deduped.push(sc);
        }
    }
    next.insert(action, deduped);
    next
}
