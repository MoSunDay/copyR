use std::fs;
use std::process::Command;

use copyr_screenshot::PixelRect;

use super::*;

#[test]
fn aligns_even_dimensions_and_chooses_non_overlapping_hud_anchor() {
    let odd = PixelRect {
        x: 11,
        y: 13,
        width: 301,
        height: 199,
    };
    let aligned = align_rect_even(odd, 2880, 1920).expect("align odd rect");
    assert_eq!(aligned.x % 2, 0);
    assert_eq!(aligned.y % 2, 0);
    assert_eq!(aligned.width % 2, 0);
    assert_eq!(aligned.height % 2, 0);
    assert!(aligned.width >= MIN_VIDEO_DIM_PX && aligned.height >= MIN_VIDEO_DIM_PX);

    // Centered small region leaves TopRight free for the HUD.
    let center_region = PixelRect {
        x: 600,
        y: 400,
        width: 800,
        height: 600,
    };
    assert_eq!(
        choose_hud_anchor(center_region, 2880, 1920, 1.5, 1.5),
        Some(HudAnchor::TopRight)
    );

    // Region near top-right on 1.5x HiDPI (HUD footprint is 459x90px) pushes HUD to BottomRight.
    let top_right_edge_region = PixelRect {
        x: 2000,
        y: 0,
        width: 440,
        height: 200,
    };
    assert_eq!(
        choose_hud_anchor(top_right_edge_region, 2880, 1920, 1.5, 1.5),
        Some(HudAnchor::BottomRight)
    );

    // Large region covering all four corners (e.g. near-fullscreen 2876x1920) hides HUD completely.
    let near_full_region = PixelRect {
        x: 2,
        y: 0,
        width: 2876,
        height: 1920,
    };
    assert_eq!(
        choose_hud_anchor(near_full_region, 2880, 1920, 1.5, 1.5),
        None
    );

    // Full-screen recording also hides HUD so it is never burned into the output MP4.
    let full_region = PixelRect {
        x: 0,
        y: 0,
        width: 2880,
        height: 1920,
    };
    assert_eq!(choose_hud_anchor(full_region, 2880, 1920, 1.5, 1.5), None);
    assert_eq!(format_duration_mmss(65_400), "01:05");

    let reg1 = parse_region_spec("120,80 640x400").expect("slurp format");
    let reg2 = parse_region_spec("120,80,640,400").expect("csv format");
    assert_eq!(reg1, reg2);
    assert!(parse_region_spec("bad-region").is_err());

    let out_info = copyr_screenshot::OutputInfo {
        name: String::from("eDP-1"),
        description: String::new(),
        logical_x: 0,
        logical_y: 0,
        logical_width: 1920,
        logical_height: 1280,
        physical_width: 2880,
        physical_height: 1920,
        scale_x: 1.5,
        scale_y: 1.5,
        transform: copyr_screenshot::OutputTransform::Normal,
    };
    let phys = logical_region_to_physical(reg1, &out_info).expect("hidpi scale");
    assert_eq!(
        phys,
        PixelRect {
            x: 180,
            y: 120,
            width: 960,
            height: 600,
        }
    );
}

#[test]
fn builtin_h264_mp4_muxer_produces_faststart_avc1_and_decodes_cleanly() {
    // Non-multiple-of-16 even dimensions (130x98) also exercise SPS crop offsets!
    let width = 130u32;
    let height = 98u32;
    let fps = 15u32;
    let sps = build_sps_nal(width, height).expect("sps");
    let pps = build_pps_nal();

    let mut samples = Vec::new();
    for frame_idx in 0..15u32 {
        let mut rgba = vec![0u8; (width * height * 4) as usize];
        for y in 0..height {
            for x in 0..width {
                let off = ((y * width + x) * 4) as usize;
                // Include pure-black stripe (0,0,0) to stress emulation prevention bytes.
                if x < 24 {
                    rgba[off..off + 4].copy_from_slice(&[0, 0, 0, 255]);
                } else {
                    rgba[off] = ((x + frame_idx * 9) & 0xFF) as u8;
                    rgba[off + 1] = ((y * 2 + frame_idx * 5) & 0xFF) as u8;
                    rgba[off + 2] = 180;
                    rgba[off + 3] = 255;
                }
            }
        }
        let i420 = rgba_to_i420(&rgba, width, height).expect("i420");
        let idr = encode_i420_idr_nal(&i420, width, height, frame_idx).expect("idr");
        samples.push(H264Sample {
            nal_units: vec![idr],
            duration_ticks: 1000 / fps,
            is_keyframe: true,
        });
    }

    let mp4_bytes = mux_h264_to_mp4(width, height, 1000, &sps, &pps, &samples).expect("mux mp4");
    if let Ok(dump_path) = std::env::var("COPYR_DUMP_BUILTIN_MP4") {
        let _ = fs::write(&dump_path, &mp4_bytes);
    }
    let probe = inspect_mp4_bytes(&mp4_bytes).expect("inspect mp4");
    assert_eq!(probe.major_brand, "isom");
    assert_eq!(probe.width, width);
    assert_eq!(probe.height, height);
    assert_eq!(probe.sample_count, 15);
    assert_eq!(probe.codec, "avc1");
    assert!(probe.has_avcc);
    assert!(probe.faststart);
    assert!(probe.duration_ms >= 900 && probe.duration_ms <= 1050);

    // If GStreamer avdec_h264 is present on the host, prove real H.264 decoding succeeds!
    if Command::new("gst-inspect-1.0")
        .arg("avdec_h264")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let tmp = std::env::temp_dir().join(format!(
            "copyr-builtin-h264-verify-{}.mp4",
            std::process::id()
        ));
        fs::write(&tmp, &mp4_bytes).expect("write tmp mp4");
        let dec = Command::new("gst-launch-1.0")
            .args([
                "-q",
                "filesrc",
                &format!("location={}", tmp.display()),
                "!",
                "qtdemux",
                "!",
                "avdec_h264",
                "!",
                "fakesink",
            ])
            .output()
            .expect("run gst decode");
        let _ = fs::remove_file(&tmp);
        assert!(
            dec.status.success(),
            "avdec_h264 failed to decode builtin MP4: {}",
            String::from_utf8_lossy(&dec.stderr)
        );
    }
}

#[test]
fn streaming_encoder_commits_atomically_across_spaces_and_aborts_cleanly() {
    let base = std::env::temp_dir().join(format!("copyr video enc test {}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let out_mp4 = base.join("clip with space.mp4");

    let w = 320u32;
    let h = 240u32;
    let fps = 30u32;
    let mut enc = open_video_encoder(&out_mp4, w, h, fps, 23, EncoderBackendKind::Auto)
        .expect("open streaming encoder");
    let mut frame = vec![0u8; (w * h * 4) as usize];
    for i in 0..45u32 {
        for y in 0..h {
            for x in 0..w {
                let off = ((y * w + x) * 4) as usize;
                frame[off] = ((x + i * 6) & 0xFF) as u8;
                frame[off + 1] = ((y + i * 4) & 0xFF) as u8;
                frame[off + 2] = 160;
                frame[off + 3] = 255;
            }
        }
        push_encoder_rgba_frame(&mut enc, &frame).expect("push frame");
    }
    let res = finish_video_encoder(enc).expect("finish encoder");
    assert_eq!(res.file_path, out_mp4);
    assert_eq!(res.width, w);
    assert_eq!(res.height, h);
    assert_eq!(res.frame_count, 45);
    assert_eq!(res.probe.codec, "avc1");
    assert!(res.probe.has_avcc);
    assert!(res.probe.faststart);
    assert!(res.duration_ms >= 1300 && res.duration_ms <= 1700);
    assert!(res.byte_len > 500);
    assert_eq!(res.content_hash.len(), 64);

    if let Ok(dump_path) = std::env::var("COPYR_DUMP_X264_MP4") {
        let _ = fs::copy(&out_mp4, dump_path);
    }

    if Command::new("gst-inspect-1.0")
        .arg("avdec_h264")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let dec = Command::new("gst-launch-1.0")
            .args([
                "-q",
                "filesrc",
                &format!("location={}", out_mp4.display()),
                "!",
                "qtdemux",
                "!",
                "avdec_h264",
                "!",
                "fakesink",
            ])
            .output()
            .expect("decode streamed mp4");
        assert!(
            dec.status.success(),
            "avdec_h264 decode failed: {}",
            String::from_utf8_lossy(&dec.stderr)
        );
    }

    // Abort must leave neither target MP4 nor stray temp files.
    let aborted_path = base.join("aborted.mp4");
    let mut enc2 = open_video_encoder(&aborted_path, 160, 120, 15, 23, EncoderBackendKind::Auto)
        .expect("open enc2");
    push_encoder_rgba_frame(&mut enc2, &vec![80u8; 160 * 120 * 4]).expect("push 1");
    abort_video_encoder(enc2);
    assert!(!aborted_path.exists());

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn single_pass_shm_region_crop_matches_full_convert_and_crop_across_formats() {
    use copyr_screenshot::{
        convert_shm_to_rgba, crop_rgba, CaptureProtocol, CapturedFrame, OutputInfo,
        OutputTransform, PixelFormat,
    };

    let fw = 32u32;
    let fh = 24u32;
    let stride = (fw + 4) * 4; // extra padding stride
    let mut raw = vec![0u8; (stride * fh) as usize];
    for (idx, b) in raw.iter_mut().enumerate() {
        *b = ((idx * 37 + 13) & 0xFF) as u8;
    }
    let rect = PixelRect {
        x: 6,
        y: 4,
        width: 18,
        height: 14,
    };
    let dummy_info = OutputInfo {
        name: String::from("eDP-1"),
        description: String::new(),
        logical_x: 0,
        logical_y: 0,
        logical_width: fw,
        logical_height: fh,
        physical_width: fw,
        physical_height: fh,
        scale_x: 1.0,
        scale_y: 1.0,
        transform: OutputTransform::Normal,
    };

    for fmt in [
        PixelFormat::Xrgb8888,
        PixelFormat::Argb8888,
        PixelFormat::Xbgr8888,
        PixelFormat::Bgra8888,
        PixelFormat::Rgbx8888,
    ] {
        for y_invert in [false, true] {
            let full = convert_shm_to_rgba(&raw, fw, fh, stride, fmt, y_invert).expect("full");
            let frame = CapturedFrame {
                output: dummy_info.clone(),
                width: fw,
                height: fh,
                rgba: full,
                protocol: CaptureProtocol::ExtImageCopyCaptureV1,
            };
            let (_, _, expected) = crop_rgba(&frame, rect).expect("crop");
            let mut fast = Vec::new();
            copy_shm_region_to_rgba(
                &raw,
                fw,
                fh,
                stride,
                fmt,
                y_invert,
                OutputTransform::Normal,
                rect,
                &mut fast,
            )
            .expect("single-pass crop");
            assert_eq!(
                fast, expected,
                "mismatch for fmt={fmt:?} y_invert={y_invert}"
            );
        }
    }
}

#[test]
#[ignore = "captures live continuous frames from active Wayland compositor"]
fn live_wayland_stream_captures_continuous_frames() {
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    let mut stream = open_frame_stream(None, true).expect("open live stream");
    let region = align_rect_even(
        PixelRect {
            x: 100,
            y: 100,
            width: 640,
            height: 480,
        },
        stream.output_info.physical_width,
        stream.output_info.physical_height,
    )
    .expect("align");
    let stop = AtomicBool::new(false);
    let mut buf = Vec::new();
    let t0 = Instant::now();
    let mut captured = 0u32;
    let mut unchanged = 0u32;

    for _ in 0..15 {
        match capture_next_region_frame(
            &mut stream,
            region,
            &stop,
            Duration::from_millis(60),
            &mut buf,
        )
        .expect("grab")
        {
            FrameGrab::Captured => {
                assert_eq!(buf.len(), (region.width * region.height * 4) as usize);
                captured += 1;
            }
            FrameGrab::Unchanged => unchanged += 1,
            FrameGrab::Stopped => break,
        }
    }
    let elapsed_ms = t0.elapsed().as_millis();
    println!(
        "live stream {:?} ({}x{}): captured={captured}, unchanged={unchanged} in {elapsed_ms}ms",
        stream.protocol, region.width, region.height
    );
    assert!(captured >= 1, "expected at least 1 real captured frame");
    close_frame_stream(stream);
}
