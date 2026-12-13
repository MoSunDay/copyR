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
