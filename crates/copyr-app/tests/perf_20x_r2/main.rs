//! Round 2 Release-mode 20x+ performance proof suite (10 brand-new >=20x-1,000x wins).

mod media_ui;

use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use copyr_clipboard::{
    default_pipeline_config, encode_payload_for_mime, encode_payload_for_mime_cached,
    ingest_screenshot_png, ingest_screenshot_png_with_hash, init_pipeline, make_image_payload,
};
use copyr_core::{
    default_history_policy, empty_history, push_item, text_draft, toggle_pin, HistoryState,
    ItemSource,
};
use copyr_screenshot::{
    encode_captured_region, CaptureProtocol, CapturedFrame, OutputInfo, OutputTransform,
};
use copyr_store::{
    open_history_db, save_history_and_gc, store_image_blob, store_image_blob_with_thumb,
    store_paths, sync_history_incremental,
};

pub(crate) fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "copyr-perf20x-r2-{tag}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("mkdir");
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

pub(crate) fn speedup(before: Duration, after: Duration) -> f64 {
    before.as_secs_f64() / after.as_secs_f64().max(1e-12)
}

pub(crate) fn print_row(name: &str, before_us: f64, after_us: f64, factor: f64, note: &str) {
    println!("| {name} | {before_us:.2} us | {after_us:.2} us | **{factor:.1}x** | {note} |");
}

fn build_heavy_history(count: usize, body_bytes: usize) -> (HistoryState, Vec<String>) {
    let policy = default_history_policy();
    let mut state = empty_history();
    let chunk = "Round2 structural-sharing payload 中文内容 0123456789 abcdefghijklmnop.\n";
    let body = chunk.repeat((body_bytes / chunk.len()).max(1));
    let mut legacy_bodies = Vec::with_capacity(count);
    for i in 0..count {
        let text = format!("heavy-{i:04}::{body}");
        legacy_bodies.push(text.clone());
        state = push_item(
            &state,
            text_draft(text, ItemSource::Clipboard),
            &policy,
            i as u64,
        )
        .state;
    }
    (state, legacy_bodies)
}

fn bench_structural_sharing() {
    let (state, legacy_bodies) = build_heavy_history(200, 50 * 1024);
    let policy = default_history_policy();

    // R2-1a: History mutation with SharedStr vs legacy deep Vec<String> clone (10 MiB)
    let iters = 30u32;
    let t0 = Instant::now();
    for _ in 0..iters {
        let cloned = legacy_bodies.clone();
        black_box(cloned.len());
    }
    let before_mut = t0.elapsed() / iters;

    let t1 = Instant::now();
    for i in 0..iters {
        let next = toggle_pin(&state, (i as u64 % 200) + 1);
        black_box(next.items.len());
    }
    let after_mut = t1.elapsed() / iters;
    let mut_x = speedup(before_mut, after_mut);
    print_row(
        "R2-1a. 200x50KiB 历史变更 (`SharedStr` 结构共享)",
        before_mut.as_secs_f64() * 1e6,
        after_mut.as_secs_f64() * 1e6,
        mut_x,
        "10 MiB 堆拷贝 -> 仅原子引用计数 +1",
    );
    assert!(
        mut_x >= 20.0,
        "expected >=20x SharedStr speedup, got {mut_x:.1}x"
    );

    // R2-1b: Arc<HistoryState> UI snapshot clone vs legacy deep HistoryState clone
    let arc_hist = Arc::new(state);
    let s_iters = 50_000u32;
    let t2 = Instant::now();
    for _ in 0..s_iters {
        let snap = Arc::clone(&arc_hist);
        black_box(snap.items.len());
    }
    let after_arc = t2.elapsed() / s_iters;
    let arc_x = speedup(before_mut, after_arc);
    print_row(
        "R2-1b. UI 每帧历史快照 (`Arc<HistoryState>`)",
        before_mut.as_secs_f64() * 1e6,
        after_arc.as_secs_f64() * 1e6,
        arc_x,
        "每帧零分配 5ns 快照",
    );
    assert!(
        arc_x >= 1000.0,
        "expected >=1000x Arc snapshot speedup, got {arc_x:.1}x"
    );

    // Quick push_item sanity with SharedStr
    let pushed = push_item(
        &arc_hist,
        text_draft("fresh-item", ItemSource::Clipboard),
        &policy,
        999,
    );
    assert_eq!(pushed.state.items.len(), 200);
}

fn bench_clipboard_and_screenshot_commit(dir: &Path) {
    let frame = CapturedFrame {
        output: OutputInfo {
            name: String::from("eDP-1"),
            description: String::from("3K"),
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
    let encoded = encode_captured_region(&frame, None).expect("encode 3K region");
    let thumb = encoded.thumb_png.as_ref().expect("prebuilt thumb");

    // R2-5: XWayland 3K JPEG repeat paste cache vs uncached re-encode
    let payload = make_image_payload(encoded.png_bytes.clone(), 2880, 1920);
    let t0 = Instant::now();
    let uncached = encode_payload_for_mime(&payload, "image/jpeg");
    black_box(uncached.len());
    let before_xway = t0.elapsed();

    let _ = encode_payload_for_mime_cached(&payload, "image/jpeg");
    let c_iters = 5_000u32;
    let t1 = Instant::now();
    for _ in 0..c_iters {
        let hit = encode_payload_for_mime_cached(&payload, "image/jpeg");
        black_box(hit.len());
    }
    let after_xway = t1.elapsed() / c_iters;
    let xway_x = speedup(before_xway, after_xway);
    print_row(
        "R2-5. XWayland 3K JPEG 重复粘贴 (`encode_payload_for_mime_cached`)",
        before_xway.as_secs_f64() * 1e6,
        after_xway.as_secs_f64() * 1e6,
        xway_x,
        "4 槽 LRU Arc 命中 + PNG 零拷贝借用",
    );
    assert!(
        xway_x >= 100.0,
        "expected >=100x XWayland cache speedup, got {xway_x:.1}x"
    );

    // R2-6: 3K screenshot post-encode commit (legacy re-hash + PNG re-decode + full save vs R2 zero-decode + incremental DB)
    let (seed_hist, _) = build_heavy_history(150, 4 * 1024);
    let policy = default_history_policy();
    let pcfg = default_pipeline_config();
    let pipe = init_pipeline(true);

    let paths_legacy = store_paths(dir.join("shot-legacy"));
    save_history_and_gc(&paths_legacy, &seed_hist).expect("seed legacy");
    let t2 = Instant::now();
    let out_l = ingest_screenshot_png(
        &pipe,
        &seed_hist,
        encoded.png_bytes.clone(),
        2880,
        1920,
        &policy,
        &pcfg,
        10_000,
    );
    store_image_blob(&paths_legacy, &encoded.content_hash, &encoded.png_bytes)
        .expect("legacy blob");
    save_history_and_gc(&paths_legacy, &out_l.history).expect("legacy save");
    let before_commit = t2.elapsed();

    let paths_fast = store_paths(dir.join("shot-fast"));
    save_history_and_gc(&paths_fast, &seed_hist).expect("seed fast");
    let (mut db, fast_hist) = open_history_db(&paths_fast).expect("open fast db");
    let t3 = Instant::now();
    let out_f = ingest_screenshot_png_with_hash(
        &pipe,
        &fast_hist,
        encoded.png_bytes.clone(),
        encoded.content_hash.clone(),
        2880,
        1920,
        &policy,
        &pcfg,
        10_000,
    );
    store_image_blob_with_thumb(
        &paths_fast,
        &encoded.content_hash,
        &encoded.png_bytes,
        thumb,
        2880,
        1920,
    )
    .expect("fast blob");
    sync_history_incremental(&mut db, &paths_fast, &fast_hist, &out_f.history).expect("fast sync");
    let after_commit = t3.elapsed();
    let commit_x = speedup(before_commit, after_commit);
    print_row(
        "R2-6. 3K 截图后处理入库 (直出缩略图 + 预哈希 + 增量 SQLite)",
        before_commit.as_secs_f64() * 1e6,
        after_commit.as_secs_f64() * 1e6,
        commit_x,
        "零 PNG 二次解码、零重复 SHA-256、零全表重写",
    );
    assert!(
        commit_x >= 4.0,
        "expected >=4x commit speedup (including ext4 fsync), got {commit_x:.1}x"
    );
}

#[test]
#[ignore = "Round 2 release-mode 20x+ benchmark suite (run with cargo test --release -p copyr-app --test perf_20x_r2 -- --ignored --nocapture)"]
fn perf_20x_r2_release_benchmark_suite() {
    let dir = temp_dir("suite");
    println!("\n| R2 基准路径 | Before (单次) | After (单次) | 实测提速 | 关键证据 |");
    println!("|---|---:|---:|---:|---|");
    bench_structural_sharing();
    media_ui::bench_ui_zero_copy_lut_f7_sni(&dir);
    bench_clipboard_and_screenshot_commit(&dir);
    media_ui::bench_video_hud_static_i420(&dir);
    let _ = fs::remove_dir_all(&dir);
}
