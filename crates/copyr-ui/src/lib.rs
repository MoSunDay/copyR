//! Pure Wayland main history window, preview/editor, shortcut settings, and SNI tray menu.

pub mod canvas;
pub mod prefs_model;
pub mod prefs_render;
pub mod prefs_shortcuts_tab;
pub mod prefs_state;
pub mod prefs_tabs;
pub mod text;
pub mod widgets;

#[cfg(test)]
mod prefs_tests;

pub const CRATE_NAME: &str = "copyr-ui";

pub use canvas::{
    blit_rgba_scaled, dark_palette, fill_rounded_rect, hit_test, pixmap_rgba_to_wl_argb8888,
    rect_contains, rgba, stroke_rounded_rect, HitTarget, ThemePalette, UiRect,
};
pub use prefs_model::{
    all_shortcut_conflicts, build_saved_config, filtered_app_rows, filtered_global_rows,
    init_prefs_state, BoolOption, CaptureModal, NumericStep, PrefsCommand, PrefsEvent, PrefsState,
    PrefsTab, ShortcutRowView, ShortcutTarget,
};
pub use prefs_render::render_prefs_window;
pub use prefs_state::reduce_prefs_event;
pub use text::{draw_text_line, measure_text, system_font_chain};
pub use widgets::{draw_button, draw_input_box, draw_stepper_row, draw_toggle_row};
