//! Pure HiDPI renderer for `F2` in-place row editing and `Ctrl+N` top inline item creation.

use tiny_skia::Pixmap;

use crate::canvas::{fill_rounded_rect, stroke_rounded_rect, HitTarget, ThemePalette, UiRect};
use crate::main_model::MainEvent;
use crate::main_overlays::wrap_text_lines;
use crate::text::draw_text_line;
use crate::widgets::draw_button;

pub const INLINE_EDITOR_HEIGHT: f32 = 136.0;

/// Render an in-place (`F2`) or top new-item (`Ctrl+N`) multiline inline editor card.
#[allow(clippy::too_many_arguments)]
pub fn render_inline_editor_card(
    pixmap: &mut Pixmap,
    rect: UiRect,
    title: &str,
    buffer: &str,
    scale: f32,
    pal: &ThemePalette,
    hits: &mut Vec<HitTarget<MainEvent>>,
) {
    fill_rounded_rect(pixmap, rect, 8.0, pal.card_hover, scale);
    stroke_rounded_rect(pixmap, rect, 8.0, 1.8, pal.accent, scale);

    draw_text_line(
        pixmap,
        title,
        rect.x + 12.0,
        rect.y + 8.0,
        12.0,
        rect.w - 160.0,
        pal.accent,
        scale,
    );

    let cancel_rect = UiRect {
        x: rect.x + rect.w - 64.0,
        y: rect.y + 6.0,
        w: 54.0,
        h: 24.0,
    };
    let save_rect = UiRect {
        x: cancel_rect.x - 62.0,
        y: rect.y + 6.0,
        w: 56.0,
        h: 24.0,
    };
    draw_button(pixmap, save_rect, "保存", true, false, scale, pal);
    draw_button(pixmap, cancel_rect, "取消", false, false, scale, pal);
    hits.push(HitTarget {
        rect: save_rect,
        event: MainEvent::SaveInlineEdit,
    });
    hits.push(HitTarget {
        rect: cancel_rect,
        event: MainEvent::CancelInlineEdit,
    });

    let box_rect = UiRect {
        x: rect.x + 10.0,
        y: rect.y + 34.0,
        w: (rect.w - 20.0).max(80.0),
        h: (rect.h - 58.0).max(40.0),
    };
    fill_rounded_rect(pixmap, box_rect, 6.0, pal.surface, scale);
    stroke_rounded_rect(pixmap, box_rect, 6.0, 1.0, pal.border, scale);

    let wrapped = wrap_text_lines(buffer, box_rect.w - 16.0, 12.5);
    let max_lines = ((box_rect.h - 10.0) / 18.0).floor().max(1.0) as usize;
    let start = wrapped.len().saturating_sub(max_lines);
    for (idx, line) in wrapped[start..].iter().enumerate() {
        let with_caret = if idx + 1 == wrapped[start..].len() {
            format!("{line}▏")
        } else {
            line.clone()
        };
        draw_text_line(
            pixmap,
            &with_caret,
            box_rect.x + 8.0,
            box_rect.y + 6.0 + (idx as f32) * 18.0,
            12.5,
            box_rect.w - 16.0,
            pal.text_primary,
            scale,
        );
    }

    draw_text_line(
        pixmap,
        "F2 / Ctrl+Enter 保存 · Enter 换行 · Esc 放弃",
        rect.x + 12.0,
        rect.y + rect.h - 18.0,
        10.5,
        rect.w - 24.0,
        pal.text_muted,
        scale,
    );
}
