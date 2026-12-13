//! Top-level frame, header tabs, footer bar, and key-capture modal for Preferences & Shortcuts.

use copyr_hotkeys::format_shortcut;
use tiny_skia::Pixmap;

use crate::canvas::{
    dark_palette, fill_rounded_rect, rgba, stroke_rounded_rect, HitTarget, ThemePalette, UiRect,
};
use crate::prefs_model::{CaptureModal, PrefsEvent, PrefsState, PrefsTab};
use crate::prefs_shortcuts_tab::draw_shortcuts_tab;
use crate::prefs_tabs::{draw_general_tab, draw_history_screenshot_tab};
use crate::text::{draw_text_line, measure_text};
use crate::widgets::draw_button;

const HEADER_H: f32 = 52.0;
const FOOTER_H: f32 = 54.0;
const PAD: f32 = 16.0;

/// Render the complete Preferences & Shortcuts view into `pixmap` at logical `(width, height)`
/// scaled by `scale`, returning ordered clickable [`HitTarget`]s for pointer dispatch.
pub fn render_prefs_window(
    pixmap: &mut Pixmap,
    width: f32,
    height: f32,
    scale: f32,
    state: &PrefsState,
) -> Vec<HitTarget<PrefsEvent>> {
    let pal = dark_palette();
    pixmap.fill(pal.bg);
    let mut hits = Vec::new();

    draw_tabs(pixmap, width, scale, state, &pal, &mut hits);

    let content_top = HEADER_H + 8.0;
    let content_bottom = (height - FOOTER_H - 8.0).max(content_top + 40.0);
    let content_rect = UiRect {
        x: PAD,
        y: content_top,
        w: (width - PAD * 2.0).max(200.0),
        h: content_bottom - content_top,
    };

    match state.tab {
        PrefsTab::General => draw_general_tab(pixmap, content_rect, scale, state, &pal, &mut hits),
        PrefsTab::HistoryAndScreenshot => {
            draw_history_screenshot_tab(pixmap, content_rect, scale, state, &pal, &mut hits);
        }
        PrefsTab::Shortcuts => {
            draw_shortcuts_tab(pixmap, content_rect, scale, state, &pal, &mut hits);
        }
    }

    draw_footer(pixmap, width, height, scale, state, &pal, &mut hits);

    if let Some(modal) = state.capture {
        hits.clear();
        draw_capture_modal(pixmap, width, height, scale, modal, &pal, &mut hits);
    }

    hits
}

fn draw_tabs(
    pixmap: &mut Pixmap,
    width: f32,
    scale: f32,
    state: &PrefsState,
    pal: &ThemePalette,
    hits: &mut Vec<HitTarget<PrefsEvent>>,
) {
    fill_rounded_rect(
        pixmap,
        UiRect {
            x: 0.0,
            y: 0.0,
            w: width,
            h: HEADER_H,
        },
        0.0,
        pal.surface,
        scale,
    );
    draw_text_line(
        pixmap,
        "copyR 偏好设置",
        PAD,
        16.0,
        15.0,
        160.0,
        pal.text_primary,
        scale,
    );

    let tabs = [
        (PrefsTab::General, "常规"),
        (PrefsTab::HistoryAndScreenshot, "历史与截图"),
        (PrefsTab::Shortcuts, "快捷键"),
    ];
    let mut tx = 165.0;
    for (tab, label) in tabs {
        let tw = (measure_text(label, 13.5) + 28.0).max(74.0);
        let rect = UiRect {
            x: tx,
            y: 10.0,
            w: tw,
            h: 32.0,
        };
        let active = state.tab == tab;
        fill_rounded_rect(
            pixmap,
            rect,
            8.0,
            if active { pal.accent_soft } else { pal.card },
            scale,
        );
        if active {
            stroke_rounded_rect(pixmap, rect, 8.0, 1.5, pal.accent, scale);
        }
        draw_text_line(
            pixmap,
            label,
            rect.x + 14.0,
            rect.y + 8.0,
            13.5,
            rect.w - 20.0,
            if active {
                pal.text_primary
            } else {
                pal.text_secondary
            },
            scale,
        );
        hits.push(HitTarget {
            rect,
            event: PrefsEvent::SelectTab(tab),
        });
        tx += tw + 8.0;
    }
}

fn draw_footer(
    pixmap: &mut Pixmap,
    width: f32,
    height: f32,
    scale: f32,
    state: &PrefsState,
    pal: &ThemePalette,
    hits: &mut Vec<HitTarget<PrefsEvent>>,
) {
    let fy = height - FOOTER_H;
    fill_rounded_rect(
        pixmap,
        UiRect {
            x: 0.0,
            y: fy,
            w: width,
            h: FOOTER_H,
        },
        0.0,
        pal.surface,
        scale,
    );

    if let Some((ok, msg)) = &state.status_banner {
        draw_text_line(
            pixmap,
            msg,
            PAD,
            fy - 20.0,
            12.0,
            width - PAD * 2.0,
            if *ok { pal.success } else { pal.danger },
            scale,
        );
    }

    let left_buttons = [
        ("恢复 CopyQ 默认", PrefsEvent::RestoreCopyqDefaults, 118.0),
        ("导入 CopyQ 配置", PrefsEvent::RequestImportCopyq, 118.0),
    ];
    let mut lx = PAD;
    for (label, event, bw) in left_buttons {
        let rect = UiRect {
            x: lx,
            y: fy + 11.0,
            w: bw,
            h: 32.0,
        };
        draw_button(pixmap, rect, label, false, false, scale, pal);
        hits.push(HitTarget { rect, event });
        lx += bw + 8.0;
    }

    let save_rect = UiRect {
        x: width - PAD - 120.0,
        y: fy + 11.0,
        w: 120.0,
        h: 32.0,
    };
    draw_button(pixmap, save_rect, "保存并生效", true, false, scale, pal);
    hits.push(HitTarget {
        rect: save_rect,
        event: PrefsEvent::RequestSave,
    });

    let cancel_rect = UiRect {
        x: save_rect.x - 80.0,
        y: fy + 11.0,
        w: 72.0,
        h: 32.0,
    };
    draw_button(pixmap, cancel_rect, "取消", false, false, scale, pal);
    hits.push(HitTarget {
        rect: cancel_rect,
        event: PrefsEvent::RequestCancel,
    });
}

fn draw_capture_modal(
    pixmap: &mut Pixmap,
    width: f32,
    height: f32,
    scale: f32,
    modal: CaptureModal,
    pal: &ThemePalette,
    hits: &mut Vec<HitTarget<PrefsEvent>>,
) {
    fill_rounded_rect(
        pixmap,
        UiRect {
            x: 0.0,
            y: 0.0,
            w: width,
            h: height,
        },
        0.0,
        rgba(8, 10, 16, 180),
        scale,
    );

    let mw = 360.0f32.min(width - 40.0);
    let mh = 178.0;
    let card = UiRect {
        x: (width - mw) * 0.5,
        y: (height - mh) * 0.5,
        w: mw,
        h: mh,
    };
    fill_rounded_rect(pixmap, card, 12.0, pal.surface, scale);
    stroke_rounded_rect(pixmap, card, 12.0, 1.5, pal.accent, scale);

    draw_text_line(
        pixmap,
        "录制快捷键（按下组合键）",
        card.x + 18.0,
        card.y + 18.0,
        14.5,
        card.w - 36.0,
        pal.text_primary,
        scale,
    );

    let box_rect = UiRect {
        x: card.x + 18.0,
        y: card.y + 54.0,
        w: card.w - 36.0,
        h: 44.0,
    };
    fill_rounded_rect(pixmap, box_rect, 8.0, pal.card, scale);
    stroke_rounded_rect(pixmap, box_rect, 8.0, 1.2, pal.border, scale);
    let preview = modal
        .pending
        .as_ref()
        .map(format_shortcut)
        .unwrap_or_else(|| String::from("请按下快捷键组合…"));
    draw_text_line(
        pixmap,
        &preview,
        box_rect.x + 14.0,
        box_rect.y + 13.0,
        15.0,
        box_rect.w - 28.0,
        if modal.pending.is_some() {
            pal.accent
        } else {
            pal.text_muted
        },
        scale,
    );

    draw_text_line(
        pixmap,
        "Enter 确认 · Backspace 清空 · Esc 取消",
        card.x + 18.0,
        card.y + 108.0,
        11.5,
        card.w - 36.0,
        pal.text_muted,
        scale,
    );

    let ok_rect = UiRect {
        x: card.x + card.w - 92.0,
        y: card.y + card.h - 42.0,
        w: 74.0,
        h: 30.0,
    };
    draw_button(pixmap, ok_rect, "确认", true, false, scale, pal);
    hits.push(HitTarget {
        rect: ok_rect,
        event: PrefsEvent::CaptureConfirm,
    });

    let cancel_rect = UiRect {
        x: ok_rect.x - 82.0,
        y: card.y + card.h - 42.0,
        w: 74.0,
        h: 30.0,
    };
    draw_button(pixmap, cancel_rect, "取消", false, false, scale, pal);
    hits.push(HitTarget {
        rect: cancel_rect,
        event: PrefsEvent::CaptureCancel,
    });
}
