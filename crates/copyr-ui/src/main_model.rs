//! Pure data models and thumbnail decoder for the CopyQ-style main history window.

use std::sync::Arc;

use copyr_config::CopyrConfig;
use copyr_core::{filter_items, ClipboardItem, HistoryState, ItemContent};
use copyr_hotkeys::Shortcut;
use image::ImageFormat;

use crate::main_overlays::{
    ClipboardSnapshotView, ContextMenuAction, ContextMenuState, DetailModal, PreviewZoomMode,
};

/// Decoded RGBA8 thumbnail backed by `Arc<[u8]>` for zero-copy HiDPI blitting & cache hits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedThumb {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
}

/// Immutable state snapshot of the main clipboard history window.
#[derive(Clone, Debug, PartialEq)]
pub struct MainViewState {
    pub filter_query: String,
    pub filter_focused: bool,
    pub selected_pos: usize,
    pub multi_selected_ids: Vec<u64>,
    pub scroll_y: f32,
    pub storing_enabled: bool,
    pub recording_active: bool,
    pub show_preview: bool,
    pub preview_zoom: PreviewZoomMode,
    pub preview_scroll_y: f32,
    pub creating_new_item: bool,
    pub editing_item_id: Option<u64>,
    pub edit_buffer: String,
    pub detail_modal: Option<DetailModal>,
    pub context_menu: Option<ContextMenuState>,
    pub window_width: u32,
    pub window_height: u32,
    pub activate_single_click: bool,
    pub row_index_from_one: bool,
    pub filter_case_insensitive: bool,
    pub max_items: usize,
    pub close_on_unfocus: bool,
    pub status_notice: Option<String>,
}

/// Input events accepted by [`crate::main_state::reduce_main_event`].
#[derive(Clone, Debug, PartialEq)]
pub enum MainEvent {
    KeyPressed {
        shortcut: Shortcut,
        typed_char: Option<char>,
    },
    ClickRow {
        filtered_idx: usize,
        ctrl_held: bool,
        shift_held: bool,
        double_click: bool,
    },
    ImeCommit(String),
    RightClickRow {
        filtered_idx: usize,
        x: f32,
        y: f32,
    },
    FocusSearch(bool),
    ClearSearch,
    ScrollBy(f32),
    ToolbarScreenshot,
    ToolbarRecord,
    ToolbarToggleStoring,
    ToolbarNewItem,
    ToolbarPreferences,
    SaveInlineEdit,
    CancelInlineEdit,
    TogglePreviewZoom,
    ScrollPreview(f32),
    SaveSelectedImagePng,
    OpenSelectedVideo,
    CopyCurrentItem,
    EditCurrentItem,
    OpenClipboardModal(ClipboardSnapshotView),
    CloseModal,
    ContextMenuSelect(ContextMenuAction),
    DismissContextMenu,
    WindowResized {
        width: u32,
        height: u32,
    },
    WindowUnfocused,
}

/// Side-effect commands emitted by the main window to the copyR daemon.
#[derive(Clone, Debug, PartialEq)]
pub enum MainCommand {
    ActivateItem(u64),
    CopySelected(Vec<u64>),
    PasteClipboardAsNewItem,
    DeleteItems(Vec<u64>),
    NewTextItem,
    CreateTextItem { text: String },
    SaveEditItem { id: u64, text: String },
    SaveImageAsPng(u64),
    OpenVideoFile(u64),
    MoveItemUp(u64),
    MoveItemDown(u64),
    MoveItemToTop(u64),
    MoveItemToBottom(u64),
    TogglePin(u64),
    ToggleStoring,
    ShowItemContent(u64),
    ShowClipboardContent,
    OpenItemContextMenu { item_id: u64, x: f32, y: f32 },
    TriggerScreenshot,
    ToggleVideoRecord,
    OpenPreferences,
    HideWindow,
    ExitApp,
    PersistWindowGeometry { width: u32, height: u32 },
}

/// Initialize [`MainViewState`] from persisted [`CopyrConfig`].
pub fn init_main_view_state(cfg: &CopyrConfig) -> MainViewState {
    MainViewState {
        filter_query: String::new(),
        filter_focused: false,
        selected_pos: 0,
        multi_selected_ids: Vec::new(),
        scroll_y: 0.0,
        storing_enabled: cfg.history.store_enabled,
        recording_active: false,
        show_preview: false,
        preview_zoom: PreviewZoomMode::Fit,
        preview_scroll_y: 0.0,
        creating_new_item: false,
        editing_item_id: None,
        edit_buffer: String::new(),
        detail_modal: None,
        context_menu: None,
        window_width: cfg.behavior.window_width,
        window_height: cfg.behavior.window_height,
        activate_single_click: cfg.behavior.activate_single_click,
        row_index_from_one: cfg.behavior.row_index_from_one,
        filter_case_insensitive: cfg.behavior.filter_case_insensitive,
        max_items: cfg.history.max_items,
        close_on_unfocus: cfg.behavior.close_on_unfocus,
        status_notice: None,
    }
}

/// Return `true` when either an existing row (`F2`) or a new top item (`Ctrl+N`) is being edited.
pub fn is_inline_editing(state: &MainViewState) -> bool {
    state.creating_new_item || state.editing_item_id.is_some()
}

/// Decode raw PNG thumbnail bytes into an `RGBA8` [`DecodedThumb`].
pub fn decode_png_thumb(png_bytes: &[u8]) -> Option<DecodedThumb> {
    let img = image::load_from_memory_with_format(png_bytes, ImageFormat::Png).ok()?;
    let rgba_img = img.to_rgba8();
    let (width, height) = rgba_img.dimensions();
    Some(DecodedThumb {
        width,
        height,
        rgba: Arc::from(rgba_img.into_raw()),
    })
}

/// Return the currently filtered items for `state` against `history`.
pub fn visible_items<'a>(
    state: &MainViewState,
    history: &'a HistoryState,
) -> Vec<(usize, &'a ClipboardItem)> {
    filter_items(history, &state.filter_query, state.filter_case_insensitive)
}

/// Logical gap in pixels between consecutive cards in the history list.
pub const ROW_GAP: f32 = 6.0;

/// Logical row height for a clipboard item (images/screenshots are taller to show thumbnails).
pub fn row_height_for_item(item: &ClipboardItem) -> f32 {
    match item.content {
        ItemContent::Text { .. } => 64.0,
        ItemContent::Image { .. } | ItemContent::Video { .. } => 86.0,
    }
}

/// Logical top offset of `target_idx` within `filtered`.
pub fn row_top_offset(filtered: &[(usize, &ClipboardItem)], target_idx: usize) -> f32 {
    filtered
        .iter()
        .take(target_idx)
        .map(|(_, item)| row_height_for_item(item) + ROW_GAP)
        .sum()
}

/// Total logical height of all cards in `filtered`.
pub fn total_list_height(filtered: &[(usize, &ClipboardItem)]) -> f32 {
    if filtered.is_empty() {
        return 0.0;
    }
    let sum: f32 = filtered
        .iter()
        .map(|(_, item)| row_height_for_item(item) + ROW_GAP)
        .sum();
    (sum - ROW_GAP).max(0.0)
}

/// Format a compact human-readable byte size (e.g. `142 KB`, `1.8 MB`).
pub fn format_byte_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{:.1} MB", (bytes as f64) / (1024.0 * 1024.0))
    }
}

/// Format a compact local `HH:MM` timestamp from Unix epoch milliseconds.
pub fn format_short_time(epoch_ms: u64) -> String {
    let secs = (epoch_ms / 1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: `secs` and `tm` are valid stack locals passed to thread-safe `localtime_r`.
    let ptr = unsafe { libc::localtime_r(&secs, &mut tm) };
    if ptr.is_null() {
        let day_secs = (epoch_ms / 1000) % 86_400;
        return format!("{:02}:{:02}", day_secs / 3600, (day_secs % 3600) / 60);
    }
    format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
}
