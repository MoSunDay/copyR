//! Tab body renderers for General and History & Screenshot preferences tabs.

use tiny_skia::Pixmap;

use crate::canvas::{fill_rounded_rect, HitTarget, ThemePalette, UiRect};
use crate::prefs_model::{BoolOption, NumericStep, PrefsEvent, PrefsState};
use crate::text::draw_text_line;
use crate::widgets::{draw_button, draw_stepper_row, draw_toggle_row};

pub(crate) fn draw_general_tab(
    pixmap: &mut Pixmap,
    area: UiRect,
    scale: f32,
    state: &PrefsState,
    pal: &ThemePalette,
    hits: &mut Vec<HitTarget<PrefsEvent>>,
) {
    let mut y = area.y - state.scroll_y;
    let cfg = &state.draft_config;
    y = draw_stepper_row(
        pixmap,
        area,
        y,
        "最大历史条数 (max_items)",
        &format!("{}", cfg.history.max_items),
        PrefsEvent::StepNumber(NumericStep::MaxItems(-50)),
        PrefsEvent::StepNumber(NumericStep::MaxItems(50)),
        scale,
        pal,
        hits,
    );
    y = draw_stepper_row(
        pixmap,
        area,
        y,
        "失焦隐藏延迟 (ms)",
        &format!("{} ms", cfg.behavior.close_on_unfocus_delay_ms),
        PrefsEvent::StepNumber(NumericStep::UnfocusDelayMs(-100)),
        PrefsEvent::StepNumber(NumericStep::UnfocusDelayMs(100)),
        scale,
        pal,
        hits,
    );

    let toggles = [
        (
            "重复复制时自动置顶 (move_to_top)",
            cfg.history.move_to_top,
            BoolOption::MoveToTop,
        ),
        (
            "激活条目后隐藏主窗口 (activate_closes)",
            cfg.behavior.activate_closes,
            BoolOption::ActivateCloses,
        ),
        (
            "激活条目后自动聚焦原窗口 (activate_focuses)",
            cfg.behavior.activate_focuses,
            BoolOption::ActivateFocuses,
        ),
        (
            "激活条目后自动粘贴 (activate_pastes)",
            cfg.behavior.activate_pastes,
            BoolOption::ActivatePastes,
        ),
        (
            "单击条目即激活",
            cfg.behavior.activate_single_click,
            BoolOption::ActivateSingleClick,
        ),
        (
            "主窗口失焦自动隐藏",
            cfg.behavior.close_on_unfocus,
            BoolOption::CloseOnUnfocus,
        ),
        (
            "列表序号从 1 开始 (row_index_from_one)",
            cfg.behavior.row_index_from_one,
            BoolOption::RowIndexFromOne,
        ),
        (
            "搜索忽略大小写",
            cfg.behavior.filter_case_insensitive,
            BoolOption::FilterCaseInsensitive,
        ),
        (
            "自动热同步 Wayfire 全局快捷键",
            cfg.shortcuts.sync_wayfire,
            BoolOption::SyncWayfire,
        ),
    ];
    for (label, value, opt) in toggles {
        y = draw_toggle_row(
            pixmap,
            area,
            y,
            label,
            value,
            PrefsEvent::ToggleBool(opt),
            scale,
            pal,
            hits,
        );
    }
}

pub(crate) fn draw_history_screenshot_tab(
    pixmap: &mut Pixmap,
    area: UiRect,
    scale: f32,
    state: &PrefsState,
    pal: &ThemePalette,
    hits: &mut Vec<HitTarget<PrefsEvent>>,
) {
    let mut y = area.y - state.scroll_y;
    let cfg = &state.draft_config;
    y = draw_stepper_row(
        pixmap,
        area,
        y,
        "托盘菜单展示最近条数 (tray_items)",
        &format!("{}", cfg.tray.tray_items),
        PrefsEvent::StepNumber(NumericStep::TrayItems(-1)),
        PrefsEvent::StepNumber(NumericStep::TrayItems(1)),
        scale,
        pal,
        hits,
    );
    y = draw_stepper_row(
        pixmap,
        area,
        y,
        "录屏帧率 (video.fps)",
        &format!("{} fps", cfg.video.fps),
        PrefsEvent::StepNumber(NumericStep::VideoFps(-5)),
        PrefsEvent::StepNumber(NumericStep::VideoFps(5)),
        scale,
        pal,
        hits,
    );
    y = draw_stepper_row(
        pixmap,
        area,
        y,
        "单次录屏最长时长 (秒)",
        &format!("{} s", cfg.video.max_duration_secs),
        PrefsEvent::StepNumber(NumericStep::VideoMaxSecs(-30)),
        PrefsEvent::StepNumber(NumericStep::VideoMaxSecs(30)),
        scale,
        pal,
        hits,
    );

    let toggles = [
        (
            "启用系统托盘图标 (SNI)",
            cfg.tray.enabled,
            BoolOption::TrayEnabled,
        ),
        (
            "托盘菜单显示截图缩略图",
            cfg.tray.tray_images,
            BoolOption::TrayImages,
        ),
        (
            "托盘菜单点击后自动粘贴",
            cfg.tray.tray_item_paste,
            BoolOption::TrayItemPaste,
        ),
        (
            "截图自动记录进剪贴板历史",
            cfg.screenshot.record_to_history,
            BoolOption::ScreenshotRecordHistory,
        ),
        (
            "截图自动写入系统剪贴板",
            cfg.screenshot.copy_to_clipboard,
            BoolOption::ScreenshotCopyClipboard,
        ),
        (
            "截图选区外微暗遮罩",
            cfg.screenshot.dim_background,
            BoolOption::ScreenshotDimBackground,
        ),
        (
            "截图选区角落显示像素尺寸",
            cfg.screenshot.show_size_badge,
            BoolOption::ScreenshotShowSizeBadge,
        ),
        (
            "截图完成后发送桌面通知",
            cfg.screenshot.notify_on_capture,
            BoolOption::ScreenshotNotify,
        ),
        (
            "录屏包含鼠标光标 (video.include_cursor)",
            cfg.video.include_cursor,
            BoolOption::VideoIncludeCursor,
        ),
        (
            "录屏显示悬浮停止控制条 HUD",
            cfg.video.show_hud,
            BoolOption::VideoShowHud,
        ),
        (
            "录屏 MP4 自动记录进剪贴板历史",
            cfg.video.record_to_history,
            BoolOption::VideoRecordHistory,
        ),
        (
            "录屏 MP4 自动写入系统剪贴板 (文件 URI)",
            cfg.video.copy_to_clipboard,
            BoolOption::VideoCopyClipboard,
        ),
        (
            "录屏完成后发送桌面通知",
            cfg.video.notify_on_capture,
            BoolOption::VideoNotify,
        ),
    ];
    for (label, value, opt) in toggles {
        y = draw_toggle_row(
            pixmap,
            area,
            y,
            label,
            value,
            PrefsEvent::ToggleBool(opt),
            scale,
            pal,
            hits,
        );
    }

    if y + 6.0 >= area.y && y + 46.0 <= area.y + area.h {
        let row = UiRect {
            x: area.x,
            y: y + 6.0,
            w: area.w,
            h: 40.0,
        };
        fill_rounded_rect(pixmap, row, 8.0, pal.card, scale);
        draw_text_line(
            pixmap,
            &format!("本地存储占用：{}", state.disk_usage_label),
            row.x + 12.0,
            row.y + 12.0,
            13.0,
            row.w - 150.0,
            pal.text_secondary,
            scale,
        );
        let clear_btn = UiRect {
            x: row.x + row.w - 132.0,
            y: row.y + 6.0,
            w: 120.0,
            h: 28.0,
        };
        draw_button(pixmap, clear_btn, "清理非置顶历史", false, true, scale, pal);
        hits.push(HitTarget {
            rect: clear_btn,
            event: PrefsEvent::RequestClearHistory,
        });
    }
}
