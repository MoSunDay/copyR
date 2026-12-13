//! Shortcuts configuration tab renderer (filter bar, Wayland backend banner, dual shortcut lists).

use copyr_hotkeys::format_shortcut;
use tiny_skia::Pixmap;

use crate::canvas::{fill_rounded_rect, stroke_rounded_rect, HitTarget, ThemePalette, UiRect};
use crate::prefs_model::{
    filtered_app_rows, filtered_global_rows, PrefsEvent, PrefsState, ShortcutRowView,
};
use crate::text::{draw_text_line, measure_text};
use crate::widgets::{draw_button, draw_input_box};

pub(crate) fn draw_shortcuts_tab(
    pixmap: &mut Pixmap,
    area: UiRect,
    scale: f32,
    state: &PrefsState,
    pal: &ThemePalette,
    hits: &mut Vec<HitTarget<PrefsEvent>>,
) {
    let filter_rect = UiRect {
        x: area.x,
        y: area.y,
        w: area.w,
        h: 34.0,
    };
    draw_input_box(
        pixmap,
        filter_rect,
        &state.shortcut_filter,
        "输入动作名或快捷键过滤（如 截图 / Alt+S / F2）…",
        state.filter_focused,
        scale,
        pal,
    );
    hits.push(HitTarget {
        rect: filter_rect,
        event: PrefsEvent::FocusFilter(true),
    });

    draw_text_line(
        pixmap,
        &format!("全局快捷键后端：{}", state.backend_label),
        area.x + 2.0,
        area.y + 40.0,
        12.0,
        area.w - 4.0,
        pal.text_secondary,
        scale,
    );

    let list_top = area.y + 62.0;
    let list_bottom = area.y + area.h;
    let mut y = list_top - state.scroll_y;

    let global_rows = filtered_global_rows(state);
    y = draw_shortcut_section(
        pixmap,
        "全局快捷键（系统级热键）",
        &global_rows,
        area.x,
        area.w,
        list_top,
        list_bottom,
        y,
        scale,
        pal,
        hits,
    );

    let app_rows = filtered_app_rows(state);
    let _ = draw_shortcut_section(
        pixmap,
        "应用内快捷键（CopyQ 同款）",
        &app_rows,
        area.x,
        area.w,
        list_top,
        list_bottom,
        y + 8.0,
        scale,
        pal,
        hits,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_shortcut_section(
    pixmap: &mut Pixmap,
    title: &str,
    rows: &[ShortcutRowView],
    x: f32,
    w: f32,
    clip_top: f32,
    clip_bottom: f32,
    mut y: f32,
    scale: f32,
    pal: &ThemePalette,
    hits: &mut Vec<HitTarget<PrefsEvent>>,
) -> f32 {
    if y >= clip_top - 24.0 && y + 24.0 <= clip_bottom {
        draw_text_line(pixmap, title, x + 2.0, y + 4.0, 12.5, w, pal.accent, scale);
    }
    y += 26.0;

    for row in rows {
        let has_conflict = !row.conflict_labels.is_empty();
        let row_h = if has_conflict { 52.0 } else { 36.0 };
        if y >= clip_top - 2.0 && y + row_h <= clip_bottom + 2.0 {
            draw_shortcut_row(pixmap, row, x, y, w, row_h, has_conflict, scale, pal, hits);
        }
        y += row_h + 6.0;
    }
    y
}

#[allow(clippy::too_many_arguments)]
fn draw_shortcut_row(
    pixmap: &mut Pixmap,
    row: &ShortcutRowView,
    x: f32,
    y: f32,
    w: f32,
    row_h: f32,
    has_conflict: bool,
    scale: f32,
    pal: &ThemePalette,
    hits: &mut Vec<HitTarget<PrefsEvent>>,
) {
    let rect = UiRect { x, y, w, h: row_h };
    fill_rounded_rect(
        pixmap,
        rect,
        7.0,
        if has_conflict {
            pal.danger_soft
        } else {
            pal.card
        },
        scale,
    );
    if has_conflict {
        stroke_rounded_rect(pixmap, rect, 7.0, 1.2, pal.danger, scale);
    }

    draw_text_line(
        pixmap,
        row.label_zh,
        x + 12.0,
        y + 10.0,
        13.0,
        (w * 0.42).max(120.0),
        pal.text_primary,
        scale,
    );
    if has_conflict {
        let warn = format!("冲突：与「{}」重复", row.conflict_labels.join("、"));
        draw_text_line(
            pixmap,
            &warn,
            x + 12.0,
            y + 31.0,
            11.5,
            w - 24.0,
            pal.danger,
            scale,
        );
    }

    let mut bx = x + w - 10.0;
    let add_rect = UiRect {
        x: bx - 54.0,
        y: y + 6.0,
        w: 54.0,
        h: 24.0,
    };
    draw_button(pixmap, add_rect, "+ 录制", false, false, scale, pal);
    hits.push(HitTarget {
        rect: add_rect,
        event: PrefsEvent::OpenCapture {
            target: row.target,
            slot_index: None,
        },
    });
    bx -= 60.0;

    for (slot_idx, sc) in row.bindings.iter().enumerate().rev() {
        let text = format_shortcut(sc);
        let pw = (measure_text(&text, 12.0) + 20.0).max(46.0);
        let pill = UiRect {
            x: bx - pw,
            y: y + 6.0,
            w: pw,
            h: 24.0,
        };
        if pill.x < x + w * 0.44 {
            break;
        }
        fill_rounded_rect(pixmap, pill, 6.0, pal.surface, scale);
        stroke_rounded_rect(
            pixmap,
            pill,
            6.0,
            1.0,
            if has_conflict { pal.danger } else { pal.border },
            scale,
        );
        draw_text_line(
            pixmap,
            &text,
            pill.x + 10.0,
            pill.y + 5.0,
            12.0,
            pill.w - 14.0,
            pal.text_primary,
            scale,
        );
        hits.push(HitTarget {
            rect: pill,
            event: PrefsEvent::OpenCapture {
                target: row.target,
                slot_index: Some(slot_idx),
            },
        });
        bx -= pw + 6.0;
    }
}
