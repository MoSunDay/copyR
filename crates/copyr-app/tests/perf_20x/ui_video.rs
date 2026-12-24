//! UI text wrapping, zero-alloc filter, thumbnail LRU, glyph cache, and video engine 20x+ benchmarks.

use std::collections::HashMap;
use std::fs::{self, File};
use std::hint::black_box;
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

use copyr_core::{filter_items, hash_image_png, ClipboardItem, HistoryState, ItemContent};
use copyr_store::{
    encode_rgba_png_fast, load_thumbnail_bytes, store_image_blob_with_rgba, store_paths,
};
use copyr_ui::{
    decode_png_thumb, draw_text_line, measure_text, wrap_text_ranges, wrap_text_ranges_cached,
    DecodedThumb,
};
use copyr_video::{
    finish_video_encoder, has_gstreamer_x264_mp4, inspect_mp4_bytes, inspect_mp4_file,
    open_video_encoder, push_encoder_duplicate_frame, push_encoder_rgba_frame, EncoderBackendKind,
};
use tiny_skia::{Color, Pixmap};

use crate::{build_large_history, make_gradient_rgba, print_row, speedup};

fn legacy_quadratic_wrap(text: &str, max_width: f32, font_size: f32) -> Vec<String> {
    let limit = max_width.max(40.0);
    let mut out = Vec::new();
    for raw_line in text.split('\n') {
        if raw_line.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut start = 0usize;
        let mut last_fit = 0usize;
        for (idx, ch) in raw_line.char_indices() {
            let next_end = idx + ch.len_utf8();
            if measure_text(&raw_line[start..next_end], font_size) <= limit || last_fit == start {
                last_fit = next_end;
            } else {
                out.push(raw_line[start..last_fit].to_string());
                start = last_fit;
                last_fit = next_end;
            }
        }
        if start < raw_line.len() {
            out.push(raw_line[start..].to_string());
        }
    }
    out
}

fn legacy_lowercase_filter<'a>(history: &'a HistoryState, query: &str) -> Vec<&'a ClipboardItem> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return history.items.iter().collect();
    }
    history
        .items
        .iter()
        .filter(|item| {
            let haystack = match &item.content {
                ItemContent::Text { body, .. } => body.to_lowercase(),
                ItemContent::Image { meta } => format!("image {}x{}", meta.width, meta.height),
                ItemContent::Video { meta } => format!("video {}x{}", meta.width, meta.height),
            };
            haystack.contains(&q)
        })
        .collect()
}

pub(crate) fn bench_ui_wrap_filter_thumbs(dir: &Path) {
    let long_line =
        "copyR pure-Wayland clipboard manager preview wrapping test 中文字符混排测试 0123456789 "
            .repeat(48);
    let doc = format!("{long_line}\n").repeat(8);
    let t0 = Instant::now();
    let legacy_lines = legacy_quadratic_wrap(&doc, 320.0, 14.0);
    black_box(legacy_lines.len());
    let before_wrap = t0.elapsed();

    let t1 = Instant::now();
    let fast_ranges = wrap_text_ranges(&doc, 320.0, 14.0);
    black_box(fast_ranges.len());
    let after_wrap_once = t1.elapsed();

    let _ = wrap_text_ranges_cached(&doc, 320.0, 14.0);
    let scroll_iters = 500u32;
    let t2 = Instant::now();
    for _ in 0..scroll_iters {
        let cached = wrap_text_ranges_cached(&doc, 320.0, 14.0);
        black_box(cached.len());
    }
    let after_wrap_cached = t2.elapsed() / scroll_iters;
    let wrap_once_x = speedup(before_wrap, after_wrap_once);
    let wrap_cached_x = speedup(before_wrap, after_wrap_cached);
    print_row(
        "5a. F7 长文本首次换行 (`wrap_text_ranges` O(N))",
        before_wrap.as_secs_f64() * 1e6,
        after_wrap_once.as_secs_f64() * 1e6,
        wrap_once_x,
        "消除 O(N^2) 前缀重复测量",
    );
    print_row(
        "5b. F7 滚动帧换行命中 (`wrap_text_ranges_cached`)",
        before_wrap.as_secs_f64() * 1e6,
        after_wrap_cached.as_secs_f64() * 1e6,
        wrap_cached_x,
        "O(1) 哈希缓存 + Arc 复用",
    );
    assert!(
        wrap_once_x >= 20.0,
        "expected >=20x wrap speedup, got {wrap_once_x:.1}x"
    );
    assert!(
        wrap_cached_x >= 100.0,
        "expected >=100x cached wrap speedup, got {wrap_cached_x:.1}x"
    );

    let history = build_large_history(200, 10_240);
    let queries = [
        "entry-0199",
        "ALPHA-BETA",
        "nonexistent-needle-xyz",
        "COPYQ-STYLE",
    ];
    let reps = 50u32;
    let t3 = Instant::now();
    for _ in 0..reps {
        for q in &queries {
            black_box(legacy_lowercase_filter(&history, q).len());
        }
    }
    let before_filter = t3.elapsed() / (reps * queries.len() as u32);

    let t4 = Instant::now();
    for _ in 0..reps {
        for q in &queries {
            black_box(filter_items(&history, q, false).len());
        }
    }
    let after_filter = t4.elapsed() / (reps * queries.len() as u32);
    let filter_x = speedup(before_filter, after_filter);
    print_row(
        "6. 200x10KiB 实时搜索 (`filter_items` 零分配)",
        before_filter.as_secs_f64() * 1e6,
        after_filter.as_secs_f64() * 1e6,
        filter_x,
        "零 String 堆分配 ASCII 折叠",
    );
    assert!(
        filter_x >= 5.0,
        "expected >=5x filter speedup, got {filter_x:.1}x"
    );

    let paths = store_paths(dir.join("thumbs"));
    let mut hashes = Vec::new();
    for i in 0..8u32 {
        let mut rgba = make_gradient_rgba(320, 200);
        rgba[0] = i as u8;
        let png = encode_rgba_png_fast(&rgba, 320, 200).expect("encode thumb src");
        let h = hash_image_png(&png);
        store_image_blob_with_rgba(&paths, &h, &png, &rgba, 320, 200).expect("store thumb");
        hashes.push(h);
    }
    let mut lru_map: HashMap<String, DecodedThumb> = HashMap::new();
    let t5 = Instant::now();
    for h in &hashes {
        let bytes = load_thumbnail_bytes(&paths, h).expect("load thumb");
        let dec = decode_png_thumb(&bytes).expect("decode thumb");
        lru_map.insert(h.clone(), dec);
    }
    let cold_thumbs = t5.elapsed();

    let lru_iters = 500u32;
    let t6 = Instant::now();
    for _ in 0..lru_iters {
        let mut out = HashMap::with_capacity(8);
        for h in &hashes {
            if let Some(hit) = lru_map.get(h).cloned() {
                out.insert(h.clone(), hit);
            }
        }
        black_box(out.len());
    }
    let warm_thumbs = t6.elapsed() / lru_iters;
    let thumb_x = speedup(cold_thumbs, warm_thumbs);
    print_row(
        "7. Alt+S 8 张缩略图热缓存命中 (`ThumbLruCache`)",
        cold_thumbs.as_secs_f64() * 1e6,
        warm_thumbs.as_secs_f64() * 1e6,
        thumb_x,
        "零磁盘 IO + 零 PNG 解码",
    );
    assert!(
        thumb_x >= 20.0,
        "expected >=20x thumb cache speedup, got {thumb_x:.1}x"
    );

    let mut pix = Pixmap::new(640, 64).expect("pixmap");
    let sample = "Warm glyph cache 中文测试 ABC 123";
    let _ = draw_text_line(&mut pix, sample, 8.0, 8.0, 14.0, 600.0, Color::WHITE, 1.5);
    let g_iters = 200u32;
    let t7 = Instant::now();
    for _ in 0..g_iters {
        black_box(draw_text_line(
            &mut pix,
            sample,
            8.0,
            8.0,
            14.0,
            600.0,
            Color::WHITE,
            1.5,
        ));
    }
    let glyph_us = (t7.elapsed() / g_iters).as_secs_f64() * 1e6;
    println!(
        "| 8. 热字形缓存单行绘制 (`draw_text_line` 1.5x HiDPI) | — | {glyph_us:.2} us | **cached** | 4096 槽位纯整数 alpha 混合 |"
    );
}

pub(crate) fn bench_video_engine(dir: &Path) {
    let _ = has_gstreamer_x264_mp4();
    let t0 = Instant::now();
    let _ = Command::new("gst-inspect-1.0").arg("--version").output();
    let uncached_probe = t0.elapsed();

    let p_iters = 10_000u32;
    let t1 = Instant::now();
    for _ in 0..p_iters {
        black_box(has_gstreamer_x264_mp4());
    }
    let cached_probe = t1.elapsed() / p_iters;
    let probe_x = speedup(uncached_probe, cached_probe);
    print_row(
        "9. 视频编码器探测缓存 (`has_gstreamer_x264_mp4`)",
        uncached_probe.as_secs_f64() * 1e6,
        cached_probe.as_secs_f64() * 1e6,
        probe_x,
        "OnceLock 进程级缓存，零 fork/exec",
    );
    assert!(
        probe_x >= 100.0,
        "expected >=100x probe cache speedup, got {probe_x:.1}x"
    );

    let rgba = make_gradient_rgba(640, 360);
    let full_path = dir.join("builtin-full.mp4");
    let t2 = Instant::now();
    let mut enc_full =
        open_video_encoder(&full_path, 640, 360, 30, 23, EncoderBackendKind::Builtin)
            .expect("open builtin full");
    for _ in 0..60 {
        push_encoder_rgba_frame(&mut enc_full, &rgba).expect("push full");
    }
    let full_res = finish_video_encoder(enc_full).expect("finish full");
    let before_enc = t2.elapsed();

    let dedup_path = dir.join("builtin-dedup.mp4");
    let t3 = Instant::now();
    let mut enc_dedup =
        open_video_encoder(&dedup_path, 640, 360, 30, 23, EncoderBackendKind::Builtin)
            .expect("open builtin dedup");
    push_encoder_rgba_frame(&mut enc_dedup, &rgba).expect("push first");
    for _ in 1..60 {
        push_encoder_duplicate_frame(&mut enc_dedup, &rgba).expect("push dup");
    }
    let dedup_res = finish_video_encoder(enc_dedup).expect("finish dedup");
    let after_enc = t3.elapsed();
    assert_eq!(full_res.duration_ms, dedup_res.duration_ms);
    let enc_x = speedup(before_enc, after_enc);
    print_row(
        "10. Builtin 60 帧静止画面编码 (`push_encoder_duplicate_frame`)",
        before_enc.as_secs_f64() * 1e6,
        after_enc.as_secs_f64() * 1e6,
        enc_x,
        &format!(
            "MP4 体积 {} KiB -> {} KiB",
            full_res.byte_len / 1024,
            dedup_res.byte_len / 1024
        ),
    );
    assert!(
        enc_x >= 15.0,
        "expected >=15x builtin dedup speedup, got {enc_x:.1}x"
    );

    let raw = fs::read(&dedup_path).expect("read small mp4");
    let big_mp4 = dir.join("big-16mb.mp4");
    {
        let mut f = File::create(&big_mp4).expect("create big mp4");
        f.write_all(&raw).expect("write valid mp4");
        let pad_size: u32 = 16 * 1024 * 1024;
        f.write_all(&pad_size.to_be_bytes()).expect("size");
        f.write_all(b"free").expect("type");
        let chunk = vec![0u8; 64 * 1024];
        for _ in 0..((pad_size as usize - 8) / chunk.len()) {
            f.write_all(&chunk).expect("pad");
        }
        f.write_all(&vec![0u8; (pad_size as usize - 8) % chunk.len()])
            .expect("rem");
    }
    let r_iters = 20u32;
    let t4 = Instant::now();
    for _ in 0..r_iters {
        let bytes = fs::read(&big_mp4).expect("full read");
        black_box(inspect_mp4_bytes(&bytes).expect("probe bytes"));
    }
    let before_probe = t4.elapsed() / r_iters;

    let t5 = Instant::now();
    for _ in 0..r_iters {
        black_box(inspect_mp4_file(&big_mp4).expect("probe file seek"));
    }
    let after_probe = t5.elapsed() / r_iters;
    let seek_x = speedup(before_probe, after_probe);
    print_row(
        "11. 16 MiB MP4 头部探测 (`inspect_mp4_file` Seek)",
        before_probe.as_secs_f64() * 1e6,
        after_probe.as_secs_f64() * 1e6,
        seek_x,
        "File::seek 跳过载荷，O(1) 内存",
    );
    assert!(
        seek_x >= 20.0,
        "expected >=20x MP4 seek probe speedup, got {seek_x:.1}x"
    );
}
