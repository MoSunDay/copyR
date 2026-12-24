//! Data types, initialization, conflict queries, and filtered row projections for Preferences.

use copyr_config::{normalize_config, CopyrConfig};
use copyr_hotkeys::{
    app_action_catalog, app_table_from_config, app_table_to_config, detect_conflicts,
    format_shortcut, global_action_catalog, global_table_from_config, global_table_to_config,
    AppAction, AppShortcutTable, GlobalAction, GlobalShortcutTable, Shortcut, ShortcutConflict,
};

/// Three streamlined preference tabs aligned with CopyQ core retained capabilities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrefsTab {
    General,
    HistoryAndScreenshot,
    Shortcuts,
}

/// Identifies a single shortcut row in either the in-app or global section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutTarget {
    App(AppAction),
    Global(GlobalAction),
}

/// Active CopyQ `ShortcutDialog`-style interactive key recording modal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureModal {
    pub target: ShortcutTarget,
    pub slot_index: Option<usize>,
    pub pending: Option<Shortcut>,
}

/// Toggleable boolean option keys inside the Preferences dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoolOption {
    MoveToTop,
    ActivateCloses,
    ActivateFocuses,
    ActivatePastes,
    ActivateSingleClick,
    CloseOnUnfocus,
    RowIndexFromOne,
    FilterCaseInsensitive,
    SyncWayfire,
    TrayEnabled,
    TrayImages,
    TrayItemPaste,
    ScreenshotRecordHistory,
    ScreenshotCopyClipboard,
    ScreenshotDimBackground,
    ScreenshotShowSizeBadge,
    ScreenshotNotify,
    VideoIncludeCursor,
    VideoShowHud,
    VideoRecordHistory,
    VideoCopyClipboard,
    VideoNotify,
}

/// Numeric step adjustment keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumericStep {
    MaxItems(isize),
    TrayItems(isize),
    UnfocusDelayMs(isize),
    VideoFps(isize),
    VideoMaxSecs(isize),
}

/// Immutable state of the Preferences & Shortcuts dialog.
#[derive(Clone, Debug, PartialEq)]
pub struct PrefsState {
    pub tab: PrefsTab,
    pub draft_config: CopyrConfig,
    pub app_table: AppShortcutTable,
    pub global_table: GlobalShortcutTable,
    pub shortcut_filter: String,
    pub filter_focused: bool,
    pub capture: Option<CaptureModal>,
    pub backend_label: String,
    pub disk_usage_label: String,
    pub status_banner: Option<(bool, String)>,
    pub window_height: f32,
    pub scroll_y: f32,
    pub dirty: bool,
}

/// View projection of one shortcut row with live same-scope conflict annotations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutRowView {
    pub target: ShortcutTarget,
    pub label_zh: &'static str,
    pub config_key: &'static str,
    pub bindings: Vec<Shortcut>,
    pub conflict_labels: Vec<&'static str>,
}

/// Pure UI input events processed by [`crate::prefs_state::reduce_prefs_event`].
#[derive(Clone, Debug, PartialEq)]
pub enum PrefsEvent {
    SelectTab(PrefsTab),
    ToggleBool(BoolOption),
    StepNumber(NumericStep),
    FocusFilter(bool),
    FilterPushChar(char),
    FilterPushStr(String),
    FilterBackspace,
    FilterClear,
    WindowResized {
        height: f32,
    },
    ScrollBy(f32),
    OpenCapture {
        target: ShortcutTarget,
        slot_index: Option<usize>,
    },
    CaptureKey(Shortcut),
    CaptureConfirm,
    CaptureClearPending,
    CaptureCancel,
    RemoveBinding {
        target: ShortcutTarget,
        slot_index: usize,
    },
    ClearActionBindings(ShortcutTarget),
    RestoreCopyqDefaults,
    RequestImportCopyq,
    ApplyImportedConfig {
        config: Box<CopyrConfig>,
        summary: String,
    },
    RequestClearHistory,
    RequestSave,
    RequestCancel,
}

/// Side-effect command emitted to the host window / daemon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrefsCommand {
    SaveAndApply(Box<CopyrConfig>),
    ImportFromCopyq,
    ClearUnpinnedHistory,
    CloseWithoutSaving,
}

/// Initialize [`PrefsState`] from the currently active [`CopyrConfig`].
pub fn init_prefs_state(
    config: &CopyrConfig,
    backend_label: String,
    disk_usage_label: String,
) -> PrefsState {
    let (app_table, app_warn) = app_table_from_config(&config.shortcuts.app);
    let (global_table, global_warn) = global_table_from_config(&config.shortcuts.global);
    let mut warnings = app_warn;
    warnings.extend(global_warn);
    let status_banner = if warnings.is_empty() {
        None
    } else {
        Some((
            false,
            format!("配置中存在无效快捷键：{}", warnings.join("；")),
        ))
    };

    PrefsState {
        tab: PrefsTab::Shortcuts,
        draft_config: config.clone(),
        app_table,
        global_table,
        shortcut_filter: String::new(),
        filter_focused: false,
        capture: None,
        backend_label,
        disk_usage_label,
        status_banner,
        window_height: 560.0,
        scroll_y: 0.0,
        dirty: false,
    }
}

/// Compute all same-scope conflicts for both in-app and global shortcut tables.
pub fn all_shortcut_conflicts(
    state: &PrefsState,
) -> (
    Vec<ShortcutConflict<AppAction>>,
    Vec<ShortcutConflict<GlobalAction>>,
) {
    (
        detect_conflicts(&state.app_table),
        detect_conflicts(&state.global_table),
    )
}

/// Project filtered in-app shortcut rows with live conflict hints.
pub fn filtered_app_rows(state: &PrefsState) -> Vec<ShortcutRowView> {
    let conflicts = detect_conflicts(&state.app_table);
    let q = state.shortcut_filter.trim().to_ascii_lowercase();
    app_action_catalog()
        .iter()
        .filter_map(|meta| {
            let bindings = state
                .app_table
                .get(&meta.action)
                .cloned()
                .unwrap_or_default();
            if !row_matches_filter(&q, meta.label_zh, meta.config_key, &bindings) {
                return None;
            }
            let conflict_labels = conflicts
                .iter()
                .filter(|c| c.actions.contains(&meta.action))
                .flat_map(|c| c.actions.iter())
                .filter(|&&other| other != meta.action)
                .filter_map(app_label_by_action)
                .collect();
            Some(ShortcutRowView {
                target: ShortcutTarget::App(meta.action),
                label_zh: meta.label_zh,
                config_key: meta.config_key,
                bindings,
                conflict_labels,
            })
        })
        .collect()
}

/// Project filtered global shortcut rows with live conflict hints.
pub fn filtered_global_rows(state: &PrefsState) -> Vec<ShortcutRowView> {
    let conflicts = detect_conflicts(&state.global_table);
    let q = state.shortcut_filter.trim().to_ascii_lowercase();
    global_action_catalog()
        .iter()
        .filter_map(|meta| {
            let bindings = state
                .global_table
                .get(&meta.action)
                .cloned()
                .unwrap_or_default();
            if !row_matches_filter(&q, meta.label_zh, meta.config_key, &bindings) {
                return None;
            }
            let conflict_labels = conflicts
                .iter()
                .filter(|c| c.actions.contains(&meta.action))
                .flat_map(|c| c.actions.iter())
                .filter(|&&other| other != meta.action)
                .filter_map(global_label_by_action)
                .collect();
            Some(ShortcutRowView {
                target: ShortcutTarget::Global(meta.action),
                label_zh: meta.label_zh,
                config_key: meta.config_key,
                bindings,
                conflict_labels,
            })
        })
        .collect()
}

/// Materialize the final normalized [`CopyrConfig`] from current draft + shortcut tables.
pub fn build_saved_config(state: &PrefsState) -> CopyrConfig {
    let mut cfg = state.draft_config.clone();
    cfg.shortcuts.app = app_table_to_config(&state.app_table);
    cfg.shortcuts.global = global_table_to_config(&state.global_table);
    normalize_config(cfg)
}

fn row_matches_filter(q: &str, label_zh: &str, key: &str, bindings: &[Shortcut]) -> bool {
    if q.is_empty() {
        return true;
    }
    if label_zh.to_ascii_lowercase().contains(q) || key.to_ascii_lowercase().contains(q) {
        return true;
    }
    bindings
        .iter()
        .any(|sc| format_shortcut(sc).to_ascii_lowercase().contains(q))
}

fn app_label_by_action(action: &AppAction) -> Option<&'static str> {
    app_action_catalog()
        .iter()
        .find(|m| &m.action == action)
        .map(|m| m.label_zh)
}

fn global_label_by_action(action: &GlobalAction) -> Option<&'static str> {
    global_action_catalog()
        .iter()
        .find(|m| &m.action == action)
        .map(|m| m.label_zh)
}
