//! Virtual-scrolled history row/card renderers (text + screenshot/image cards).

use std::collections::HashMap;

use copyr_core::{ClipboardItem, ItemContent, ItemSource};
use tiny_skia::Pixmap;

use crate::canvas::{
    blit_rgba_scaled_cached, fill_rounded_rect, stroke_rounded_rect, HitTarget, ThemePalette,
    UiRect,
};
use crate::main_editor_render::{render_inline_editor_card, INLINE_EDITOR_HEIGHT};
use crate::main_model::{
    format_byte_size, format_short_time, row_height_for_item, DecodedThumb, MainEvent,
    MainViewState, ROW_GAP,
};
use crate::text::draw_text_line;
use crate::video_render::draw_video_card_body;

/// Render the visible slice of clipboard history cards inside `area` and append hit targets.
#[allow(clippy::too_many_arguments)]
pub fn draw_history_list(
    pixmap: &mut Pixmap,
    area: UiRect,
    scale: f32,
    state: &MainViewState,
    filtered: &[(usize, &ClipboardItem)],
    thumbs: &HashMap<String, DecodedThumb>,
    pal: &ThemePalette,
    hits: &mut Vec<HitTarget<MainEvent>>,
) {
    if filtered.is_empty() && !state.creating_new_item {
        let msg = if state.filter_query.is_empty() {
            "剪贴板历史为空 — 复制文本或按 Ctrl+Alt+A 截图即可自动记录"
        } else {
            "未找到匹配的历史条目（按 Esc 清空搜索）"
        };
        draw_text_line(
            pixmap,
            msg,
            area.x + 12.0,
            area.y + 24.0,
            13.5,
            area.w - 24.0,
            pal.text_muted,
            scale,
        );
        return;
    }

    let mut y = area.y - state.scroll_y;
    if state.creating_new_item {
        let card = UiRect {
            x: area.x,
            y,
            w: area.w,
            h: INLINE_EDITOR_HEIGHT,
        };
        if y + card.h >= area.y && y <= area.y + area.h {
            render_inline_editor_card(
                pixmap,
                card,
                "新建文本条目 (Ctrl+N)",
                &state.edit_buffer,
                scale,
                pal,
                hits,
            );
        }
        y += INLINE_EDITOR_HEIGHT + ROW_GAP;
    }

    for (fidx, &(orig_idx, item)) in filtered.iter().enumerate() {
        let is_editing_row = state.editing_item_id == Some(item.id);
        let row_h = if is_editing_row {
            INLINE_EDITOR_HEIGHT
        } else {
            row_height_for_item(item)
        };
        if y + row_h < area.y {
            y += row_h + ROW_GAP;
            continue;
        }
        if y > area.y + area.h {
            break;
        }

        let card = UiRect {
            x: area.x,
            y,
            w: area.w,
            h: row_h,
        };
        if is_editing_row {
            render_inline_editor_card(
                pixmap,
                card,
                &format!("编辑条目 #{} (F2)", item.id),
                &state.edit_buffer,
                scale,
                pal,
                hits,
            );
            y += row_h + ROW_GAP;
            continue;
        }
        let is_selected = fidx == state.selected_pos || state.multi_selected_ids.contains(&item.id);
        draw_single_history_card(
            pixmap,
            card,
            orig_idx,
            item,
            is_selected,
            state,
            thumbs,
            scale,
            pal,
        );

        let clipped_hit_y0 = card.y.max(area.y);
        let clipped_hit_y1 = (card.y + card.h).min(area.y + area.h);
        if clipped_hit_y1 > clipped_hit_y0 {
            hits.push(HitTarget {
                rect: UiRect {
                    x: card.x,
                    y: clipped_hit_y0,
                    w: card.w,
                    h: clipped_hit_y1 - clipped_hit_y0,
                },
                event: MainEvent::ClickRow {
                    filtered_idx: fidx,
                    ctrl_held: false,
                    shift_held: false,
                    double_click: false,
                },
            });
        }
        y += row_h + ROW_GAP;
    }
}

/// Render a single non-editing history card into `card` (shared by full render & dirty-row delta).
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_single_history_card(
    pixmap: &mut Pixmap,
    card: UiRect,
    orig_idx: usize,
    item: &ClipboardItem,
    is_selected: bool,
    state: &MainViewState,
    thumbs: &HashMap<String, DecodedThumb>,
    scale: f32,
    pal: &ThemePalette,
) {
    draw_card_frame(pixmap, card, orig_idx, item, is_selected, state, scale, pal);

    let content_x = card.x + 42.0;
    let content_w = (card.w - 54.0).max(80.0);
    match &item.content {
        ItemContent::Text {
            preview,
            char_count,
            line_count,
            ..
        } => {
            draw_text_card_body(
                pixmap,
                card,
                content_x,
                content_w,
                preview,
                *char_count,
                *line_count,
                item.updated_at_ms,
                scale,
                pal,
            );
        }
        ItemContent::Image { meta } => {
            draw_image_card_body(
                pixmap,
                card,
                content_x,
                content_w,
                item,
                meta.width,
                meta.height,
                meta.byte_len,
                thumbs,
                scale,
                pal,
            );
        }
        ItemContent::Video { meta } => {
            draw_video_card_body(
                pixmap, card, content_x, content_w, item, meta, thumbs, scale, pal,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_card_frame(
    pixmap: &mut Pixmap,
    card: UiRect,
    orig_idx: usize,
    item: &ClipboardItem,
    is_selected: bool,
    state: &MainViewState,
    scale: f32,
    pal: &ThemePalette,
) {
    fill_rounded_rect(
        pixmap,
        card,
        8.0,
        if is_selected {
            pal.card_hover
        } else {
            pal.card
        },
        scale,
    );
    if is_selected {
        stroke_rounded_rect(pixmap, card, 8.0, 1.5, pal.accent, scale);
    }

    let display_num = if state.row_index_from_one {
        orig_idx + 1
    } else {
        orig_idx
    };
    draw_text_line(
        pixmap,
        &format!("{display_num}"),
        card.x + 10.0,
        card.y + 10.0,
        12.0,
        28.0,
        pal.text_muted,
        scale,
    );
    if item.pinned {
        draw_text_line(
            pixmap,
            "置顶",
            card.x + 8.0,
            card.y + 30.0,
            10.5,
            32.0,
            pal.accent,
            scale,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text_card_body(
    pixmap: &mut Pixmap,
    card: UiRect,
    content_x: f32,
    content_w: f32,
    preview: &str,
    char_count: usize,
    line_count: usize,
    updated_at_ms: u64,
    scale: f32,
    pal: &ThemePalette,
) {
    let mut lines = preview.lines();
    let l1 = lines.next().unwrap_or("");
    let l2 = lines.next().unwrap_or("");
    draw_text_line(
        pixmap,
        l1,
        content_x,
        card.y + 10.0,
        13.5,
        content_w,
        pal.text_primary,
        scale,
    );
    if !l2.is_empty() {
        draw_text_line(
            pixmap,
            l2,
            content_x,
            card.y + 30.0,
            12.5,
            content_w,
            pal.text_secondary,
            scale,
        );
    }
    let stamp = format_short_time(updated_at_ms);
    let meta = format!("{char_count} 字 · {line_count} 行 · {stamp}");
    draw_text_line(
        pixmap,
        &meta,
        content_x,
        card.y + card.h - 18.0,
        11.0,
        content_w,
        pal.text_muted,
        scale,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_image_card_body(
    pixmap: &mut Pixmap,
    card: UiRect,
    content_x: f32,
    content_w: f32,
    item: &ClipboardItem,
    img_w: u32,
    img_h: u32,
    byte_len: u64,
    thumbs: &HashMap<String, DecodedThumb>,
    scale: f32,
    pal: &ThemePalette,
) {
    let thumb_box = UiRect {
        x: content_x,
        y: card.y + 8.0,
        w: 104.0,
        h: card.h - 16.0,
    };
    fill_rounded_rect(pixmap, thumb_box, 6.0, pal.surface, scale);
    if let Some(decoded) = thumbs.get(item.content_hash.as_str()) {
        let fitted = fit_rect(decoded.width, decoded.height, thumb_box);
        blit_rgba_scaled_cached(
            pixmap,
            item.content_hash.as_str(),
            &decoded.rgba,
            decoded.width,
            decoded.height,
            fitted,
            scale,
        );
    }
    stroke_rounded_rect(pixmap, thumb_box, 6.0, 1.0, pal.border, scale);

    let tx = thumb_box.x + thumb_box.w + 12.0;
    let tw = (content_w - thumb_box.w - 12.0).max(60.0);
    let badge = if item.source == ItemSource::Screenshot {
        "截图 · PNG"
    } else {
        "图片 · PNG"
    };
    draw_text_line(
        pixmap,
        badge,
        tx,
        card.y + 14.0,
        13.0,
        tw,
        pal.accent,
        scale,
    );
    let stamp = format_short_time(item.updated_at_ms);
    let dims = format!("{img_w}×{img_h} · {} · {stamp}", format_byte_size(byte_len));
    draw_text_line(
        pixmap,
        &dims,
        tx,
        card.y + 38.0,
        12.5,
        tw,
        pal.text_primary,
        scale,
    );
    draw_text_line(
        pixmap,
        "Enter 粘贴 · F7 大图预览",
        tx,
        card.y + 60.0,
        11.0,
        tw,
        pal.text_muted,
        scale,
    );
}

/// Fit a source image inside `container` preserving aspect ratio.
pub fn fit_rect(src_w: u32, src_h: u32, container: UiRect) -> UiRect {
    if src_w == 0 || src_h == 0 {
        return container;
    }
    let scale = (container.w / src_w as f32).min(container.h / src_h as f32);
    let w = (src_w as f32 * scale).max(1.0);
    let h = (src_h as f32 * scale).max(1.0);
    UiRect {
        x: container.x + (container.w - w) * 0.5,
        y: container.y + (container.h - h) * 0.5,
        w,
        h,
    }
}
