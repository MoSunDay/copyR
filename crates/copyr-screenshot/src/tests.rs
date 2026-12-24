use std::time::Instant;

use wayland_client::protocol::wl_shm;

use super::*;

#[test]
fn converts_all_common_shm_formats_with_stride_and_y_invert() {
    // 2x2 image with 12-byte stride (4 bytes padding per row).
    // Row 0: pixel(0,0) = Red (255,0,0), pixel(1,0) = Green (0,255,0)
    // Row 1: pixel(0,1) = Blue (0,0,255), pixel(1,1) = White (255,255,255)
    // Xrgb8888 in little-endian memory is [B, G, R, X].
    let raw_xrgb: Vec<u8> = vec![
        0, 0, 255, 0, 0, 255, 0, 0, 99, 99, 99, 99, // row 0 + padding
        255, 0, 0, 0, 255, 255, 255, 0, 88, 88, 88, 88, // row 1 + padding
    ];

    let rgba = convert_shm_to_rgba(&raw_xrgb, 2, 2, 12, PixelFormat::Xrgb8888, false)
        .expect("convert Xrgb8888");
    assert_eq!(
        rgba,
        vec![
            255, 0, 0, 255, 0, 255, 0, 255, // row 0
            0, 0, 255, 255, 255, 255, 255, 255, // row 1
        ]
    );

    let inverted = convert_shm_to_rgba(&raw_xrgb, 2, 2, 12, PixelFormat::Xrgb8888, true)
        .expect("convert y_invert");
    assert_eq!(
        inverted,
        vec![
            0, 0, 255, 255, 255, 255, 255, 255, // old row 1 now top
            255, 0, 0, 255, 0, 255, 0, 255, // old row 0 now bottom
        ]
    );

    // Abgr8888 in little-endian memory is [R, G, B, A].
    let raw_abgr = vec![10, 20, 30, 128];
    let rgba_abgr =
        convert_shm_to_rgba(&raw_abgr, 1, 1, 4, PixelFormat::Abgr8888, false).expect("abgr");
    assert_eq!(rgba_abgr, vec![10, 20, 30, 128]);
}

#[test]
fn applies_output_rotation_and_reflection_transforms() {
    // 2x1 horizontal strip: [Red, Blue]
    let rgba = vec![255, 0, 0, 255, 0, 0, 255, 255];

    let (w180, h180, r180) = apply_output_transform(&rgba, 2, 1, OutputTransform::Rot180);
    assert_eq!((w180, h180), (2, 1));
    assert_eq!(r180, vec![0, 0, 255, 255, 255, 0, 0, 255]);

    let (w90, h90, r90) = apply_output_transform(&rgba, 2, 1, OutputTransform::Rot90);
    assert_eq!((w90, h90), (1, 2));
    // sx=0,sy=0 -> (0,1); sx=1,sy=0 -> (0,0)
    assert_eq!(r90, vec![0, 0, 255, 255, 255, 0, 0, 255]);

    let (w270, h270, r270) = apply_output_transform(&rgba, 2, 1, OutputTransform::Rot270);
    assert_eq!((w270, h270), (1, 2));
    assert_eq!(r270, vec![255, 0, 0, 255, 0, 0, 255, 255]);
}

#[test]
fn crops_frame_with_bounds_clamping_and_rejects_empty() {
    let frame = CapturedFrame {
        output: OutputInfo {
            name: String::from("eDP-1"),
            description: String::new(),
            logical_x: 0,
            logical_y: 0,
            logical_width: 2,
            logical_height: 2,
            physical_width: 3,
            physical_height: 3,
            scale_x: 1.5,
            scale_y: 1.5,
            transform: OutputTransform::Normal,
        },
        width: 3,
        height: 3,
        rgba: (0u8..36).collect(),
        protocol: CaptureProtocol::ExtImageCopyCaptureV1,
    };

    let (cw, ch, cropped) = crop_rgba(
        &frame,
        PixelRect {
            x: 1,
            y: 1,
            width: 10,
            height: 10,
        },
    )
    .expect("clamped crop");
    assert_eq!((cw, ch), (2, 2));
    // Row 1 pixels (1,1)=16..20, (2,1)=20..24; Row 2 pixels (1,2)=28..32, (2,2)=32..36
    assert_eq!(&cropped[0..8], &(16u8..24).collect::<Vec<_>>()[..]);
    assert_eq!(&cropped[8..16], &(28u8..36).collect::<Vec<_>>()[..]);

    assert!(crop_rgba(
        &frame,
        PixelRect {
            x: 0,
            y: 0,
            width: 0,
            height: 2,
        }
    )
    .is_err());
}

#[test]
fn picks_preferred_shm_format() {
    let picked = select_best_shm_format(&[wl_shm::Format::Abgr8888, wl_shm::Format::Xrgb8888]);
    assert_eq!(picked, Some(PixelFormat::Xrgb8888));

    // wlr v3: unsupported 10-bit format advertised before Xrgb8888 must still select Xrgb8888.
    let candidates = [
        WlrBufferCandidate {
            format: wl_shm::Format::Xrgb2101010,
            width: 2880,
            height: 1920,
            stride: 2880 * 4,
        },
        WlrBufferCandidate {
            format: wl_shm::Format::Xrgb8888,
            width: 2880,
            height: 1920,
            stride: 2880 * 4,
        },
    ];
    let (fmt, chosen) = select_best_wlr_buffer(&candidates).expect("select wlr buffer");
    assert_eq!(fmt, PixelFormat::Xrgb8888);
    assert_eq!(chosen.format, wl_shm::Format::Xrgb8888);

    // 90°/270° rotated displays must swap effective upright physical dimensions.
    assert_eq!(
        effective_physical_size(1920, 1080, OutputTransform::Rot90),
        (1080, 1920)
    );
    assert_eq!(
        effective_physical_size(1920, 1080, OutputTransform::Flipped270),
        (1080, 1920)
    );
    assert_eq!(
        effective_physical_size(1920, 1080, OutputTransform::Rot180),
        (1920, 1080)
    );
}

#[test]
fn out_of_bounds_crop_damage_union_scale_change_and_rgb24_png_work() {
    let frame = CapturedFrame {
        output: OutputInfo {
            name: String::from("eDP-1"),
            description: String::from("test"),
            logical_x: 0,
            logical_y: 0,
            logical_width: 64,
            logical_height: 48,
            physical_width: 64,
            physical_height: 48,
            scale_x: 1.0,
            scale_y: 1.0,
            transform: OutputTransform::Normal,
        },
        width: 64,
        height: 48,
        rgba: vec![255u8; 64 * 48 * 4],
        protocol: CaptureProtocol::ExtImageCopyCaptureV1,
    };

    // Bug #22: out-of-bounds crop must fail with InvalidCrop instead of clamping to 1px strip
    assert!(matches!(
        crop_rgba(
            &frame,
            PixelRect {
                x: 64,
                y: 0,
                width: 10,
                height: 10
            }
        ),
        Err(ScreenshotError::InvalidCrop)
    ));

    // Bug #3: double-buffered surface damage merges previous commit damage on slot flip
    let prev = [PixelRect {
        x: 10,
        y: 10,
        width: 30,
        height: 30,
    }];
    let curr = [PixelRect {
        x: 10,
        y: 10,
        width: 10,
        height: 10,
    }];
    assert_eq!(crate::merge_surface_damage(&prev, &curr, false).len(), 1);
    assert_eq!(crate::merge_surface_damage(&prev, &curr, true).len(), 2);

    // Bug #21: crossing hidpi_scale 1.4 with unchanged selection forces redraw
    let bd = crate::precompute_backdrop_for_options(&frame, false);
    assert!(bd.dim_argb.is_empty());
    let mut buf = vec![0u8; 64 * 48 * 4];
    let opts = crate::default_overlay_options();
    let sel = Some(PixelRect {
        x: 4,
        y: 4,
        width: 20,
        height: 20,
    });
    let (s1, _) = crate::render_overlay_delta(
        &bd,
        crate::SlotOverlayState::default(),
        sel,
        opts,
        1.0,
        &mut buf,
    );
    let (_, dmg2) = crate::render_overlay_delta(&bd, s1, sel, opts, 1.5, &mut buf);
    assert!(!dmg2.is_empty());

    // Opaque RGBA encodes as 3-channel RGB PNG and preserves exact dimensions + pixels
    let png = crate::encode_rgba_to_png_fast(&frame.rgba, 64, 48).expect("rgb24 png");
    let reader = png::Decoder::new(std::io::Cursor::new(&png))
        .read_info()
        .expect("read png info");
    assert_eq!(reader.info().color_type, png::ColorType::Rgb);
    let encoded = crate::encode_captured_region(&frame, None).expect("encode region");
    assert!(encoded.thumb_png.is_some());
}

#[test]
#[ignore = "captures real live frame from active Wayland compositor"]
fn live_wayland_captures_full_hidpi_frame() {
    let outputs = enumerate_outputs().expect("enumerate Wayland outputs");
    assert!(!outputs.is_empty(), "expected at least one Wayland output");
    eprintln!("live Wayland outputs: {outputs:?}");

    let t0 = Instant::now();
    let frame = capture_output_frame(None, false).expect("capture primary output");
    let elapsed_ms = t0.elapsed().as_millis();
    eprintln!(
        "captured {}x{} via {:?} in {}ms (logical {}x{} @ {:.2}x{:.2})",
        frame.width,
        frame.height,
        frame.protocol,
        elapsed_ms,
        frame.output.logical_width,
        frame.output.logical_height,
        frame.output.scale_x,
        frame.output.scale_y
    );

    assert!(frame.width > 0 && frame.height > 0);
    assert_eq!(frame.rgba.len(), (frame.width * frame.height * 4) as usize);
    // Sanity check that the screen buffer has real non-zero RGB values.
    assert!(frame
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .any(|px| px[0] > 0 || px[1] > 0 || px[2] > 0));
}
