//! Single-pass `wl_shm` region crop/swizzle, reusable shm pool helper, and Wayland fd poller.

use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use copyr_screenshot::{
    apply_output_transform, convert_shm_to_rgba, create_shm_mapping, create_wl_shm_buffer,
    mapping_as_slice, pixel_format_from_wl, pixel_format_to_wl, OutputTransform, PixelFormat,
    PixelRect, ShmMapping,
};
use wayland_client::protocol::{wl_buffer, wl_output, wl_shm, wl_shm_pool};
use wayland_client::{Connection, EventQueue, QueueHandle};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1;

use crate::model::VideoError;
use crate::stream_capture::FrameGrab;
use crate::stream_dispatch::StreamState;

/// Reusable `wl_shm` capture buffer kept alive across frames (zero per-frame memfd churn).
pub(crate) struct ReusableShmBuffer {
    pub mapping: ShmMapping,
    pub pool: wl_shm_pool::WlShmPool,
    pub buffer: wl_buffer::WlBuffer,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: PixelFormat,
}

/// Single-pass direct region crop + pixel swizzle from a `wl_shm` buffer into tightly packed `RGBA8`.
#[allow(clippy::too_many_arguments)]
pub fn copy_shm_region_to_rgba(
    raw: &[u8],
    full_w: u32,
    full_h: u32,
    stride: u32,
    format: PixelFormat,
    y_invert: bool,
    transform: OutputTransform,
    region: PixelRect,
    dst_rgba: &mut Vec<u8>,
) -> Result<(), VideoError> {
    if region.width == 0 || region.height == 0 {
        return Err(VideoError::InvalidGeometry(String::from("empty region")));
    }
    if transform != OutputTransform::Normal {
        let full = convert_shm_to_rgba(raw, full_w, full_h, stride, format, y_invert)?;
        let (tw, th, rotated) = apply_output_transform(&full, full_w, full_h, transform);
        return copy_rgba_subrect(&rotated, tw, th, region, dst_rgba);
    }

    let fw = full_w as usize;
    let fh = full_h as usize;
    let s = stride as usize;
    if fw == 0 || fh == 0 || s < fw.saturating_mul(4) || raw.len() < s.saturating_mul(fh) {
        return Err(VideoError::InvalidGeometry(format!(
            "invalid shm buffer {full_w}x{full_h} stride={stride} len={}",
            raw.len()
        )));
    }
    if region.x.saturating_add(region.width) > full_w
        || region.y.saturating_add(region.height) > full_h
    {
        return Err(VideoError::InvalidGeometry(format!(
            "region {:?} exceeds frame {full_w}x{full_h}",
            region
        )));
    }

    let rx = region.x as usize;
    let ry = region.y as usize;
    let rw = region.width as usize;
    let rh = region.height as usize;
    dst_rgba.resize(rw * rh * 4, 0);

    for row in 0..rh {
        let src_y = if y_invert {
            fh - 1 - (ry + row)
        } else {
            ry + row
        };
        let src_off = src_y * s + rx * 4;
        let src_slice = &raw[src_off..src_off + rw * 4];
        let dst_slice = &mut dst_rgba[row * rw * 4..(row + 1) * rw * 4];
        for (src_px, dst_px) in src_slice
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst_slice.as_chunks_mut::<4>().0)
        {
            *dst_px = swizzle_px(*src_px, format);
        }
    }
    Ok(())
}

pub(crate) fn alloc_reusable_shm(
    shm: &wl_shm::WlShm,
    width: u32,
    height: u32,
    stride: u32,
    format: PixelFormat,
    qh: &QueueHandle<StreamState>,
) -> Result<ReusableShmBuffer, VideoError> {
    let size = (stride as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| VideoError::InvalidGeometry(String::from("shm size overflow")))?;
    let mapping = create_shm_mapping("copyr-vid-cap", size)?;
    let (pool, buffer) = create_wl_shm_buffer(
        shm,
        &mapping,
        width as i32,
        height as i32,
        stride as i32,
        pixel_format_to_wl(format),
        qh,
    );
    Ok(ReusableShmBuffer {
        mapping,
        pool,
        buffer,
        width,
        height,
        stride,
        format,
    })
}

pub(crate) fn destroy_reusable_shm(buf: ReusableShmBuffer) {
    buf.buffer.destroy();
    buf.pool.destroy();
}

pub(crate) fn poll_wayland_once(
    conn: &Connection,
    queue: &mut EventQueue<StreamState>,
    state: &mut StreamState,
    slice: Duration,
) -> Result<(), VideoError> {
    let _ = conn.flush();
    let Some(guard) = queue.prepare_read() else {
        queue
            .dispatch_pending(state)
            .map_err(|e| VideoError::Wayland(e.to_string()))?;
        return Ok(());
    };
    let mut pfd = libc::pollfd {
        fd: guard.connection_fd().as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let timeout_ms = (slice.as_millis() as i32).clamp(1, 50);
    // SAFETY: valid single stack pollfd pointing to active Wayland socket.
    let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
    if rc > 0 && (pfd.revents & libc::POLLIN) != 0 {
        let _ = guard.read();
    } else {
        drop(guard);
    }
    queue
        .dispatch_pending(state)
        .map_err(|e| VideoError::Wayland(e.to_string()))?;
    Ok(())
}

fn copy_rgba_subrect(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    region: PixelRect,
    dst: &mut Vec<u8>,
) -> Result<(), VideoError> {
    if region.x.saturating_add(region.width) > src_w
        || region.y.saturating_add(region.height) > src_h
    {
        return Err(VideoError::InvalidGeometry(String::from(
            "rotated region out of bounds",
        )));
    }
    let sw = src_w as usize;
    let rw = region.width as usize;
    let rh = region.height as usize;
    dst.resize(rw * rh * 4, 0);
    for row in 0..rh {
        let src_off = ((region.y as usize + row) * sw + region.x as usize) * 4;
        let dst_off = row * rw * 4;
        dst[dst_off..dst_off + rw * 4].copy_from_slice(&src[src_off..src_off + rw * 4]);
    }
    Ok(())
}

#[inline]
fn swizzle_px(px: [u8; 4], format: PixelFormat) -> [u8; 4] {
    match format {
        PixelFormat::Argb8888 => [px[2], px[1], px[0], px[3]],
        PixelFormat::Xrgb8888 => [px[2], px[1], px[0], 255],
        PixelFormat::Abgr8888 => [px[0], px[1], px[2], px[3]],
        PixelFormat::Xbgr8888 => [px[0], px[1], px[2], 255],
        PixelFormat::Bgra8888 => [px[1], px[2], px[3], px[0]],
        PixelFormat::Bgrx8888 => [px[1], px[2], px[3], 255],
        PixelFormat::Rgba8888 => [px[3], px[2], px[1], px[0]],
        PixelFormat::Rgbx8888 => [px[3], px[2], px[1], 255],
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn grab_wlr_frame(
    conn: &Connection,
    queue: &mut EventQueue<StreamState>,
    state: &mut StreamState,
    shm: &wl_shm::WlShm,
    transform: OutputTransform,
    mgr: &ZwlrScreencopyManagerV1,
    output: &wl_output::WlOutput,
    include_cursor: bool,
    shm_buf: &mut Option<ReusableShmBuffer>,
    qh: &QueueHandle<StreamState>,
    region: PixelRect,
    stop_flag: &AtomicBool,
    timeout: Duration,
    dst_rgba: &mut Vec<u8>,
) -> Result<FrameGrab, VideoError> {
    state.wlr = Default::default();
    let frame = mgr.capture_output(i32::from(include_cursor), output, qh, ());
    conn.flush()
        .map_err(|e| VideoError::Wayland(e.to_string()))?;

    let deadline = Instant::now() + timeout.max(Duration::from_millis(250));
    while !state.wlr.buffer_ready && !state.wlr.frame_failed {
        if stop_flag.load(Ordering::Acquire) {
            frame.destroy();
            return Ok(FrameGrab::Stopped);
        }
        if Instant::now() >= deadline {
            frame.destroy();
            return Ok(FrameGrab::Unchanged);
        }
        poll_wayland_once(conn, queue, state, Duration::from_millis(15))?;
    }
    if state.wlr.frame_failed {
        frame.destroy();
        return Err(VideoError::Wayland(String::from("wlr screencopy failed")));
    }
    let wl_fmt = state
        .wlr
        .shm_format
        .ok_or_else(|| VideoError::Wayland(String::from("missing wlr shm format")))?;
    let fmt = pixel_format_from_wl(wl_fmt)
        .ok_or_else(|| VideoError::Wayland(format!("unsupported format {wl_fmt:?}")))?;
    let (w, h, stride) = (state.wlr.width, state.wlr.height, state.wlr.stride);
    if shm_buf
        .as_ref()
        .is_none_or(|b| b.width != w || b.height != h || b.stride != stride || b.format != fmt)
    {
        if let Some(old) = shm_buf.take() {
            destroy_reusable_shm(old);
        }
        *shm_buf = Some(alloc_reusable_shm(shm, w, h, stride, fmt, qh)?);
    }
    let active = shm_buf.as_ref().expect("allocated above");
    frame.copy(&active.buffer);
    conn.flush()
        .map_err(|e| VideoError::Wayland(e.to_string()))?;

    while !state.wlr.frame_ready && !state.wlr.frame_failed {
        if stop_flag.load(Ordering::Acquire) {
            frame.destroy();
            return Ok(FrameGrab::Stopped);
        }
        if Instant::now() >= deadline {
            frame.destroy();
            return Ok(FrameGrab::Unchanged);
        }
        poll_wayland_once(conn, queue, state, Duration::from_millis(15))?;
    }
    frame.destroy();
    if !state.wlr.frame_ready {
        return Err(VideoError::Wayland(String::from("wlr copy failed")));
    }
    copy_shm_region_to_rgba(
        mapping_as_slice(&active.mapping),
        active.width,
        active.height,
        active.stride,
        active.format,
        state.wlr.y_invert,
        transform,
        region,
        dst_rgba,
    )?;
    Ok(FrameGrab::Captured)
}
