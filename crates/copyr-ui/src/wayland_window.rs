//! Pure Wayland `xdg_wm_base` native window host (zero X11, fractional HiDPI via `wp_viewporter`).

use std::io;
use std::os::fd::AsRawFd;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use thiserror::Error;
use tiny_skia::Pixmap;
use wayland_client::{Connection, EventQueue};
use wayland_protocols::xdg::decoration::zv1::client::zxdg_toplevel_decoration_v1;

use crate::canvas_fast::PhysRect;
pub use crate::wayland_shm_pool::{
    create_window_close_pair, request_window_close, request_window_redraw, window_redraw_pending,
    WindowCloseHandle, WindowCloseReceiver,
};
use crate::wayland_shm_pool::{destroy_shm_ring, render_and_commit_frame_dirty, ShmRing};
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

/// Run a pure Wayland `xdg_toplevel` window with fractional HiDPI scaling (`wp_fractional_scale_v1`
/// + `wp_viewporter`), `xkbcommon` keyboard decoding, `zwp_text_input_v3` IME, and pointer events.
pub fn run_wayland_window<R, H>(
    app_id: &str,
    title: &str,
    init_width: u32,
    init_height: u32,
    render_fn: R,
    handle_event: H,
) -> Result<(), UiWindowError>
where
    R: FnMut(&mut Pixmap, f32, f32, f32),
    H: FnMut(WindowInputEvent) -> WindowControl,
{
    run_wayland_window_controllable(
        app_id,
        title,
        init_width,
        init_height,
        None,
        render_fn,
        handle_event,
    )
}

/// Run a pure Wayland `xdg_toplevel` window that also responds immediately to [`WindowCloseReceiver`].
pub fn run_wayland_window_controllable<R, H>(
    app_id: &str,
    title: &str,
    init_width: u32,
    init_height: u32,
    close_rx: Option<WindowCloseReceiver>,
    render_fn: R,
    handle_event: H,
) -> Result<(), UiWindowError>
where
    R: FnMut(&mut Pixmap, f32, f32, f32),
    H: FnMut(WindowInputEvent) -> WindowControl,
{
    run_wayland_window_with_delay(
        app_id,
        title,
        init_width,
        init_height,
        close_rx,
        0,
        render_fn,
        handle_event,
    )
}

/// Run a pure Wayland `xdg_toplevel` window with external close signal and unfocus debounce delay.
#[allow(clippy::too_many_arguments)]
pub fn run_wayland_window_with_delay<R, H>(
    app_id: &str,
    title: &str,
    init_width: u32,
    init_height: u32,
    close_rx: Option<WindowCloseReceiver>,
    unfocus_delay_ms: u64,
    mut render_fn: R,
    handle_event: H,
) -> Result<(), UiWindowError>
where
    R: FnMut(&mut Pixmap, f32, f32, f32),
    H: FnMut(WindowInputEvent) -> WindowControl,
{
    run_wayland_window_dirty(
        app_id,
        title,
        init_width,
        init_height,
        close_rx,
        unfocus_delay_ms,
        move |pm, w, h, s| {
            pm.fill(tiny_skia::Color::TRANSPARENT);
            render_fn(pm, w, h, s);
            Vec::new()
        },
        handle_event,
    )
}

/// Run a pure Wayland `xdg_toplevel` window supporting partial dirty-rect rendering and `damage_buffer`.
#[allow(clippy::too_many_arguments)]
pub fn run_wayland_window_dirty<R, H>(
    app_id: &str,
    title: &str,
    init_width: u32,
    init_height: u32,
    close_rx: Option<WindowCloseReceiver>,
    unfocus_delay_ms: u64,
    mut render_fn: R,
    mut handle_event: H,
) -> Result<(), UiWindowError>
where
    R: FnMut(&mut Pixmap, f32, f32, f32) -> Vec<PhysRect>,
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

    let mut shm_ring = ShmRing::default();
    let mut unfocus_deadline: Option<Instant> = None;
    let mut running = true;
    while running {
        if close_rx
            .as_ref()
            .is_some_and(|rx| rx.closed.load(Ordering::Acquire))
        {
            break;
        }
        if state.configured && state.needs_redraw {
            let lw = state.logical_width.max(320);
            let lh = state.logical_height.max(240);
            let scale = state.scale.clamp(1.0, 4.0);
            if render_and_commit_frame_dirty(
                &mut shm_ring,
                &shm,
                &surface,
                viewport.as_ref(),
                &qh,
                &mut state,
                lw,
                lh,
                scale,
                &mut render_fn,
            )? {
                conn.flush()
                    .map_err(|e| UiWindowError::WaylandDispatch(e.to_string()))?;
                state.needs_redraw = false;
            }
        }

        let poll_timeout_ms = unfocus_deadline.map(|dl| {
            dl.saturating_duration_since(Instant::now())
                .as_millis()
                .min(i32::MAX as u128) as i32
        });
        if !poll_window_events(
            &conn,
            &mut queue,
            &mut state,
            close_rx.as_ref(),
            poll_timeout_ms,
        )? {
            break;
        }

        let events = std::mem::take(&mut state.pending_events);
        for ev in events {
            match ev {
                WindowInputEvent::Focused => {
                    unfocus_deadline = None;
                    continue;
                }
                WindowInputEvent::Unfocused if unfocus_delay_ms > 0 => {
                    unfocus_deadline.get_or_insert_with(|| {
                        Instant::now() + Duration::from_millis(unfocus_delay_ms)
                    });
                    continue;
                }
                other => match handle_event(other) {
                    WindowControl::Continue => {}
                    WindowControl::Redraw => state.needs_redraw = true,
                    WindowControl::Close => {
                        running = false;
                        break;
                    }
                },
            }
        }
        if running && unfocus_deadline.is_some_and(|dl| Instant::now() >= dl) {
            unfocus_deadline = None;
            match handle_event(WindowInputEvent::Unfocused) {
                WindowControl::Continue => {}
                WindowControl::Redraw => state.needs_redraw = true,
                WindowControl::Close => running = false,
            }
        }
    }

    destroy_shm_ring(&mut shm_ring);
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

fn poll_window_events(
    conn: &Connection,
    queue: &mut EventQueue<WinState>,
    state: &mut WinState,
    close_rx: Option<&WindowCloseReceiver>,
    timeout_ms: Option<i32>,
) -> Result<bool, UiWindowError> {
    if close_rx.is_some_and(|rx| rx.closed.load(Ordering::Acquire)) {
        return Ok(false);
    }
    if close_rx.is_some_and(|rx| rx.redraw.swap(false, Ordering::AcqRel)) {
        state.needs_redraw = true;
        return Ok(true);
    }
    let _ = conn.flush();
    if let Some(guard) = queue.prepare_read() {
        let mut pfds = [
            libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: close_rx.map_or(-1, |rx| rx.wake_rx.as_raw_fd()),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let nfds = if close_rx.is_some() { 2 } else { 1 };
        let wait = timeout_ms.unwrap_or(-1);
        // SAFETY: valid pollfd array referencing live Wayland fd (and optional wake pipe).
        let rc = unsafe { libc::poll(pfds.as_mut_ptr(), nfds, wait) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            drop(guard);
            if err.kind() != io::ErrorKind::Interrupted {
                return Err(UiWindowError::WaylandDispatch(err.to_string()));
            }
            return Ok(!close_rx.is_some_and(|rx| rx.closed.load(Ordering::Acquire)));
        }
        if let Some(rx) = close_rx {
            if rc > 0 && (pfds[1].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
                let mut buf = [0u8; 32];
                // SAFETY: draining non-blocking wake pipe.
                while unsafe { libc::read(rx.wake_rx.as_raw_fd(), buf.as_mut_ptr().cast(), 32) } > 0
                {
                }
                if rx.closed.load(Ordering::Acquire) {
                    drop(guard);
                    return Ok(false);
                }
                if rx.redraw.swap(false, Ordering::AcqRel) {
                    state.needs_redraw = true;
                }
            }
        }
        // Bug #4: include POLLHUP | POLLERR so compositor disconnect exits cleanly instead of 100% CPU spin.
        if rc > 0 && (pfds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
            if let Err(err) = guard.read() {
                let is_would_block = matches!(
                    &err,
                    wayland_client::backend::WaylandError::Io(io_err)
                        if io_err.kind() == io::ErrorKind::WouldBlock
                );
                if !is_would_block {
                    return Err(UiWindowError::WaylandDispatch(err.to_string()));
                }
            }
        } else {
            drop(guard);
        }
    }
    queue
        .dispatch_pending(state)
        .map_err(|e| UiWindowError::WaylandDispatch(e.to_string()))?;
    Ok(!close_rx.is_some_and(|rx| rx.closed.load(Ordering::Acquire)))
}
