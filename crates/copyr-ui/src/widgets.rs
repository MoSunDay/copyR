//! Reusable pure-Rust HiDPI UI widgets (buttons, toggle rows, numeric steppers, input bars).

use tiny_skia::Pixmap;

use crate::canvas::{fill_rounded_rect, stroke_rounded_rect, HitTarget, ThemePalette, UiRect};
use crate::text::{draw_text_line, measure_text};

/// Draw a rounded clickable button with centered label.
#[allow(clippy::too_many_arguments)]
pub fn draw_button(
    pixmap: &mut Pixmap,
    rect: UiRect,
    label: &str,
    primary: bool,
    danger: bool,
    scale: f32,
    pal: &ThemePalette,
) {
    let fill = if primary {
        pal.accent
    } else if danger {
        pal.danger_soft
    } else {
        pal.card_hover
    };
    fill_rounded_rect(pixmap, rect, 7.0, fill, scale);
    if danger {
        stroke_rounded_rect(pixmap, rect, 7.0, 1.0, pal.danger, scale);
    }
    let tw = measure_text(label, 12.5);
    let tx = rect.x + ((rect.w - tw) * 0.5).max(4.0);
    let ty = rect.y + ((rect.h - 14.0) * 0.5).max(3.0);
    draw_text_line(
        pixmap,
        label,
        tx,
        ty,
        12.5,
        rect.w - 8.0,
        if danger { pal.danger } else { pal.text_primary },
        scale,
    );
}

/// Draw a text-input / search box with placeholder styling and focus highlight.
#[allow(clippy::too_many_arguments)]
pub fn draw_input_box(
    pixmap: &mut Pixmap,
    rect: UiRect,
    value: &str,
    placeholder: &str,
    focused: bool,
    scale: f32,
    pal: &ThemePalette,
) {
    fill_rounded_rect(pixmap, rect, 8.0, pal.card, scale);
    stroke_rounded_rect(
        pixmap,
        rect,
        8.0,
        1.2,
        if focused { pal.accent } else { pal.border },
        scale,
    );
    let label = if value.is_empty() { placeholder } else { value };
    draw_text_line(
        pixmap,
        label,
        rect.x + 12.0,
        rect.y + ((rect.h - 15.0) * 0.5).max(4.0),
        13.0,
        rect.w - 24.0,
        if value.is_empty() {
            pal.text_muted
        } else {
            pal.text_primary
        },
        scale,
    );
}

/// Draw a boolean switch row inside a clipped content area and emit its hit target.
#[allow(clippy::too_many_arguments)]
pub fn draw_toggle_row<E>(
    pixmap: &mut Pixmap,
    area: UiRect,
    y: f32,
    label: &str,
    checked: bool,
    event: E,
    scale: f32,
    pal: &ThemePalette,
    hits: &mut Vec<HitTarget<E>>,
) -> f32 {
    let row_h = 36.0;
    if y >= area.y - 2.0 && y + row_h <= area.y + area.h + 2.0 {
        let row = UiRect {
            x: area.x,
            y,
            w: area.w,
            h: row_h,
        };
        fill_rounded_rect(pixmap, row, 7.0, pal.card, scale);
        draw_text_line(
            pixmap,
            label,
            row.x + 12.0,
            row.y + 10.0,
            13.0,
            row.w - 78.0,
            pal.text_primary,
            scale,
        );
        let pill = UiRect {
            x: row.x + row.w - 54.0,
            y: row.y + 7.0,
            w: 42.0,
            h: 22.0,
        };
        fill_rounded_rect(
            pixmap,
            pill,
            11.0,
            if checked { pal.accent } else { pal.surface },
            scale,
        );
        let knob_x = if checked { pill.x + 22.0 } else { pill.x + 3.0 };
        fill_rounded_rect(
            pixmap,
            UiRect {
                x: knob_x,
                y: pill.y + 3.0,
                w: 16.0,
                h: 16.0,
            },
            8.0,
            pal.text_primary,
            scale,
        );
        hits.push(HitTarget { rect: row, event });
    }
    y + row_h + 6.0
}

/// Draw a numeric `- / value / +` stepper row inside a clipped content area.
#[allow(clippy::too_many_arguments)]
pub fn draw_stepper_row<E>(
    pixmap: &mut Pixmap,
    area: UiRect,
    y: f32,
    label: &str,
    value_text: &str,
    dec_event: E,
    inc_event: E,
    scale: f32,
    pal: &ThemePalette,
    hits: &mut Vec<HitTarget<E>>,
) -> f32 {
    let row_h = 38.0;
    if y >= area.y - 2.0 && y + row_h <= area.y + area.h + 2.0 {
        let row = UiRect {
            x: area.x,
            y,
            w: area.w,
            h: row_h,
        };
        fill_rounded_rect(pixmap, row, 7.0, pal.card, scale);
        draw_text_line(
            pixmap,
            label,
            row.x + 12.0,
            row.y + 11.0,
            13.0,
            row.w - 170.0,
            pal.text_primary,
            scale,
        );
        let inc_rect = UiRect {
            x: row.x + row.w - 36.0,
            y: row.y + 7.0,
            w: 26.0,
            h: 24.0,
        };
        let dec_rect = UiRect {
            x: row.x + row.w - 134.0,
            y: row.y + 7.0,
            w: 26.0,
            h: 24.0,
        };
        draw_button(pixmap, dec_rect, "-", false, false, scale, pal);
        draw_text_line(
            pixmap,
            value_text,
            dec_rect.x + 32.0,
            row.y + 11.0,
            13.0,
            64.0,
            pal.text_primary,
            scale,
        );
        draw_button(pixmap, inc_rect, "+", false, false, scale, pal);
        hits.push(HitTarget {
            rect: dec_rect,
            event: dec_event,
        });
        hits.push(HitTarget {
            rect: inc_rect,
            event: inc_event,
        });
    }
    y + row_h + 6.0
}
