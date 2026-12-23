//! Pure TOML configuration schema, atomic persistence, and CopyQ importer.

pub mod copyq_import;
pub mod io;
pub mod schema;

#[cfg(test)]
mod tests;

pub const CRATE_NAME: &str = "copyr-config";

pub use copyq_import::{
    default_copyq_paths, import_from_copyq_files, import_from_copyq_str, normalize_copyq_shortcut,
    CopyqImportResult, ImportReport,
};
pub use io::{
    default_config_path, load_config, load_config_or_default, parse_config_str, save_config_atomic,
    serialize_config, ConfigError,
};
pub use schema::{
    default_app_shortcuts, default_behavior_config, default_config, default_global_shortcuts,
    default_history_config, default_screenshot_config, default_shortcuts_config,
    default_tray_config, default_video_config, normalize_config, BehaviorConfig, CopyrConfig,
    HistoryConfig, ScreenshotConfig, ShortcutsConfig, TrayConfig, VideoConfig,
    CONFIG_SCHEMA_VERSION,
};
