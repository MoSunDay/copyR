//! Pure Wayland global shortcut backend detection (Wayfire hot-sync / XDG Portal / Manual IPC).

use std::env;
use std::path::PathBuf;

use crate::global::GlobalShortcutTable;
use crate::key::HotkeyError;
use crate::wayfire::{default_wayfire_ini_path, sync_wayfire_ini_file, WayfireSyncReport};

/// Active pure-Wayland mechanism used to bind global shortcuts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GlobalHotkeyBackend {
    /// Direct managed-block hot-sync into Wayfire's `wayfire.ini` (instant hot-reload).
    WayfireIni { path: PathBuf },
    /// `org.freedesktop.portal.GlobalShortcuts` exposed on the session D-Bus.
    XdgPortalGlobalShortcuts,
    /// Generic Wayland compositor fallback using `copyr <cmd>` CLI/IPC bindings.
    ManualCompositorIpc,
}

/// Outcome of applying global shortcuts to the active Wayland backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GlobalSyncOutcome {
    Wayfire(WayfireSyncReport),
    PortalAvailable,
    ManualOnly,
}

/// Detect the active Wayland global shortcut driver without touching X11.
pub fn detect_global_hotkey_backend(sync_wayfire_enabled: bool) -> GlobalHotkeyBackend {
    if sync_wayfire_enabled {
        let desktop = env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if let Some(wf_path) = default_wayfire_ini_path() {
            if desktop.contains("wayfire") || wf_path.exists() {
                return GlobalHotkeyBackend::WayfireIni { path: wf_path };
            }
        }
    }

    if probe_xdg_global_shortcuts_portal() {
        return GlobalHotkeyBackend::XdgPortalGlobalShortcuts;
    }

    GlobalHotkeyBackend::ManualCompositorIpc
}

/// Probe whether `org.freedesktop.portal.GlobalShortcuts` is exported on the user Session D-Bus.
pub fn probe_xdg_global_shortcuts_portal() -> bool {
    let Ok(conn) = zbus::blocking::Connection::session() else {
        return false;
    };
    let Ok(proxy) = zbus::blocking::Proxy::new(
        &conn,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.DBus.Introspectable",
    ) else {
        return false;
    };
    let Ok(xml): Result<String, _> = proxy.call("Introspect", &()) else {
        return false;
    };
    xml.contains("org.freedesktop.portal.GlobalShortcuts")
}

/// Apply global shortcut bindings according to the detected Wayland backend.
pub fn apply_global_shortcuts(
    backend: &GlobalHotkeyBackend,
    table: &GlobalShortcutTable,
    copyr_bin: &str,
) -> Result<GlobalSyncOutcome, HotkeyError> {
    match backend {
        GlobalHotkeyBackend::WayfireIni { path } => {
            let report = sync_wayfire_ini_file(path, table, copyr_bin)?;
            Ok(GlobalSyncOutcome::Wayfire(report))
        }
        GlobalHotkeyBackend::XdgPortalGlobalShortcuts => Ok(GlobalSyncOutcome::PortalAvailable),
        GlobalHotkeyBackend::ManualCompositorIpc => Ok(GlobalSyncOutcome::ManualOnly),
    }
}

/// Human-readable Chinese status label rendered inside the Shortcuts settings page.
pub fn backend_status_label(backend: &GlobalHotkeyBackend) -> String {
    match backend {
        GlobalHotkeyBackend::WayfireIni { path } => {
            format!("Wayfire 自动热同步（{}）", path.display())
        }
        GlobalHotkeyBackend::XdgPortalGlobalShortcuts => {
            String::from("XDG Desktop Portal GlobalShortcuts（Wayland 原生）")
        }
        GlobalHotkeyBackend::ManualCompositorIpc => {
            String::from("Wayland 合成器手动绑定（通过 copyr CLI / IPC 触发）")
        }
    }
}
