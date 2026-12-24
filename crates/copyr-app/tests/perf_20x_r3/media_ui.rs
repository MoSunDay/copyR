//! Round 3 Release benchmarks for UI delta render and video damage/BGRx/P-slice pipelines.

use std::collections::HashMap;
use std::fs::{self, File};
use std::hint::black_box;
use std::io::{BufReader, BufWriter, Write};
use std::time::Instant;

use copyr_config::default_config;
use copyr_core::{
    default_history_policy, empty_history, hash_video_mp4_reader, push_item, text_draft, ItemSource,
};
use copyr_screenshot::{OutputTransform, PixelFormat, PixelRect};
use copyr_ui::{
    init_main_view_state, pixmap_rgba_to_wl_argb8888, pixmap_rgba_to_wl_argb8888_rect,
    render_main_window_delta, render_main_window_with_previews, visible_items, MainRenderCache,
};
use copyr_video::{
    build_pps_nal, build_sps_nal, copy_shm_region_damage_checked, copy_shm_region_layout_checked,
    copy_shm_region_to_rgba_checked, encode_i420_idr_nal, finish_video_encoder, mux_h264_to_mp4,
    open_video_encoder, push_encoder_rgba_frame, rgba_to_i420, EncoderBackendKind, H264Sample,
    RawPixelLayout,
};
use tiny_skia::Pixmap;

pub fn bench_r3_3_ui_delta_and_partial_swizzle() {
    let policy = default_history_policy();
    let mut history = empty_history();
    for i in 0..30u64 {
        history = push_item(
            &history,
            text_draft(
                format!("条目 #{i} — Wayland HiDPI 局部脏区重绘压测文本"),
                ItemSource::Clipboard,
            ),
            &policy,
            1000 + i * 100,
        )
        .state;
    }
    let mut state = init_main_view_state(&default_config());
    let (lw, lh, scale) = (1000.0f32, 700.0f32, 1.5f32);
    let pw = (lw * scale).round() as u32;
    let ph = (lh * scale).round() as u32;
    let thumbs = HashMap::new();
    let full_imgs = HashMap::new();
    let filtered = visible_items(&state, &history);

    let mut full_pm = Pixmap::new(pw, ph).unwrap();
    let mut full_argb = vec![0u8; (pw * ph * 4) as usize];
    let t0 = Instant::now();
    for step in 0..24usize {
        state.selected_pos = step % 6;
        full_pm.fill(tiny_skia::Color::TRANSPARENT);
        let _ = render_main_window_with_previews(
            &mut full_pm,
            lw,
            lh,
            scale,
            &state,
            &history,
            &thumbs,
            &full_imgs,
        );
        pixmap_rgba_to_wl_argb8888(&full_pm, &mut full_argb);
    }
    let old_us = t0.elapsed().as_secs_f64() * 1e6 / 24.0;

    let mut delta_pm = Pixmap::new(pw, ph).unwrap();
    let mut delta_argb = vec![0u8; (pw * ph * 4) as usize];
    let mut cache = MainRenderCache::default();
    state.selected_pos = 0;
    let _ = render_main_window_delta(
        &mut cache,
        &mut delta_pm,
        lw,
        lh,
        scale,
        1,
        &state,
        &history,
        &filtered,
        &thumbs,
        &full_imgs,
    );
    pixmap_rgba_to_wl_argb8888(&delta_pm, &mut delta_argb);

    let t1 = Instant::now();
    for step in 1..=60usize {
        state.selected_pos = step % 6;
        let (_, dirty) = render_main_window_delta(
            &mut cache,
            &mut delta_pm,
            lw,
            lh,
            scale,
            1,
            &state,
            &history,
            &filtered,
            &thumbs,
            &full_imgs,
        );
        for r in dirty {
            pixmap_rgba_to_wl_argb8888_rect(&delta_pm, &mut delta_argb, r);
        }
    }
    let new_us = t1.elapsed().as_secs_f64() * 1e6 / 60.0;
    let x = old_us / new_us.max(1e-6);
    println!(
        "[R3-3] UI 1500x1050 selection delta+partial ARGB: old={old_us:.1}us -> new={new_us:.1}us => {x:.1}x"
    );
    assert!(x >= 10.0, "expected >=10x UI delta repaint, got {x:.1}x");
}

pub fn bench_r3_4_video_damage_and_native_bgrx() {
    let (w, h, stride) = (2880u32, 1920u32, 2880u32 * 4);
    let mut shm = vec![0x7Au8; (stride * h) as usize];
    let region = PixelRect {
        x: 100,
        y: 100,
        width: 1920,
        height: 1080,
    };
    let mut dst_full = Vec::new();
    copy_shm_region_to_rgba_checked(
        &shm,
        w,
        h,
        stride,
        PixelFormat::Xrgb8888,
        false,
        OutputTransform::Normal,
        region,
        &mut dst_full,
    )
    .unwrap();

    // Baseline: full region swizzle_row_checked.
    let t0 = Instant::now();
    for _ in 0..15 {
        black_box(
            copy_shm_region_to_rgba_checked(
                &shm,
                w,
                h,
                stride,
                PixelFormat::Xrgb8888,
                false,
                OutputTransform::Normal,
                region,
                &mut dst_full,
            )
            .unwrap(),
        );
    }
    let old_us = t0.elapsed().as_secs_f64() * 1e6 / 15.0;

    // 4a. Outside-region HUD damage (disjoint intersection).
    let hud_dmg = [PixelRect {
        x: 2400,
        y: 12,
        width: 420,
        height: 64,
    }];
    let t1 = Instant::now();
    for _ in 0..100_000 {
        black_box(
            copy_shm_region_damage_checked(
                &shm,
                w,
                h,
                stride,
                PixelFormat::Xrgb8888,
                region,
                &hud_dmg,
                RawPixelLayout::Bgrx,
                &mut dst_full,
            )
            .unwrap(),
        );
    }
    let out_us = t1.elapsed().as_secs_f64() * 1e6 / 100_000.0;
    let out_x = old_us / out_us.max(1e-6);
    println!(
        "[R3-4a] Video HUD outside-region damage skip (1080p/3K): old={old_us:.1}us -> new={out_us:.4}us => {out_x:.1}x"
    );
    assert!(
        out_x >= 10_000.0,
        "expected >=10000x outside damage skip, got {out_x:.1}x"
    );

    // 4b. In-region 64x64 cursor damage patch (native BGRx).
    let mut dst_bgrx = Vec::new();
    copy_shm_region_layout_checked(
        &shm,
        w,
        h,
        stride,
        PixelFormat::Xrgb8888,
        region,
        RawPixelLayout::Bgrx,
        &mut dst_bgrx,
    )
    .unwrap();
    let patch_dmg = [PixelRect {
        x: 400,
        y: 400,
        width: 64,
        height: 64,
    }];
    let t2 = Instant::now();
    for i in 0..500u16 {
        shm[(400 * stride as usize) + 400 * 4] = (i & 0xFF) as u8;
        black_box(
            copy_shm_region_damage_checked(
                &shm,
                w,
                h,
                stride,
                PixelFormat::Xrgb8888,
                region,
                &patch_dmg,
                RawPixelLayout::Bgrx,
                &mut dst_bgrx,
            )
            .unwrap(),
        );
    }
    let patch_us = t2.elapsed().as_secs_f64() * 1e6 / 500.0;
    let patch_x = old_us / patch_us.max(1e-6);
    println!(
        "[R3-4b] Video 64x64 in-region damage patch (native BGRx): old={old_us:.1}us -> new={patch_us:.2}us => {patch_x:.1}x"
    );
    assert!(
        patch_x >= 100.0,
        "expected >=100x 64x64 damage patch, got {patch_x:.1}x"
    );
}

pub fn bench_r3_5_builtin_pslice_and_streaming_mux() {
    let dir = std::env::temp_dir().join(format!("copyr-perf20x-r3-vid-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let (w, h, n_frames) = (1280u32, 720u32, 30u32);
    let mut base = vec![0x44u8; (w * h * 4) as usize];
    let mut frames = Vec::with_capacity(n_frames as usize);
    for step in 0..n_frames {
        let mut cur = base.clone();
        let bx = ((step * 16) % (w - 64)) as usize;
        for dy in 0..64 {
            for dx in 0..64 {
                let off = ((120 + dy) * w as usize + (bx + dx)) * 4;
                cur[off] = 240;
                cur[off + 1] = (step * 7) as u8;
                cur[off + 2] = 30;
                cur[off + 3] = 255;
            }
        }
        base = cur.clone();
        frames.push(cur);
    }

    // Old: all-IDR + mux_h264_to_mp4 (3x copy) + write + re-read hash.
    let old_path = dir.join("old_idr.mp4");
    let t0 = Instant::now();
    let sps = build_sps_nal(w, h).unwrap();
    let pps = build_pps_nal();
    let mut old_samples = Vec::with_capacity(frames.len());
    for (i, f) in frames.iter().enumerate() {
        let i420 = rgba_to_i420(f, w, h).unwrap();
        let idr = encode_i420_idr_nal(&i420, w, h, i as u32).unwrap();
        old_samples.push(H264Sample {
            nal_units: vec![idr],
            duration_ticks: 1000,
            is_keyframe: true,
        });
    }
    let mp4 = mux_h264_to_mp4(w, h, 30_000, &sps, &pps, &old_samples).unwrap();
    let mut w_old = BufWriter::new(File::create(&old_path).unwrap());
    w_old.write_all(&mp4).unwrap();
    w_old.flush().unwrap();
    w_old.get_ref().sync_all().unwrap();
    let old_hash =
        hash_video_mp4_reader(&mut BufReader::new(File::open(&old_path).unwrap())).unwrap();
    let old_ms = t0.elapsed().as_secs_f64() * 1e3;
    let old_bytes = mp4.len();
    black_box(old_hash);

    // New: Builtin P-slice macroblock skip + streaming mux + inline SHA-256.
    let new_path = dir.join("new_pslice.mp4");
    let t1 = Instant::now();
    let mut enc = open_video_encoder(&new_path, w, h, 30, 23, EncoderBackendKind::Builtin).unwrap();
    for f in &frames {
        push_encoder_rgba_frame(&mut enc, f).unwrap();
    }
    let res = finish_video_encoder(enc).unwrap();
    let new_ms = t1.elapsed().as_secs_f64() * 1e3;
    let cpu_x = old_ms / new_ms.max(1e-6);
    let size_x = old_bytes as f64 / res.byte_len.max(1) as f64;
    println!(
        "[R3-5] Builtin 720p 30f P-slice+stream mux: old={old_ms:.2}ms ({old_bytes}B) -> new={new_ms:.2}ms ({}B) => {cpu_x:.1}x faster, {size_x:.1}x smaller",
        res.byte_len
    );
    assert!(
        cpu_x >= 5.0,
        "expected >=5x P-slice end-to-end speedup (incl fsync), got {cpu_x:.1}x"
    );
    assert!(
        size_x >= 20.0,
        "expected >=20x smaller MP4, got {size_x:.1}x"
    );
    let _ = fs::remove_dir_all(&dir);
}
