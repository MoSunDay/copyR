//! Round 2 UI (DecodedThumb Arc, No-Op skip, F7 cache, text LUT, SNI cache) & Video (HUD template, static region, fused I420) benchmarks.

use std::collections::HashMap;
use std::hint::black_box;
use std::path::Path;
use std::time::Instant;

use ab_glyph::{Font, PxScale, ScaleFont};
use copyr_config::default_config;
use copyr_core::{default_history_policy, empty_history, push_item, text_draft, ItemSource};
use copyr_screenshot::{OutputTransform, PixelFormat, PixelRect};
use copyr_store::encode_rgba_png_fast;
use copyr_ui::{
    blit_rgba_scaled, blit_rgba_scaled_cached, build_sni_icon_pixmaps_with_recording,
    decode_png_thumb, init_main_view_state, measure_text, pixmap_rgba_to_wl_argb8888,
    render_clipboard_icon_argb32_with_state, render_main_window, system_font_chain, DecodedThumb,
    UiRect,
};
use copyr_video::{
    build_hud_template, copy_shm_region_to_rgba_checked, encode_i420_idr_nal, finish_video_encoder,
    open_video_encoder, push_encoder_duplicate_frame, push_encoder_rgba_frame,
    render_hud_tick_argb8888, rgba_to_i420, write_hud_argb8888, EncoderBackendKind,
    HUD_LOGICAL_HEIGHT, HUD_LOGICAL_WIDTH,
};
use tiny_skia::Pixmap;

use crate::{make_gradient_rgba, print_row, speedup};

fn legacy_measure_text(text: &str, size_px: f32) -> f32 {
    let fonts = system_font_chain();
    let px_scale = PxScale::from(size_px);
    let mut w = 0.0f32;
    for ch in text.chars() {
        let mut found = None;
        for f in fonts {
            let gid = f.glyph_id(ch);
            if gid.0 != 0 {
                found = Some((f, gid));
                break;
            }
        }
        if let Some((f, g)) = found.or_else(|| fonts.first().map(|f| (f, f.glyph_id(ch)))) {
            w += f.as_scaled(px_scale).h_advance(g);
        } else {
            w += size_px * 0.55;
        }
    }
    w
}

pub(crate) fn bench_ui_zero_copy_lut_f7_sni(_dir: &Path) {
    // R2-2: DecodedThumb Arc<[u8]> clone (32 thumbs x 320x240) vs legacy Vec<u8> deep clone
    let raw_32: Vec<Vec<u8>> = (0..32).map(|i| vec![i as u8; 320 * 240 * 4]).collect();
    let sample_png = encode_rgba_png_fast(&make_gradient_rgba(320, 240), 320, 240).expect("thumb");
    let base_thumb = decode_png_thumb(&sample_png).expect("decode thumb");
    let arc_32: Vec<DecodedThumb> = (0..32).map(|_| base_thumb.clone()).collect();

    let iters = 30u32;
    let t0 = Instant::now();
    for _ in 0..iters {
        let cloned = raw_32.clone();
        black_box(cloned.len());
    }
    let before_thumb = t0.elapsed() / iters;

    let t_iters = 5_000u32;
    let t1 = Instant::now();
    for _ in 0..t_iters {
        let cloned = arc_32.clone();
        black_box(cloned.len());
    }
    let after_thumb = t1.elapsed() / t_iters;
    let thumb_x = speedup(before_thumb, after_thumb);
    print_row(
        "R2-2. 32 张缩略图热缓存克隆 (`DecodedThumb` `Arc<[u8]>`)",
        before_thumb.as_secs_f64() * 1e6,
        after_thumb.as_secs_f64() * 1e6,
        thumb_x,
        "9.8 MiB 像素深拷贝 -> 32 次原子引用计数",
    );
    assert!(
        thumb_x >= 100.0,
        "expected >=100x DecodedThumb speedup, got {thumb_x:.1}x"
    );

    // R2-3: No-op event redraw skip (PartialEq check) vs full render_main_window + ARGB swizzle
    let cfg = default_config();
    let policy = default_history_policy();
    let mut hist = empty_history();
    for i in 0..40 {
        hist = push_item(
            &hist,
            text_draft(format!("row-{i} sample text 中文"), ItemSource::Clipboard),
            &policy,
            i,
        )
        .state;
    }
    let ui_state = init_main_view_state(&cfg);
    let ui_same = ui_state.clone();
    let thumbs: HashMap<String, DecodedThumb> = HashMap::new();
    let mut pix = Pixmap::new(810, 930).expect("pixmap");
    let mut argb = vec![0u8; 810 * 930 * 4];

    let r_iters = 10u32;
    let t2 = Instant::now();
    for _ in 0..r_iters {
        let hits = render_main_window(&mut pix, 540.0, 620.0, 1.5, &ui_state, &hist, &thumbs);
        pixmap_rgba_to_wl_argb8888(&pix, &mut argb);
        black_box(hits.len());
    }
    let before_noop = t2.elapsed() / r_iters;

    let n_iters = 100_000u32;
    let t3 = Instant::now();
    for _ in 0..n_iters {
        black_box(ui_state == ui_same);
    }
    let after_noop = t3.elapsed() / n_iters;
    let noop_x = speedup(before_noop, after_noop);
    print_row(
        "R2-3. 空状态事件跳绘 (`next == prev` vs 全窗渲染+Swizzle)",
        before_noop.as_secs_f64() * 1e6,
        after_noop.as_secs_f64() * 1e6,
        noop_x,
        "跳过 3 MiB HiDPI 栅格化与 Wayland SHM 提交",
    );
    assert!(
        noop_x >= 500.0,
        "expected >=500x noop skip speedup, got {noop_x:.1}x"
    );

    // R2-4: F7 3K image preview Fit frame (blit_rgba_scaled_cached vs uncached blit_rgba_scaled)
    let rgba_3k = make_gradient_rgba(2880, 1920);
    let rect = UiRect {
        x: 10.0,
        y: 40.0,
        w: 460.0,
        h: 310.0,
    };
    let b_iters = 20u32;
    let t4 = Instant::now();
    for _ in 0..b_iters {
        blit_rgba_scaled(&mut pix, &rgba_3k, 2880, 1920, rect, 1.5);
    }
    let before_f7 = t4.elapsed() / b_iters;

    blit_rgba_scaled_cached(&mut pix, "hash-3k-demo", &rgba_3k, 2880, 1920, rect, 1.5);
    let f_iters = 200u32;
    let t5 = Instant::now();
    for _ in 0..f_iters {
        blit_rgba_scaled_cached(&mut pix, "hash-3k-demo", &rgba_3k, 2880, 1920, rect, 1.5);
    }
    let after_f7 = t5.elapsed() / f_iters;
    let f7_x = speedup(before_f7, after_f7);
    print_row(
        "R2-4. F7 3K 图像预览重绘 (`blit_rgba_scaled_cached`)",
        before_f7.as_secs_f64() * 1e6,
        after_f7.as_secs_f64() * 1e6,
        f7_x,
        "预缩放 L2 驻留缓冲行级 memcpy",
    );
    assert!(
        f7_x >= 5.0,
        "expected >=5x F7 cache speedup, got {f7_x:.1}x"
    );

    // R2-7: text.rs ASCII/CJK advance LUT vs direct ab_glyph cmap + as_scaled
    let line =
        "copyR Wayland Clipboard Manager 20x Benchmark 剪贴板历史搜索测试 0123456789 ".repeat(8);
    let _ = measure_text(&line, 14.0);
    let m_iters = 500u32;
    let t6 = Instant::now();
    for _ in 0..m_iters {
        black_box(legacy_measure_text(&line, 14.0));
    }
    let before_txt = t6.elapsed() / m_iters;

    let t7 = Instant::now();
    for _ in 0..m_iters {
        black_box(measure_text(&line, 14.0));
    }
    let after_txt = t7.elapsed() / m_iters;
    let txt_x = speedup(before_txt, after_txt);
    print_row(
        "R2-7. 文本步宽测量 (`measure_text` 无锁 ASCII+CJK LUT)",
        before_txt.as_secs_f64() * 1e6,
        after_txt.as_secs_f64() * 1e6,
        txt_x,
        "消除每字符多字体 cmap 查找与 as_scaled",
    );
    assert!(
        txt_x >= 10.0,
        "expected >=10x text LUT speedup, got {txt_x:.1}x"
    );

    // R2-9: SNI 4-state OnceLock icon cache vs uncached vector rasterization
    let _ = build_sni_icon_pixmaps_with_recording(true, false);
    let sni_before_iters = 50u32;
    let t8 = Instant::now();
    for _ in 0..sni_before_iters {
        let v = [
            render_clipboard_icon_argb32_with_state(22, true, false),
            render_clipboard_icon_argb32_with_state(32, true, false),
        ];
        black_box(v.len());
    }
    let before_sni = t8.elapsed() / sni_before_iters;

    let sni_after_iters = 20_000u32;
    let t9 = Instant::now();
    for _ in 0..sni_after_iters {
        black_box(build_sni_icon_pixmaps_with_recording(true, false).len());
    }
    let after_sni = t9.elapsed() / sni_after_iters;
    let sni_x = speedup(before_sni, after_sni);
    print_row(
        "R2-9. SNI 托盘图标查询 (`build_sni_icon_pixmaps` 4 态缓存)",
        before_sni.as_secs_f64() * 1e6,
        after_sni.as_secs_f64() * 1e6,
        sni_x,
        "OnceLock 4 态缓存，免去 18 条矢量路径栅格化",
    );
    assert!(
        sni_x >= 100.0,
        "expected >=100x SNI cache speedup, got {sni_x:.1}x"
    );
}

pub(crate) fn bench_video_hud_static_i420(dir: &Path) {
    // R2-8: Recording HUD 500ms tick (HudTemplate partial patch vs full write_hud_argb8888)
    let len = (HUD_LOGICAL_WIDTH * 2 * HUD_LOGICAL_HEIGHT * 2 * 4) as usize;
    let mut full_dst = vec![0u8; len];
    let mut tpl_dst = vec![0u8; len];
    let tpl = build_hud_template(1920, 1080, 2);
    render_hud_tick_argb8888(&tpl, 0, true, &mut tpl_dst);

    let h_iters = 50u32;
    let t0 = Instant::now();
    for i in 0..h_iters {
        write_hud_argb8888(u64::from(i) * 500, 1920, 1080, 2, &mut full_dst);
    }
    let before_hud = t0.elapsed() / h_iters;

    let t_iters = 2_000u32;
    let t1 = Instant::now();
    for i in 0..t_iters {
        render_hud_tick_argb8888(&tpl, u64::from(i) * 500, false, &mut tpl_dst);
    }
    let after_hud = t1.elapsed() / t_iters;
    let hud_x = speedup(before_hud, after_hud);
    print_row(
        "R2-8. 录屏 HUD 计时刷新 (`render_hud_tick_argb8888` 模板补丁)",
        before_hud.as_secs_f64() * 1e6,
        after_hud.as_secs_f64() * 1e6,
        hud_x,
        "零 Pixmap/矢量重绘，局部补丁 + 半秒门控",
    );
    assert!(
        hud_x >= 20.0,
        "expected >=20x HUD template speedup, got {hud_x:.1}x"
    );

    // R2-10: Static-region capture detection -> Builtin O(1) duplicate frame vs 60 full encodes
    let full_shm = vec![120u8; 1920 * 1080 * 4];
    let region = PixelRect {
        x: 200,
        y: 150,
        width: 640,
        height: 360,
    };
    let mut rgba_buf = Vec::new();
    let changed0 = copy_shm_region_to_rgba_checked(
        &full_shm,
        1920,
        1080,
        1920 * 4,
        PixelFormat::Xrgb8888,
        false,
        OutputTransform::Normal,
        region,
        &mut rgba_buf,
    )
    .expect("first grab");
    assert!(changed0);

    let p_full = dir.join("static-full.mp4");
    let t2 = Instant::now();
    let mut e1 =
        open_video_encoder(&p_full, 640, 360, 30, 23, EncoderBackendKind::Builtin).expect("e1");
    for _ in 0..60 {
        let _ = copy_shm_region_to_rgba_checked(
            &full_shm,
            1920,
            1080,
            1920 * 4,
            PixelFormat::Xrgb8888,
            false,
            OutputTransform::Normal,
            region,
            &mut rgba_buf,
        )
        .expect("grab");
        push_encoder_rgba_frame(&mut e1, &rgba_buf).expect("push");
    }
    let r1 = finish_video_encoder(e1).expect("fin1");
    let before_vid = t2.elapsed();

    let p_dedup = dir.join("static-dedup.mp4");
    let t3 = Instant::now();
    let mut e2 =
        open_video_encoder(&p_dedup, 640, 360, 30, 23, EncoderBackendKind::Builtin).expect("e2");
    push_encoder_rgba_frame(&mut e2, &rgba_buf).expect("push0");
    for _ in 1..60 {
        let changed = copy_shm_region_to_rgba_checked(
            &full_shm,
            1920,
            1080,
            1920 * 4,
            PixelFormat::Xrgb8888,
            false,
            OutputTransform::Normal,
            region,
            &mut rgba_buf,
        )
        .expect("grab");
        if changed {
            push_encoder_rgba_frame(&mut e2, &rgba_buf).expect("push");
        } else {
            push_encoder_duplicate_frame(&mut e2, &rgba_buf).expect("dup");
        }
    }
    let r2 = finish_video_encoder(e2).expect("fin2");
    let after_vid = t3.elapsed();
    let vid_x = speedup(before_vid, after_vid);
    print_row(
        "R2-10. 静止区域 60 帧录屏 (`copy_shm_region_to_rgba_checked`)",
        before_vid.as_secs_f64() * 1e6,
        after_vid.as_secs_f64() * 1e6,
        vid_x,
        &format!(
            "区域外跳动不触发重编，体积 {} KiB -> {} KiB",
            r1.byte_len / 1024,
            r2.byte_len / 1024
        ),
    );
    assert!(
        vid_x >= 4.0,
        "expected >=4x static-region speedup (incl. 60x SHM grab + fsync), got {vid_x:.1}x"
    );

    // R2-11: Fused 1080p rgba_to_i420 + single-alloc encode_i420_idr_nal throughput readout
    let rgba_1080 = make_gradient_rgba(1920, 1080);
    let t4 = Instant::now();
    let i420 = rgba_to_i420(&rgba_1080, 1920, 1080).expect("i420");
    let nal = encode_i420_idr_nal(&i420, 1920, 1080, 0).expect("nal");
    let fused_us = t4.elapsed().as_secs_f64() * 1e6;
    black_box(nal.len());
    println!("| R2-11. 1080p 融合 `rgba_to_i420` + 单缓冲流式 EPB | — | {fused_us:.2} us | **fused** | 1 遍 RGBA 读取 + 零 8 MiB 二次分配 |");
}
