//! Pure procedural SNI `IconPixmap` generator (network-byte-order `ARGB32`) and DBusMenu catalog.

use tiny_skia::{Color, Pixmap};

use crate::canvas::{fill_rounded_rect, rgba, stroke_rounded_rect, UiRect};

/// High-level action triggered from the SNI system tray icon or its DBusMenu right-click menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    ToggleMainWindow,
    ShowQuickMenu,
    Screenshot,
    ToggleStoring,
    OpenPreferences,
    Exit,
}

/// Pure descriptor for a single row in `com.canonical.dbusmenu`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayMenuEntry {
    pub id: i32,
    pub label: String,
    pub is_separator: bool,
    pub action: Option<TrayAction>,
}

/// Build the minimalist CopyR tray right-click menu catalog for the given monitoring state.
pub fn build_tray_menu_entries(storing_enabled: bool) -> Vec<TrayMenuEntry> {
    vec![
        TrayMenuEntry {
            id: 1,
            label: String::from("显示 / 隐藏主窗口"),
            is_separator: false,
            action: Some(TrayAction::ToggleMainWindow),
        },
        TrayMenuEntry {
            id: 2,
            label: String::from("区域截图"),
            is_separator: false,
            action: Some(TrayAction::Screenshot),
        },
        TrayMenuEntry {
            id: 3,
            label: String::from(if storing_enabled {
                "暂停记录"
            } else {
                "恢复记录"
            }),
            is_separator: false,
            action: Some(TrayAction::ToggleStoring),
        },
        TrayMenuEntry {
            id: 4,
            label: String::from("偏好设置"),
            is_separator: false,
            action: Some(TrayAction::OpenPreferences),
        },
        TrayMenuEntry {
            id: 10,
            label: String::new(),
            is_separator: true,
            action: None,
        },
        TrayMenuEntry {
            id: 5,
            label: String::from("退出 copyR"),
            is_separator: false,
            action: Some(TrayAction::Exit),
        },
    ]
}

/// Resolve a DBusMenu item ID click into a [`TrayAction`].
pub fn tray_action_for_menu_id(id: i32) -> Option<TrayAction> {
    match id {
        1 => Some(TrayAction::ToggleMainWindow),
        2 => Some(TrayAction::Screenshot),
        3 => Some(TrayAction::ToggleStoring),
        4 => Some(TrayAction::OpenPreferences),
        5 => Some(TrayAction::Exit),
        _ => None,
    }
}

/// Render crisp SNI `IconPixmap` set (`22x22` and `32x32`, big-endian `ARGB32` per SNI spec).
pub fn build_sni_icon_pixmaps(storing_enabled: bool) -> Vec<(i32, i32, Vec<u8>)> {
    vec![
        render_clipboard_icon_argb32(22, storing_enabled),
        render_clipboard_icon_argb32(32, storing_enabled),
    ]
}

/// Render a single square clipboard silhouette icon in network-byte-order `ARGB32` (`[A, R, G, B]`).
pub fn render_clipboard_icon_argb32(size: u32, storing_enabled: bool) -> (i32, i32, Vec<u8>) {
    let s = size.max(16);
    let scale = (s as f32) / 24.0;
    let mut pixmap = Pixmap::new(s, s).expect("tray icon pixmap");
    pixmap.fill(Color::TRANSPARENT);

    let board_fill = if storing_enabled {
        rgba(30, 44, 68, 255)
    } else {
        rgba(46, 50, 58, 235)
    };
    let board_stroke = if storing_enabled {
        rgba(76, 154, 255, 255)
    } else {
        rgba(148, 156, 170, 235)
    };
    let line_color = if storing_enabled {
        rgba(220, 235, 255, 255)
    } else {
        rgba(170, 176, 188, 210)
    };

    // Clipboard body
    let body = UiRect {
        x: 4.0,
        y: 4.5,
        w: 16.0,
        h: 17.5,
    };
    fill_rounded_rect(&mut pixmap, body, 3.0, board_fill, scale);
    stroke_rounded_rect(&mut pixmap, body, 3.0, 1.8, board_stroke, scale);

    // Top clip tab
    fill_rounded_rect(
        &mut pixmap,
        UiRect {
            x: 8.0,
            y: 2.0,
            w: 8.0,
            h: 4.0,
        },
        1.5,
        board_stroke,
        scale,
    );

    // Two crisp document lines inside clipboard
    fill_rounded_rect(
        &mut pixmap,
        UiRect {
            x: 7.5,
            y: 10.0,
            w: 9.0,
            h: 1.8,
        },
        0.9,
        line_color,
        scale,
    );
    fill_rounded_rect(
        &mut pixmap,
        UiRect {
            x: 7.5,
            y: 14.0,
            w: 6.5,
            h: 1.8,
        },
        0.9,
        line_color,
        scale,
    );

    // Status corner badge: green active dot vs red paused indicator
    if storing_enabled {
        fill_rounded_rect(
            &mut pixmap,
            UiRect {
                x: 15.5,
                y: 15.5,
                w: 5.5,
                h: 5.5,
            },
            2.75,
            rgba(72, 204, 136, 255),
            scale,
        );
    } else {
        fill_rounded_rect(
            &mut pixmap,
            UiRect {
                x: 13.5,
                y: 13.5,
                w: 8.0,
                h: 8.0,
            },
            2.5,
            rgba(255, 96, 96, 255),
            scale,
        );
        fill_rounded_rect(
            &mut pixmap,
            UiRect {
                x: 15.4,
                y: 15.3,
                w: 1.5,
                h: 4.4,
            },
            0.5,
            rgba(255, 255, 255, 255),
            scale,
        );
        fill_rounded_rect(
            &mut pixmap,
            UiRect {
                x: 18.1,
                y: 15.3,
                w: 1.5,
                h: 4.4,
            },
            0.5,
            rgba(255, 255, 255, 255),
            scale,
        );
    }

    // Un-premultiply RGBA -> SNI big-endian ARGB32 ([A, R, G, B]).
    let src = pixmap.data();
    let mut argb = Vec::with_capacity(src.len());
    for px in src.as_chunks::<4>().0 {
        let a = px[3];
        if a == 0 {
            argb.extend_from_slice(&[0, 0, 0, 0]);
        } else if a == 255 {
            argb.extend_from_slice(&[255, px[0], px[1], px[2]]);
        } else {
            let af = f32::from(a) / 255.0;
            let r = (f32::from(px[0]) / af).round().clamp(0.0, 255.0) as u8;
            let g = (f32::from(px[1]) / af).round().clamp(0.0, 255.0) as u8;
            let b = (f32::from(px[2]) / af).round().clamp(0.0, 255.0) as u8;
            argb.extend_from_slice(&[a, r, g, b]);
        }
    }

    (s as i32, s as i32, argb)
}
