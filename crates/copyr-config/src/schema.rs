//! Pure TOML configuration schema (v1) aligned with CopyQ defaults.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Current configuration schema version.
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// Top-level copyR configuration persisted as pure TOML.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CopyrConfig {
    pub schema_version: u32,
    pub history: HistoryConfig,
    pub behavior: BehaviorConfig,
    pub tray: TrayConfig,
    pub screenshot: ScreenshotConfig,
    pub video: VideoConfig,
    pub shortcuts: ShortcutsConfig,
}

/// History retention and image size limits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryConfig {
    pub max_items: usize,
    pub move_to_top: bool,
    pub store_enabled: bool,
    pub max_image_bytes: u64,
}

/// Window activation, search, and paste behavior matching CopyQ options.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BehaviorConfig {
    pub activate_closes: bool,
    pub activate_focuses: bool,
    pub activate_pastes: bool,
    pub activate_single_click: bool,
    pub close_on_unfocus: bool,
    pub close_on_unfocus_delay_ms: u64,
    pub row_index_from_one: bool,
    pub filter_case_insensitive: bool,
    pub window_wait_for_modifier_released_ms: u64,
    pub window_wait_after_raised_ms: u64,
    pub paste_ctrl_shift_v_apps: Vec<String>,
    pub window_width: u32,
    pub window_height: u32,
}

/// System tray icon and quick history menu (`Alt+S`) behavior.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TrayConfig {
    pub enabled: bool,
    pub tray_items: usize,
    pub tray_images: bool,
    pub tray_item_paste: bool,
}

/// Native Wayland screenshot capture and overlay preferences.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScreenshotConfig {
    pub record_to_history: bool,
    pub copy_to_clipboard: bool,
    pub show_size_badge: bool,
    pub dim_background: bool,
    pub notify_on_capture: bool,
}

/// Native Wayland screen video recording and MP4 encoding preferences.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoConfig {
    pub output_dir: String,
    pub fps: u32,
    pub crf: u32,
    pub max_duration_secs: u64,
    pub include_cursor: bool,
    pub record_to_history: bool,
    pub copy_to_clipboard: bool,
    pub show_hud: bool,
    pub notify_on_capture: bool,
    pub encoder: String,
}

/// Application and global shortcut bindings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShortcutsConfig {
    pub app: BTreeMap<String, Vec<String>>,
    pub global: BTreeMap<String, Vec<String>>,
    pub sync_wayfire: bool,
}

impl Default for CopyrConfig {
    fn default() -> Self {
        default_config()
    }
}

impl Default for HistoryConfig {
    fn default() -> Self {
        default_history_config()
    }
}

impl Default for BehaviorConfig {
    fn default() -> Self {
        default_behavior_config()
    }
}

impl Default for TrayConfig {
    fn default() -> Self {
        default_tray_config()
    }
}

impl Default for ScreenshotConfig {
    fn default() -> Self {
        default_screenshot_config()
    }
}

impl Default for VideoConfig {
    fn default() -> Self {
        default_video_config()
    }
}

impl Default for ShortcutsConfig {
    fn default() -> Self {
        default_shortcuts_config()
    }
}

/// Construct a complete CopyQ-aligned default configuration.
pub fn default_config() -> CopyrConfig {
    CopyrConfig {
        schema_version: CONFIG_SCHEMA_VERSION,
        history: default_history_config(),
        behavior: default_behavior_config(),
        tray: default_tray_config(),
        screenshot: default_screenshot_config(),
        video: default_video_config(),
        shortcuts: default_shortcuts_config(),
    }
}

pub fn default_history_config() -> HistoryConfig {
    HistoryConfig {
        max_items: 200,
        move_to_top: true,
        store_enabled: true,
        max_image_bytes: 25 * 1024 * 1024,
    }
}

pub fn default_behavior_config() -> BehaviorConfig {
    BehaviorConfig {
        activate_closes: true,
        activate_focuses: true,
        activate_pastes: true,
        activate_single_click: false,
        close_on_unfocus: true,
        close_on_unfocus_delay_ms: 500,
        row_index_from_one: true,
        filter_case_insensitive: true,
        window_wait_for_modifier_released_ms: 2000,
        window_wait_after_raised_ms: 50,
        paste_ctrl_shift_v_apps: vec![
            String::from("terminator-rust"),
            String::from("foot"),
            String::from("alacritty"),
            String::from("kitty"),
            String::from("wezterm"),
            String::from("gnome-terminal"),
            String::from("konsole"),
        ],
        window_width: 540,
        window_height: 620,
    }
}

pub fn default_tray_config() -> TrayConfig {
    TrayConfig {
        enabled: true,
        tray_items: 10,
        tray_images: true,
        tray_item_paste: true,
    }
}

pub fn default_screenshot_config() -> ScreenshotConfig {
    ScreenshotConfig {
        record_to_history: true,
        copy_to_clipboard: true,
        show_size_badge: true,
        dim_background: true,
        notify_on_capture: false,
    }
}

pub fn default_video_config() -> VideoConfig {
    VideoConfig {
        output_dir: String::new(),
        fps: 30,
        crf: 23,
        max_duration_secs: 300,
        include_cursor: true,
        record_to_history: true,
        copy_to_clipboard: true,
        show_hud: true,
        notify_on_capture: false,
        encoder: String::from("auto"),
    }
}

pub fn default_shortcuts_config() -> ShortcutsConfig {
    ShortcutsConfig {
        app: default_app_shortcuts(),
        global: default_global_shortcuts(),
        sync_wayfire: true,
    }
}

/// Default CopyQ-aligned in-app shortcuts (pruned to core retained actions).
pub fn default_app_shortcuts() -> BTreeMap<String, Vec<String>> {
    let entries: &[(&str, &[&str])] = &[
        ("copy_selected_items", &["Ctrl+C"]),
        ("paste_selected_items", &["Ctrl+V"]),
        ("delete_item", &["Del"]),
        ("new", &["Ctrl+N"]),
        ("edit", &["F2"]),
        ("show_item_content", &["F4"]),
        ("show_item_preview", &["F7"]),
        ("find_items", &["Ctrl+F", "Ctrl+G"]),
        ("move_up", &["Ctrl+Up"]),
        ("move_down", &["Ctrl+Down"]),
        ("move_to_top", &["Ctrl+Home"]),
        ("move_to_bottom", &["Ctrl+End"]),
        ("toggle_pin", &["Ctrl+Shift+P"]),
        ("toggle_clipboard_storing", &["Ctrl+Shift+X"]),
        ("show_clipboard_content", &["Ctrl+Shift+C"]),
        ("preferences", &["Ctrl+P"]),
        ("item_menu", &["Shift+F10"]),
        ("exit", &["Ctrl+Q"]),
    ];
    entries
        .iter()
        .map(|(k, v)| {
            (
                (*k).to_string(),
                v.iter().map(|s| (*s).to_string()).collect(),
            )
        })
        .collect()
}

/// Default global shortcuts aligned with CopyQ + Wayfire daily habits.
pub fn default_global_shortcuts() -> BTreeMap<String, Vec<String>> {
    let entries: &[(&str, &[&str])] = &[
        ("menu", &["Alt+S"]),
        ("toggle", &["Super+V"]),
        ("screenshot", &["Ctrl+Alt+A"]),
        ("screenshot_full", &[]),
        ("record", &["Ctrl+Alt+R"]),
        ("record_full", &[]),
        ("show_under_mouse", &[]),
        ("copy_next", &[]),
        ("copy_previous", &[]),
        ("paste_copy_next", &[]),
        ("paste_copy_previous", &[]),
        ("paste_clipboard_plain", &[]),
        ("toggle_clipboard_storing", &[]),
    ];
    entries
        .iter()
        .map(|(k, v)| {
            (
                (*k).to_string(),
                v.iter().map(|s| (*s).to_string()).collect(),
            )
        })
        .collect()
}

/// Normalize loaded config: fill missing known shortcut keys and clamp unsafe bounds.
pub fn normalize_config(mut cfg: CopyrConfig) -> CopyrConfig {
    if cfg.schema_version == 0 {
        cfg.schema_version = CONFIG_SCHEMA_VERSION;
    }
    cfg.history.max_items = cfg.history.max_items.clamp(1, 10_000);
    cfg.history.max_image_bytes = cfg
        .history
        .max_image_bytes
        .clamp(64 * 1024, 256 * 1024 * 1024);
    cfg.tray.tray_items = cfg.tray.tray_items.clamp(1, 50);
    cfg.behavior.window_width = cfg.behavior.window_width.clamp(320, 3840);
    cfg.behavior.window_height = cfg.behavior.window_height.clamp(240, 2160);
    cfg.video.fps = cfg.video.fps.clamp(5, 60);
    cfg.video.crf = cfg.video.crf.clamp(14, 35);
    cfg.video.max_duration_secs = cfg.video.max_duration_secs.clamp(5, 3600);
    let enc = cfg.video.encoder.trim().to_ascii_lowercase();
    cfg.video.encoder = match enc.as_str() {
        "auto" | "ffmpeg" | "gstreamer" | "builtin" => enc,
        _ => String::from("auto"),
    };

    for (key, default_bindings) in default_app_shortcuts() {
        cfg.shortcuts.app.entry(key).or_insert(default_bindings);
    }
    for (key, default_bindings) in default_global_shortcuts() {
        cfg.shortcuts.global.entry(key).or_insert(default_bindings);
    }
    cfg
}
