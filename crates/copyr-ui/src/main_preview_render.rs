//! Pure HiDPI renderer for the collapsible `F7` text/image preview pane.

use std::collections::HashMap;

use copyr_core::{ClipboardItem, ItemContent};
use tiny_skia::Pixmap;

use crate::canvas::{
    blit_rgba_actual_clipped, blit_rgba_scaled_cached, fill_rounded_rect, stroke_rounded_rect,
    HitTarget, ThemePalette, UiRect,
};
use crate::main_model::{
    format_byte_size, format_short_time, DecodedThumb, MainEvent, MainViewState,
};
use crate::main_overlays::{source_label, wrap_text_ranges_cached_keyed, PreviewZoomMode};
use crate::main_rows::fit_rect;
use crate::text::draw_text_line;
use crate::video_render::render_video_preview;
use crate::widgets::draw_button;

const WIDE_SPLIT_THRESHOLD: f32 = 760.0;
const SPLIT_GAP: f32 = 10.0;

/// Compute the main list rectangle and optional `F7` preview rectangle (right split on wide
/// windows `>= 760px`, bottom split on narrow windows).
pub fn compute_main_layout(
    content_area: UiRect,
    window_width: f32,
    show_preview: bool,
) -> (UiRect, Option<UiRect>) {
    if !show_preview {
        return (content_area, None);
    }
    if window_width >= WIDE_SPLIT_THRESHOLD {
        let preview_w = (content_area.w * 0.44).clamp(260.0, 520.0);
        let list_w = (content_area.w - preview_w - SPLIT_GAP).max(200.0);
        let list_rect = UiRect {
            x: content_area.x,
            y: content_area.y,
            w: list_w,
            h: content_area.h,
        };
        let preview_rect = UiRect {
            x: content_area.x + list_w + SPLIT_GAP,
            y: content_area.y,
            w: (content_area.w - list_w - SPLIT_GAP).max(160.0),
            h: content_area.h,
        };
        (list_rect, Some(preview_rect))
    } else {
        let preview_h = (content_area.h * 0.42).clamp(160.0, 360.0);
        let list_h = (content_area.h - preview_h - SPLIT_GAP).max(100.0);
        let list_rect = UiRect {
            x: content_area.x,
            y: content_area.y,
            w: content_area.w,
            h: list_h,
        };
        let preview_rect = UiRect {
            x: content_area.x,
            y: content_area.y + list_h + SPLIT_GAP,
            w: content_area.w,
            h: (content_area.h - list_h - SPLIT_GAP).max(120.0),
        };
        (list_rect, Some(preview_rect))
    }
}

/// Compute the maximum valid vertical scroll offset for the `F7` preview pane (Bug #6).
pub(crate) fn max_preview_scroll(
    state: &MainViewState,
    selected_item: Option<&ClipboardItem>,
) -> f32 {
    if !state.show_preview {
        return 0.0;
    }
    let Some(item) = selected_item else {
        return 0.0;
    };
    let width = state.window_width as f32;
    let height = state.window_height as f32;
    let content_area = UiRect {
        x: 12.0,
        y: 56.0,
        w: (width - 24.0).max(200.0),
        h: (height - 90.0).max(60.0),
    };
    let (_, Some(area)) = compute_main_layout(content_area, width, true) else {
        return 0.0;
    };
    match &item.content {
        ItemContent::Text { body, .. } => {
            let body_w = (area.w - 20.0).max(80.0);
            let body_h = (area.h - 48.0).max(40.0);
            let ranges = wrap_text_ranges_cached_keyed(
                item.content_hash.as_str(),
                body,
                body_w - 16.0,
                12.5,
            );
            let total_h = 8.0 + (ranges.len() as f32) * 19.0 + 10.0;
            (total_h - body_h).max(0.0)
        }
        ItemContent::Image { meta } if state.preview_zoom == PreviewZoomMode::ActualSize => {
            let img_h = (area.h - 70.0).max(60.0);
            (meta.height as f32 - img_h).max(0.0)
        }
        _ => 0.0,
    }
}

/// Render the collapsible `F7` preview pane (full scrollable text or full-res/1:1 image).
#[allow(clippy::too_many_arguments)]
pub fn render_preview_pane(
    pixmap: &mut Pixmap,
    area: UiRect,
    scale: f32,
    state: &MainViewState,
    selected_item: Option<&ClipboardItem>,
    thumbs: &HashMap<String, DecodedThumb>,
    full_images: &HashMap<String, DecodedThumb>,
    pal: &ThemePalette,
    hits: &mut Vec<HitTarget<MainEvent>>,
) {
    fill_rounded_rect(pixmap, area, 8.0, pal.surface, scale);
    stroke_rounded_rect(pixmap, area, 8.0, 1.0, pal.border, scale);

    let Some(item) = selected_item else {
        draw_text_line(
            pixmap,
            "未选中条目",
            area.x + 14.0,
            area.y + 18.0,
            13.0,
            area.w - 28.0,
            pal.text_muted,
            scale,
        );
        return;
    };

    match &item.content {
        ItemContent::Text {
            body,
            char_count,
            line_count,
            ..
        } => render_text_preview(
            pixmap,
            area,
            scale,
            state.preview_scroll_y,
            item.content_hash.as_str(),
            body,
            *char_count,
            *line_count,
            item.updated_at_ms,
            pal,
            hits,
        ),
        ItemContent::Image { meta } => {
            let decoded = full_images
                .get(item.content_hash.as_str())
                .or_else(|| thumbs.get(item.content_hash.as_str()));
            render_image_preview(
                pixmap,
                area,
                scale,
                state,
                item,
                meta.width,
                meta.height,
                meta.byte_len,
                decoded,
                pal,
                hits,
            );
        }
        ItemContent::Video { meta } => {
            let poster = thumbs.get(item.content_hash.as_str());
            render_video_preview(pixmap, area, scale, item, meta, poster, pal, hits);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_text_preview(
    pixmap: &mut Pixmap,
    area: UiRect,
    scale: f32,
    scroll_y: f32,
    content_hash: &str,
    body: &str,
    char_count: usize,
    line_count: usize,
    updated_at_ms: u64,
    pal: &ThemePalette,
    hits: &mut Vec<HitTarget<MainEvent>>,
) {
    let header_meta = format!(
        "文本预览 · {char_count} 字 · {line_count} 行 · {}",
        format_short_time(updated_at_ms)
    );
    draw_text_line(
        pixmap,
        &header_meta,
        area.x + 12.0,
        area.y + 12.0,
        12.0,
        area.w - 134.0,
        pal.accent,
        scale,
    );

    let edit_rect = UiRect {
        x: area.x + area.w - 60.0,
        y: area.y + 7.0,
        w: 50.0,
        h: 24.0,
    };
    let copy_rect = UiRect {
        x: edit_rect.x - 56.0,
        y: area.y + 7.0,
        w: 50.0,
        h: 24.0,
    };
    draw_button(pixmap, copy_rect, "复制", false, false, scale, pal);
    draw_button(pixmap, edit_rect, "编辑", false, false, scale, pal);
    hits.push(HitTarget {
        rect: copy_rect,
        event: MainEvent::CopyCurrentItem,
    });
    hits.push(HitTarget {
        rect: edit_rect,
        event: MainEvent::EditCurrentItem,
    });

    let body_rect = UiRect {
        x: area.x + 10.0,
        y: area.y + 38.0,
        w: (area.w - 20.0).max(80.0),
        h: (area.h - 48.0).max(40.0),
    };
    fill_rounded_rect(pixmap, body_rect, 6.0, pal.bg, scale);

    let ranges = wrap_text_ranges_cached_keyed(content_hash, body, body_rect.w - 16.0, 12.5);
    let line_h = 19.0;
    let first_idx = ((scroll_y - 8.0).max(0.0) / line_h).floor() as usize;
    let mut y = body_rect.y + 8.0 + (first_idx as f32) * line_h - scroll_y;
    for r in ranges.iter().skip(first_idx) {
        if y > body_rect.y + body_rect.h - 10.0 {
            break;
        }
        draw_text_line(
            pixmap,
            &body[r.clone()],
            body_rect.x + 8.0,
            y,
            12.5,
            body_rect.w - 16.0,
            pal.text_primary,
            scale,
        );
        y += line_h;
    }
}

#[allow(clippy::too_many_arguments)]
fn render_image_preview(
    pixmap: &mut Pixmap,
    area: UiRect,
    scale: f32,
    state: &MainViewState,
    item: &ClipboardItem,
    img_w: u32,
    img_h: u32,
    byte_len: u64,
    decoded: Option<&DecodedThumb>,
    pal: &ThemePalette,
    hits: &mut Vec<HitTarget<MainEvent>>,
) {
    let zoom_label = match state.preview_zoom {
        PreviewZoomMode::Fit => "1:1 原图",
        PreviewZoomMode::ActualSize => "适应窗口",
    };
    let save_rect = UiRect {
        x: area.x + area.w - 92.0,
        y: area.y + 7.0,
        w: 82.0,
        h: 24.0,
    };
    let zoom_rect = UiRect {
        x: save_rect.x - 74.0,
        y: area.y + 7.0,
        w: 68.0,
        h: 24.0,
    };
    draw_text_line(
        pixmap,
        &format!("{} · {img_w}×{img_h}", source_label(item.source)),
        area.x + 12.0,
        area.y + 12.0,
        12.0,
        (zoom_rect.x - area.x - 16.0).max(40.0),
        pal.accent,
        scale,
    );
    draw_button(
        pixmap,
        zoom_rect,
        zoom_label,
        state.preview_zoom == PreviewZoomMode::ActualSize,
        false,
        scale,
        pal,
    );
    draw_button(pixmap, save_rect, "另存为 PNG", true, false, scale, pal);
    hits.push(HitTarget {
        rect: zoom_rect,
        event: MainEvent::TogglePreviewZoom,
    });
    hits.push(HitTarget {
        rect: save_rect,
        event: MainEvent::SaveSelectedImagePng,
    });

    let img_box = UiRect {
        x: area.x + 10.0,
        y: area.y + 38.0,
        w: (area.w - 20.0).max(80.0),
        h: (area.h - 68.0).max(60.0),
    };
    fill_rounded_rect(pixmap, img_box, 6.0, pal.bg, scale);
    if let Some(img) = decoded {
        match state.preview_zoom {
            PreviewZoomMode::Fit => {
                let fitted = fit_rect(img.width, img.height, img_box);
                blit_rgba_scaled_cached(
                    pixmap,
                    item.content_hash.as_str(),
                    &img.rgba,
                    img.width,
                    img.height,
                    fitted,
                    scale,
                );
            }
            PreviewZoomMode::ActualSize => {
                blit_rgba_actual_clipped(
                    pixmap,
                    &img.rgba,
                    img.width,
                    img.height,
                    img_box,
                    state.preview_scroll_y,
                    scale,
                );
            }
        }
    } else {
        draw_text_line(
            pixmap,
            "正在加载原图…",
            img_box.x + 12.0,
            img_box.y + 18.0,
            12.5,
            img_box.w - 24.0,
            pal.text_muted,
            scale,
        );
    }
    stroke_rounded_rect(pixmap, img_box, 6.0, 1.0, pal.border, scale);

    let footer = format!(
        "体积 {} · 捕获时间 {} · 缩放模式 {}",
        format_byte_size(byte_len),
        format_short_time(item.created_at_ms),
        if state.preview_zoom == PreviewZoomMode::Fit {
            "自适应"
        } else {
            "1:1 像素"
        }
    );
    draw_text_line(
        pixmap,
        &footer,
        area.x + 12.0,
        area.y + area.h - 20.0,
        11.0,
        area.w - 24.0,
        pal.text_muted,
        scale,
    );
}
