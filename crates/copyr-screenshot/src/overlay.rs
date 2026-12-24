//! Pure Wayland `zwlr_layer_shell_v1` full-screen frozen screenshot selection overlay.

use std::os::fd::AsFd;
use std::sync::atomic::{AtomicBool, Ordering};

use wayland_client::protocol::{wl_buffer, wl_shm, wl_shm_pool};
use wayland_client::{Connection, EventQueue};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::Layer,
    zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity},
};

use crate::frame::{CapturedFrame, PixelRect, ScreenshotError};
use crate::overlay_dispatch::{init_overlay_state, OverlayResult, OverlayState};
use crate::selection::{
    logical_drag_to_physical_rect, precompute_backdrop_for_options, OverlayOptions,
};
use crate::selection_delta::{merge_surface_damage, render_overlay_delta, SlotOverlayState};
use crate::shm::{create_shm_mapping, mapping_as_mut_slice, ShmMapping};

static OVERLAY_ACTIVE: AtomicBool = AtomicBool::new(false);

struct ReentrancyGuard;

impl Drop for ReentrancyGuard {
    fn drop(&mut self) {
        OVERLAY_ACTIVE.store(false, Ordering::Release);
    }
}

/// Acquire the global non-reentrant overlay lock (prevents stacked overlays on double trigger).
pub fn try_acquire_overlay_slot() -> Result<impl Drop, ScreenshotError> {
    if OVERLAY_ACTIVE
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(ScreenshotError::AlreadyActive);
    }
    Ok(ReentrancyGuard)
}

/// Display a full-screen frozen Wayland `layer-shell` overlay over `frame`'s output and let the
/// user drag a region (CopyQ `ScreenshotRectWidget` semantics).
/// Returns `Ok(Some(rect))` on left-button release, `Ok(None)` on Esc / right-click / tiny click.
pub fn select_region_on_frame(
    frame: &CapturedFrame,
    options: OverlayOptions,
) -> Result<Option<PixelRect>, ScreenshotError> {
    let _guard = try_acquire_overlay_slot()?;

    let conn =
        Connection::connect_to_env().map_err(|e| ScreenshotError::WaylandConnect(e.to_string()))?;
    let mut queue: EventQueue<OverlayState> = conn.new_event_queue();
    let qh = queue.handle();

    let mut state = init_overlay_state(
        frame.output.name.clone(),
        frame.width,
        frame.height,
        frame.output.logical_width.max(1),
        frame.output.logical_height.max(1),
        options.min_selection_px.max(1),
    );

    conn.display().get_registry(&qh, ());
    queue
        .roundtrip(&mut state)
        .map_err(|e| ScreenshotError::WaylandDispatch(e.to_string()))?;
    // Second roundtrip collects `wl_output.name` and `wl_seat.capabilities`.
    queue
        .roundtrip(&mut state)
        .map_err(|e| ScreenshotError::WaylandDispatch(e.to_string()))?;

    let compositor = state
        .compositor
        .clone()
        .ok_or_else(|| ScreenshotError::MissingProtocol(String::from("wl_compositor")))?;
    let shm = state
        .shm
        .clone()
        .ok_or_else(|| ScreenshotError::MissingProtocol(String::from("wl_shm")))?;
    let layer_shell = state
        .layer_shell
        .clone()
        .ok_or_else(|| ScreenshotError::MissingProtocol(String::from("zwlr_layer_shell_v1")))?;

    let target_output = state
        .outputs
        .iter()
        .find(|(_, name)| !state.target_output_name.is_empty() && name == &state.target_output_name)
        .or_else(|| state.outputs.first())
        .map(|(out, _)| out.clone());

    let surface = compositor.create_surface(&qh, ());
    let layer_surface = layer_shell.get_layer_surface(
        &surface,
        target_output.as_ref(),
        Layer::Overlay,
        String::from("copyr-screenshot"),
        &qh,
        (),
    );
    layer_surface.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
    layer_surface.set_exclusive_zone(-1);
    layer_surface.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
    layer_surface.set_size(0, 0);

    let viewport = state
        .viewporter
        .as_ref()
        .map(|vp| vp.get_viewport(&surface, &qh, ()));

    surface.commit();
    conn.flush()
        .map_err(|e| ScreenshotError::WaylandDispatch(e.to_string()))?;

    let backdrop = precompute_backdrop_for_options(frame, options.dim_background);
    let stride = frame
        .width
        .checked_mul(4)
        .ok_or_else(|| ScreenshotError::InvalidBuffer(String::from("stride overflow")))?;
    let buf_size = (stride as usize)
        .checked_mul(frame.height as usize)
        .ok_or_else(|| ScreenshotError::InvalidBuffer(String::from("buffer size overflow")))?;

    let mut slots: [ShmSlot; 2] = [
        create_slot(&shm, buf_size, frame.width, frame.height, stride, 0, &qh)?,
        create_slot(&shm, buf_size, frame.width, frame.height, stride, 1, &qh)?,
    ];

    let hidpi_scale = frame.output.scale_x.max(frame.output.scale_y).max(1.0);
    let mut slot_states = [SlotOverlayState::default(); 2];
    let mut prev_commit_damage: Vec<PixelRect> = Vec::new();
    let mut last_committed_slot: Option<usize> = None;

    while state.result == OverlayResult::Running {
        if state.configured && state.needs_redraw {
            let free_slot = if !state.slot_busy[0] {
                Some(0)
            } else if !state.slot_busy[1] {
                Some(1)
            } else {
                None
            };

            if let Some(slot_idx) = free_slot {
                let selection = logical_drag_to_physical_rect(
                    &state.drag,
                    state.logical_width,
                    state.logical_height,
                    state.phys_width,
                    state.phys_height,
                );
                let (next_slot_state, damage_rects) = render_overlay_delta(
                    &backdrop,
                    slot_states[slot_idx],
                    selection,
                    options,
                    hidpi_scale,
                    mapping_as_mut_slice(&mut slots[slot_idx].mapping),
                );
                slot_states[slot_idx] = next_slot_state;
                // Bug #3: union with previous frame's damage when flipping slots (buffer age 2)
                // so shrinking/reversing drags never leave stale pixels on compositor textures.
                let flipped = last_committed_slot.is_some_and(|prev| prev != slot_idx);
                let surface_damage =
                    merge_surface_damage(&prev_commit_damage, &damage_rects, flipped);

                if let Some(vp) = viewport.as_ref() {
                    vp.set_destination(state.logical_width as i32, state.logical_height as i32);
                } else {
                    surface.set_buffer_scale(hidpi_scale.round().max(1.0) as i32);
                }
                surface.attach(Some(&slots[slot_idx].buffer), 0, 0);
                if surface_damage.is_empty() {
                    surface.damage_buffer(0, 0, frame.width as i32, frame.height as i32);
                } else {
                    for dr in surface_damage {
                        surface.damage_buffer(
                            dr.x as i32,
                            dr.y as i32,
                            dr.width as i32,
                            dr.height as i32,
                        );
                    }
                }
                surface.commit();
                prev_commit_damage = damage_rects;
                last_committed_slot = Some(slot_idx);
                state.slot_busy[slot_idx] = true;
                state.needs_redraw = false;
                conn.flush()
                    .map_err(|e| ScreenshotError::WaylandDispatch(e.to_string()))?;
            }
        }

        queue
            .blocking_dispatch(&mut state)
            .map_err(|e| ScreenshotError::WaylandDispatch(e.to_string()))?;
    }

    // Tear down surface cleanly and sync with the compositor before returning so the desktop is
    // immediately unfrozen and subsequent captures cannot grab a stale overlay frame.
    let result = state.result;
    if let Some(dev) = state.cursor_device.take() {
        dev.destroy();
    }
    if let Some(vp) = viewport {
        vp.destroy();
    }
    layer_surface.destroy();
    surface.destroy();
    for slot in slots {
        slot.buffer.destroy();
        slot.pool.destroy();
    }
    let _ = queue.roundtrip(&mut state);

    match result {
        OverlayResult::Confirmed(rect) => Ok(Some(rect)),
        OverlayResult::Cancelled | OverlayResult::Running => Ok(None),
    }
}

struct ShmSlot {
    mapping: ShmMapping,
    pool: wl_shm_pool::WlShmPool,
    buffer: wl_buffer::WlBuffer,
}

fn create_slot(
    shm: &wl_shm::WlShm,
    buf_size: usize,
    width: u32,
    height: u32,
    stride: u32,
    slot_idx: usize,
    qh: &wayland_client::QueueHandle<OverlayState>,
) -> Result<ShmSlot, ScreenshotError> {
    let mapping = create_shm_mapping("copyr-overlay", buf_size)?;
    let pool = shm.create_pool(mapping.fd.as_fd(), buf_size as i32, qh, ());
    let buffer = pool.create_buffer(
        0,
        width as i32,
        height as i32,
        stride as i32,
        wl_shm::Format::Argb8888,
        qh,
        slot_idx,
    );
    Ok(ShmSlot {
        mapping,
        pool,
        buffer,
    })
}
