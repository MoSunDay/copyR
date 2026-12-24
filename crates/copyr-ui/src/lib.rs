//! Pure Wayland main history window, preview/editor, shortcut settings, and SNI tray menu.

pub mod canvas;
pub mod canvas_fast;
mod font_chain;
pub mod main_delta;
pub mod main_editor_render;
mod main_key_state;
pub mod main_modal_render;
pub mod main_model;
pub mod main_overlays;
pub mod main_preview_render;
pub mod main_render;
pub mod main_rows;
pub mod main_state;
pub mod prefs_model;
pub mod prefs_render;
pub mod prefs_shortcuts_tab;
pub mod prefs_state;
pub mod prefs_tabs;
mod sni_dbusmenu;
pub mod sni_icon;
pub mod sni_tray;
pub mod sni_watcher;
pub mod text;
pub mod tray_menu_model;
pub mod tray_menu_render;
pub mod video_render;
pub mod wayland_popup;
mod wayland_shm_pool;
mod wayland_win_input;
pub mod wayland_win_state;
pub mod wayland_window;
pub mod widgets;

#[cfg(test)]
mod main_tests;
#[cfg(test)]
mod overlay_tests;
#[cfg(test)]
mod prefs_tests;
#[cfg(test)]
mod tray_tests;

pub const CRATE_NAME: &str = "copyr-ui";

pub use canvas::{
    blit_rgba_actual_clipped, blit_rgba_scaled, blit_rgba_scaled_cached, dark_palette,
    fill_rounded_rect, hit_test, pixmap_rgba_to_wl_argb8888, rect_contains, rgba,
    stroke_rounded_rect, HitTarget, ThemePalette, UiRect,
};
pub use canvas_fast::{
    fill_solid_phys_rect, logical_rect_to_phys, merge_damage_rects,
    pixmap_rgba_to_wl_argb8888_rect, PhysRect,
};
pub use main_delta::{render_main_window_delta, MainRenderCache};
pub use main_model::{
    decode_png_thumb, format_byte_size, format_short_time, init_main_view_state, is_inline_editing,
    row_height_for_item, row_top_offset, total_list_height, visible_items, DecodedThumb,
    MainCommand, MainEvent, MainViewState,
};
pub use main_overlays::{
    build_clipboard_modal_rows, build_context_menu_entries, build_item_metadata_rows,
    default_png_export_name, export_png_atomically, source_label, wrap_text_lines,
    wrap_text_ranges, wrap_text_ranges_cached, wrap_text_ranges_cached_keyed,
    ClipboardSnapshotView, ContextMenuAction, ContextMenuState, DetailModal, PreviewZoomMode,
};
pub use main_preview_render::compute_main_layout;
pub use main_render::{
    render_main_window, render_main_window_with_previews, render_main_window_with_previews_filtered,
};
pub use main_state::reduce_main_event;
pub use prefs_model::{
    all_shortcut_conflicts, build_saved_config, filtered_app_rows, filtered_global_rows,
    init_prefs_state, BoolOption, CaptureModal, NumericStep, PrefsCommand, PrefsEvent, PrefsState,
    PrefsTab, ShortcutRowView, ShortcutTarget,
};
pub use prefs_render::render_prefs_window;
pub use prefs_state::reduce_prefs_event;
pub use sni_icon::{
    build_sni_icon_pixmaps, build_sni_icon_pixmaps_with_recording, build_tray_menu_entries,
    render_clipboard_icon_argb32, render_clipboard_icon_argb32_with_state, tray_action_for_menu_id,
    TrayAction, TrayMenuEntry,
};
pub use sni_tray::{
    shutdown_sni_tray, sni_bus_name, spawn_sni_tray, update_sni_recording_state,
    update_sni_storing_state, SniTrayError, SniTrayHandle,
};
pub use sni_watcher::{
    should_reregister_for_owner_change, watcher_retry_delays_ms, WATCHER_BUS_NAME,
};
pub use text::{draw_text_line, for_each_char_advance, measure_text, system_font_chain};
pub use tray_menu_model::{
    init_tray_menu_state, reduce_tray_menu_event, tray_popup_height, tray_row_height,
    tray_visible_items, TrayMenuCommand, TrayMenuEvent, TrayMenuState,
};
pub use tray_menu_render::render_tray_menu;
pub use wayland_popup::run_wayland_popup;
pub use wayland_win_state::WindowInputEvent;
pub use wayland_window::{
    create_window_close_pair, request_window_close, request_window_redraw, run_wayland_window,
    run_wayland_window_controllable, run_wayland_window_dirty, run_wayland_window_with_delay,
    window_redraw_pending, UiWindowError, WindowCloseHandle, WindowCloseReceiver, WindowControl,
};
pub use widgets::{draw_button, draw_input_box, draw_stepper_row, draw_toggle_row};
