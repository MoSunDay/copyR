//! Pure HiDPI frame renderer for the CopyQ-style main history window.

use std::collections::HashMap;

use copyr_core::HistoryState;
use tiny_skia::Pixmap;

use crate::canvas::{dark_palette, fill_rounded_rect, HitTarget, ThemePalette, UiRect};
use crate::main_model::{visible_items, DecodedThumb, MainEvent, MainViewState};
use crate::main_rows::draw_history_list;
use crate::text::{draw_text_line, measure_text};
use crate::widgets::{draw_button, draw_input_box};

const TOP_BAR_H: f32 = 50.0;
const STATUS_BAR_H: f32 = 28.0;
const PAD: f32 = 12.0;

/// Render the minimalist CopyQ-style main history window (toolbar + search + virtual-scrolled
/// text/screenshot cards + status bar) and return interactive [`HitTarget`]s.
pub fn render_main_window(
    pixmap: &mut Pixmap,
    width: f32,
    height: f32,
    scale: f32,
    state: &MainViewState,
    history: &HistoryState,
    thumbs: &HashMap<String, DecodedThumb>,
) -> Vec<HitTarget<MainEvent>> {
    let pal = dark_palette();
    pixmap.fill(pal.bg);
    let mut hits = Vec::new();

    draw_top_bar(pixmap, width, scale, state, &pal, &mut hits);

    let list_area = UiRect {
        x: PAD,
        y: TOP_BAR_H + 6.0,
        w: (width - PAD * 2.0).max(200.0),
        h: (height - TOP_BAR_H - STATUS_BAR_H - 12.0).max(60.0),
    };
    let filtered = visible_items(state, history);
    draw_history_list(
        pixmap, list_area, scale, state, &filtered, thumbs, &pal, &mut hits,
    );

    draw_status_bar(
        pixmap,
        width,
        height,
        scale,
        state,
        filtered.len(),
        history.items.len(),
        &pal,
    );

    hits
}

fn draw_top_bar(
    pixmap: &mut Pixmap,
    width: f32,
    scale: f32,
    state: &MainViewState,
    pal: &ThemePalette,
    hits: &mut Vec<HitTarget<MainEvent>>,
) {
    fill_rounded_rect(
        pixmap,
        UiRect {
            x: 0.0,
            y: 0.0,
            w: width,
            h: TOP_BAR_H,
        },
        0.0,
        pal.surface,
        scale,
    );

    let btn_specs = [
        ("设置", MainEvent::ToolbarPreferences, 48.0, false),
        ("+新建", MainEvent::ToolbarNewItem, 54.0, false),
        (
            if state.storing_enabled {
                "暂停"
            } else {
                "恢复"
            },
            MainEvent::ToolbarToggleStoring,
            48.0,
            !state.storing_enabled,
        ),
        ("截图", MainEvent::ToolbarScreenshot, 48.0, false),
    ];

    let mut rx = width - PAD;
    for (label, event, bw, danger) in btn_specs {
        let rect = UiRect {
            x: rx - bw,
            y: 9.0,
            w: bw,
            h: 32.0,
        };
        draw_button(pixmap, rect, label, false, danger, scale, pal);
        hits.push(HitTarget { rect, event });
        rx -= bw + 6.0;
    }

    let search_w = (rx - PAD - 4.0).max(120.0);
    let search_rect = UiRect {
        x: PAD,
        y: 9.0,
        w: search_w,
        h: 32.0,
    };
    draw_input_box(
        pixmap,
        search_rect,
        &state.filter_query,
        "直接打字过滤历史（文本 / 截图 / 分辨率）…",
        state.filter_focused,
        scale,
        pal,
    );
    hits.push(HitTarget {
        rect: search_rect,
        event: MainEvent::FocusSearch(true),
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_status_bar(
    pixmap: &mut Pixmap,
    width: f32,
    height: f32,
    scale: f32,
    state: &MainViewState,
    matched: usize,
    total: usize,
    pal: &ThemePalette,
) {
    let sy = height - STATUS_BAR_H;
    fill_rounded_rect(
        pixmap,
        UiRect {
            x: 0.0,
            y: sy,
            w: width,
            h: STATUS_BAR_H,
        },
        0.0,
        pal.surface,
        scale,
    );
    let left = if let Some(notice) = &state.status_notice {
        notice.clone()
    } else if state.storing_enabled {
        format!(
            "● 监听中 · {matched}/{total} 条（上限 {}）",
            state.max_items
        )
    } else {
        format!("○ 已暂停监控 · {matched}/{total} 条（Ctrl+Shift+X 恢复）")
    };
    draw_text_line(
        pixmap,
        &left,
        PAD,
        sy + 7.0,
        11.5,
        width * 0.62,
        if state.storing_enabled {
            pal.success
        } else {
            pal.danger
        },
        scale,
    );

    let hint = "Enter 粘贴 · F2 编辑 · F7 预览 · Ctrl+P 设置";
    let hw = measure_text(hint, 11.0);
    if width - PAD - hw > width * 0.55 {
        draw_text_line(
            pixmap,
            hint,
            width - PAD - hw,
            sy + 7.0,
            11.0,
            hw + 4.0,
            pal.text_muted,
            scale,
        );
    }
}
