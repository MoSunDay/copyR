use super::*;

fn uniform_frame(width: u32, height: u32, rgb: [u8; 3], scale: f64) -> CapturedFrame {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for _ in 0..(width * height) {
        rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
    }
    CapturedFrame {
        output: OutputInfo {
            name: String::from("eDP-1"),
            description: String::new(),
            logical_x: 0,
            logical_y: 0,
            logical_width: (f64::from(width) / scale).round() as u32,
            logical_height: (f64::from(height) / scale).round() as u32,
            physical_width: width,
            physical_height: height,
            scale_x: scale,
            scale_y: scale,
            transform: OutputTransform::Normal,
        },
        width,
        height,
        rgba,
        protocol: CaptureProtocol::ExtImageCopyCaptureV1,
    }
}

#[test]
fn maps_1_5x_hidpi_logical_drag_and_reverse_drag_accurately() {
    let mut drag = DragState::default();
    drag = match step_selection(
        &drag,
        SelectionEvent::PointerDownLeft { x: 500.0, y: 400.0 },
        1920,
        1280,
        2880,
        1920,
        3,
    ) {
        SelectionTransition::Continue(next) => next,
        other => panic!("expected Continue, got {other:?}"),
    };
    drag = match step_selection(
        &drag,
        SelectionEvent::PointerMove { x: 100.0, y: 200.0 },
        1920,
        1280,
        2880,
        1920,
        3,
    ) {
        SelectionTransition::Continue(next) => next,
        other => panic!("expected Continue, got {other:?}"),
    };
    let confirmed = step_selection(
        &drag,
        SelectionEvent::PointerUpLeft,
        1920,
        1280,
        2880,
        1920,
        3,
    );
    assert_eq!(
        confirmed,
        SelectionTransition::Confirmed(PixelRect {
            x: 150,
            y: 300,
            width: 600,
            height: 300,
        })
    );
}

#[test]
fn cancels_on_micro_click_right_click_and_key_press() {
    let drag = DragState {
        dragging: true,
        start_x: 10.0,
        start_y: 10.0,
        current_x: 11.0,
        current_y: 11.0,
    };
    assert_eq!(
        step_selection(
            &drag,
            SelectionEvent::PointerUpLeft,
            1920,
            1280,
            2880,
            1920,
            3
        ),
        SelectionTransition::Cancelled
    );
    assert_eq!(
        step_selection(
            &drag,
            SelectionEvent::PointerDownOther,
            1920,
            1280,
            2880,
            1920,
            3
        ),
        SelectionTransition::Cancelled
    );
    assert_eq!(
        step_selection(&drag, SelectionEvent::KeyPress, 1920, 1280, 2880, 1920, 3),
        SelectionTransition::Cancelled
    );
}

#[test]
fn renders_dimmed_outside_bright_inside_and_white_black_double_border() {
    let frame = uniform_frame(120, 90, [200, 160, 120], 1.0);
    let backdrop = precompute_backdrop(&frame);
    let mut out = vec![0u8; (120 * 90 * 4) as usize];

    let rect = PixelRect {
        x: 30,
        y: 30,
        width: 40,
        height: 30,
    };
    render_overlay_frame(
        &backdrop,
        Some(rect),
        default_overlay_options(),
        1.0,
        &mut out,
    );

    let px = |x: usize, y: usize| -> [u8; 4] {
        let off = (y * 120 + x) * 4;
        [out[off], out[off + 1], out[off + 2], out[off + 3]]
    };

    // Outside corner (2, 2) is dimmed (< original [120, 160, 200] in BGRA).
    let outside = px(2, 2);
    assert!(outside[2] < 130 && outside[2] > 80);

    // Inside center (50, 45) retains 100% original brightness [B=120, G=160, R=200, A=255].
    assert_eq!(px(50, 45), [120, 160, 200, 255]);

    // Inner border edge (30, 45) is white, outer adjacent edge (29, 45) is black.
    assert_eq!(px(30, 45), [255, 255, 255, 255]);
    assert_eq!(px(29, 45), [0, 0, 0, 255]);

    // Edge-case badge at (0, 0) renders safely without out-of-bounds panic.
    render_overlay_frame(
        &backdrop,
        Some(PixelRect {
            x: 0,
            y: 0,
            width: 20,
            height: 20,
        }),
        default_overlay_options(),
        1.5,
        &mut out,
    );
}

#[test]
fn reentrancy_guard_blocks_concurrent_overlay_until_released() {
    let guard = try_acquire_overlay_slot().expect("first lock succeeds");
    assert!(matches!(
        try_acquire_overlay_slot(),
        Err(ScreenshotError::AlreadyActive)
    ));
    drop(guard);
    let _second = try_acquire_overlay_slot().expect("re-acquire after drop succeeds");
}

#[test]
fn recording_mode_overlay_renders_crimson_border_and_rec_badge() {
    let mut rgba = vec![0u8; 480 * 300 * 4];
    for y in 0..300usize {
        for x in 0..480usize {
            let off = (y * 480 + x) * 4;
            rgba[off] = (60 + (x * 120 / 480)) as u8;
            rgba[off + 1] = (90 + (y * 100 / 300)) as u8;
            rgba[off + 2] = 175;
            rgba[off + 3] = 255;
        }
    }
    let frame = CapturedFrame {
        output: OutputInfo {
            name: String::from("eDP-1"),
            description: String::new(),
            logical_x: 0,
            logical_y: 0,
            logical_width: 320,
            logical_height: 200,
            physical_width: 480,
            physical_height: 300,
            scale_x: 1.5,
            scale_y: 1.5,
            transform: OutputTransform::Normal,
        },
        width: 480,
        height: 300,
        rgba,
        protocol: CaptureProtocol::ExtImageCopyCaptureV1,
    };
    let backdrop = precompute_backdrop(&frame);
    let mut out = vec![0u8; 480 * 300 * 4];
    let mut opts = default_overlay_options();
    opts.recording_mode = true;
    render_overlay_frame(
        &backdrop,
        Some(PixelRect {
            x: 80,
            y: 70,
            width: 301,
            height: 171,
        }),
        opts,
        1.5,
        &mut out,
    );
    // Outer edge (78, 120) must be crimson BGRA [68, 68, 239, 255].
    let off = (120 * 480 + 78) * 4;
    assert_eq!(&out[off..off + 4], &[68, 68, 239, 255]);

    if let Ok(dump) = std::env::var("COPYR_DUMP_REC_OVERLAY_PNG") {
        let mut rgba_out = vec![0u8; out.len()];
        for (src, dst) in out
            .as_chunks::<4>()
            .0
            .iter()
            .zip(rgba_out.as_chunks_mut::<4>().0)
        {
            *dst = [src[2], src[1], src[0], 255];
        }
        let png = encode_rgba_to_png_fast(&rgba_out, 480, 300).expect("encode overlay png");
        let _ = std::fs::write(dump, png);
    }
}

#[test]
fn incremental_delta_matches_full_render_byte_for_byte_with_tiny_dirty_area() {
    let (w, h) = (960u32, 640u32);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        *px = [(i * 7) as u8, (i * 13) as u8, (i * 19) as u8, 255];
    }
    let frame = CapturedFrame {
        output: OutputInfo {
            name: String::from("eDP-1"),
            description: String::new(),
            logical_x: 0,
            logical_y: 0,
            logical_width: 640,
            logical_height: 427,
            physical_width: w,
            physical_height: h,
            scale_x: 1.5,
            scale_y: 1.5,
            transform: OutputTransform::Normal,
        },
        width: w,
        height: h,
        rgba,
        protocol: CaptureProtocol::ExtImageCopyCaptureV1,
    };
    let backdrop = precompute_backdrop(&frame);
    let mut opts = default_overlay_options();
    opts.recording_mode = true;

    let mut delta_buf = vec![0u8; (w * h * 4) as usize];
    let mut full_buf = vec![0u8; (w * h * 4) as usize];
    let mut slot_state = SlotOverlayState::default();

    let sequence = [
        None,
        Some(PixelRect {
            x: 100,
            y: 80,
            width: 300,
            height: 200,
        }),
        Some(PixelRect {
            x: 100,
            y: 80,
            width: 312,
            height: 208,
        }),
        Some(PixelRect {
            x: 100,
            y: 80,
            width: 280,
            height: 190,
        }),
        Some(PixelRect {
            x: 40,
            y: 10,
            width: 420,
            height: 260,
        }),
        Some(PixelRect {
            x: 500,
            y: 300,
            width: 380,
            height: 280,
        }),
        None,
    ];

    for (step, sel) in sequence.iter().enumerate() {
        let (next_state, dirty) =
            render_overlay_delta(&backdrop, slot_state, *sel, opts, 1.5, &mut delta_buf);
        slot_state = next_state;
        render_overlay_frame(&backdrop, *sel, opts, 1.5, &mut full_buf);
        assert_eq!(delta_buf, full_buf, "byte mismatch at drag step {step}");
        if step == 2 {
            let dirty_px: u64 = dirty
                .iter()
                .map(|r| u64::from(r.width) * u64::from(r.height))
                .sum();
            let full_px = u64::from(w) * u64::from(h);
            assert!(
                dirty_px * 10 < full_px,
                "expected tiny dirty area on small drag delta, got {dirty_px}/{full_px}"
            );
        }
    }
}
