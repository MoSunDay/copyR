//! Pure HiDPI renderers for `F4` / `Ctrl+Shift+C` detail modals and item context menus.

use std::collections::HashMap;

use copyr_core::{HistoryState, ItemContent};
use tiny_skia::Pixmap;

use crate::canvas::{
    blit_rgba_scaled, fill_rounded_rect, rgba, stroke_rounded_rect, HitTarget, ThemePalette, UiRect,
};
use crate::main_model::{DecodedThumb, MainEvent};
use crate::main_overlays::{
    build_clipboard_modal_rows, build_context_menu_entries, build_item_metadata_rows,
    ClipboardSnapshotView, ContextMenuState, DetailModal,
};
use crate::main_rows::fit_rect;
use crate::text::draw_text_line;
use crate::widgets::draw_button;

/// Render the floating item context menu (right-click / `Shift+F10`) on top of the main window.
#[allow(clippy::too_many_arguments)]
pub fn render_context_menu(
    pixmap: &mut Pixmap,
    win_w: f32,
    win_h: f32,
    scale: f32,
    menu: ContextMenuState,
    history: &HistoryState,
    pal: &ThemePalette,
    hits: &mut Vec<HitTarget<MainEvent>>,
) {
    let Some(item) = history.items.iter().find(|it| it.id == menu.item_id) else {
        return;
    };
    let entries = build_context_menu_entries(item);
    let menu_w = 204.0;
    let row_h = 30.0;
    let menu_h = (entries.len() as f32) * row_h + 12.0;
    let mx = menu.x.clamp(8.0, (win_w - menu_w - 8.0).max(8.0));
    let my = menu.y.clamp(8.0, (win_h - menu_h - 8.0).max(8.0));

    // Backdrop dismiss target pushed before menu items so outside clicks close the popup.
    hits.push(HitTarget {
        rect: UiRect {
            x: 0.0,
            y: 0.0,
            w: win_w,
            h: win_h,
        },
        event: MainEvent::DismissContextMenu,
    });

    let panel = UiRect {
        x: mx,
        y: my,
        w: menu_w,
        h: menu_h,
    };
    fill_rounded_rect(pixmap, panel, 8.0, pal.surface, scale);
    stroke_rounded_rect(pixmap, panel, 8.0, 1.2, pal.accent, scale);

    for (idx, (label, action)) in entries.into_iter().enumerate() {
        let item_rect = UiRect {
            x: mx + 6.0,
            y: my + 6.0 + (idx as f32) * row_h,
            w: menu_w - 12.0,
            h: row_h - 2.0,
        };
        let is_delete = idx == 5;
        fill_rounded_rect(
            pixmap,
            item_rect,
            5.0,
            if is_delete { pal.danger_soft } else { pal.card },
            scale,
        );
        draw_text_line(
            pixmap,
            label,
            item_rect.x + 10.0,
            item_rect.y + 7.0,
            12.0,
            item_rect.w - 16.0,
            if is_delete {
                pal.danger
            } else {
                pal.text_primary
            },
            scale,
        );
        hits.push(HitTarget {
            rect: item_rect,
            event: MainEvent::ContextMenuSelect(action),
        });
    }
}

/// Render the centered `F4` item metadata modal or `Ctrl+Shift+C` current system clipboard modal.
#[allow(clippy::too_many_arguments)]
pub fn render_detail_modal(
    pixmap: &mut Pixmap,
    win_w: f32,
    win_h: f32,
    scale: f32,
    modal: &DetailModal,
    history: &HistoryState,
    thumbs: &HashMap<String, DecodedThumb>,
    pal: &ThemePalette,
    hits: &mut Vec<HitTarget<MainEvent>>,
) {
    let full = UiRect {
        x: 0.0,
        y: 0.0,
        w: win_w,
        h: win_h,
    };
    fill_rounded_rect(pixmap, full, 0.0, rgba(8, 12, 20, 168), scale);
    hits.push(HitTarget {
        rect: full,
        event: MainEvent::CloseModal,
    });

    let card_w = (win_w - 56.0).clamp(320.0, 500.0);
    let card_h = (win_h - 72.0).clamp(260.0, 420.0);
    let card = UiRect {
        x: (win_w - card_w) * 0.5,
        y: (win_h - card_h) * 0.5,
        w: card_w,
        h: card_h,
    };
    fill_rounded_rect(pixmap, card, 10.0, pal.surface, scale);
    stroke_rounded_rect(pixmap, card, 10.0, 1.5, pal.accent, scale);

    // Swallow clicks inside the modal card (except Close button pushed afterwards).
    hits.push(HitTarget {
        rect: card,
        event: MainEvent::DismissContextMenu,
    });

    let (title, rows, snippet, preview_thumb) = match modal {
        DetailModal::ItemMetadata(id) => match history.items.iter().find(|it| it.id == *id) {
            Some(item) => {
                let snippet = match &item.content {
                    ItemContent::Text { preview, .. } => Some(preview.to_string()),
                    ItemContent::Image { .. } => None,
                    ItemContent::Video { meta } => Some(meta.file_path.to_string()),
                };
                let thumb = match &item.content {
                    ItemContent::Image { .. } | ItemContent::Video { .. } => {
                        thumbs.get(item.content_hash.as_str())
                    }
                    ItemContent::Text { .. } => None,
                };
                (
                    "条目内容详情 (F4)",
                    build_item_metadata_rows(item),
                    snippet,
                    thumb,
                )
            }
            None => (
                "条目内容详情 (F4)",
                vec![(String::from("状态"), String::from("条目已不存在"))],
                None,
                None,
            ),
        },
        DetailModal::CurrentClipboard(snap) => {
            let snippet = match snap {
                ClipboardSnapshotView::Text { text, .. } => Some(text.chars().take(240).collect()),
                _ => None,
            };
            let thumb = match snap {
                ClipboardSnapshotView::Image { thumb, .. } => thumb.as_ref(),
                _ => None,
            };
            (
                "当前系统剪贴板 (Ctrl+Shift+C)",
                build_clipboard_modal_rows(snap),
                snippet,
                thumb,
            )
        }
    };

    draw_text_line(
        pixmap,
        title,
        card.x + 16.0,
        card.y + 14.0,
        14.0,
        card.w - 92.0,
        pal.text_primary,
        scale,
    );
    let close_rect = UiRect {
        x: card.x + card.w - 72.0,
        y: card.y + 10.0,
        w: 56.0,
        h: 26.0,
    };
    draw_button(pixmap, close_rect, "关闭", false, false, scale, pal);
    hits.push(HitTarget {
        rect: close_rect,
        event: MainEvent::CloseModal,
    });

    let mut y = card.y + 46.0;
    for (k, v) in rows {
        if y + 22.0 > card.y + card.h - 90.0 {
            break;
        }
        draw_text_line(
            pixmap,
            &k,
            card.x + 16.0,
            y,
            12.0,
            96.0,
            pal.text_muted,
            scale,
        );
        draw_text_line(
            pixmap,
            &v,
            card.x + 116.0,
            y,
            12.0,
            card.w - 132.0,
            pal.text_primary,
            scale,
        );
        y += 22.0;
    }

    let preview_box = UiRect {
        x: card.x + 16.0,
        y: (y + 6.0).min(card.y + card.h - 92.0),
        w: card.w - 32.0,
        h: (card.y + card.h - 14.0 - (y + 6.0).min(card.y + card.h - 92.0)).max(44.0),
    };
    fill_rounded_rect(pixmap, preview_box, 6.0, pal.bg, scale);
    if let Some(img) = preview_thumb {
        let fitted = fit_rect(img.width, img.height, preview_box);
        blit_rgba_scaled(pixmap, &img.rgba, img.width, img.height, fitted, scale);
    } else if let Some(text) = snippet {
        for (idx, line) in text.lines().take(4).enumerate() {
            draw_text_line(
                pixmap,
                line,
                preview_box.x + 8.0,
                preview_box.y + 6.0 + (idx as f32) * 18.0,
                12.0,
                preview_box.w - 16.0,
                pal.text_secondary,
                scale,
            );
        }
    }
    stroke_rounded_rect(pixmap, preview_box, 6.0, 1.0, pal.border, scale);
}
