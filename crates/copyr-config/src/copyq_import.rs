//! Pure functional importer for existing `~/.config/copyq/copyq.conf` and `copyq-commands.ini`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::io::ConfigError;
use crate::schema::{normalize_config, CopyrConfig};

/// Detailed report produced by importing a CopyQ configuration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub imported_options: Vec<String>,
    pub imported_app_shortcuts: Vec<String>,
    pub imported_global_shortcuts: Vec<String>,
    pub skipped_keys: Vec<String>,
    pub warnings: Vec<String>,
}

/// Output of [`import_from_copyq_str`] and [`import_from_copyq_files`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyqImportResult {
    pub config: CopyrConfig,
    pub report: ImportReport,
}

/// Resolve default CopyQ config paths (`~/.config/copyq/copyq.conf`, `copyq-commands.ini`).
pub fn default_copyq_paths() -> Option<(PathBuf, PathBuf)> {
    let base = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })?;
    let dir = base.join("copyq");
    Some((dir.join("copyq.conf"), dir.join("copyq-commands.ini")))
}

/// Import options and shortcuts from CopyQ INI files on disk. Missing files are skipped gracefully.
pub fn import_from_copyq_files(
    base: &CopyrConfig,
    conf_path: &Path,
    commands_path: &Path,
) -> Result<CopyqImportResult, ConfigError> {
    let conf_text = if conf_path.exists() {
        Some(
            fs::read_to_string(conf_path).map_err(|source| ConfigError::Io {
                path: conf_path.to_path_buf(),
                source,
            })?,
        )
    } else {
        None
    };
    let commands_text = if commands_path.exists() {
        Some(
            fs::read_to_string(commands_path).map_err(|source| ConfigError::Io {
                path: commands_path.to_path_buf(),
                source,
            })?,
        )
    } else {
        None
    };
    Ok(import_from_copyq_str(
        base,
        conf_text.as_deref(),
        commands_text.as_deref(),
    ))
}

/// Pure function merging CopyQ `copyq.conf` and `copyq-commands.ini` content into `base`.
pub fn import_from_copyq_str(
    base: &CopyrConfig,
    conf_text: Option<&str>,
    commands_text: Option<&str>,
) -> CopyqImportResult {
    let mut cfg = base.clone();
    let mut report = ImportReport::default();

    if let Some(raw) = conf_text {
        let sections = parse_ini_sections(raw);
        if let Some(options) = sections.get("Options") {
            apply_copyq_options(&mut cfg, options, &mut report);
        }
        if let Some(shortcuts) = sections.get("Shortcuts") {
            apply_copyq_app_shortcuts(&mut cfg, shortcuts, &mut report);
        }
    }

    if let Some(raw) = commands_text {
        let sections = parse_ini_sections(raw);
        if let Some(commands) = sections.get("Commands") {
            apply_copyq_global_commands(&mut cfg, commands, &mut report);
        }
    }

    CopyqImportResult {
        config: normalize_config(cfg),
        report,
    }
}

/// Normalize a CopyQ shortcut sequence like `ctrl+shift+x` or `alt+s` into canonical `Ctrl+Shift+X`.
pub fn normalize_copyq_shortcut(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches('"').trim();
    if trimmed.is_empty() || trimmed.contains("\\x") || trimmed.starts_with('@') {
        return None;
    }
    let parts: Vec<String> = trimmed
        .split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(canonical_key_token)
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("+"))
    }
}

fn canonical_key_token(token: &str) -> String {
    match token.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => String::from("Ctrl"),
        "shift" => String::from("Shift"),
        "alt" => String::from("Alt"),
        "meta" | "super" | "win" => String::from("Super"),
        "del" | "delete" => String::from("Del"),
        "esc" | "escape" => String::from("Esc"),
        "return" | "enter" => String::from("Enter"),
        "ins" | "insert" => String::from("Ins"),
        "home" => String::from("Home"),
        "end" => String::from("End"),
        "up" => String::from("Up"),
        "down" => String::from("Down"),
        "left" => String::from("Left"),
        "right" => String::from("Right"),
        "pgup" | "pageup" => String::from("PageUp"),
        "pgdown" | "pagedown" => String::from("PageDown"),
        "space" => String::from("Space"),
        "tab" => String::from("Tab"),
        "backspace" => String::from("Backspace"),
        "print" | "sysrq" => String::from("Print"),
        other if other.starts_with('f') && other[1..].chars().all(|c| c.is_ascii_digit()) => {
            other.to_ascii_uppercase()
        }
        other if other.len() == 1 => other.to_ascii_uppercase(),
        other => other.to_string(),
    }
}

fn parse_ini_sections(raw: &str) -> BTreeMap<String, BTreeMap<String, String>> {
    let mut sections: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut current = String::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            current = trimmed[1..trimmed.len() - 1].trim().to_string();
            continue;
        }
        if let Some((key, value)) = trimmed.split_once('=') {
            sections
                .entry(current.clone())
                .or_default()
                .insert(key.trim().to_string(), value.trim().to_string());
        }
    }
    sections
}

fn apply_copyq_options(
    cfg: &mut CopyrConfig,
    opts: &BTreeMap<String, String>,
    report: &mut ImportReport,
) {
    if let Some(v) = opts.get("maxitems").and_then(|s| s.parse::<usize>().ok()) {
        cfg.history.max_items = v;
        report.imported_options.push(String::from("maxitems"));
    }
    if let Some(v) = parse_bool(opts.get("move")) {
        cfg.history.move_to_top = v;
        report.imported_options.push(String::from("move"));
    }
    if let Some(v) = parse_bool(opts.get("check_clipboard")) {
        cfg.history.store_enabled = v;
        report
            .imported_options
            .push(String::from("check_clipboard"));
    }
    if let Some(v) = parse_bool(opts.get("activate_closes")) {
        cfg.behavior.activate_closes = v;
        report
            .imported_options
            .push(String::from("activate_closes"));
    }
    if let Some(v) = parse_bool(opts.get("activate_focuses")) {
        cfg.behavior.activate_focuses = v;
        report
            .imported_options
            .push(String::from("activate_focuses"));
    }
    if let Some(v) = parse_bool(opts.get("activate_pastes")) {
        cfg.behavior.activate_pastes = v;
        report
            .imported_options
            .push(String::from("activate_pastes"));
    }
    if let Some(v) = parse_bool(opts.get("activate_item_with_single_click")) {
        cfg.behavior.activate_single_click = v;
        report
            .imported_options
            .push(String::from("activate_item_with_single_click"));
    }
    if let Some(v) = parse_bool(opts.get("close_on_unfocus")) {
        cfg.behavior.close_on_unfocus = v;
        report
            .imported_options
            .push(String::from("close_on_unfocus"));
    }
    if let Some(v) = opts
        .get("close_on_unfocus_delay_ms")
        .and_then(|s| s.parse::<u64>().ok())
    {
        cfg.behavior.close_on_unfocus_delay_ms = v;
        report
            .imported_options
            .push(String::from("close_on_unfocus_delay_ms"));
    }
    if let Some(v) = parse_bool(opts.get("row_index_from_one")) {
        cfg.behavior.row_index_from_one = v;
        report
            .imported_options
            .push(String::from("row_index_from_one"));
    }
    if let Some(v) = parse_bool(opts.get("filter_case_insensitive")) {
        cfg.behavior.filter_case_insensitive = v;
        report
            .imported_options
            .push(String::from("filter_case_insensitive"));
    }
    if let Some(v) = opts.get("tray_items").and_then(|s| s.parse::<usize>().ok()) {
        cfg.tray.tray_items = v;
        report.imported_options.push(String::from("tray_items"));
    }
    if let Some(v) = parse_bool(opts.get("tray_images")) {
        cfg.tray.tray_images = v;
        report.imported_options.push(String::from("tray_images"));
    }
    if let Some(v) = parse_bool(opts.get("tray_item_paste")) {
        cfg.tray.tray_item_paste = v;
        report
            .imported_options
            .push(String::from("tray_item_paste"));
    }
    if let Some(v) = parse_bool(opts.get("disable_tray")) {
        cfg.tray.enabled = !v;
        report.imported_options.push(String::from("disable_tray"));
    }
}

fn apply_copyq_app_shortcuts(
    cfg: &mut CopyrConfig,
    shortcuts: &BTreeMap<String, String>,
    report: &mut ImportReport,
) {
    for (raw_key, raw_val) in shortcuts {
        let Some(mapped_key) = map_app_shortcut_key(raw_key) else {
            report.skipped_keys.push(format!("Shortcuts.{raw_key}"));
            continue;
        };
        let parsed: Vec<String> = raw_val
            .split(',')
            .filter_map(normalize_copyq_shortcut)
            .collect();
        cfg.shortcuts.app.insert(mapped_key.to_string(), parsed);
        report.imported_app_shortcuts.push(mapped_key.to_string());
    }
}

fn apply_copyq_global_commands(
    cfg: &mut CopyrConfig,
    commands: &BTreeMap<String, String>,
    report: &mut ImportReport,
) {
    let mut grouped: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (k, v) in commands {
        if let Some((idx, field)) = k.split_once('\\') {
            grouped
                .entry(idx.to_string())
                .or_default()
                .insert(field.to_string(), v.clone());
        }
    }

    for fields in grouped.values() {
        let is_global = parse_bool(fields.get("IsGlobalShortcut")).unwrap_or(false);
        if !is_global {
            continue;
        }
        let mapped = fields
            .get("InternalId")
            .and_then(|id| map_global_command_id(id))
            .or_else(|| {
                fields
                    .get("Command")
                    .and_then(|c| map_global_command_body(c))
            });
        let Some(mapped) = mapped else {
            if let Some(id) = fields.get("InternalId") {
                report.skipped_keys.push(format!("Commands.{id}"));
            }
            continue;
        };
        let Some(raw_shortcut) = fields.get("GlobalShortcut") else {
            continue;
        };
        let bindings: Vec<String> = raw_shortcut
            .split(',')
            .filter_map(normalize_copyq_shortcut)
            .collect();
        if bindings.is_empty() {
            report.warnings.push(format!(
                "Global shortcut for '{mapped}' was empty/unparseable"
            ));
            continue;
        }
        cfg.shortcuts.global.insert(mapped.to_string(), bindings);
        report.imported_global_shortcuts.push(mapped.to_string());
    }
}

fn map_app_shortcut_key(raw: &str) -> Option<&'static str> {
    match raw {
        "copy_selected_items" => Some("copy_selected_items"),
        "paste_selected_items" => Some("paste_selected_items"),
        "delete_item" => Some("delete_item"),
        "new" => Some("new"),
        "edit" => Some("edit"),
        "show_item_content" => Some("show_item_content"),
        "show_item_preview" => Some("show_item_preview"),
        "find_items" => Some("find_items"),
        "move_up" => Some("move_up"),
        "move_down" => Some("move_down"),
        "move_to_top" => Some("move_to_top"),
        "move_to_bottom" => Some("move_to_bottom"),
        "toggle_clipboard_storing" => Some("toggle_clipboard_storing"),
        "show_clipboard_content" => Some("show_clipboard_content"),
        "preferences" => Some("preferences"),
        "item-menu" | "item_menu" => Some("item_menu"),
        "exit" => Some("exit"),
        _ => None,
    }
}

fn map_global_command_id(internal_id: &str) -> Option<&'static str> {
    match internal_id {
        "copyq_global_menu" => Some("menu"),
        "copyq_global_toggle" => Some("toggle"),
        "copyq_global_screenshot" => Some("screenshot"),
        "copyq_global_show_under_mouse" => Some("show_under_mouse"),
        "copyq_global_copy_next" => Some("copy_next"),
        "copyq_global_copy_previous" => Some("copy_previous"),
        "copyq_global_paste_copy_next" => Some("paste_copy_next"),
        "copyq_global_paste_copy_previous" => Some("paste_copy_previous"),
        "copyq_global_paste_clipboard_plain" => Some("paste_clipboard_plain"),
        _ => None,
    }
}

fn map_global_command_body(cmd: &str) -> Option<&'static str> {
    let lower = cmd.to_ascii_lowercase();
    if lower.contains("screenshotselect") {
        Some("screenshot")
    } else if lower.contains("screenshot(") {
        Some("screenshot_full")
    } else if lower.contains("menu(") {
        Some("menu")
    } else if lower.contains("toggle(") {
        Some("toggle")
    } else {
        None
    }
}

fn parse_bool(value: Option<&String>) -> Option<bool> {
    match value?.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}
