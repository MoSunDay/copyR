use std::collections::HashMap;
use std::io::Cursor;

use copyr_config::default_config;
use copyr_core::{
    default_history_policy, empty_history, hash_image_png, image_draft_from_png, push_item,
    text_draft, toggle_pin, ItemSource,
};
use copyr_hotkeys::{default_app_shortcut_table, parse_shortcut};
use image::{ImageFormat, Rgba, RgbaImage};
use tiny_skia::Pixmap;

use super::*;

fn sample_png(w: u32, h: u32) -> Vec<u8> {
    let mut img = RgbaImage::new(w, h);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = Rgba([x as u8, y as u8, 220, 255]);
    }
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png).expect("png");
    buf.into_inner()
}

#[test]
fn main_window_pure_keyboard_copyq_loop_search_navigate_activate_and_hide() {
    let policy = default_history_policy();
    let table = default_app_shortcut_table();
    let png = sample_png(80, 60);

    let h = push_item(
        &empty_history(),
        text_draft("alpha wayland item", ItemSource::Clipboard),
        &policy,
        10,
    )
    .state;
    let h = push_item(
        &h,
        image_draft_from_png(&png, 80, 60, ItemSource::Screenshot),
        &policy,
        20,
    )
    .state;
    let h = toggle_pin(&h, 2);
    let h = push_item(
        &h,
        text_draft("beta rust clipboard", ItemSource::Clipboard),
        &policy,
        30,
    )
    .state;

    let s0 = init_main_view_state(&default_config());
    // Type 'w' in list mode -> starts type-to-search immediately.
    let (s1, cmd) = reduce_main_event(
        &s0,
        &h,
        MainEvent::KeyPressed {
            shortcut: parse_shortcut("W").unwrap(),
            typed_char: Some('w'),
        },
        &table,
    );
    assert_eq!(cmd, None);
    assert!(s1.filter_focused);
    assert_eq!(s1.filter_query, "w");
    assert_eq!(visible_items(&s1, &h).len(), 1);

    // Enter activates the matched item (id=1).
    let (s2, cmd_act) = reduce_main_event(
        &s1,
        &h,
        MainEvent::KeyPressed {
            shortcut: parse_shortcut("Enter").unwrap(),
            typed_char: None,
        },
        &table,
    );
    assert_eq!(cmd_act, Some(MainCommand::ActivateItem(1)));

    // First Esc clears filter; second Esc hides main window.
    let (s3, cmd_esc1) = reduce_main_event(
        &s2,
        &h,
        MainEvent::KeyPressed {
            shortcut: parse_shortcut("Esc").unwrap(),
            typed_char: None,
        },
        &table,
    );
    assert_eq!(cmd_esc1, None);
    assert!(s3.filter_query.is_empty());

    let (_, cmd_esc2) = reduce_main_event(
        &s3,
        &h,
        MainEvent::KeyPressed {
            shortcut: parse_shortcut("Esc").unwrap(),
            typed_char: None,
        },
        &table,
    );
    assert_eq!(cmd_esc2, Some(MainCommand::HideWindow));

    // Unfocus hides window when close_on_unfocus is enabled.
    let (_, cmd_unfocus) = reduce_main_event(&s3, &h, MainEvent::WindowUnfocused, &table);
    assert_eq!(cmd_unfocus, Some(MainCommand::HideWindow));
}

#[test]
fn ime_commit_shift_ctrl_multiselect_quick_select_and_auto_scroll_work() {
    let policy = default_history_policy();
    let table = default_app_shortcut_table();
    let mut h = empty_history();
    for i in 0..30u64 {
        let text = if i == 5 {
            String::from("截图测试 中文条目")
        } else {
            format!("clipboard item #{i}")
        };
        h = push_item(
            &h,
            text_draft(text, ItemSource::Clipboard),
            &policy,
            100 + i,
        )
        .state;
    }

    let s0 = init_main_view_state(&default_config());
    // Shift+Click selects range 0..=3 (4 items).
    let (s1, _) = reduce_main_event(
        &s0,
        &h,
        MainEvent::ClickRow {
            filtered_idx: 3,
            ctrl_held: false,
            shift_held: true,
            double_click: false,
        },
        &table,
    );
    assert_eq!(s1.multi_selected_ids.len(), 4);

    // Ctrl+Click toggles row 5 into multi-selection.
    let (s2, _) = reduce_main_event(
        &s1,
        &h,
        MainEvent::ClickRow {
            filtered_idx: 5,
            ctrl_held: true,
            shift_held: false,
            double_click: false,
        },
        &table,
    );
    assert_eq!(s2.multi_selected_ids.len(), 5);

    // Pressing End moves selection to the last row and scrolls viewport down.
    let (s3, _) = reduce_main_event(
        &s2,
        &h,
        MainEvent::KeyPressed {
            shortcut: parse_shortcut("End").unwrap(),
            typed_char: None,
        },
        &table,
    );
    assert_eq!(s3.selected_pos, 29);
    assert!(s3.scroll_y > 100.0);

    // Digit '2' in list browse activates row index 1 immediately.
    let (_, quick_cmd) = reduce_main_event(
        &s0,
        &h,
        MainEvent::KeyPressed {
            shortcut: parse_shortcut("2").unwrap(),
            typed_char: Some('2'),
        },
        &table,
    );
    assert_eq!(quick_cmd, Some(MainCommand::ActivateItem(h.items[1].id)));

    // CJK IME commit filters directly to the Chinese entry.
    let (s4, _) = reduce_main_event(
        &s0,
        &h,
        MainEvent::ImeCommit(String::from("截图测试")),
        &table,
    );
    assert!(s4.filter_focused);
    assert_eq!(visible_items(&s4, &h).len(), 1);
}

#[test]
fn renders_200_mixed_text_and_screenshot_items_with_thumbs_at_1_5x_hidpi() {
    let policy = default_history_policy();
    let png = sample_png(120, 80);
    let hash = hash_image_png(&png);
    let decoded = decode_png_thumb(&png).expect("decode thumb");
    assert_eq!((decoded.width, decoded.height), (120, 80));

    let mut thumbs = HashMap::new();
    thumbs.insert(hash, decoded);

    let mut h = empty_history();
    for i in 0..199u64 {
        h = push_item(
            &h,
            text_draft(
                format!("条目 #{i}\n纯 Wayland 剪贴板测试"),
                ItemSource::Clipboard,
            ),
            &policy,
            100 + i,
        )
        .state;
    }
    h = push_item(
        &h,
        image_draft_from_png(&png, 120, 80, ItemSource::Screenshot),
        &policy,
        500,
    )
    .state;
    h = toggle_pin(&h, 200);

    let state = init_main_view_state(&default_config());
    let scale = 1.5f32;
    let w = 540.0f32;
    let h_px = 620.0f32;
    let mut pixmap = Pixmap::new((w * scale) as u32, (h_px * scale) as u32).expect("pixmap");
    let hits = render_main_window(&mut pixmap, w, h_px, scale, &state, &h, &thumbs);

    // Virtual scrolling renders only visible rows plus toolbar controls.
    assert!(hits.len() >= 8 && hits.len() < 30);
    assert!(hits.iter().any(|t| t.event == MainEvent::ToolbarScreenshot));
    assert!(hits.iter().any(|t| matches!(
        t.event,
        MainEvent::ClickRow {
            filtered_idx: 0,
            ..
        }
    )));

    // Scrolled list cards must never hijack top bar search/toolbar hit-testing (P1 #13).
    let mut scrolled = state;
    scrolled.scroll_y = 24.0;
    let scrolled_hits = render_main_window(&mut pixmap, w, h_px, scale, &scrolled, &h, &thumbs);
    assert_eq!(
        hit_test(&scrolled_hits, 40.0, 22.0),
        Some(MainEvent::FocusSearch(true))
    );
    assert_eq!(
        hit_test(&scrolled_hits, w - 30.0, 22.0),
        Some(MainEvent::ToolbarPreferences)
    );
}

#[test]
fn stale_multi_select_is_cleared_on_filter_and_delete_to_prevent_hidden_deletion() {
    use copyr_hotkeys::{KeyCode, Modifiers, Shortcut};

    let policy = default_history_policy();
    let table = default_app_shortcut_table();
    let mut h = empty_history();
    h = push_item(
        &h,
        text_draft("alpha-secret", ItemSource::Clipboard),
        &policy,
        1,
    )
    .state;
    h = push_item(
        &h,
        text_draft("beta-visible", ItemSource::Clipboard),
        &policy,
        2,
    )
    .state;
    let beta_id = h.items[0].id;
    let alpha_id = h.items[1].id;

    // Click alpha (index 1), then filter to "beta" so alpha is hidden.
    let s0 = init_main_view_state(&default_config());
    let (s1, _) = reduce_main_event(
        &s0,
        &h,
        MainEvent::ClickRow {
            filtered_idx: 1,
            ctrl_held: false,
            shift_held: false,
            double_click: false,
        },
        &table,
    );
    assert_eq!(s1.multi_selected_ids, vec![alpha_id]);

    let (mut s2, _) =
        reduce_main_event(&s1, &h, MainEvent::ImeCommit(String::from("beta")), &table);
    assert!(s2.multi_selected_ids.is_empty());

    // Even if a stale hidden ID remained in multi_selected_ids, Del in list mode targets only visible beta.
    s2.filter_focused = false;
    s2.multi_selected_ids = vec![alpha_id];
    let (s3, cmd) = reduce_main_event(
        &s2,
        &h,
        MainEvent::KeyPressed {
            shortcut: Shortcut {
                modifiers: Modifiers::default(),
                key: KeyCode::Del,
            },
            typed_char: None,
        },
        &table,
    );
    assert_eq!(cmd, Some(MainCommand::DeleteItems(vec![beta_id])));
    assert!(s3.multi_selected_ids.is_empty());
}

#[test]
#[ignore = "requires live Wayland compositor"]
fn live_wayland_shell_binds_hidpi_and_ime_globals() {
    use crate::wayland_win_state::{init_win_state, WinState};
    use wayland_client::{Connection, EventQueue};

    let conn = Connection::connect_to_env().expect("wayland display");
    let mut queue: EventQueue<WinState> = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = init_win_state(540, 620);
    conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut state).expect("roundtrip 1");
    queue.roundtrip(&mut state).expect("roundtrip 2");

    assert!(state.compositor.is_some());
    assert!(state.shm.is_some());
    assert!(state.wm_base.is_some());
    assert!(state.viewporter.is_some());
    assert!(state.frac_scale_mgr.is_some());
    assert!(state.text_input_mgr.is_some());
}
