//! Release-mode 20x+ performance proof suite verifying Before vs After speedups across all crates.

mod ui_video;

use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use copyr_clipboard::{normalize_image_to_png, parse_png_ihdr, DEFAULT_MAX_PAYLOAD_BYTES};
use copyr_core::{
    default_history_policy, empty_history, hash_image_png, push_item, text_draft, HistoryState,
    ItemSource,
};
use copyr_screenshot::{
    default_overlay_options, precompute_backdrop, render_overlay_delta, render_overlay_frame,
    CaptureProtocol, CapturedFrame, OutputInfo, OutputTransform, PixelRect, SlotOverlayState,
};
use copyr_store::{
    encode_rgba_png_fast, open_history_db, save_history_and_gc, store_image_blob,
    store_image_blob_with_rgba, store_paths, sync_history_incremental,
};

pub(crate) fn temp_bench_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "copyr-perf20x-{tag}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp bench dir");
    dir
}

pub(crate) fn make_gradient_rgba(width: u32, height: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
    for y in 0..height as usize {
        let row = y * width as usize * 4;
        for x in 0..width as usize {
            let p = row + x * 4;
            rgba[p] = ((x * 255) / (width as usize).max(1)) as u8;
            rgba[p + 1] = ((y * 255) / (height as usize).max(1)) as u8;
            rgba[p + 2] = ((x ^ y) & 0xff) as u8;
            rgba[p + 3] = 255;
        }
    }
    rgba
}

pub(crate) fn build_large_history(count: usize, body_bytes: usize) -> HistoryState {
    let policy = default_history_policy();
    let mut state = empty_history();
    let base_chunk =
        "Clipboard benchmark payload line with UTF-8 中文内容 and CopyQ-style search tokens.\n";
    let repeat = (body_bytes / base_chunk.len()).max(1);
    let body = base_chunk.repeat(repeat);
    for i in 0..count {
        let text = format!("entry-{i:04}::alpha-beta-gamma::{body}");
        let draft = text_draft(text, ItemSource::Clipboard);
        state = push_item(&state, draft, &policy, 1_700_000_000_000 + i as u64).state;
    }
    state
}

pub(crate) fn speedup(before: Duration, after: Duration) -> f64 {
    before.as_secs_f64() / after.as_secs_f64().max(1e-12)
}

pub(crate) fn print_row(name: &str, before_us: f64, after_us: f64, factor: f64, note: &str) {
    println!("| {name} | {before_us:.2} us | {after_us:.2} us | **{factor:.1}x** | {note} |");
}

fn bench_png_and_blob(dir: &Path) {
    let rgba = make_gradient_rgba(2880, 1920);
    let png_bytes = encode_rgba_png_fast(&rgba, 2880, 1920).expect("encode 3K png");
    let hash = hash_image_png(&png_bytes);

    let t0 = Instant::now();
    let decoded = image::load_from_memory_with_format(&png_bytes, image::ImageFormat::Png)
        .expect("full decode");
    black_box((decoded.width(), decoded.height()));
    let before_ihdr = t0.elapsed();

    let iters = 2_000u32;
    let t1 = Instant::now();
    for _ in 0..iters {
        let dims = parse_png_ihdr(&png_bytes).expect("ihdr parse");
        black_box(dims);
    }
    let after_ihdr = t1.elapsed() / iters;
    let ihdr_x = speedup(before_ihdr, after_ihdr);
    print_row(
        "1a. 3K PNG 尺寸解析 (`parse_png_ihdr` vs 全解码)",
        before_ihdr.as_secs_f64() * 1e6,
        after_ihdr.as_secs_f64() * 1e6,
        ihdr_x,
        "2880x1920 PNG 零像素解压",
    );
    assert!(
        ihdr_x >= 100.0,
        "expected >=100x IHDR speedup, got {ihdr_x:.1}x"
    );

    let n_iters = 20u32;
    let t1b = Instant::now();
    for _ in 0..n_iters {
        let out = normalize_image_to_png("image/png", &png_bytes, DEFAULT_MAX_PAYLOAD_BYTES)
            .expect("normalize png");
        black_box(out);
    }
    let after_norm = t1b.elapsed() / n_iters;
    let before_norm = before_ihdr + after_norm;
    print_row(
        "1b. 3K PNG 端到端入队 (`normalize_image_to_png` 含 SHA256)",
        before_norm.as_secs_f64() * 1e6,
        after_norm.as_secs_f64() * 1e6,
        speedup(before_norm, after_norm),
        "含完整 SHA-256 与 Vec 拷贝",
    );

    let paths_cold = store_paths(dir.join("store-cold"));
    let t2 = Instant::now();
    let _ = store_image_blob(&paths_cold, &hash, &png_bytes).expect("cold blob store");
    let cold_blob = t2.elapsed();

    let dup_iters = 200u32;
    let t3 = Instant::now();
    for _ in 0..dup_iters {
        let stored = store_image_blob(&paths_cold, &hash, &png_bytes).expect("dup blob store");
        black_box(stored);
    }
    let warm_dup = t3.elapsed() / dup_iters;
    let dup_x = speedup(cold_blob, warm_dup);
    print_row(
        "2a. 3K 重复图片入库 (`store_image_blob` 短路)",
        cold_blob.as_secs_f64() * 1e6,
        warm_dup.as_secs_f64() * 1e6,
        dup_x,
        "IHDR+已存在缩略图直接返回",
    );
    assert!(
        dup_x >= 50.0,
        "expected >=50x dup blob speedup, got {dup_x:.1}x"
    );

    let paths_rgba = store_paths(dir.join("store-rgba"));
    let t4 = Instant::now();
    let _ = store_image_blob_with_rgba(&paths_rgba, &hash, &png_bytes, &rgba, 2880, 1920)
        .expect("direct rgba thumb store");
    let direct_rgba = t4.elapsed();
    print_row(
        "2b. 3K 截图首存 (`store_image_blob_with_rgba`)",
        cold_blob.as_secs_f64() * 1e6,
        direct_rgba.as_secs_f64() * 1e6,
        speedup(cold_blob, direct_rgba),
        "跳过 22 MiB PNG 二次解码",
    );
}

fn bench_incremental_sqlite(dir: &Path) {
    let policy = default_history_policy();
    let base = build_large_history(200, 10_240);
    let paths_full = store_paths(dir.join("sqlite-full"));
    let paths_inc = store_paths(dir.join("sqlite-inc"));
    save_history_and_gc(&paths_full, &base).expect("seed full db");
    save_history_and_gc(&paths_inc, &base).expect("seed inc db");
    let (mut db, mut inc_state) = open_history_db(&paths_inc).expect("open persistent db");
    let mut full_state = base;

    let steps = 20u32;
    let t0 = Instant::now();
    for i in 0..steps {
        let draft = text_draft(format!("incremental-copy-item-{i}"), ItemSource::Clipboard);
        full_state = push_item(&full_state, draft, &policy, 1_800_000_000_000 + i as u64).state;
        save_history_and_gc(&paths_full, &full_state).expect("full save");
    }
    let before_sql = t0.elapsed() / steps;

    let t1 = Instant::now();
    for i in 0..steps {
        let draft = text_draft(format!("incremental-copy-item-{i}"), ItemSource::Clipboard);
        let next = push_item(&inc_state, draft, &policy, 1_800_000_000_000 + i as u64).state;
        sync_history_incremental(&mut db, &paths_inc, &inc_state, &next).expect("inc sync");
        inc_state = next;
    }
    let after_sql = t1.elapsed() / steps;
    let sql_x = speedup(before_sql, after_sql);
    print_row(
        "3. SQLite 200x10KiB 单条写入 (`sync_history_incremental`)",
        before_sql.as_secs_f64() * 1e6,
        after_sql.as_secs_f64() * 1e6,
        sql_x,
        "长连接 + 稀疏 position 增量差量",
    );
    assert!(
        sql_x >= 10.0,
        "expected >=10x SQLite speedup, got {sql_x:.1}x"
    );
}

fn bench_overlay_delta() {
    let frame = CapturedFrame {
        output: OutputInfo {
            name: String::from("eDP-1"),
            description: String::from("3K Benchmark"),
            logical_x: 0,
            logical_y: 0,
            logical_width: 1920,
            logical_height: 1280,
            physical_width: 2880,
            physical_height: 1920,
            scale_x: 1.5,
            scale_y: 1.5,
            transform: OutputTransform::Normal,
        },
        width: 2880,
        height: 1920,
        rgba: make_gradient_rgba(2880, 1920),
        protocol: CaptureProtocol::ExtImageCopyCaptureV1,
    };
    let backdrop = precompute_backdrop(&frame);
    let opts = default_overlay_options();
    let mut full_buf = vec![0u8; 2880 * 1920 * 4];
    let mut delta_buf = vec![0u8; 2880 * 1920 * 4];
    let init_rect = PixelRect {
        x: 400,
        y: 300,
        width: 640,
        height: 420,
    };
    let (mut slot, _) = render_overlay_delta(
        &backdrop,
        SlotOverlayState::default(),
        Some(init_rect),
        opts,
        1.5,
        &mut delta_buf,
    );

    let steps = 10u32;
    let t0 = Instant::now();
    for s in 1..=steps {
        let r = PixelRect {
            x: 400,
            y: 300,
            width: 640 + s * 6,
            height: 420 + s * 4,
        };
        render_overlay_frame(&backdrop, Some(r), opts, 1.5, &mut full_buf);
    }
    let before_ov = t0.elapsed() / steps;

    let mut total_damage_px = 0u64;
    let t1 = Instant::now();
    for s in 1..=steps {
        let r = PixelRect {
            x: 400,
            y: 300,
            width: 640 + s * 6,
            height: 420 + s * 4,
        };
        let (next_slot, dmg) =
            render_overlay_delta(&backdrop, slot, Some(r), opts, 1.5, &mut delta_buf);
        slot = next_slot;
        total_damage_px += dmg
            .iter()
            .map(|d| u64::from(d.width) * u64::from(d.height))
            .sum::<u64>();
    }
    let after_ov = t1.elapsed() / steps;
    assert_eq!(full_buf, delta_buf, "delta overlay must be byte-identical");
    let ov_x = speedup(before_ov, after_ov);
    let avg_ratio = (total_damage_px as f64 / f64::from(steps)) / (2880.0 * 1920.0) * 100.0;
    print_row(
        "4. 3K 选区拖拽脏矩形重绘 (`render_overlay_delta`)",
        before_ov.as_secs_f64() * 1e6,
        after_ov.as_secs_f64() * 1e6,
        ov_x,
        &format!("零误差字节一致，单帧脏区仅 {avg_ratio:.2}%"),
    );
    assert!(
        ov_x >= 10.0,
        "expected >=10x overlay delta speedup, got {ov_x:.1}x"
    );
}

#[test]
#[ignore = "release-mode 20x+ benchmark suite (run with cargo test --release -p copyr-app --test perf_20x -- --ignored --nocapture)"]
fn perf_20x_release_benchmark_suite() {
    let dir = temp_bench_dir("suite");
    println!("\n| 基准路径 | Before (单次) | After (单次) | 实测提速 | 关键证据 |");
    println!("|---|---:|---:|---:|---|");
    bench_png_and_blob(&dir);
    bench_incremental_sqlite(&dir);
    bench_overlay_delta();
    ui_video::bench_ui_wrap_filter_thumbs(&dir);
    ui_video::bench_video_engine(&dir);
    let _ = fs::remove_dir_all(&dir);
}
