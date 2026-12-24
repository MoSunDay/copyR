//! `ext_image_copy_capture_v1` frame grabber with damage-rect patching and native layout copy.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use copyr_screenshot::{mapping_as_slice, select_best_shm_format, OutputTransform, PixelRect};
use wayland_client::protocol::wl_shm;
use wayland_client::{Connection, EventQueue, Proxy, QueueHandle};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1,
    ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1,
};

use crate::model::VideoError;
use crate::stream_capture::FrameGrab;
use crate::stream_crop::{
    alloc_reusable_shm, copy_shm_region_to_rgba_checked, destroy_reusable_shm, poll_wayland_once,
    ReusableShmBuffer,
};
use crate::stream_damage::{
    copy_shm_region_damage_checked, copy_shm_region_layout_checked, RawPixelLayout,
};
use crate::stream_dispatch::{ExtFrameFailure, StreamState};

#[allow(clippy::too_many_arguments)]
pub(crate) fn grab_ext_frame(
    conn: &Connection,
    queue: &mut EventQueue<StreamState>,
    state: &mut StreamState,
    shm: &wl_shm::WlShm,
    session: &ExtImageCopyCaptureSessionV1,
    pending_frame: &mut Option<ExtImageCopyCaptureFrameV1>,
    shm_buf: &mut ReusableShmBuffer,
    shm_initialized: &mut bool,
    constraints_rev: &mut u64,
    qh: &QueueHandle<StreamState>,
    region: PixelRect,
    stop_flag: &AtomicBool,
    timeout: Duration,
    layout: RawPixelLayout,
    dst_buf: &mut Vec<u8>,
) -> Result<FrameGrab, VideoError> {
    if state.ext.stopped {
        return Err(VideoError::Wayland(String::from(
            "ext capture session stopped",
        )));
    }
    if state.ext.constraints_revision != *constraints_rev {
        if let Some(fmt) = select_best_shm_format(&state.ext.shm_formats) {
            if let Some(old) = pending_frame.take() {
                state.ext.active_frame_id = None;
                old.destroy();
            }
            let stride = state.ext.width.saturating_mul(4);
            let next_buf =
                alloc_reusable_shm(shm, state.ext.width, state.ext.height, stride, fmt, qh)?;
            destroy_reusable_shm(std::mem::replace(shm_buf, next_buf));
            *shm_initialized = false;
            *constraints_rev = state.ext.constraints_revision;
        }
    }
    if pending_frame.is_none() {
        state.ext.frame_ready = false;
        state.ext.frame_failed = None;
        state.ext.damage_rects.clear();
        let frame = session.create_frame(qh, ());
        state.ext.active_frame_id = Some(frame.id());
        frame.attach_buffer(&shm_buf.buffer);
        if !*shm_initialized {
            frame.damage_buffer(0, 0, shm_buf.width as i32, shm_buf.height as i32);
        }
        frame.capture();
        conn.flush()
            .map_err(|e| VideoError::Wayland(e.to_string()))?;
        *pending_frame = Some(frame);
    }

    let deadline = Instant::now() + timeout;
    loop {
        let _ = queue.dispatch_pending(state);
        if state.ext.frame_ready {
            state.ext.active_frame_id = None;
            if let Some(f) = pending_frame.take() {
                f.destroy();
            }
            let had_prev = !dst_buf.is_empty();
            let raw = mapping_as_slice(&shm_buf.mapping);
            let changed = if state.ext.frame_transform != OutputTransform::Normal {
                copy_shm_region_to_rgba_checked(
                    raw,
                    shm_buf.width,
                    shm_buf.height,
                    shm_buf.stride,
                    shm_buf.format,
                    false,
                    state.ext.frame_transform,
                    region,
                    dst_buf,
                )?
            } else if *shm_initialized && had_prev && !state.ext.damage_rects.is_empty() {
                copy_shm_region_damage_checked(
                    raw,
                    shm_buf.width,
                    shm_buf.height,
                    shm_buf.stride,
                    shm_buf.format,
                    region,
                    &state.ext.damage_rects,
                    layout,
                    dst_buf,
                )?
            } else {
                copy_shm_region_layout_checked(
                    raw,
                    shm_buf.width,
                    shm_buf.height,
                    shm_buf.stride,
                    shm_buf.format,
                    region,
                    layout,
                    dst_buf,
                )?
            };
            *shm_initialized = true;
            return Ok(if had_prev && !changed {
                FrameGrab::Unchanged
            } else {
                FrameGrab::Captured
            });
        }
        if let Some(reason) = state.ext.frame_failed.take() {
            state.ext.active_frame_id = None;
            if let Some(f) = pending_frame.take() {
                f.destroy();
                let _ = conn.flush();
            }
            match reason {
                ExtFrameFailure::BufferConstraints => {
                    if state.ext.constraints_revision != *constraints_rev {
                        if let Some(fmt) = select_best_shm_format(&state.ext.shm_formats) {
                            let stride = state.ext.width.saturating_mul(4);
                            let next_buf = alloc_reusable_shm(
                                shm,
                                state.ext.width,
                                state.ext.height,
                                stride,
                                fmt,
                                qh,
                            )?;
                            destroy_reusable_shm(std::mem::replace(shm_buf, next_buf));
                            *shm_initialized = false;
                            *constraints_rev = state.ext.constraints_revision;
                        }
                    }
                    return Ok(FrameGrab::Unchanged);
                }
                ExtFrameFailure::Other(msg) => {
                    return Err(VideoError::Wayland(format!("ext frame failed: {msg}")));
                }
            }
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
