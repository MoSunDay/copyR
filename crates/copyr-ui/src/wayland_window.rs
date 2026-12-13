//! Pure Wayland `xdg_wm_base` native window host (zero X11, fractional HiDPI via `wp_viewporter`).

use std::ffi::CString;
use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::ptr::{self, NonNull};
use std::slice;

use thiserror::Error;
use tiny_skia::Pixmap;
use wayland_client::protocol::{wl_buffer, wl_shm, wl_shm_pool};
use wayland_client::{Connection, EventQueue};
use wayland_protocols::xdg::decoration::zv1::client::zxdg_toplevel_decoration_v1;

use crate::canvas::pixmap_rgba_to_wl_argb8888;
use crate::wayland_win_state::{init_win_state, WinState, WindowInputEvent};

/// Errors returned by the pure Wayland UI window host.
#[derive(Debug, Error)]
pub enum UiWindowError {
    #[error("failed to connect to Wayland display: {0}")]
    WaylandConnect(String),
    #[error("missing required Wayland global: {0}")]
    MissingGlobal(String),
    #[error("Wayland dispatch failed: {0}")]
    WaylandDispatch(String),
    #[error("SHM buffer allocation failed: {0}")]
    ShmIo(#[from] io::Error),
    #[error("failed to allocate rendering pixmap ({0}x{1})")]
    PixmapAlloc(u32, u32),
}

/// Control decision returned by a window event handler callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowControl {
    Continue,
    Redraw,
    Close,
}

pub(crate) struct ActiveFrame {
    pub buffer: wl_buffer::WlBuffer,
    pub pool: wl_shm_pool::WlShmPool,
    pub _shm: WindowShm,
}

pub(crate) fn destroy_active_frame(frame: Option<ActiveFrame>) {
    if let Some(old) = frame {
        old.buffer.destroy();
        old.pool.destroy();
    }
}

/// Run a pure Wayland `xdg_toplevel` window with fractional HiDPI scaling (`wp_fractional_scale_v1`
/// + `wp_viewporter`), `xkbcommon` keyboard decoding, `zwp_text_input_v3` IME, and pointer events.
pub fn run_wayland_window<R, H>(
    app_id: &str,
    title: &str,
    init_width: u32,
    init_height: u32,
    mut render_fn: R,
    mut handle_event: H,
) -> Result<(), UiWindowError>
where
    R: FnMut(&mut Pixmap, f32, f32, f32),
    H: FnMut(WindowInputEvent) -> WindowControl,
{
    let conn =
        Connection::connect_to_env().map_err(|e| UiWindowError::WaylandConnect(e.to_string()))?;
    let mut queue: EventQueue<WinState> = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = init_win_state(init_width, init_height);

    conn.display().get_registry(&qh, ());
    queue
        .roundtrip(&mut state)
        .map_err(|e| UiWindowError::WaylandDispatch(e.to_string()))?;
    queue
        .roundtrip(&mut state)
        .map_err(|e| UiWindowError::WaylandDispatch(e.to_string()))?;

    let compositor = state
        .compositor
        .clone()
        .ok_or_else(|| UiWindowError::MissingGlobal(String::from("wl_compositor")))?;
    let shm = state
        .shm
        .clone()
        .ok_or_else(|| UiWindowError::MissingGlobal(String::from("wl_shm")))?;
    let wm_base = state
        .wm_base
        .clone()
        .ok_or_else(|| UiWindowError::MissingGlobal(String::from("xdg_wm_base")))?;

    let surface = compositor.create_surface(&qh, ());
    let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg_surface.get_toplevel(&qh, ());
    toplevel.set_app_id(app_id.to_string());
    toplevel.set_title(title.to_string());
    toplevel.set_min_size(360, 280);

    let decoration = state.decoration_mgr.as_ref().map(|mgr| {
        let dec = mgr.get_toplevel_decoration(&toplevel, &qh, ());
        dec.set_mode(zxdg_toplevel_decoration_v1::Mode::ServerSide);
        dec
    });
    let viewport = state
        .viewporter
        .as_ref()
        .map(|vp| vp.get_viewport(&surface, &qh, ()));
    let frac_scale = state
        .frac_scale_mgr
        .as_ref()
        .map(|fm| fm.get_fractional_scale(&surface, &qh, ()));
    let text_input = state
        .text_input_mgr
        .as_ref()
        .zip(state.seat.as_ref())
        .map(|(mgr, seat)| mgr.get_text_input(seat, &qh, ()));

    surface.commit();
    conn.flush()
        .map_err(|e| UiWindowError::WaylandDispatch(e.to_string()))?;

    let mut active_frame: Option<ActiveFrame> = None;
    let mut running = true;
    while running {
        if state.configured && state.needs_redraw {
            let lw = state.logical_width.max(320);
            let lh = state.logical_height.max(240);
            let scale = state.scale.clamp(1.0, 4.0);
            let pw = ((lw as f32) * scale).round().max(1.0) as u32;
            let ph = ((lh as f32) * scale).round().max(1.0) as u32;

            let mut pixmap = Pixmap::new(pw, ph).ok_or(UiWindowError::PixmapAlloc(pw, ph))?;
            render_fn(&mut pixmap, lw as f32, lh as f32, scale);

            let stride = pw * 4;
            let buf_len = (stride as usize) * (ph as usize);
            let mut shm_map = alloc_window_shm(buf_len)?;
            pixmap_rgba_to_wl_argb8888(&pixmap, shm_as_mut_slice(&mut shm_map));

            let pool = shm.create_pool(shm_map.fd.as_fd(), buf_len as i32, &qh, ());
            let buffer = pool.create_buffer(
                0,
                pw as i32,
                ph as i32,
                stride as i32,
                wl_shm::Format::Argb8888,
                &qh,
                (),
            );
            if let Some(vp) = viewport.as_ref() {
                vp.set_destination(lw as i32, lh as i32);
            }
            surface.attach(Some(&buffer), 0, 0);
            surface.damage_buffer(0, 0, pw as i32, ph as i32);
            surface.commit();
            conn.flush()
                .map_err(|e| UiWindowError::WaylandDispatch(e.to_string()))?;
            let prev = active_frame.replace(ActiveFrame {
                buffer,
                pool,
                _shm: shm_map,
            });
            destroy_active_frame(prev);
            state.needs_redraw = false;
        }

        queue
            .blocking_dispatch(&mut state)
            .map_err(|e| UiWindowError::WaylandDispatch(e.to_string()))?;

        let events = std::mem::take(&mut state.pending_events);
        for ev in events {
            match handle_event(ev) {
                WindowControl::Continue => {}
                WindowControl::Redraw => state.needs_redraw = true,
                WindowControl::Close => {
                    running = false;
                    break;
                }
            }
        }
    }

    destroy_active_frame(active_frame);
    if let Some(ti) = text_input {
        ti.destroy();
    }
    if let Some(fs) = frac_scale {
        fs.destroy();
    }
    if let Some(vp) = viewport {
        vp.destroy();
    }
    if let Some(dec) = decoration {
        dec.destroy();
    }
    toplevel.destroy();
    xdg_surface.destroy();
    surface.destroy();
    let _ = conn.flush();
    Ok(())
}

pub(crate) struct WindowShm {
    pub fd: OwnedFd,
    ptr: NonNull<u8>,
    len: usize,
}

pub(crate) fn shm_as_mut_slice(shm: &mut WindowShm) -> &mut [u8] {
    // SAFETY: `ptr` points to `len` valid mmap'd bytes uniquely owned by `shm`.
    unsafe { slice::from_raw_parts_mut(shm.ptr.as_ptr(), shm.len) }
}

impl Drop for WindowShm {
    fn drop(&mut self) {
        // SAFETY: `ptr` and `len` match the `mmap` allocation in `alloc_window_shm`.
        unsafe {
            libc::munmap(self.ptr.as_ptr().cast(), self.len);
        }
    }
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
