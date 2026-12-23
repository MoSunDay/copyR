//! Persistent pure-Wayland continuous frame grabber (`ext_image_copy_capture_v1` / `wlr`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use copyr_screenshot::{
    mapping_as_slice, select_best_shm_format, CaptureProtocol, OutputInfo, PixelRect,
};
use wayland_client::protocol::{wl_output, wl_shm};
use wayland_client::{Connection, EventQueue};
use wayland_protocols::ext::image_capture_source::v1::client::ext_image_capture_source_v1::ExtImageCaptureSourceV1;
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1, ext_image_copy_capture_manager_v1,
    ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1,
};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1;

use crate::model::VideoError;
use crate::stream_crop::{
    alloc_reusable_shm, copy_shm_region_to_rgba, destroy_reusable_shm, grab_wlr_frame,
    poll_wayland_once, ReusableShmBuffer,
};
use crate::stream_dispatch::{finalize_stream_output, RawStreamOutput, StreamState};

/// Outcome of a single non-blocking poll-bounded frame grab attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameGrab {
    Captured,
    Unchanged,
    Stopped,
}

enum CaptureBackend {
    Ext {
        source: ExtImageCaptureSourceV1,
        session: ExtImageCopyCaptureSessionV1,
        pending_frame: Option<ExtImageCopyCaptureFrameV1>,
        shm_buf: ReusableShmBuffer,
        constraints_rev: u64,
    },
    Wlr {
        mgr: ZwlrScreencopyManagerV1,
        output: wl_output::WlOutput,
        include_cursor: bool,
        shm_buf: Option<ReusableShmBuffer>,
    },
}

/// Persistent pure-Wayland continuous frame stream (drive via `capture_next_region_frame`).
pub struct WaylandFrameStream {
    conn: Connection,
    queue: EventQueue<StreamState>,
    state: StreamState,
    shm: wl_shm::WlShm,
    pub output_info: OutputInfo,
    pub protocol: CaptureProtocol,
    backend: CaptureBackend,
}

/// Open a persistent pure-Wayland frame capture stream (prefers `ext_image_copy_capture_v1`).
pub fn open_frame_stream(
    output_name: Option<&str>,
    include_cursor: bool,
) -> Result<WaylandFrameStream, VideoError> {
    let conn = Connection::connect_to_env().map_err(|e| VideoError::Wayland(e.to_string()))?;
    let mut queue: EventQueue<StreamState> = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = StreamState::default();

    conn.display().get_registry(&qh, ());
    queue
        .roundtrip(&mut state)
        .map_err(|e| VideoError::Wayland(e.to_string()))?;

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
        .map_err(|e| VideoError::Wayland(e.to_string()))?;
    for xo in xdg_outputs {
        xo.destroy();
    }
    let _ = conn.flush();

    let shm = state
        .shm
        .clone()
        .ok_or_else(|| VideoError::Wayland(String::from("missing wl_shm")))?;
    let target = pick_stream_output(&state, output_name)?.clone();
    let output_info = finalize_stream_output(&target);

    if let (Some(cap_mgr), Some(src_mgr)) =
        (state.ext_capture_mgr.clone(), state.ext_source_mgr.clone())
    {
        let source = src_mgr.create_source(&target.proxy, &qh, ());
        let opts = if include_cursor {
            ext_image_copy_capture_manager_v1::Options::PaintCursors
        } else {
            ext_image_copy_capture_manager_v1::Options::empty()
        };
        let session = cap_mgr.create_session(&source, opts, &qh, ());
        while !state.ext.constraints_done && !state.ext.stopped {
            queue
                .blocking_dispatch(&mut state)
                .map_err(|e| VideoError::Wayland(e.to_string()))?;
        }
        if !state.ext.stopped {
            if let Some(fmt) = select_best_shm_format(&state.ext.shm_formats) {
                let stride = state.ext.width.saturating_mul(4);
                let shm_buf =
                    alloc_reusable_shm(&shm, state.ext.width, state.ext.height, stride, fmt, &qh)?;
                let rev = state.ext.constraints_revision;
                return Ok(WaylandFrameStream {
                    conn,
                    queue,
                    state,
                    shm,
                    output_info,
                    protocol: CaptureProtocol::ExtImageCopyCaptureV1,
                    backend: CaptureBackend::Ext {
                        source,
                        session,
                        pending_frame: None,
                        shm_buf,
                        constraints_rev: rev,
                    },
                });
            }
        }
        session.destroy();
        source.destroy();
    }

    if let Some(mgr) = state.wlr_screencopy_mgr.clone() {
        return Ok(WaylandFrameStream {
            conn,
            queue,
            state,
            shm,
            output_info,
            protocol: CaptureProtocol::WlrScreencopyV1,
            backend: CaptureBackend::Wlr {
                mgr,
                output: target.proxy,
                include_cursor,
                shm_buf: None,
            },
        });
    }

    Err(VideoError::Wayland(String::from(
        "compositor missing ext_image_copy_capture_manager_v1 and zwlr_screencopy_manager_v1",
    )))
}

/// Capture one cropped `RGBA8` frame into `dst_rgba`, bounding wait by `timeout` and `stop_flag`.
pub fn capture_next_region_frame(
    stream: &mut WaylandFrameStream,
    region: PixelRect,
    stop_flag: &AtomicBool,
    timeout: Duration,
    dst_rgba: &mut Vec<u8>,
) -> Result<FrameGrab, VideoError> {
    if stop_flag.load(Ordering::Acquire) {
        return Ok(FrameGrab::Stopped);
    }
    let qh = stream.queue.handle();
    match &mut stream.backend {
        CaptureBackend::Ext {
            session,
            pending_frame,
            shm_buf,
            constraints_rev,
            ..
        } => grab_ext_frame(
            &stream.conn,
            &mut stream.queue,
            &mut stream.state,
            &stream.shm,
            session,
            pending_frame,
            shm_buf,
            constraints_rev,
            &qh,
            region,
            stop_flag,
            timeout,
            dst_rgba,
        ),
        CaptureBackend::Wlr {
            mgr,
            output,
            include_cursor,
            shm_buf,
        } => grab_wlr_frame(
            &stream.conn,
            &mut stream.queue,
            &mut stream.state,
            &stream.shm,
            stream.output_info.transform,
            mgr,
            output,
            *include_cursor,
            shm_buf,
            &qh,
            region,
            stop_flag,
            timeout,
            dst_rgba,
        ),
    }
}

/// Destroy all Wayland proxies, shm pools, and memfds held by `stream` cleanly.
pub fn close_frame_stream(stream: WaylandFrameStream) {
    match stream.backend {
        CaptureBackend::Ext {
            source,
            session,
            pending_frame,
            shm_buf,
            ..
        } => {
            if let Some(f) = pending_frame {
                f.destroy();
            }
            destroy_reusable_shm(shm_buf);
            session.destroy();
            source.destroy();
        }
        CaptureBackend::Wlr { shm_buf, .. } => {
            if let Some(b) = shm_buf {
                destroy_reusable_shm(b);
            }
        }
    }
    let _ = stream.conn.flush();
}

#[allow(clippy::too_many_arguments)]
fn grab_ext_frame(
    conn: &Connection,
    queue: &mut EventQueue<StreamState>,
    state: &mut StreamState,
    shm: &wl_shm::WlShm,
    session: &ExtImageCopyCaptureSessionV1,
    pending_frame: &mut Option<ExtImageCopyCaptureFrameV1>,
    shm_buf: &mut ReusableShmBuffer,
    constraints_rev: &mut u64,
    qh: &wayland_client::QueueHandle<StreamState>,
    region: PixelRect,
    stop_flag: &AtomicBool,
    timeout: Duration,
    dst_rgba: &mut Vec<u8>,
) -> Result<FrameGrab, VideoError> {
    if state.ext.stopped {
        return Err(VideoError::Wayland(String::from(
            "ext capture session stopped",
        )));
    }
    if state.ext.constraints_revision != *constraints_rev {
        if let Some(fmt) = select_best_shm_format(&state.ext.shm_formats) {
            if let Some(old) = pending_frame.take() {
                old.destroy();
            }
            let stride = state.ext.width.saturating_mul(4);
            let next_buf =
                alloc_reusable_shm(shm, state.ext.width, state.ext.height, stride, fmt, qh)?;
            destroy_reusable_shm(std::mem::replace(shm_buf, next_buf));
            *constraints_rev = state.ext.constraints_revision;
        }
    }
    if pending_frame.is_none() {
        state.ext.frame_ready = false;
        state.ext.frame_failed = None;
        let frame = session.create_frame(qh, ());
        frame.attach_buffer(&shm_buf.buffer);
        frame.damage_buffer(0, 0, shm_buf.width as i32, shm_buf.height as i32);
        frame.capture();
        conn.flush()
            .map_err(|e| VideoError::Wayland(e.to_string()))?;
        *pending_frame = Some(frame);
    }

    let deadline = Instant::now() + timeout;
    loop {
        let _ = queue.dispatch_pending(state);
        if state.ext.frame_ready {
            if let Some(f) = pending_frame.take() {
                f.destroy();
            }
            copy_shm_region_to_rgba(
                mapping_as_slice(&shm_buf.mapping),
                shm_buf.width,
                shm_buf.height,
                shm_buf.stride,
                shm_buf.format,
                false,
                state.ext.frame_transform,
                region,
                dst_rgba,
            )?;
            return Ok(FrameGrab::Captured);
        }
        if let Some(reason) = state.ext.frame_failed.take() {
            if let Some(f) = pending_frame.take() {
                f.destroy();
            }
            return Err(VideoError::Wayland(format!("ext frame failed: {reason}")));
        }
        if state.ext.stopped || stop_flag.load(Ordering::Acquire) {
            if let Some(f) = pending_frame.take() {
                f.destroy();
            }
            return Ok(FrameGrab::Stopped);
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(FrameGrab::Unchanged);
        }
        poll_wayland_once(
            conn,
            queue,
            state,
            (deadline - now).min(Duration::from_millis(15)),
        )?;
    }
}

fn pick_stream_output<'a>(
    state: &'a StreamState,
    output_name: Option<&str>,
) -> Result<&'a RawStreamOutput, VideoError> {
    if let Some(wanted) = output_name {
        return state
            .output_order
            .iter()
            .filter_map(|id| state.outputs.get(id))
            .find(|o| o.name == wanted)
            .ok_or_else(|| VideoError::Wayland(format!("output not found: {wanted}")));
    }
    state
        .output_order
        .first()
        .and_then(|id| state.outputs.get(id))
        .ok_or_else(|| VideoError::Wayland(String::from("no Wayland outputs available")))
}
