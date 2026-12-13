//! Pure Wayfire (`~/.config/wayfire.ini`) managed shortcut block renderer, conflict detector,
//! idempotent merger, and atomic hot-reload writer.

use std::collections::BTreeSet;
use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::global::{global_action_catalog, GlobalAction, GlobalShortcutTable};
use crate::key::{format_shortcut, HotkeyError, KeyCode, Shortcut};

/// Start marker delimiting the copyR-owned section inside `[command]` of `wayfire.ini`.
pub const MANAGED_BEGIN: &str = "# BEGIN copyR managed shortcuts";

/// End marker delimiting the copyR-owned section inside `[command]` of `wayfire.ini`.
pub const MANAGED_END: &str = "# END copyR managed shortcuts";

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// External binding in `wayfire.ini` (e.g. legacy `binding_copyq_menu`) colliding with copyR.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WayfireExternalConflict {
    pub existing_key: String,
    pub existing_binding: String,
    pub copyr_action: GlobalAction,
    pub shortcut: String,
}

/// Result summary of syncing copyR global shortcuts into `wayfire.ini`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WayfireSyncReport {
    pub path: PathBuf,
    pub changed: bool,
    pub active_bindings: usize,
    pub external_conflicts: Vec<WayfireExternalConflict>,
}

/// Resolve default Wayfire config path (`$XDG_CONFIG_HOME/wayfire.ini` or `~/.config/wayfire.ini`).
pub fn default_wayfire_ini_path() -> Option<PathBuf> {
    if let Ok(xdg) = env::var("XDG_CONFIG_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed).join("wayfire.ini"));
        }
    }
    let home = env::var("HOME").ok()?;
    let trimmed = home.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(PathBuf::from(trimmed).join(".config").join("wayfire.ini"))
}

/// Convert a [`Shortcut`] into Wayfire `[command]` binding syntax (e.g. `<alt> KEY_S`).
/// `Print` expands to `KEY_SYSRQ | KEY_PRINT` for broad Linux keyboard compatibility.
pub fn shortcut_to_wayfire_binding(shortcut: &Shortcut) -> Result<String, HotkeyError> {
    let mut mods = Vec::new();
    if shortcut.modifiers.ctrl {
        mods.push("<ctrl>");
    }
    if shortcut.modifiers.alt {
        mods.push("<alt>");
    }
    if shortcut.modifiers.shift {
        mods.push("<shift>");
    }
    if shortcut.modifiers.super_key {
        mods.push("<super>");
    }
    let prefix = if mods.is_empty() {
        String::new()
    } else {
        format!("{} ", mods.join(" "))
    };

    if shortcut.key == KeyCode::Print {
        return Ok(format!("{prefix}KEY_SYSRQ | {prefix}KEY_PRINT"));
    }
    let key_name = key_to_wayfire_token(shortcut.key)?;
    Ok(format!("{prefix}{key_name}"))
}

/// Render the copyR managed block containing `binding_copyr_*` and `command_copyr_*` lines.
pub fn render_wayfire_managed_block(
    table: &GlobalShortcutTable,
    copyr_bin: &str,
) -> Result<(String, usize), HotkeyError> {
    let mut lines = vec![MANAGED_BEGIN.to_string()];
    let mut count = 0usize;

    for meta in global_action_catalog() {
        let Some(shortcuts) = table.get(&meta.action) else {
            continue;
        };
        if shortcuts.is_empty() {
            continue;
        }
        let mut wf_bindings = Vec::with_capacity(shortcuts.len());
        for sc in shortcuts {
            wf_bindings.push(shortcut_to_wayfire_binding(sc)?);
        }
        lines.push(format!(
            "binding_{} = {}",
            meta.wayfire_suffix,
            wf_bindings.join(" | ")
        ));
        lines.push(format!(
            "command_{} = {} {}",
            meta.wayfire_suffix, copyr_bin, meta.cli_subcommand
        ));
        count += 1;
    }

    lines.push(MANAGED_END.to_string());
    Ok((lines.join("\n"), count))
}

/// Scan non-managed `[command]` lines in `existing_ini` for bindings colliding with `table`.
pub fn detect_wayfire_external_conflicts(
    existing_ini: &str,
    table: &GlobalShortcutTable,
) -> Vec<WayfireExternalConflict> {
    let mut desired: Vec<(GlobalAction, String, BTreeSet<String>)> = Vec::new();
    for meta in global_action_catalog() {
        let Some(list) = table.get(&meta.action) else {
            continue;
        };
        for sc in list {
            if let Ok(wf) = shortcut_to_wayfire_binding(sc) {
                let atoms = split_wayfire_binding_atoms(&wf);
                desired.push((meta.action, format_shortcut(sc), atoms));
            }
        }
    }

    let mut conflicts = Vec::new();
    let mut in_command = false;
    let mut in_managed = false;

    for line in existing_ini.lines() {
        let trimmed = line.trim();
        if trimmed == MANAGED_BEGIN {
            in_managed = true;
            continue;
        }
        if trimmed == MANAGED_END {
            in_managed = false;
            continue;
        }
        if in_managed {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_command = trimmed == "[command]";
            continue;
        }
        if !in_command || trimmed.starts_with('#') || trimmed.is_empty() {
            continue;
        }
        let Some((key, val)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if !key.starts_with("binding_") && !key.starts_with("repeatable_binding_") {
            continue;
        }
        let existing_atoms = split_wayfire_binding_atoms(val);
        for (action, sc_label, want_atoms) in &desired {
            if !existing_atoms.is_disjoint(want_atoms) {
                conflicts.push(WayfireExternalConflict {
                    existing_key: key.to_string(),
                    existing_binding: val.trim().to_string(),
                    copyr_action: *action,
                    shortcut: sc_label.clone(),
                });
            }
        }
    }
    conflicts
}

/// Idempotently merge `managed_block` into `existing_ini` without disturbing any other section.
pub fn merge_wayfire_ini(existing_ini: &str, managed_block: &str) -> String {
    let trailing_newline = existing_ini.is_empty() || existing_ini.ends_with('\n');
    let lines: Vec<&str> = existing_ini.lines().collect();

    // Case 1: replace existing managed block in place (strictly idempotent).
    if let (Some(begin_idx), Some(end_idx)) = (
        lines.iter().position(|l| l.trim() == MANAGED_BEGIN),
        lines.iter().position(|l| l.trim() == MANAGED_END),
    ) {
        if begin_idx <= end_idx {
            let mut out: Vec<String> = lines[..begin_idx]
                .iter()
                .map(|s| (*s).to_string())
                .collect();
            out.extend(managed_block.lines().map(String::from));
            out.extend(lines[end_idx + 1..].iter().map(|s| (*s).to_string()));
            return join_lines(&out, trailing_newline);
        }
    }

    // Case 2: insert at the end of the `[command]` section (just before next `[section]`).
    if let Some(cmd_idx) = lines.iter().position(|l| l.trim() == "[command]") {
        let mut insert_at = lines.len();
        for (idx, line) in lines.iter().enumerate().skip(cmd_idx + 1) {
            let t = line.trim();
            if t.starts_with('[') && t.ends_with(']') {
                insert_at = idx;
                break;
            }
        }
        // Trim trailing blank lines right before the next section so spacing stays neat.
        let mut split_at = insert_at;
        while split_at > cmd_idx + 1 && lines[split_at - 1].trim().is_empty() {
            split_at -= 1;
        }
        let mut out: Vec<String> = lines[..split_at].iter().map(|s| (*s).to_string()).collect();
        if split_at > cmd_idx + 1 {
            out.push(String::new());
        }
        out.extend(managed_block.lines().map(String::from));
        if insert_at < lines.len() {
            out.push(String::new());
            out.extend(lines[insert_at..].iter().map(|s| (*s).to_string()));
        }
        return join_lines(&out, trailing_newline);
    }

    // Case 3: `[command]` section absent; append `[command]` + managed block cleanly at EOF.
    let mut out: Vec<String> = lines.iter().map(|s| (*s).to_string()).collect();
    if !out.is_empty() && !out.last().is_some_and(|l| l.trim().is_empty()) {
        out.push(String::new());
    }
    out.push(String::from("[command]"));
    out.extend(managed_block.lines().map(String::from));
    join_lines(&out, trailing_newline)
}

/// Remove the copyR managed block from `existing_ini` (used by rollback / uninstall).
pub fn remove_wayfire_managed_block(existing_ini: &str) -> String {
    let trailing_newline = existing_ini.ends_with('\n');
    let lines: Vec<&str> = existing_ini.lines().collect();
    let Some(begin_idx) = lines.iter().position(|l| l.trim() == MANAGED_BEGIN) else {
        return existing_ini.to_string();
    };
    let Some(end_idx) = lines.iter().position(|l| l.trim() == MANAGED_END) else {
        return existing_ini.to_string();
    };
    if begin_idx > end_idx {
        return existing_ini.to_string();
    }
    let mut start = begin_idx;
    if start > 0 && lines[start - 1].trim().is_empty() {
        start -= 1;
    }
    let mut out: Vec<String> = lines[..start].iter().map(|s| (*s).to_string()).collect();
    out.extend(lines[end_idx + 1..].iter().map(|s| (*s).to_string()));
    join_lines(&out, trailing_newline)
}

/// Atomically sync copyR global shortcuts into a `wayfire.ini` file (triggers Wayfire hot-reload).
pub fn sync_wayfire_ini_file(
    path: &Path,
    table: &GlobalShortcutTable,
    copyr_bin: &str,
) -> Result<WayfireSyncReport, HotkeyError> {
    let existing = if path.exists() {
        fs::read_to_string(path).map_err(|e| HotkeyError::Io(e.to_string()))?
    } else {
        String::new()
    };

    let external_conflicts = detect_wayfire_external_conflicts(&existing, table);
    let (block, active_bindings) = render_wayfire_managed_block(table, copyr_bin)?;
    let merged = merge_wayfire_ini(&existing, &block);
    let changed = merged != existing;

    if changed {
        atomic_write_text(path, &merged)?;
    }

    Ok(WayfireSyncReport {
        path: path.to_path_buf(),
        changed,
        active_bindings,
        external_conflicts,
    })
}

fn atomic_write_text(path: &Path, content: &str) -> Result<(), HotkeyError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| HotkeyError::Io(e.to_string()))?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("wayfire.ini");
    let tmp = parent.join(format!(".{fname}.{}.{seq}.tmp", std::process::id()));

    let res = (|| -> Result<(), HotkeyError> {
        let mut f = File::create(&tmp).map_err(|e| HotkeyError::Io(e.to_string()))?;
        f.write_all(content.as_bytes())
            .map_err(|e| HotkeyError::Io(e.to_string()))?;
        f.sync_all().map_err(|e| HotkeyError::Io(e.to_string()))?;
        fs::rename(&tmp, path).map_err(|e| HotkeyError::Io(e.to_string()))?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

fn split_wayfire_binding_atoms(raw: &str) -> BTreeSet<String> {
    raw.split('|')
        .map(|part| {
            part.split_whitespace()
                .map(|tok| tok.to_ascii_lowercase())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|s| !s.is_empty())
        .collect()
}

fn join_lines(lines: &[String], trailing_newline: bool) -> String {
    let mut joined = lines.join("\n");
    if trailing_newline && !joined.is_empty() {
        joined.push('\n');
    }
    joined
}

fn key_to_wayfire_token(key: KeyCode) -> Result<String, HotkeyError> {
    match key {
        KeyCode::Char(c) if c.is_ascii_alphanumeric() => {
            Ok(format!("KEY_{}", c.to_ascii_uppercase()))
        }
        KeyCode::Char('-') => Ok(String::from("KEY_MINUS")),
        KeyCode::Char('=') => Ok(String::from("KEY_EQUAL")),
        KeyCode::Char('[') => Ok(String::from("KEY_LEFTBRACE")),
        KeyCode::Char(']') => Ok(String::from("KEY_RIGHTBRACE")),
        KeyCode::Char(';') => Ok(String::from("KEY_SEMICOLON")),
        KeyCode::Char('\'') => Ok(String::from("KEY_APOSTROPHE")),
        KeyCode::Char(',') => Ok(String::from("KEY_COMMA")),
        KeyCode::Char('.') => Ok(String::from("KEY_DOT")),
        KeyCode::Char('/') => Ok(String::from("KEY_SLASH")),
        KeyCode::Char('\\') => Ok(String::from("KEY_BACKSLASH")),
        KeyCode::Char('`') => Ok(String::from("KEY_GRAVE")),
        KeyCode::F1 => Ok(String::from("KEY_F1")),
        KeyCode::F2 => Ok(String::from("KEY_F2")),
        KeyCode::F3 => Ok(String::from("KEY_F3")),
        KeyCode::F4 => Ok(String::from("KEY_F4")),
        KeyCode::F5 => Ok(String::from("KEY_F5")),
        KeyCode::F6 => Ok(String::from("KEY_F6")),
        KeyCode::F7 => Ok(String::from("KEY_F7")),
        KeyCode::F8 => Ok(String::from("KEY_F8")),
        KeyCode::F9 => Ok(String::from("KEY_F9")),
        KeyCode::F10 => Ok(String::from("KEY_F10")),
        KeyCode::F11 => Ok(String::from("KEY_F11")),
        KeyCode::F12 => Ok(String::from("KEY_F12")),
        KeyCode::Enter => Ok(String::from("KEY_ENTER")),
        KeyCode::Esc => Ok(String::from("KEY_ESC")),
        KeyCode::Tab => Ok(String::from("KEY_TAB")),
        KeyCode::Backspace => Ok(String::from("KEY_BACKSPACE")),
        KeyCode::Space => Ok(String::from("KEY_SPACE")),
        KeyCode::Del => Ok(String::from("KEY_DELETE")),
        KeyCode::Ins => Ok(String::from("KEY_INSERT")),
        KeyCode::Home => Ok(String::from("KEY_HOME")),
        KeyCode::End => Ok(String::from("KEY_END")),
        KeyCode::PageUp => Ok(String::from("KEY_PAGEUP")),
        KeyCode::PageDown => Ok(String::from("KEY_PAGEDOWN")),
        KeyCode::Up => Ok(String::from("KEY_UP")),
        KeyCode::Down => Ok(String::from("KEY_DOWN")),
        KeyCode::Left => Ok(String::from("KEY_LEFT")),
        KeyCode::Right => Ok(String::from("KEY_RIGHT")),
        KeyCode::Print => Ok(String::from("KEY_PRINT")),
        KeyCode::Char(other) => Err(HotkeyError::UnsupportedWayfireKey(other.to_string())),
    }
}
