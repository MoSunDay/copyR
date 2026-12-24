//! Pure Wayland `zwlr_layer_shell_v1` borderless instant popup host for `Alt+S` quick history menu.

use tiny_skia::Pixmap;
use wayland_client::{Connection, EventQueue};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::Layer,
    zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity},
};

use crate::wayland_shm_pool::{destroy_shm_ring, render_and_commit_frame, ShmRing};
use crate::wayland_win_state::{init_win_state, WinState, WindowInputEvent};
use crate::wayland_window::{UiWindowError, WindowControl};

/// Run a borderless `zwlr_layer_shell_v1` overlay popup (`Alt+S` quick history menu) with
/// immediate exclusive keyboard capture, HiDPI fractional scaling, and zero X11 dependencies.
pub fn run_wayland_popup<R, H>(
    namespace: &str,
    width: u32,
    height: u32,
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
    let mut state = init_win_state(width, height);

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
    let layer_shell = state
        .layer_shell
        .clone()
        .ok_or_else(|| UiWindowError::MissingGlobal(String::from("zwlr_layer_shell_v1")))?;

    let surface = compositor.create_surface(&qh, ());
    let layer_surface = layer_shell.get_layer_surface(
        &surface,
        None,
        Layer::Overlay,
        namespace.to_string(),
        &qh,
        (),
    );
    layer_surface.set_size(width, height);
    layer_surface.set_anchor(Anchor::empty());
    layer_surface.set_exclusive_zone(-1);
    layer_surface.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);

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
    let mut running = true;
    while running {
        if state.configured && state.needs_redraw {
            let lw = state.logical_width.max(240);
            let lh = state.logical_height.max(140);
            let scale = state.scale.clamp(1.0, 4.0);
            if render_and_commit_frame(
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
    layer_surface.destroy();
    surface.destroy();
    let _ = conn.flush();
    Ok(())
}
