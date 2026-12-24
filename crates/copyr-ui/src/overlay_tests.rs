use std::collections::HashMap;
use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use copyr_config::default_config;
use copyr_core::{
    default_history_policy, edit_text_item, empty_history, hash_image_png, image_draft_from_png,
    push_item, text_draft, ItemContent, ItemSource,
};
use copyr_hotkeys::{default_app_shortcut_table, parse_shortcut};
use copyr_store::{load_history, save_history, store_paths};
use image::{ImageFormat, Rgba, RgbaImage};
use tiny_skia::Pixmap;

use super::*;

fn test_png(w: u32, h: u32) -> Vec<u8> {
    let mut img = RgbaImage::new(w, h);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = Rgba([(x % 256) as u8, (y % 256) as u8, 180, 255]);
    }
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png).expect("png");
    buf.into_inner()
}

fn temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("copyr-ui-{label}-{nanos}"));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn f2_inline_edit_persists_to_sqlite_and_ctrl_n_creates_new_text_item() {
    let policy = default_history_policy();
    let table = default_app_shortcut_table();
    let h0 = push_item(
        &empty_history(),
        text_draft("hello", ItemSource::Clipboard),
        &policy,
        1_000,
    )
    .state;
    let s0 = init_main_view_state(&default_config());

    // F2 enters inline edit pre-populated with body.
    let (s1, cmd) = reduce_main_event(
        &s0,
        &h0,
        MainEvent::KeyPressed {
            shortcut: parse_shortcut("F2").unwrap(),
            typed_char: None,
        },
        &table,
    );
    assert_eq!(cmd, None);
    assert_eq!(s1.editing_item_id, Some(1));
    assert_eq!(s1.edit_buffer, "hello");

    // Enter adds newline, IME commits CJK suffix, Ctrl+Enter saves atomically.
    let (s2, _) = reduce_main_event(
        &s1,
        &h0,
        MainEvent::KeyPressed {
            shortcut: parse_shortcut("Enter").unwrap(),
            typed_char: None,
        },
        &table,
    );
    let (s3, _) = reduce_main_event(
        &s2,
        &h0,
        MainEvent::ImeCommit(String::from("纯Wayland编辑")),
        &table,
    );
    let (s4, save_cmd) = reduce_main_event(
        &s3,
        &h0,
        MainEvent::KeyPressed {
            shortcut: parse_shortcut("Ctrl+Enter").unwrap(),
            typed_char: None,
        },
        &table,
    );
    assert!(!is_inline_editing(&s4));
    let Some(MainCommand::SaveEditItem { id, text }) = save_cmd else {
        panic!("expected SaveEditItem");
    };
    assert_eq!(id, 1);
    assert_eq!(text, "hello\n纯Wayland编辑");

    // Apply pure edit + persist to SQLite + reload to verify end-to-end persistence.
    let edited = edit_text_item(&h0, id, text, 2_000).expect("edited");
    let dir = temp_dir("f2-persist");
    let paths = store_paths(dir.clone());
    save_history(&paths, &edited).expect("save history");
    let reloaded = load_history(&paths).expect("reload history");
    assert_eq!(reloaded.items.len(), 1);
    assert_ne!(reloaded.items[0].content_hash, h0.items[0].content_hash);
    if let ItemContent::Text { body, .. } = &reloaded.items[0].content {
        assert_eq!(body, "hello\n纯Wayland编辑");
    } else {
        panic!("expected text item");
    }
    let _ = fs::remove_dir_all(&dir);

    // Ctrl+N opens top inline creator; F2 commits CreateTextItem.
    let (n1, _) = reduce_main_event(
        &s4,
        &edited,
        MainEvent::KeyPressed {
            shortcut: parse_shortcut("Ctrl+N").unwrap(),
            typed_char: None,
        },
        &table,
    );
    assert!(n1.creating_new_item);
    let (n2, _) = reduce_main_event(
        &n1,
        &edited,
        MainEvent::ImeCommit(String::from("手动条目")),
        &table,
    );
    let (n3, create_cmd) = reduce_main_event(
        &n2,
        &edited,
        MainEvent::KeyPressed {
            shortcut: parse_shortcut("F2").unwrap(),
            typed_char: None,
        },
        &table,
    );
    assert!(!n3.creating_new_item);
    assert_eq!(
        create_cmd,
        Some(MainCommand::CreateTextItem {
            text: String::from("手动条目")
        })
    );
}

#[test]
fn f7_preview_splits_responsively_handles_3k_image_zoom_and_exports_png() {
    let policy = default_history_policy();
    let table = default_app_shortcut_table();
    let png = test_png(160, 100);
    let hash = hash_image_png(&png);
    let h = push_item(
        &empty_history(),
        image_draft_from_png(&png, 2880, 1920, ItemSource::Screenshot),
        &policy,
        5_000,
    )
    .state;

    // Wide layout splits right; narrow layout splits bottom.
    let area = UiRect {
        x: 12.0,
        y: 56.0,
        w: 900.0,
        h: 560.0,
    };
    let (list_wide, prev_wide) = compute_main_layout(area, 924.0, true);
    let prev_wide = prev_wide.expect("wide preview");
    assert!(prev_wide.x > list_wide.x + list_wide.w);

    let narrow_area = UiRect {
        x: 12.0,
        y: 56.0,
        w: 516.0,
        h: 540.0,
    };
    let (list_narrow, prev_narrow) = compute_main_layout(narrow_area, 540.0, true);
    let prev_narrow = prev_narrow.expect("narrow preview");
    assert!(prev_narrow.y > list_narrow.y + list_narrow.h);

    // F7 enables preview, TogglePreviewZoom switches Fit <-> ActualSize, Save button emits command.
    let s0 = init_main_view_state(&default_config());
    let (s1, _) = reduce_main_event(
        &s0,
        &h,
        MainEvent::KeyPressed {
            shortcut: parse_shortcut("F7").unwrap(),
            typed_char: None,
        },
        &table,
    );
    assert!(s1.show_preview);
    let (s2, _) = reduce_main_event(&s1, &h, MainEvent::TogglePreviewZoom, &table);
    assert_eq!(s2.preview_zoom, PreviewZoomMode::ActualSize);
    let (_, save_cmd) = reduce_main_event(&s2, &h, MainEvent::SaveSelectedImagePng, &table);
    assert_eq!(save_cmd, Some(MainCommand::SaveImageAsPng(1)));

    // Render 1.5x HiDPI wide window with F7 preview open in ActualSize mode.
    let decoded = decode_png_thumb(&png).expect("decode");
    let mut full_images = HashMap::new();
    full_images.insert(hash, decoded);
    let scale = 1.5f32;
    let mut pixmap = Pixmap::new((960.0 * scale) as u32, (620.0 * scale) as u32).unwrap();
    let hits = render_main_window_with_previews(
        &mut pixmap,
        960.0,
        620.0,
        scale,
        &s2,
        &h,
        &HashMap::new(),
        &full_images,
    );
    assert!(hits.iter().any(|t| t.event == MainEvent::TogglePreviewZoom));
    assert!(hits
        .iter()
        .any(|t| t.event == MainEvent::SaveSelectedImagePng));

    // Atomic PNG export produces exact file bytes.
    let dir = temp_dir("png-export");
    let export_path = dir.join(default_png_export_name(&h.items[0]));
    export_png_atomically(&png, &export_path).expect("export png");
    assert_eq!(fs::read(&export_path).expect("read exported"), png);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn f4_metadata_ctrl_shift_c_clipboard_modal_and_context_menu_work_end_to_end() {
    let policy = default_history_policy();
    let table = default_app_shortcut_table();
    let png = test_png(64, 48);
    let h = push_item(
        &empty_history(),
        text_draft("alpha secret-free text", ItemSource::Clipboard),
        &policy,
        1_000,
    )
    .state;
    let h = push_item(
        &h,
        image_draft_from_png(&png, 64, 48, ItemSource::Screenshot),
        &policy,
        2_000,
    )
    .state;

    let s0 = init_main_view_state(&default_config());

    // F4 opens item metadata modal; Esc closes it without hiding window.
    let (s1, cmd_f4) = reduce_main_event(
        &s0,
        &h,
        MainEvent::KeyPressed {
            shortcut: parse_shortcut("F4").unwrap(),
            typed_char: None,
        },
        &table,
    );
    assert_eq!(cmd_f4, None);
    assert_eq!(s1.detail_modal, Some(DetailModal::ItemMetadata(2)));
    let (s2, cmd_esc) = reduce_main_event(
        &s1,
        &h,
        MainEvent::KeyPressed {
            shortcut: parse_shortcut("Esc").unwrap(),
            typed_char: None,
        },
        &table,
    );
    assert_eq!(cmd_esc, None);
    assert_eq!(s2.detail_modal, None);

    // Ctrl+Shift+C requests live clipboard snapshot, and OpenClipboardModal displays it.
    let (s3, cmd_clip) = reduce_main_event(
        &s2,
        &h,
        MainEvent::KeyPressed {
            shortcut: parse_shortcut("Ctrl+Shift+C").unwrap(),
            typed_char: None,
        },
        &table,
    );
    assert_eq!(cmd_clip, Some(MainCommand::ShowClipboardContent));
    let snap = ClipboardSnapshotView::Image {
        width: 64,
        height: 48,
        byte_len: png.len() as u64,
        mime: String::from("image/png"),
        digest: hash_image_png(&png),
        thumb: decode_png_thumb(&png),
    };
    let (s4, _) = reduce_main_event(&s3, &h, MainEvent::OpenClipboardModal(snap.clone()), &table);
    assert_eq!(s4.detail_modal, Some(DetailModal::CurrentClipboard(snap)));

    // Render modal and confirm Close hit target sits on top.
    let mut pixmap = Pixmap::new(640, 480).unwrap();
    let modal_hits = render_main_window(&mut pixmap, 640.0, 480.0, 1.0, &s4, &h, &HashMap::new());
    assert!(modal_hits.iter().any(|t| t.event == MainEvent::CloseModal));

    // Shift+F10 opens context menu on image item; selecting SavePng emits SaveImageAsPng(2).
    let (s5, _) = reduce_main_event(&s4, &h, MainEvent::CloseModal, &table);
    let (s6, _) = reduce_main_event(
        &s5,
        &h,
        MainEvent::KeyPressed {
            shortcut: parse_shortcut("Shift+F10").unwrap(),
            typed_char: None,
        },
        &table,
    );
    assert!(s6.context_menu.is_some());
    let menu_hits = render_main_window(&mut pixmap, 640.0, 480.0, 1.0, &s6, &h, &HashMap::new());
    assert!(menu_hits
        .iter()
        .any(|t| t.event == MainEvent::ContextMenuSelect(ContextMenuAction::SavePng)));
    let (s7, cmd_menu) = reduce_main_event(
        &s6,
        &h,
        MainEvent::ContextMenuSelect(ContextMenuAction::SavePng),
        &table,
    );
    assert!(s7.context_menu.is_none());
    assert_eq!(cmd_menu, Some(MainCommand::SaveImageAsPng(2)));
}

#[test]
fn video_card_f7_preview_context_menu_and_record_toolbar_render_cleanly() {
    let policy = default_history_policy();
    let table = default_app_shortcut_table();
    let poster = test_png(320, 180);
    let vhash = copyr_core::hash_video_mp4(b"mp4-ui-demo");
    let vmeta = copyr_core::VideoMeta {
        width: 1280,
        height: 720,
        duration_ms: 14_000,
        frame_count: 420,
        fps: 30,
        byte_len: 1_850_000,
        mime: copyr_core::SharedStr::from("video/mp4"),
        file_path: copyr_core::SharedStr::from("/home/m/Videos/copyr-video-20261223-224800.mp4"),
    };
    let h = push_item(
        &empty_history(),
        text_draft("Wayland MP4 录屏测试笔记", ItemSource::Clipboard),
        &policy,
        10,
    )
    .state;
    let h = push_item(
        &h,
        image_draft_from_png(&poster, 320, 180, ItemSource::Screenshot),
        &policy,
        20,
    )
    .state;
    let h = push_item(
        &h,
        copyr_core::video_draft_from_mp4(vhash.clone(), vmeta, ItemSource::VideoCapture),
        &policy,
        30,
    )
    .state;

    let mut state = init_main_view_state(&default_config());
    state.show_preview = true;
    let mut thumbs = HashMap::new();
    thumbs.insert(vhash, decode_png_thumb(&poster).expect("poster"));
    thumbs.insert(
        hash_image_png(&poster),
        decode_png_thumb(&poster).expect("shot"),
    );

    let scale = 1.5f32;
    let mut pixmap = Pixmap::new((900.0 * scale) as u32, (520.0 * scale) as u32).unwrap();
    let hits = render_main_window(&mut pixmap, 900.0, 520.0, scale, &state, &h, &thumbs);
    assert!(hits.iter().any(|t| t.event == MainEvent::ToolbarRecord));
    assert!(hits.iter().any(|t| t.event == MainEvent::OpenSelectedVideo));

    if let Ok(dump) = std::env::var("COPYR_DUMP_UI_VIDEO_PNG") {
        if let Some(img) = RgbaImage::from_raw(pixmap.width(), pixmap.height(), pixmap.take()) {
            let _ = img.save(dump);
        }
    }

    let (_, cmd_play) = reduce_main_event(&state, &h, MainEvent::OpenSelectedVideo, &table);
    assert_eq!(cmd_play, Some(MainCommand::OpenVideoFile(3)));
    let (_, cmd_rec) = reduce_main_event(&state, &h, MainEvent::ToolbarRecord, &table);
    assert_eq!(cmd_rec, Some(MainCommand::ToggleVideoRecord));
}
