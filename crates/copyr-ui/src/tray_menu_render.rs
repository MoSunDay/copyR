//! Pure HiDPI renderer for the borderless CopyQ-style `Alt+S` quick history popup menu.

use std::collections::HashMap;

use copyr_core::{HistoryState, ItemContent, ItemSource};
use tiny_skia::Pixmap;

use crate::canvas::{
    blit_rgba_scaled_cached, dark_palette, fill_rounded_rect, stroke_rounded_rect, HitTarget,
    UiRect,
};
use crate::main_model::{format_byte_size, DecodedThumb};
use crate::main_rows::fit_rect;
use crate::text::draw_text_line;
use crate::tray_menu_model::{tray_row_height, tray_visible_items, TrayMenuEvent, TrayMenuState};
use crate::video_render::draw_tray_video_row;
use crate::widgets::{draw_button, draw_input_box};

const PAD: f32 = 10.0;
const FILTER_H: f32 = 30.0;
const FOOTER_H: f32 = 38.0;

/// Render the compact borderless `Alt+S` quick history menu and return clickable [`HitTarget`]s.
pub fn render_tray_menu(
    pixmap: &mut Pixmap,
    width: f32,
    height: f32,
    scale: f32,
    state: &TrayMenuState,
    history: &HistoryState,
    thumbs: &HashMap<String, DecodedThumb>,
) -> Vec<HitTarget<TrayMenuEvent>> {
    let pal = dark_palette();
    pixmap.fill(tiny_skia::Color::TRANSPARENT);
    let mut hits = Vec::new();

    let shell = UiRect {
        x: 1.0,
        y: 1.0,
        w: (width - 2.0).max(120.0),
        h: (height - 2.0).max(120.0),
    };
    fill_rounded_rect(pixmap, shell, 10.0, pal.bg, scale);
    stroke_rounded_rect(pixmap, shell, 10.0, 1.5, pal.accent, scale);

    let filter_rect = UiRect {
        x: PAD,
        y: PAD,
        w: width - PAD * 2.0,
        h: FILTER_H,
    };
    draw_input_box(
        pixmap,
        filter_rect,
        &state.filter_query,
        "Alt+S 快捷历史 — 按 1..9 选择或打字过滤…",
        true,
        scale,
        &pal,
    );

    let visible = tray_visible_items(state, history);
    let list_top = PAD + FILTER_H + 8.0;
    let list_bottom = height - FOOTER_H - 8.0;
    let avail_h = (list_bottom - list_top).max(40.0);
    let mut y = list_top;

    // Scroll viewport window so `state.selected_pos` stays visible when tray_items overflows 620px.
    let mut start_idx = 0usize;
    let sel = state.selected_pos.min(visible.len().saturating_sub(1));
    if !visible.is_empty() {
        let mut h_sum = 0.0f32;
        for (i, &(_, item)) in visible.iter().enumerate().take(sel + 1) {
            h_sum += tray_row_height(item, state.show_images) + if i > 0 { 4.0 } else { 0.0 };
        }
        while h_sum > avail_h && start_idx < sel {
            h_sum -= tray_row_height(visible[start_idx].1, state.show_images) + 4.0;
            start_idx += 1;
        }
    }

    if visible.is_empty() {
        draw_text_line(
            pixmap,
            "暂无匹配历史条目",
            PAD + 8.0,
            y + 10.0,
            12.5,
            width - PAD * 2.0 - 16.0,
            pal.text_muted,
            scale,
        );
    } else {
        for (idx, &(_, item)) in visible.iter().enumerate().skip(start_idx) {
            let row_h = tray_row_height(item, state.show_images);
            if y + row_h > list_bottom {
                break;
            }
            let row = UiRect {
                x: PAD,
                y,
                w: width - PAD * 2.0,
                h: row_h,
            };
            let selected = idx == state.selected_pos;
            fill_rounded_rect(
                pixmap,
                row,
                6.0,
                if selected { pal.card_hover } else { pal.card },
                scale,
            );
            if selected {
                stroke_rounded_rect(pixmap, row, 6.0, 1.2, pal.accent, scale);
            }

            let num = if state.row_index_from_one {
                idx + 1
            } else {
                idx
            };
            let badge = UiRect {
                x: row.x + 6.0,
                y: row.y + (row.h - 20.0) * 0.5,
                w: 22.0,
                h: 20.0,
            };
            fill_rounded_rect(
                pixmap,
                badge,
                4.0,
                if selected {
                    pal.accent_soft
                } else {
                    pal.surface
                },
                scale,
            );
            draw_text_line(
                pixmap,
                &format!("{num}"),
                badge.x + 7.0,
                badge.y + 3.0,
                11.5,
                16.0,
                if selected { pal.accent } else { pal.text_muted },
                scale,
            );

            let cx = badge.x + badge.w + 8.0;
            let cw = (row.w - 44.0).max(80.0);
            match &item.content {
                ItemContent::Text { preview, .. } => {
                    let single = preview.lines().next().unwrap_or("").trim();
                    let label = if item.pinned {
                        format!("[置顶] {single}")
                    } else {
                        single.to_string()
                    };
                    draw_text_line(
                        pixmap,
                        &label,
                        cx,
                        row.y + (row.h - 16.0) * 0.5,
                        12.5,
                        cw,
                        pal.text_primary,
                        scale,
                    );
                }
                ItemContent::Image { meta } => {
                    if state.show_images {
                        let tbox = UiRect {
                            x: cx,
                            y: row.y + 5.0,
                            w: 58.0,
                            h: row.h - 10.0,
                        };
                        fill_rounded_rect(pixmap, tbox, 4.0, pal.surface, scale);
                        if let Some(decoded) = thumbs.get(item.content_hash.as_str()) {
                            let fitted = fit_rect(decoded.width, decoded.height, tbox);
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
                        stroke_rounded_rect(pixmap, tbox, 4.0, 1.0, pal.border, scale);
                        let tx = tbox.x + tbox.w + 8.0;
                        let tw = (cw - tbox.w - 8.0).max(60.0);
                        let kind = if item.source == ItemSource::Screenshot {
                            "截图"
                        } else {
                            "图片"
                        };
                        draw_text_line(
                            pixmap,
                            &format!("{kind} · {}×{}", meta.width, meta.height),
                            tx,
                            row.y + 8.0,
                            12.0,
                            tw,
                            pal.accent,
                            scale,
                        );
                        draw_text_line(
                            pixmap,
                            &format_byte_size(meta.byte_len),
                            tx,
                            row.y + 28.0,
                            11.0,
                            tw,
                            pal.text_muted,
                            scale,
                        );
                    } else {
                        draw_text_line(
                            pixmap,
                            &format!(
                                "[图片 {}×{} · {}]",
                                meta.width,
                                meta.height,
                                format_byte_size(meta.byte_len)
                            ),
                            cx,
                            row.y + 9.0,
                            12.0,
                            cw,
                            pal.accent,
                            scale,
                        );
                    }
                }
                ItemContent::Video { meta } => {
                    draw_tray_video_row(
                        pixmap,
                        row,
                        cx,
                        cw,
                        state.show_images,
                        item,
                        meta,
                        thumbs,
                        scale,
                        &pal,
                    );
                }
            }

            hits.push(HitTarget {
                rect: row,
                event: TrayMenuEvent::ClickRow(idx),
            });
            y += row_h + 4.0;
        }
    }

    let fy = height - FOOTER_H;
    let bw = ((width - PAD * 2.0 - 18.0) / 4.0).max(60.0);
    let actions = [
        ("截屏", TrayMenuEvent::ActionScreenshot, false),
        (
            if state.recording_active {
                "停录"
            } else {
                "录屏"
            },
            TrayMenuEvent::ActionRecord,
            state.recording_active,
        ),
        ("主窗口", TrayMenuEvent::ActionShowMain, false),
        (
            if state.storing_enabled {
                "暂停"
            } else {
                "恢复"
            },
            TrayMenuEvent::ActionToggleStoring,
            !state.storing_enabled,
        ),
    ];
    for (i, (label, event, danger)) in actions.into_iter().enumerate() {
        let rect = UiRect {
            x: PAD + (i as f32) * (bw + 6.0),
            y: fy + 2.0,
            w: bw,
            h: 28.0,
        };
        draw_button(pixmap, rect, label, false, danger, scale, &pal);
        hits.push(HitTarget { rect, event });
    }

    hits
}
