//! Pure Wayland output enumeration and zero-latency single-frame capture.

use wayland_client::protocol::{wl_output, wl_shm};
use wayland_client::{Connection, EventQueue, QueueHandle};
use wayland_protocols::ext::image_capture_source::v1::client::ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_manager_v1::{
    self, ExtImageCopyCaptureManagerV1,
};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1;

use crate::capture_state::{finalize_output_info, CaptureState, RawOutput};
use crate::frame::{
    apply_output_transform, convert_shm_to_rgba, pixel_format_from_wl, pixel_format_to_wl,
    select_best_shm_format, CaptureProtocol, CapturedFrame, OutputInfo, ScreenshotError,
};
use crate::shm::{create_shm_mapping, create_wl_shm_buffer, mapping_as_slice};

/// Enumerate all Wayland display outputs with logical geometry, physical mode, and HiDPI scale.
pub fn enumerate_outputs() -> Result<Vec<OutputInfo>, ScreenshotError> {
    let (_conn, _queue, state) = connect_and_discover()?;
    Ok(state
        .output_order
        .iter()
        .filter_map(|id| state.outputs.get(id))
        .map(finalize_output_info)
        .collect())
}

/// Capture a single full-output frame in `RGBA8`.
/// When `output_name` is `None`, captures the primary (first advertised) output.
/// Prefers `ext_image_copy_capture_v1` and falls back to `zwlr_screencopy_manager_v1`.
pub fn capture_output_frame(
    output_name: Option<&str>,
    include_cursor: bool,
) -> Result<CapturedFrame, ScreenshotError> {
    let (conn, mut queue, mut state) = connect_and_discover()?;
    let qh = queue.handle();

    let shm = state
        .shm
        .clone()
        .ok_or_else(|| ScreenshotError::MissingProtocol(String::from("wl_shm")))?;
    let target = pick_output(&state, output_name)?.clone();
    let info = finalize_output_info(&target);

    if let (Some(cap_mgr), Some(src_mgr)) =
        (state.ext_capture_mgr.clone(), state.ext_source_mgr.clone())
    {
        match capture_via_ext(
            &conn,
            &mut queue,
            &qh,
            &mut state,
            &shm,
            &cap_mgr,
            &src_mgr,
            &target.proxy,
            info.clone(),
            include_cursor,
        ) {
            Ok(frame) => return Ok(frame),
            Err(ext_err) if state.wlr_screencopy_mgr.is_some() => {
                let wlr_mgr = state
                    .wlr_screencopy_mgr
                    .clone()
                    .expect("checked is_some above");
                return capture_via_wlr(
                    &conn,
                    &mut queue,
                    &qh,
                    &mut state,
                    &shm,
                    &wlr_mgr,
                    &target.proxy,
                    info,
                    include_cursor,
                )
                .map_err(|_| ext_err);
            }
            Err(err) => return Err(err),
        }
    }

    if let Some(wlr_mgr) = state.wlr_screencopy_mgr.clone() {
        return capture_via_wlr(
            &conn,
            &mut queue,
            &qh,
            &mut state,
            &shm,
            &wlr_mgr,
            &target.proxy,
            info,
            include_cursor,
        );
    }

    Err(ScreenshotError::MissingProtocol(String::from(
        "ext_image_copy_capture_manager_v1 / zwlr_screencopy_manager_v1",
    )))
}

fn connect_and_discover(
) -> Result<(Connection, EventQueue<CaptureState>, CaptureState), ScreenshotError> {
    let conn =
        Connection::connect_to_env().map_err(|e| ScreenshotError::WaylandConnect(e.to_string()))?;
    let mut queue: EventQueue<CaptureState> = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = CaptureState::default();

    conn.display().get_registry(&qh, ());
    queue
        .roundtrip(&mut state)
        .map_err(|e| ScreenshotError::WaylandDispatch(e.to_string()))?;

    let mut xdg_outputs = Vec::new();
    if let Some(xdg_mgr) = state.xdg_output_mgr.clone() {
        for id in &state.output_order {
            if let Some(raw) = state.outputs.get(id) {
                xdg_outputs.push(xdg_mgr.get_xdg_output(&raw.proxy, &qh, id.clone()));
            }
        }
    }

    queue
        .roundtrip(&mut state)
        .map_err(|e| ScreenshotError::WaylandDispatch(e.to_string()))?;

    for xo in xdg_outputs {
        xo.destroy();
    }
    let _ = conn.flush();

    Ok((conn, queue, state))
}

fn pick_output<'a>(
    state: &'a CaptureState,
    output_name: Option<&str>,
) -> Result<&'a RawOutput, ScreenshotError> {
    if let Some(wanted) = output_name {
        return state
            .output_order
            .iter()
            .filter_map(|id| state.outputs.get(id))
            .find(|o| o.name == wanted)
            .ok_or_else(|| ScreenshotError::OutputNotFound(wanted.to_string()));
    }
    state
        .output_order
        .first()
        .and_then(|id| state.outputs.get(id))
        .ok_or_else(|| ScreenshotError::OutputNotFound(String::from("<primary>")))
}

#[allow(clippy::too_many_arguments)]
fn capture_via_ext(
    conn: &Connection,
    queue: &mut EventQueue<CaptureState>,
    qh: &QueueHandle<CaptureState>,
    state: &mut CaptureState,
    shm: &wl_shm::WlShm,
    cap_mgr: &ExtImageCopyCaptureManagerV1,
    src_mgr: &ExtOutputImageCaptureSourceManagerV1,
    output: &wl_output::WlOutput,
    info: OutputInfo,
    include_cursor: bool,
) -> Result<CapturedFrame, ScreenshotError> {
    let source = src_mgr.create_source(output, qh, ());
    let opts = if include_cursor {
        ext_image_copy_capture_manager_v1::Options::PaintCursors
    } else {
        ext_image_copy_capture_manager_v1::Options::empty()
    };
    let session = cap_mgr.create_session(&source, opts, qh, ());

    while !state.ext.constraints_done && !state.ext.stopped {
        queue
            .blocking_dispatch(state)
            .map_err(|e| ScreenshotError::WaylandDispatch(e.to_string()))?;
    }
    if state.ext.stopped {
        session.destroy();
        source.destroy();
        return Err(ScreenshotError::CaptureFailed(String::from(
            "ext capture session stopped",
        )));
    }

    let fmt = select_best_shm_format(&state.ext.shm_formats).ok_or_else(|| {
        ScreenshotError::UnsupportedFormat(format!("{:?}", state.ext.shm_formats))
    })?;
    let width = state.ext.width;
    let height = state.ext.height;
    let stride = width
        .checked_mul(4)
        .ok_or_else(|| ScreenshotError::InvalidBuffer(String::from("stride overflow")))?;
    let size = (stride as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| ScreenshotError::InvalidBuffer(String::from("size overflow")))?;

    let mapping = create_shm_mapping("copyr-ext-capture", size)?;
    let (pool, buffer) = create_wl_shm_buffer(
        shm,
        &mapping,
        width as i32,
        height as i32,
        stride as i32,
        pixel_format_to_wl(fmt),
        qh,
    );

    let frame = session.create_frame(qh, ());
    frame.attach_buffer(&buffer);
    frame.damage_buffer(0, 0, width as i32, height as i32);
    frame.capture();
    conn.flush()
        .map_err(|e| ScreenshotError::WaylandDispatch(e.to_string()))?;

    while !state.ext.frame_ready && state.ext.frame_failed.is_none() && !state.ext.stopped {
        queue
            .blocking_dispatch(state)
            .map_err(|e| ScreenshotError::WaylandDispatch(e.to_string()))?;
    }

    let result = if state.ext.frame_ready {
        let raw_rgba = convert_shm_to_rgba(
            mapping_as_slice(&mapping),
            width,
            height,
            stride,
            fmt,
            false,
        )?;
        let (final_w, final_h, final_rgba) =
            apply_output_transform(&raw_rgba, width, height, state.ext.frame_transform);
        Ok(CapturedFrame {
            output: info,
            width: final_w,
            height: final_h,
            rgba: final_rgba,
            protocol: CaptureProtocol::ExtImageCopyCaptureV1,
        })
    } else {
        Err(ScreenshotError::CaptureFailed(
            state
                .ext
                .frame_failed
                .clone()
                .unwrap_or_else(|| String::from("ext capture failed")),
        ))
    };

    frame.destroy();
    buffer.destroy();
    pool.destroy();
    session.destroy();
    source.destroy();
    let _ = conn.flush();
    result
}

#[allow(clippy::too_many_arguments)]
fn capture_via_wlr(
    conn: &Connection,
    queue: &mut EventQueue<CaptureState>,
    qh: &QueueHandle<CaptureState>,
    state: &mut CaptureState,
    shm: &wl_shm::WlShm,
    wlr_mgr: &ZwlrScreencopyManagerV1,
    output: &wl_output::WlOutput,
    info: OutputInfo,
    include_cursor: bool,
) -> Result<CapturedFrame, ScreenshotError> {
    let frame = wlr_mgr.capture_output(i32::from(include_cursor), output, qh, ());
    conn.flush()
        .map_err(|e| ScreenshotError::WaylandDispatch(e.to_string()))?;

    while !state.wlr.buffer_ready && !state.wlr.frame_failed {
        queue
            .blocking_dispatch(state)
            .map_err(|e| ScreenshotError::WaylandDispatch(e.to_string()))?;
    }
    if state.wlr.frame_failed {
        frame.destroy();
        return Err(ScreenshotError::CaptureFailed(String::from(
            "wlr screencopy failed before buffer",
        )));
    }

    let wl_fmt = state
        .wlr
        .shm_format
        .ok_or_else(|| ScreenshotError::UnsupportedFormat(String::from("missing shm format")))?;
    let fmt = pixel_format_from_wl(wl_fmt)
        .ok_or_else(|| ScreenshotError::UnsupportedFormat(format!("{wl_fmt:?}")))?;
    let width = state.wlr.width;
    let height = state.wlr.height;
    let stride = state.wlr.stride;
    let size = (stride as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| ScreenshotError::InvalidBuffer(String::from("size overflow")))?;

    let mapping = create_shm_mapping("copyr-wlr-capture", size)?;
    let (pool, buffer) = create_wl_shm_buffer(
        shm,
        &mapping,
        width as i32,
        height as i32,
        stride as i32,
        wl_fmt,
        qh,
    );

    frame.copy(&buffer);
    conn.flush()
        .map_err(|e| ScreenshotError::WaylandDispatch(e.to_string()))?;

    while !state.wlr.frame_ready && !state.wlr.frame_failed {
        queue
            .blocking_dispatch(state)
            .map_err(|e| ScreenshotError::WaylandDispatch(e.to_string()))?;
    }

    let result = if state.wlr.frame_ready {
        let raw_rgba = convert_shm_to_rgba(
            mapping_as_slice(&mapping),
            width,
            height,
            stride,
            fmt,
            state.wlr.y_invert,
        )?;
        let (final_w, final_h, final_rgba) =
            apply_output_transform(&raw_rgba, width, height, info.transform);
        Ok(CapturedFrame {
            output: info,
            width: final_w,
            height: final_h,
            rgba: final_rgba,
            protocol: CaptureProtocol::WlrScreencopyV1,
        })
    } else {
        Err(ScreenshotError::CaptureFailed(String::from(
            "wlr screencopy failed during copy",
        )))
    };

    frame.destroy();
    buffer.destroy();
    pool.destroy();
    let _ = conn.flush();
    result
}
