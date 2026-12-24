//! Reusable 2-slot Wayland `wl_shm` double-buffer ring & persistent `Pixmap` for zero-churn UI redraws.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::ptr::{self, NonNull};
use std::slice;

use tiny_skia::{Color, Pixmap};
use wayland_client::protocol::{wl_buffer, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::QueueHandle;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;

use crate::canvas::pixmap_rgba_to_wl_argb8888;
use crate::canvas_fast::{merge_damage_rects, pixmap_rgba_to_wl_argb8888_rect, PhysRect};
use crate::wayland_win_state::WinState;
use crate::wayland_window::UiWindowError;

/// Mapped Linux `memfd_create` backing store owned by one SHM slot.
pub(crate) struct WindowShm {
    pub fd: OwnedFd,
    ptr: NonNull<u8>,
    len: usize,
}

impl Drop for WindowShm {
    fn drop(&mut self) {
        // SAFETY: `ptr` and `len` match the `mmap` allocation in `alloc_window_shm`.
        unsafe {
            libc::munmap(self.ptr.as_ptr().cast(), self.len);
        }
    }
}

pub(crate) fn shm_as_mut_slice(shm: &mut WindowShm) -> &mut [u8] {
    // SAFETY: `ptr` points to `len` valid mmap'd bytes uniquely owned by `shm`.
    unsafe { slice::from_raw_parts_mut(shm.ptr.as_ptr(), shm.len) }
}

pub(crate) struct ShmSlot {
    pub buffer: wl_buffer::WlBuffer,
    pub pool: wl_shm_pool::WlShmPool,
    pub shm: WindowShm,
}

/// Persistent double-buffered SHM ring + reusable `Pixmap` (reallocates strictly on resize).
#[derive(Default)]
pub(crate) struct ShmRing {
    width: u32,
    height: u32,
    pixmap: Option<Pixmap>,
    slots: [Option<ShmSlot>; 2],
    prev_dirty: Vec<PhysRect>,
    last_slot: Option<usize>,
}

/// Destroy all Wayland proxies and SHM mappings owned by `ring`.
pub(crate) fn destroy_shm_ring(ring: &mut ShmRing) {
    for slot in &mut ring.slots {
        if let Some(s) = slot.take() {
            s.buffer.destroy();
            s.pool.destroy();
        }
    }
    ring.pixmap = None;
    ring.width = 0;
    ring.height = 0;
    ring.prev_dirty.clear();
    ring.last_slot = None;
}

/// Render into the reusable `Pixmap` and commit into an idle double-buffered `wl_buffer` (full frame).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_and_commit_frame<R>(
    ring: &mut ShmRing,
    shm: &wl_shm::WlShm,
    surface: &wl_surface::WlSurface,
    viewport: Option<&WpViewport>,
    qh: &QueueHandle<WinState>,
    state: &mut WinState,
    lw: u32,
    lh: u32,
    scale: f32,
    render_fn: &mut R,
) -> Result<bool, UiWindowError>
where
    R: FnMut(&mut Pixmap, f32, f32, f32),
{
    render_and_commit_frame_dirty(
        ring,
        shm,
        surface,
        viewport,
        qh,
        state,
        lw,
        lh,
        scale,
        &mut |pm, w, h, s| {
            pm.fill(Color::TRANSPARENT);
            render_fn(pm, w, h, s);
            Vec::new()
        },
    )
}

/// Render into the reusable `Pixmap` and commit with buffer-age=2 partial ARGB swizzle & `damage_buffer`.
/// Empty `Vec<PhysRect>` returned by `render_fn` triggers a full-surface swizzle and damage.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_and_commit_frame_dirty<R>(
    ring: &mut ShmRing,
    shm: &wl_shm::WlShm,
    surface: &wl_surface::WlSurface,
    viewport: Option<&WpViewport>,
    qh: &QueueHandle<WinState>,
    state: &mut WinState,
    lw: u32,
    lh: u32,
    scale: f32,
    render_fn: &mut R,
) -> Result<bool, UiWindowError>
where
    R: FnMut(&mut Pixmap, f32, f32, f32) -> Vec<PhysRect>,
{
    // Bug #8: without wp_viewporter, wl_surface requires buffer dimensions divisible by integer buffer_scale.
    let eff_scale = if viewport.is_some() {
        scale
    } else {
        scale.round().max(1.0)
    };
    let pw = ((lw as f32) * eff_scale).round().max(1.0) as u32;
    let ph = ((lh as f32) * eff_scale).round().max(1.0) as u32;

    if ring.width != pw || ring.height != ph || ring.pixmap.is_none() {
        destroy_shm_ring(ring);
        ring.pixmap = Some(Pixmap::new(pw, ph).ok_or(UiWindowError::PixmapAlloc(pw, ph))?);
        ring.width = pw;
        ring.height = ph;
        // Bug #6: bump ring generation so stale wl_buffer::Release from old buffers is ignored.
        state.ring_generation = state.ring_generation.wrapping_add(1);
        state.slot_busy = [false, false];
    }

    let slot_idx = if !state.slot_busy[0] {
        0
    } else if !state.slot_busy[1] {
        1
    } else {
        return Ok(false);
    };

    let mut fresh_slot = false;
    if ring.slots[slot_idx].is_none() {
        fresh_slot = true;
        let stride = pw * 4;
        let buf_len = (stride as usize) * (ph as usize);
        let shm_map = alloc_window_shm(buf_len)?;
        let pool = shm.create_pool(shm_map.fd.as_fd(), buf_len as i32, qh, ());
        let buffer = pool.create_buffer(
            0,
            pw as i32,
            ph as i32,
            stride as i32,
            wl_shm::Format::Argb8888,
            qh,
            (state.ring_generation, slot_idx),
        );
        ring.slots[slot_idx] = Some(ShmSlot {
            buffer,
            pool,
            shm: shm_map,
        });
    }

    let pixmap = ring.pixmap.as_mut().expect("pixmap initialized above");
    let dirty_rects = render_fn(pixmap, lw as f32, lh as f32, eff_scale);

    let slot = ring.slots[slot_idx]
        .as_mut()
        .expect("shm slot initialized above");
    let out_argb = shm_as_mut_slice(&mut slot.shm);
    let flipped = ring.last_slot.is_some_and(|prev| prev != slot_idx);
    let full_swizzle = dirty_rects.is_empty() || fresh_slot || ring.last_slot.is_none();

    if full_swizzle {
        pixmap_rgba_to_wl_argb8888(pixmap, out_argb);
    } else {
        let prev_ref: &[PhysRect] = if flipped { &ring.prev_dirty } else { &[] };
        for r in merge_damage_rects(&dirty_rects, prev_ref, pw, ph) {
            pixmap_rgba_to_wl_argb8888_rect(pixmap, out_argb, r);
        }
    }

    if let Some(vp) = viewport {
        vp.set_destination(lw as i32, lh as i32);
    } else {
        surface.set_buffer_scale(eff_scale as i32);
    }
    surface.attach(Some(&slot.buffer), 0, 0);
    if dirty_rects.is_empty() || fresh_slot || ring.last_slot.is_none() {
        surface.damage_buffer(0, 0, pw as i32, ph as i32);
        ring.prev_dirty.clear();
    } else {
        for r in &dirty_rects {
            surface.damage_buffer(r.x as i32, r.y as i32, r.w as i32, r.h as i32);
        }
        ring.prev_dirty = dirty_rects;
    }
    surface.commit();
    ring.last_slot = Some(slot_idx);
    state.slot_busy[slot_idx] = true;
    Ok(true)
}

pub(crate) fn alloc_window_shm(len: usize) -> Result<WindowShm, UiWindowError> {
    let name = CString::new("copyr-ui-shm").expect("static");
    // SAFETY: valid NUL-terminated C string passed to Linux `memfd_create`.
    let raw_fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    if raw_fd < 0 {
        return Err(UiWindowError::ShmIo(io::Error::last_os_error()));
    }
    // SAFETY: `memfd_create` returned a freshly allocated owned fd.
    let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
    // SAFETY: valid owned fd resized to `len`.
    if unsafe { libc::ftruncate(fd.as_raw_fd(), len as libc::off_t) } != 0 {
        return Err(UiWindowError::ShmIo(io::Error::last_os_error()));
    }
    // SAFETY: mapping `len` bytes of the freshly resized memfd.
    let mapped = unsafe {
        libc::mmap(
            ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd.as_raw_fd(),
            0,
        )
    };
    if mapped == libc::MAP_FAILED {
        return Err(UiWindowError::ShmIo(io::Error::last_os_error()));
    }
    let ptr = NonNull::new(mapped.cast::<u8>())
        .ok_or_else(|| UiWindowError::ShmIo(io::Error::other("mmap returned null")))?;
    Ok(WindowShm { fd, ptr, len })
}

/// Thread-safe handle allowing external IPC/tray callers to close or wake-redraw an active Wayland window.
#[derive(Clone)]
pub struct WindowCloseHandle {
    pub(crate) closed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(crate) redraw: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(crate) wake_tx: std::sync::Arc<OwnedFd>,
}

/// Receiver side paired with [`WindowCloseHandle`] and polled inside the Wayland event loop.
pub struct WindowCloseReceiver {
    pub(crate) closed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(crate) redraw: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(crate) wake_rx: OwnedFd,
}

/// Create a non-blocking wakeable close/redraw-signal pair for an active Wayland window.
pub fn create_window_close_pair() -> io::Result<(WindowCloseHandle, WindowCloseReceiver)> {
    let mut fds = [0i32; 2];
    // SAFETY: valid 2-int buffer passed to Linux `pipe2`.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `pipe2` returned fresh owned read/write file descriptors.
    let wake_rx = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let wake_tx = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    let closed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let redraw = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    Ok((
        WindowCloseHandle {
            closed: std::sync::Arc::clone(&closed),
            redraw: std::sync::Arc::clone(&redraw),
            wake_tx: std::sync::Arc::new(wake_tx),
        },
        WindowCloseReceiver {
            closed,
            redraw,
            wake_rx,
        },
    ))
}

/// Signal the target Wayland window to close immediately and wake its `poll()` loop.
pub fn request_window_close(handle: &WindowCloseHandle) {
    handle
        .closed
        .store(true, std::sync::atomic::Ordering::Release);
    let byte = [1u8; 1];
    // SAFETY: writing 1 byte to a valid non-blocking pipe fd.
    let _ = unsafe { libc::write(handle.wake_tx.as_raw_fd(), byte.as_ptr().cast(), 1) };
}

/// Return true if a background redraw wake-up is currently pending on `rx`.
pub fn window_redraw_pending(rx: &WindowCloseReceiver) -> bool {
    rx.redraw.load(std::sync::atomic::Ordering::Acquire)
}
/// Signal the target Wayland window to redraw (e.g. after background history/config updates).
pub fn request_window_redraw(handle: &WindowCloseHandle) {
    handle
        .redraw
        .store(true, std::sync::atomic::Ordering::Release);
    let byte = [2u8; 1];
    // SAFETY: writing 1 byte to a valid non-blocking pipe fd.
    let _ = unsafe { libc::write(handle.wake_tx.as_raw_fd(), byte.as_ptr().cast(), 1) };
}
