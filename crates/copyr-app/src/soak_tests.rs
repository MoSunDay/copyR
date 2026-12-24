//! Release-grade soak stress test: 200 mixed items (60 PNGs), 1000 copies, 50 screenshots, 100 UI cycles.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use copyr_clipboard::{
    default_pipeline_config, ingest_clipboard_event, init_pipeline, make_text_payload,
    ClipboardEvent, IngestAction,
};
use copyr_config::{default_config, default_screenshot_config};
use copyr_core::{default_history_policy, empty_history, referenced_image_hashes, ItemContent};
use copyr_screenshot::{encode_rgba_to_png_fast, CaptureProtocol, EncodedScreenshot};
use copyr_store::{load_history, save_history_and_gc, store_disk_usage, store_paths};
use copyr_ui::{
    init_main_view_state, init_tray_menu_state, render_main_window_with_previews, render_tray_menu,
    tray_popup_height, tray_visible_items,
};
use tiny_skia::Pixmap;

use crate::daemon_state::{load_thumb_map_limited, sync_thumb_map};
use crate::screenshot_flow::commit_encoded_screenshot;

static BENCH_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_bench_dir(label: &str) -> PathBuf {
    let n = BENCH_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("copyr-soak-{label}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn open_fd_count() -> usize {
    fs::read_dir("/proc/self/fd")
        .map(|rd| rd.count())
        .unwrap_or(0)
}

fn synthetic_screenshot(seed: u8, w: u32, h: u32) -> EncodedScreenshot {
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for (idx, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        px[0] = ((idx as u8).wrapping_add(seed)) & 0xF0;
        px[1] = seed;
        px[2] = 0x80;
        px[3] = 0xFF;
    }
    let png_bytes = encode_rgba_to_png_fast(&rgba, w, h).expect("encode fast png");
    let (tw, th, small) = copyr_store::downsample_rgba_box(&rgba, w, h, 320, 240);
    let thumb_png = encode_rgba_to_png_fast(&small, tw, th).ok();
    EncodedScreenshot {
        content_hash: copyr_core::hash_image_png(&png_bytes),
        png_bytes,
        thumb_png,
        width: w,
        height: h,
        output_name: String::from("eDP-1"),
        protocol: CaptureProtocol::ExtImageCopyCaptureV1,
    }
}

#[test]
#[ignore = "heavy 1000-copy + 50-screenshot + 100-UI-cycle soak benchmark (run in release mode)"]
fn soak_benchmark_200_items_60_pngs_1000_copies_50_shots_100_ui_cycles() {
    let root = temp_bench_dir("full");
    let paths = store_paths(root.clone());
    let policy = default_history_policy();
    let pcfg = default_pipeline_config();
    let mut scfg = default_screenshot_config();
    scfg.notify_on_capture = false;
    let cfg = default_config();

    let mut history = empty_history();
    let mut pipeline = init_pipeline(true);
    let mut now_ms = 10_000u64;

    // 1. Pre-populate 200 mixed items: 140 texts + 60 2K-ish PNGs (1920x1080 synthetic -> fast lossless PNG).
    let t_seed = Instant::now();
    for i in 0..140u64 {
        now_ms += 200;
        let ev = ClipboardEvent::Captured(make_text_payload(format!(
            "preseed-item-{i} 纯Wayland剪贴板基准条目"
        )));
        let out = ingest_clipboard_event(&pipeline, &history, ev, &policy, &pcfg, now_ms);
        pipeline = out.pipeline;
        history = out.history;
    }
    for i in 0..60u8 {
        now_ms += 200;
        let shot = synthetic_screenshot(i, 1920, 1080);
        let res = commit_encoded_screenshot(
            shot, &paths, &history, &pipeline, &policy, &pcfg, None, &scfg, now_ms,
        )
        .expect("seed screenshot");
        history = res.history;
        pipeline = res.pipeline;
    }
    save_history_and_gc(&paths, &history).expect("save seeded");
    assert_eq!(history.items.len(), 200);
    let seed_ms = t_seed.elapsed().as_millis();

    let fd_before = open_fd_count();

    // 2. Measure 200-item (60 PNG) SQLite reload time.
    let t_reload = Instant::now();
    let reloaded = load_history(&paths).expect("reload 200");
    let reload_ms = t_reload.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(reloaded.items.len(), 200);

    // 3. Stress: 1000 clipboard text copies (in-memory ingest + periodic SQLite WAL persist).
    let t_copies = Instant::now();
    for i in 0..1000u64 {
        now_ms += 200;
        let ev = ClipboardEvent::Captured(make_text_payload(format!("soak-copy-{i}")));
        let out = ingest_clipboard_event(&pipeline, &history, ev, &policy, &pcfg, now_ms);
        pipeline = out.pipeline;
        if let IngestAction::StoreText { .. } | IngestAction::Promoted { .. } = out.action {
            history = out.history;
            if i % 50 == 49 {
                save_history_and_gc(&paths, &history).expect("batch persist");
            }
        }
    }
    save_history_and_gc(&paths, &history).expect("final copy persist");
    let copies_ms = t_copies.elapsed().as_millis();
    assert_eq!(history.items.len(), 200);

    // 4. Stress: 50 consecutive screenshots (1280x720 PNG encode -> blob -> thumb -> SQLite + GC).
    let t_shots = Instant::now();
    for i in 0..50u8 {
        now_ms += 200;
        let shot = synthetic_screenshot(100u8.wrapping_add(i), 1280, 720);
        let res = commit_encoded_screenshot(
            shot, &paths, &history, &pipeline, &policy, &pcfg, None, &scfg, now_ms,
        )
        .expect("stress screenshot");
        history = res.history;
        pipeline = res.pipeline;
    }
    let shots_ms = t_shots.elapsed().as_millis();

    // 5. Stress: 100 show/hide UI cycles (main window 1.5x HiDPI + Alt+S popup with limited thumb decode).
    let main_state = init_main_view_state(&cfg);
    let tray_state = init_tray_menu_state(&cfg);
    let mut main_thumbs = HashMap::new();
    let empty_full = HashMap::new();
    let t_ui = Instant::now();
    let mut tray_menu_total_us = 0u128;
    for _ in 0..100 {
        sync_thumb_map(&paths, &history, &mut main_thumbs, None);
        let mut pixmap = Pixmap::new((540.0 * 1.5) as u32, (620.0 * 1.5) as u32).unwrap();
        let _ = render_main_window_with_previews(
            &mut pixmap,
            540.0,
            620.0,
            1.5,
            &main_state,
            &history,
            &main_thumbs,
            &empty_full,
        );

        let t_tray = Instant::now();
        let tray_thumbs = load_thumb_map_limited(&paths, &history, cfg.tray.tray_items);
        let vis = tray_visible_items(&tray_state, &history);
        let ph = tray_popup_height(&vis, tray_state.show_images);
        let mut pop_pm = Pixmap::new((380.0 * 1.5) as u32, (ph as f32 * 1.5) as u32).unwrap();
        let _ = render_tray_menu(
            &mut pop_pm,
            380.0,
            ph as f32,
            1.5,
            &tray_state,
            &history,
            &tray_thumbs,
        );
        tray_menu_total_us += t_tray.elapsed().as_micros();
    }
    let ui_ms = t_ui.elapsed().as_millis();
    let avg_tray_ms = (tray_menu_total_us as f64) / 100.0 / 1000.0;

    // 6. Verify zero blob/thumb leaks and zero FD leaks.
    let ref_hashes = referenced_image_hashes(&history);
    let usage = store_disk_usage(&paths).expect("disk usage");
    let fd_after = open_fd_count();
    let img_count = history
        .items
        .iter()
        .filter(|it| matches!(it.content, ItemContent::Image { .. }))
        .count();

    println!("SOAK_SUMMARY:");
    println!("  seed_200_with_60_2k_png_ms = {seed_ms}");
    println!("  reload_200_items_ms        = {reload_ms:.2}");
    println!("  stress_1000_copies_ms      = {copies_ms}");
    println!("  stress_50_screenshots_ms   = {shots_ms}");
    println!("  stress_100_ui_cycles_ms    = {ui_ms}");
    println!("  avg_alt_s_menu_ms          = {avg_tray_ms:.2}");
    println!(
        "  referenced_images          = {img_count} (blobs={}, thumbs={})",
        usage.blob_files, usage.thumb_files
    );
    println!("  open_fds_before_after      = {fd_before} -> {fd_after}");

    assert_eq!(usage.blob_files, ref_hashes.len());
    assert_eq!(usage.thumb_files, ref_hashes.len());
    assert!(
        fd_after <= fd_before + 4,
        "FD leak detected: {fd_before} -> {fd_after}"
    );
    assert!(
        avg_tray_ms < 50.0,
        "Alt+S menu avg latency exceeded 50ms: {avg_tray_ms:.2}ms"
    );

    let _ = fs::remove_dir_all(&root);
}
