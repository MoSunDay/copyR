//! Pure HiDPI renderers for MP4 video history cards, `Alt+S` video rows, and `F7` video preview.

use std::collections::HashMap;
use std::path::Path;

use copyr_core::{ClipboardItem, VideoMeta};
use tiny_skia::Pixmap;

use crate::canvas::{
    blit_rgba_scaled_cached, fill_rounded_rect, rgba, stroke_rounded_rect, HitTarget, ThemePalette,
    UiRect,
};
use crate::main_model::{format_byte_size, format_short_time, DecodedThumb, MainEvent};
use crate::main_rows::fit_rect;
use crate::text::draw_text_line;
use crate::widgets::draw_button;

/// Format video duration in milliseconds as `MM:SS`.
pub fn format_video_duration(duration_ms: u64) -> String {
    let secs = duration_ms / 1000;
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

/// Extract display filename from a saved MP4 path.
pub fn short_video_name(file_path: &str) -> &str {
    Path::new(file_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(file_path)
}

/// Render a video history card body inside the main history list.
#[allow(clippy::too_many_arguments)]
pub fn draw_video_card_body(
    pixmap: &mut Pixmap,
    card: UiRect,
    content_x: f32,
    content_w: f32,
    item: &ClipboardItem,
    meta: &VideoMeta,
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
    stroke_rounded_rect(pixmap, thumb_box, 6.0, 1.0, pal.danger, scale);
    draw_mp4_thumb_badge(pixmap, thumb_box, scale);

    let tx = thumb_box.x + thumb_box.w + 12.0;
    let tw = (content_w - thumb_box.w - 12.0).max(60.0);
    let dur = format_video_duration(meta.duration_ms);
    let badge = format!("录屏 · MP4 · {dur}");
    draw_text_line(
        pixmap,
        &badge,
        tx,
        card.y + 12.0,
        13.0,
        tw,
        pal.danger,
        scale,
    );

    let stamp = format_short_time(item.updated_at_ms);
    let dims = format!(
        "{}×{} · {}fps · {} · {stamp}",
        meta.width,
        meta.height,
        meta.fps,
        format_byte_size(meta.byte_len)
    );
    draw_text_line(
        pixmap,
        &dims,
        tx,
        card.y + 36.0,
        12.0,
        tw,
        pal.text_primary,
        scale,
    );

    let fname = short_video_name(&meta.file_path);
    draw_text_line(
        pixmap,
        &format!("{fname} · Enter 复制文件 · F7 预览播放"),
        tx,
        card.y + 58.0,
        11.0,
        tw,
        pal.text_muted,
        scale,
    );
}

/// Render a compact video row inside the `Alt+S` quick history popup menu.
#[allow(clippy::too_many_arguments)]
pub fn draw_tray_video_row(
    pixmap: &mut Pixmap,
    row: UiRect,
    cx: f32,
    cw: f32,
    show_images: bool,
    item: &ClipboardItem,
    meta: &VideoMeta,
    thumbs: &HashMap<String, DecodedThumb>,
    scale: f32,
    pal: &ThemePalette,
) {
    let dur = format_video_duration(meta.duration_ms);
    if show_images {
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
        stroke_rounded_rect(pixmap, tbox, 4.0, 1.0, pal.danger, scale);
        draw_mp4_thumb_badge(pixmap, tbox, scale);

        let tx = tbox.x + tbox.w + 8.0;
        let tw = (cw - tbox.w - 8.0).max(60.0);
        draw_text_line(
            pixmap,
            &format!("录屏 · MP4 {dur} · {}×{}", meta.width, meta.height),
            tx,
            row.y + 8.0,
            12.0,
            tw,
            pal.danger,
            scale,
        );
        draw_text_line(
            pixmap,
            &format!(
                "{} · {}",
                format_byte_size(meta.byte_len),
                short_video_name(&meta.file_path)
            ),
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
                "[MP4 {dur} · {}×{} · {}]",
                meta.width,
                meta.height,
                format_byte_size(meta.byte_len)
            ),
            cx,
            row.y + 9.0,
            12.0,
            cw,
            pal.danger,
            scale,
        );
    }
}

/// Render the `F7` preview pane for an MP4 video history item (poster + Open/Copy controls).
#[allow(clippy::too_many_arguments)]
pub fn render_video_preview(
    pixmap: &mut Pixmap,
    area: UiRect,
    scale: f32,
    item: &ClipboardItem,
    meta: &VideoMeta,
    poster: Option<&DecodedThumb>,
    pal: &ThemePalette,
    hits: &mut Vec<HitTarget<MainEvent>>,
) {
    let play_rect = UiRect {
        x: area.x + area.w - 88.0,
        y: area.y + 7.0,
        w: 78.0,
        h: 24.0,
    };
    let copy_rect = UiRect {
        x: play_rect.x - 74.0,
        y: area.y + 7.0,
        w: 68.0,
        h: 24.0,
    };
    let dur = format_video_duration(meta.duration_ms);
    draw_text_line(
        pixmap,
        &format!("录屏 MP4 · {}×{} · {dur}", meta.width, meta.height),
        area.x + 12.0,
        area.y + 12.0,
        12.0,
        (copy_rect.x - area.x - 16.0).max(40.0),
        pal.danger,
        scale,
    );
    draw_button(pixmap, copy_rect, "复制文件", false, false, scale, pal);
    draw_button(pixmap, play_rect, "打开播放", true, false, scale, pal);
    hits.push(HitTarget {
        rect: copy_rect,
        event: MainEvent::CopyCurrentItem,
    });
    hits.push(HitTarget {
        rect: play_rect,
        event: MainEvent::OpenSelectedVideo,
    });

    let img_box = UiRect {
        x: area.x + 10.0,
        y: area.y + 38.0,
        w: (area.w - 20.0).max(80.0),
        h: (area.h - 86.0).max(60.0),
    };
    fill_rounded_rect(pixmap, img_box, 6.0, pal.bg, scale);
    if let Some(img) = poster {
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
    } else {
        draw_text_line(
            pixmap,
            "MP4 视频预览（点击右上角「打开播放」）",
            img_box.x + 12.0,
            img_box.y + 18.0,
            12.0,
            img_box.w - 24.0,
            pal.text_muted,
            scale,
        );
    }
    stroke_rounded_rect(pixmap, img_box, 6.0, 1.0, pal.border, scale);
    draw_mp4_thumb_badge(pixmap, img_box, scale);

    let line1 = format!(
        "{}fps · {} 帧 · {} · {}",
        meta.fps,
        meta.frame_count,
        format_byte_size(meta.byte_len),
        format_short_time(item.created_at_ms)
    );
    draw_text_line(
        pixmap,
        &line1,
        area.x + 12.0,
        area.y + area.h - 38.0,
        11.0,
        area.w - 24.0,
        pal.text_secondary,
        scale,
    );
    draw_text_line(
        pixmap,
        &meta.file_path,
        area.x + 12.0,
        area.y + area.h - 20.0,
        11.0,
        area.w - 24.0,
        pal.text_muted,
        scale,
    );
}

fn draw_mp4_thumb_badge(pixmap: &mut Pixmap, box_rect: UiRect, scale: f32) {
    let bw = 34.0f32.min(box_rect.w - 4.0);
    let bh = 15.0;
    if bw < 24.0 || box_rect.h < 20.0 {
        return;
    }
    let pill = UiRect {
        x: box_rect.x + box_rect.w - bw - 3.0,
        y: box_rect.y + box_rect.h - bh - 3.0,
        w: bw,
        h: bh,
    };
    fill_rounded_rect(pixmap, pill, 3.0, rgba(220, 38, 38, 232), scale);
    draw_text_line(
        pixmap,
        "MP4",
        pill.x + 4.0,
        pill.y + 2.0,
        9.5,
        bw - 6.0,
        rgba(255, 255, 255, 255),
        scale,
    );
}
