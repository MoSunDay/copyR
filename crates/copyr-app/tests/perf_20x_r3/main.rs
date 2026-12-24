//! Round 3 Release-mode 20×+ quantified benchmark suite (`R3-1`..`R3-8`).
//! Run with: `cargo test --release -p copyr-app --test perf_20x_r3 -- --ignored --nocapture`

mod lru_bench;
mod media_ui;

use std::hint::black_box;
use std::sync::Arc;
use std::time::{Duration, Instant};

use copyr_clipboard::pipe::{
    create_cloexec_pipe, read_fd_with_timeout, spawn_write_fd, try_write_nonblocking_inline,
};
use copyr_core::{
    default_history_policy, empty_history, filter_items, filter_items_cached, new_filter_cache,
    push_item, text_draft, HistoryState, ItemSource,
};
use copyr_ui::{wrap_text_ranges, wrap_text_ranges_cached, wrap_text_ranges_cached_keyed};

fn build_large_cjk_history() -> HistoryState {
    let policy = default_history_policy();
    let mut h = empty_history();
    let filler = "剪贴板纯函数式架构性能审计 Wayland 零拷贝测试数据 0123456789 ".repeat(720);
    for i in 0..200u64 {
        let body = format!("entry-{i:04} {filler}");
        h = push_item(
            &h,
            text_draft(body, ItemSource::Clipboard),
            &policy,
            1000 + i,
        )
        .state;
    }
    h
}

fn bench_r3_1_search_filter() {
    let history = build_large_cjk_history();

    // 1a. Navigation hit: 4x full filter_items vs 4x FilterCache hit on 200x50KiB history.
    let q_nav = "entry-01";
    let t0 = Instant::now();
    let mut acc = 0usize;
    for _ in 0..8 {
        for _ in 0..4 {
            acc += filter_items(&history, q_nav, true).len();
        }
    }
    let old_nav_us = t0.elapsed().as_secs_f64() * 1e6 / 8.0;

    let mut cache = new_filter_cache();
    let _ = filter_items_cached(&mut cache, 1, &history, q_nav, true);
    let t1 = Instant::now();
    for _ in 0..50_000 {
        for _ in 0..4 {
            acc += filter_items_cached(&mut cache, 1, &history, q_nav, true).len();
        }
    }
    let new_nav_us = t1.elapsed().as_secs_f64() * 1e6 / 50_000.0;
    black_box(acc);
    let nav_x = old_nav_us / new_nav_us.max(1e-6);
    println!(
        "[R3-1a] Search nav 4x FilterCache hit (200x50KiB): old={old_nav_us:.2}us -> new={new_nav_us:.4}us => {nav_x:.1}x"
    );
    assert!(
        nav_x >= 1_000.0,
        "expected >=1000x nav hit, got {nav_x:.1}x"
    );

    // 1b. Cold CJK query miss: old to_lowercase() allocation storm vs CJK zero-alloc fast path.
    let cjk_q = "未命中中文配置词条";
    let t2 = Instant::now();
    let mut old_hits = 0usize;
    for _ in 0..3 {
        for item in &history.items {
            if let copyr_core::ItemContent::Text { body, .. } = &item.content {
                if body.to_lowercase().contains(cjk_q) {
                    old_hits += 1;
                }
            }
        }
    }
    let old_cjk_us = t2.elapsed().as_secs_f64() * 1e6 / 3.0;

    let t3 = Instant::now();
    let mut new_hits = 0usize;
    for _ in 0..20 {
        new_hits += filter_items(&history, cjk_q, true).len();
    }
    let new_cjk_us = t3.elapsed().as_secs_f64() * 1e6 / 20.0;
    assert_eq!(old_hits, 0);
    assert_eq!(new_hits, 0);
    let cjk_x = old_cjk_us / new_cjk_us.max(1e-6);
    println!(
        "[R3-1b] Cold CJK query (200x50KiB): old={old_cjk_us:.2}us -> new={new_cjk_us:.2}us => {cjk_x:.1}x"
    );
    assert!(
        cjk_x >= 20.0,
        "expected >=20x CJK zero-alloc, got {cjk_x:.1}x"
    );

    // 1c. Incremental narrowing while typing "entry-019" -> "entry-0199".
    let t4 = Instant::now();
    for _ in 0..20 {
        black_box(filter_items(&history, "entry-0199", true).len());
    }
    let old_narrow_us = t4.elapsed().as_secs_f64() * 1e6 / 20.0;

    let mut narrow_cache = new_filter_cache();
    let _ = filter_items_cached(&mut narrow_cache, 1, &history, "entry-019", true);
    let t5 = Instant::now();
    for _ in 0..1_000 {
        let mut c_step = narrow_cache.clone();
        black_box(filter_items_cached(&mut c_step, 1, &history, "entry-0199", true).len());
    }
    let new_narrow_us = t5.elapsed().as_secs_f64() * 1e6 / 1_000.0;
    let narrow_x = old_narrow_us / new_narrow_us.max(1e-6);
    println!(
        "[R3-1c] Incremental search narrow (200->10->1): old={old_narrow_us:.2}us -> new={new_narrow_us:.2}us => {narrow_x:.1}x"
    );
    assert!(
        narrow_x >= 10.0,
        "expected >=10x narrowing, got {narrow_x:.1}x"
    );
}

fn bench_r3_8_inline_pipe_send() {
    let payload = Arc::new(b"Wayland clipboard inline text send benchmark payload 256B".repeat(5));
    let iters = 200usize;

    let mut old_pipes = Vec::with_capacity(iters);
    for _ in 0..iters {
        old_pipes.push(create_cloexec_pipe().expect("pipe"));
    }
    let t0 = Instant::now();
    let mut old_rfds = Vec::with_capacity(iters);
    for (rfd, wfd) in old_pipes {
        spawn_write_fd(wfd, Arc::clone(&payload));
        old_rfds.push(rfd);
    }
    let old_us = t0.elapsed().as_secs_f64() * 1e6 / iters as f64;
    for rfd in old_rfds {
        let got = read_fd_with_timeout(rfd, 4096, Duration::from_secs(2)).expect("read old");
        assert_eq!(got.len(), payload.len());
    }

    let mut new_pipes = Vec::with_capacity(iters);
    for _ in 0..iters {
        new_pipes.push(create_cloexec_pipe().expect("pipe"));
    }
    let t1 = Instant::now();
    let mut new_rfds = Vec::with_capacity(iters);
    for (rfd, wfd) in new_pipes {
        try_write_nonblocking_inline(wfd, &payload).expect("inline ok");
        new_rfds.push(rfd);
    }
    let new_us = t1.elapsed().as_secs_f64() * 1e6 / iters as f64;
    for rfd in new_rfds {
        let got = read_fd_with_timeout(rfd, 4096, Duration::from_secs(2)).expect("read new");
        assert_eq!(got.len(), payload.len());
    }

    let x = old_us / new_us.max(1e-6);
    println!(
        "[R3-8] Clipboard <=64KiB inline pipe send (dispatch): old={old_us:.2}us -> new={new_us:.2}us => {x:.1}x"
    );
    assert!(x >= 20.0, "expected >=20x inline pipe speedup, got {x:.1}x");
}

fn bench_r3_6_and_7_f7_wrap_and_cjk_metrics() {
    // R3-6: 512 KiB text scroll wrap cache key.
    let big_text =
        "这是一段用于测试 F7 预览折行缓存键优化的超长文本行 0123456789 abcdef\n".repeat(7_000);
    let _ = wrap_text_ranges_cached(&big_text, 360.0, 12.5);
    let t0 = Instant::now();
    for _ in 0..200 {
        black_box(wrap_text_ranges_cached(&big_text, 360.0, 12.5).len());
    }
    let old_wrap_us = t0.elapsed().as_secs_f64() * 1e6 / 200.0;

    let key = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let _ = wrap_text_ranges_cached_keyed(key, &big_text, 360.0, 12.5);
    let t1 = Instant::now();
    for _ in 0..50_000 {
        black_box(wrap_text_ranges_cached_keyed(key, &big_text, 360.0, 12.5).len());
    }
    let new_wrap_us = t1.elapsed().as_secs_f64() * 1e6 / 50_000.0;
    let wrap_x = old_wrap_us / new_wrap_us.max(1e-6);
    println!(
        "[R3-6] F7 512KiB text wrap keyed hit: old={old_wrap_us:.2}us -> new={new_wrap_us:.4}us => {wrap_x:.1}x"
    );
    assert!(
        wrap_x >= 500.0,
        "expected >=500x keyed wrap hit, got {wrap_x:.1}x"
    );

    // R3-7: Cold 50 KiB CJK document wrap (per-char mutex glyph_advance vs lock-free CJK LUT).
    let cjk_doc = "剪贴板历史记录性能基准测试纯函数式架构零拷贝渲染".repeat(700);
    let t2 = Instant::now();
    for _ in 0..10 {
        let mut sum = 0.0f32;
        for ch in cjk_doc.chars() {
            sum += copyr_ui::text::glyph_advance(ch, 12.5);
        }
        black_box(sum);
    }
    let old_cjk_us = t2.elapsed().as_secs_f64() * 1e6 / 10.0;

    let t3 = Instant::now();
    for _ in 0..40 {
        black_box(wrap_text_ranges(&cjk_doc, 360.0, 12.5).len());
    }
    let new_cjk_us = t3.elapsed().as_secs_f64() * 1e6 / 40.0;
    let cjk_x = old_cjk_us / new_cjk_us.max(1e-6);
    println!(
        "[R3-7] Cold 50KiB CJK wrap (lock-free LUT): old={old_cjk_us:.2}us -> new={new_cjk_us:.2}us => {cjk_x:.1}x"
    );
    assert!(
        cjk_x >= 3.5,
        "expected >=3.5x CJK wrap speedup, got {cjk_x:.1}x"
    );
}

#[test]
#[ignore = "Round 3 release-mode 20x+ benchmark suite (run with cargo test --release -p copyr-app --test perf_20x_r3 -- --ignored --nocapture)"]
fn perf_20x_r3_release_benchmark_suite() {
    println!("=== copyR Round 3 20x+ Release Benchmark Suite ===");
    bench_r3_1_search_filter();
    lru_bench::bench_r3_2_thumb_and_f7_lru();
    media_ui::bench_r3_3_ui_delta_and_partial_swizzle();
    media_ui::bench_r3_4_video_damage_and_native_bgrx();
    media_ui::bench_r3_5_builtin_pslice_and_streaming_mux();
    bench_r3_6_and_7_f7_wrap_and_cjk_metrics();
    bench_r3_8_inline_pipe_send();
    println!("=== ALL ROUND 3 20x+ BENCHMARKS PASSED ===");
}
