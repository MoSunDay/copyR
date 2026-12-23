use std::collections::HashMap;
use std::io::Cursor;
use std::sync::mpsc;

use copyr_config::default_config;
use copyr_core::{
    default_history_policy, empty_history, hash_image_png, image_draft_from_png, push_item,
    text_draft, ItemSource,
};
use copyr_hotkeys::{default_app_shortcut_table, parse_shortcut};
use image::{ImageFormat, Rgba, RgbaImage};
use tiny_skia::Pixmap;

use super::*;

fn sample_png(w: u32, h: u32) -> Vec<u8> {
    let mut img = RgbaImage::new(w, h);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = Rgba([(x % 255) as u8, 120, (y % 255) as u8, 255]);
    }
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png).expect("png");
    buf.into_inner()
}

#[test]
fn tray_menu_quick_select_filter_and_hidpi_screenshot_thumb_render() {
    let policy = default_history_policy();
    let table = default_app_shortcut_table();
    let png = sample_png(96, 64);
    let hash = hash_image_png(&png);

    let h = push_item(
        &empty_history(),
        text_draft("alpha rust note", ItemSource::Clipboard),
        &policy,
        10,
    )
    .state;
    let h = push_item(
        &h,
        image_draft_from_png(&png, 96, 64, ItemSource::Screenshot),
        &policy,
        20,
    )
    .state;

    let s0 = init_tray_menu_state(&default_config());
    // Pressing '1' activates top screenshot item immediately with paste enabled.
    let (_, cmd1) = reduce_tray_menu_event(
        &s0,
        &h,
        TrayMenuEvent::KeyPressed {
            shortcut: parse_shortcut("1").unwrap(),
            typed_char: Some('1'),
        },
        &table,
    );
    assert_eq!(
        cmd1,
        Some(TrayMenuCommand::ActivateItem {
            item_id: 2,
            paste: true
        })
    );

    // Typing 'z' (or 'r') filters to text item; 'u' matches only "alpha rust note".
    let (s1, cmd_f) = reduce_tray_menu_event(
        &s0,
        &h,
        TrayMenuEvent::KeyPressed {
            shortcut: parse_shortcut("U").unwrap(),
            typed_char: Some('u'),
        },
        &table,
    );
    assert_eq!(cmd_f, None);
    assert_eq!(tray_visible_items(&s1, &h).len(), 1);
    let (_, cmd_enter) = reduce_tray_menu_event(
        &s1,
        &h,
        TrayMenuEvent::KeyPressed {
            shortcut: parse_shortcut("Enter").unwrap(),
            typed_char: None,
        },
        &table,
    );
    assert_eq!(
        cmd_enter,
        Some(TrayMenuCommand::ActivateItem {
            item_id: 1,
            paste: true
        })
    );

    // Unfocused closes immediately.
    let (_, cmd_blur) = reduce_tray_menu_event(&s0, &h, TrayMenuEvent::Unfocused, &table);
    assert_eq!(cmd_blur, Some(TrayMenuCommand::Close));

    // Render 1.5x HiDPI compact popup with screenshot thumbnail.
    let mut thumbs = HashMap::new();
    thumbs.insert(hash, decode_png_thumb(&png).expect("thumb"));
    let vis = tray_visible_items(&s0, &h);
    let pop_h = tray_popup_height(&vis, s0.show_images);
    let scale = 1.5f32;
    let mut pixmap = Pixmap::new((380.0 * scale) as u32, (pop_h as f32 * scale) as u32).unwrap();
    let hits = render_tray_menu(&mut pixmap, 380.0, pop_h as f32, scale, &s0, &h, &thumbs);
    assert!(hits.iter().any(|t| t.event == TrayMenuEvent::ClickRow(0)));
    assert!(hits
        .iter()
        .any(|t| t.event == TrayMenuEvent::ActionScreenshot));
}

#[test]
fn sni_icon_pixmaps_differ_between_active_and_paused_and_dbusmenu_maps_actions() {
    let active = build_sni_icon_pixmaps(true);
    let paused = build_sni_icon_pixmaps(false);
    let recording = build_sni_icon_pixmaps_with_recording(true, true);
    assert_eq!(active.len(), 2);
    assert_eq!(active[0].0, 22);
    assert_eq!(active[0].2.len(), 22 * 22 * 4);
    assert_eq!(active[1].0, 32);
    assert_eq!(active[1].2.len(), 32 * 32 * 4);
    assert_ne!(active[0].2, paused[0].2);
    assert_ne!(active[0].2, recording[0].2);

    let active_entries = build_tray_menu_entries(true, false);
    let paused_entries = build_tray_menu_entries(false, false);
    let rec_entries = build_tray_menu_entries(true, true);
    assert!(active_entries.iter().any(|e| e.label == "暂停记录"));
    assert!(paused_entries.iter().any(|e| e.label == "恢复记录"));
    assert!(active_entries.iter().any(|e| e.label == "区域录屏 (MP4)"));
    assert!(rec_entries.iter().any(|e| e.label == "停止录屏 (MP4)"));
    assert!(rec_entries.iter().any(|e| e.label == "取消录屏"));
    assert_eq!(
        tray_action_for_menu_id(1),
        Some(TrayAction::ToggleMainWindow)
    );
    assert_eq!(tray_action_for_menu_id(2), Some(TrayAction::Screenshot));
    assert_eq!(tray_action_for_menu_id(3), Some(TrayAction::ToggleStoring));
    assert_eq!(
        tray_action_for_menu_id(4),
        Some(TrayAction::OpenPreferences)
    );
    assert_eq!(tray_action_for_menu_id(5), Some(TrayAction::Exit));
    assert_eq!(tray_action_for_menu_id(6), Some(TrayAction::RecordVideo));
    assert_eq!(
        tray_action_for_menu_id(7),
        Some(TrayAction::CancelRecording)
    );
}

#[test]
fn sni_watcher_owner_change_predicate_triggers_only_for_live_watcher_owner() {
    assert!(should_reregister_for_owner_change(
        WATCHER_BUS_NAME,
        ":1.178"
    ));
    assert!(!should_reregister_for_owner_change(WATCHER_BUS_NAME, ""));
    assert!(!should_reregister_for_owner_change(WATCHER_BUS_NAME, "   "));
    assert!(!should_reregister_for_owner_change(
        "org.freedesktop.Notifications",
        ":1.178"
    ));
    assert!(!watcher_retry_delays_ms().is_empty());
}

#[test]
#[ignore = "registers live SNI item on session D-Bus with m0-panel StatusNotifierWatcher"]
fn live_sni_tray_registers_updates_and_shuts_down_cleanly() {
    let (tx, _rx) = mpsc::channel();
    let handle = spawn_sni_tray(true, tx).expect("spawn sni tray");
    assert!(sni_bus_name(&handle).starts_with("org.kde.StatusNotifierItem-"));
    update_sni_storing_state(&handle, false);
    update_sni_storing_state(&handle, true);
    shutdown_sni_tray(handle);
}

#[test]
#[ignore = "run inside private dbus-run-session to verify watcher cold-start & restart re-registration"]
fn sni_tray_auto_reregisters_across_watcher_restart() {
    use std::time::Duration;
    use zbus::blocking::Connection;

    struct MockWatcher {
        tx: mpsc::Sender<String>,
    }

    #[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
    impl MockWatcher {
        fn register_status_notifier_item(&self, service: &str) {
            let _ = self.tx.send(service.to_string());
        }
    }

    // 1. Start copyR SNI tray BEFORE any StatusNotifierWatcher exists (cold boot race).
    let (tray_tx, _tray_rx) = mpsc::channel();
    let handle = spawn_sni_tray(true, tray_tx).expect("spawn sni tray before watcher");
    let expected = sni_bus_name(&handle).to_string();

    // 2. First watcher appears -> copyR must detect NameOwnerChanged and register automatically.
    let (reg_tx1, reg_rx1) = mpsc::channel();
    let w1 = Connection::session().expect("watcher1 bus");
    w1.object_server()
        .at("/StatusNotifierWatcher", MockWatcher { tx: reg_tx1 })
        .expect("export watcher1");
    w1.request_name(WATCHER_BUS_NAME).expect("claim watcher1");
    let got1 = reg_rx1
        .recv_timeout(Duration::from_secs(3))
        .expect("initial watcher registration");
    assert_eq!(got1, expected);

    // 3. Simulate m0-panel restart: close watcher1, start watcher2 -> must re-register!
    let _ = zbus::block_on(w1.inner().clone().close());
    drop(w1);

    let (reg_tx2, reg_rx2) = mpsc::channel();
    let w2 = Connection::session().expect("watcher2 bus");
    w2.object_server()
        .at("/StatusNotifierWatcher", MockWatcher { tx: reg_tx2 })
        .expect("export watcher2");
    w2.request_name(WATCHER_BUS_NAME).expect("claim watcher2");
    let got2 = reg_rx2
        .recv_timeout(Duration::from_secs(3))
        .expect("re-registration after watcher restart");
    assert_eq!(got2, expected);

    let _ = zbus::block_on(w2.inner().clone().close());
    shutdown_sni_tray(handle);
}
