//! Non-intrusive pure-Wayland `zwlr_layer_shell_v1` floating recording control bar HUD.

use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use copyr_screenshot::{create_shm_mapping, create_wl_shm_buffer, mapping_as_mut_slice};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool,
    wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};

use crate::hud_render::{
    hit_test_hud, write_hud_argb8888, HudHitAction, HUD_BUFFER_SCALE, HUD_LOGICAL_HEIGHT,
    HUD_LOGICAL_WIDTH,
};
use crate::model::HudAnchor;

const BTN_LEFT: u32 = 0x110;

/// Spawn a non-focus-stealing floating HUD (`KeyboardInteractivity::None`) on a background thread.
#[allow(clippy::too_many_arguments)]
pub fn spawn_recording_hud(
    output_name: String,
    anchor: HudAnchor,
    rec_w: u32,
    rec_h: u32,
    started_at: Instant,
    stop_flag: Arc<AtomicBool>,
    cancel_flag: Arc<AtomicBool>,
    done_flag: Arc<AtomicBool>,
) -> Option<JoinHandle<()>> {
    thread::Builder::new()
        .name(String::from("copyr-rec-hud"))
        .spawn(move || {
            let _ = run_hud_loop(
                &output_name,
                anchor,
                rec_w,
                rec_h,
                started_at,
                &stop_flag,
                &cancel_flag,
                &done_flag,
            );
        })
        .ok()
}

#[allow(clippy::too_many_arguments)]
fn run_hud_loop(
    output_name: &str,
    anchor: HudAnchor,
    rec_w: u32,
    rec_h: u32,
    started_at: Instant,
    stop_flag: &AtomicBool,
    cancel_flag: &AtomicBool,
    done_flag: &AtomicBool,
) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
    let mut queue: EventQueue<HudState> = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = HudState::default();

    conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
    queue.roundtrip(&mut state).map_err(|e| e.to_string())?;

    let compositor = state.compositor.clone().ok_or("missing wl_compositor")?;
    let shm = state.shm.clone().ok_or("missing wl_shm")?;
    let layer_shell = state
        .layer_shell
        .clone()
        .ok_or("missing zwlr_layer_shell_v1")?;

    let target_output = state
        .outputs
        .iter()
        .find(|(_, name)| !output_name.is_empty() && name == output_name)
        .or_else(|| state.outputs.first())
        .map(|(o, _)| o.clone());

    let surface = compositor.create_surface(&qh, ());
    let layer_surface = layer_shell.get_layer_surface(
        &surface,
        target_output.as_ref(),
        Layer::Overlay,
        String::from("copyr-rec-hud"),
        &qh,
        (),
    );
    layer_surface.set_anchor(wl_anchor(anchor));
    layer_surface.set_margin(12, 12, 12, 12);
    layer_surface.set_exclusive_zone(-1);
    layer_surface.set_keyboard_interactivity(KeyboardInteractivity::None);
    layer_surface.set_size(HUD_LOGICAL_WIDTH, HUD_LOGICAL_HEIGHT);

    let viewport = state
        .viewporter
        .as_ref()
        .map(|vp| vp.get_viewport(&surface, &qh, ()));
    surface.commit();
    conn.flush().map_err(|e| e.to_string())?;

    let bw = HUD_LOGICAL_WIDTH * HUD_BUFFER_SCALE;
    let bh = HUD_LOGICAL_HEIGHT * HUD_BUFFER_SCALE;
    let stride = bw * 4;
    let mut mapping =
        create_shm_mapping("copyr-hud", (stride * bh) as usize).map_err(|e| e.to_string())?;
    let (pool, buffer) = create_wl_shm_buffer(
        &shm,
        &mapping,
        bw as i32,
        bh as i32,
        stride as i32,
        wl_shm::Format::Argb8888,
        &qh,
    );

    let mut last_draw = Instant::now() - Duration::from_secs(1);
    while !done_flag.load(Ordering::Acquire) && !state.closed {
        if state.configured && last_draw.elapsed() >= Duration::from_millis(250) {
            let elapsed_ms = started_at.elapsed().as_millis() as u64;
            write_hud_argb8888(
                elapsed_ms,
                rec_w,
                rec_h,
                HUD_BUFFER_SCALE,
                mapping_as_mut_slice(&mut mapping),
            );
            if let Some(vp) = viewport.as_ref() {
                vp.set_destination(HUD_LOGICAL_WIDTH as i32, HUD_LOGICAL_HEIGHT as i32);
            } else {
                surface.set_buffer_scale(HUD_BUFFER_SCALE as i32);
            }
            surface.attach(Some(&buffer), 0, 0);
            surface.damage_buffer(0, 0, bw as i32, bh as i32);
            surface.commit();
            let _ = conn.flush();
            last_draw = Instant::now();
        }

        poll_hud_once(&conn, &mut queue, &mut state, Duration::from_millis(80));
        if let Some(action) = state.clicked_action.take() {
            match action {
                HudHitAction::Stop => stop_flag.store(true, Ordering::Release),
                HudHitAction::Cancel => {
                    cancel_flag.store(true, Ordering::Release);
                    stop_flag.store(true, Ordering::Release);
                }
            }
            break;
        }
    }

    if let Some(vp) = viewport {
        vp.destroy();
    }
    layer_surface.destroy();
    surface.destroy();
    buffer.destroy();
    pool.destroy();
    let _ = conn.flush();
    Ok(())
}

fn wl_anchor(anchor: HudAnchor) -> Anchor {
    match anchor {
        HudAnchor::TopRight => Anchor::Top | Anchor::Right,
        HudAnchor::BottomRight => Anchor::Bottom | Anchor::Right,
        HudAnchor::TopLeft => Anchor::Top | Anchor::Left,
        HudAnchor::BottomLeft => Anchor::Bottom | Anchor::Left,
    }
}

fn poll_hud_once(
    conn: &Connection,
    queue: &mut EventQueue<HudState>,
    state: &mut HudState,
    slice: Duration,
) {
    let _ = conn.flush();
    let Some(guard) = queue.prepare_read() else {
        let _ = queue.dispatch_pending(state);
        return;
    };
    let mut pfd = libc::pollfd {
        fd: guard.connection_fd().as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let timeout_ms = (slice.as_millis() as i32).clamp(1, 100);
    // SAFETY: valid single pollfd on active Wayland socket.
    let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
    if rc > 0 && (pfd.revents & libc::POLLIN) != 0 {
        let _ = guard.read();
    } else {
        drop(guard);
    }
    let _ = queue.dispatch_pending(state);
}

#[derive(Default)]
struct HudState {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    layer_shell: Option<ZwlrLayerShellV1>,
    viewporter: Option<WpViewporter>,
    outputs: Vec<(wl_output::WlOutput, String)>,
    pointer: Option<wl_pointer::WlPointer>,
    pointer_x: f64,
    pointer_y: f64,
    configured: bool,
    closed: bool,
    clicked_action: Option<HudHitAction>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for HudState {
    fn event(
        state: &mut Self,
        reg: &wl_registry::WlRegistry,
        ev: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = ev
        {
            match interface.as_str() {
                "wl_compositor" if state.compositor.is_none() => {
                    state.compositor = Some(reg.bind::<wl_compositor::WlCompositor, _, _>(
                        name,
                        version.min(5),
                        qh,
                        (),
                    ));
                }
                "wl_shm" if state.shm.is_none() => {
                    state.shm = Some(reg.bind::<wl_shm::WlShm, _, _>(name, version.min(2), qh, ()));
                }
                "zwlr_layer_shell_v1" if state.layer_shell.is_none() => {
                    state.layer_shell =
                        Some(reg.bind::<ZwlrLayerShellV1, _, _>(name, version.min(4), qh, ()));
                }
                "wp_viewporter" if state.viewporter.is_none() => {
                    state.viewporter = Some(reg.bind::<WpViewporter, _, _>(name, 1, qh, ()));
                }
                "wl_output" => {
                    let out = reg.bind::<wl_output::WlOutput, _, _>(name, version.min(4), qh, ());
                    state.outputs.push((out, String::new()));
                }
                "wl_seat" => {
                    let _ = reg.bind::<wl_seat::WlSeat, _, _>(name, version.min(7), qh, ());
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for HudState {
    fn event(
        state: &mut Self,
        output: &wl_output::WlOutput,
        ev: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = ev {
            if let Some((_, slot)) = state
                .outputs
                .iter_mut()
                .find(|(o, _)| o.id() == output.id())
            {
                *slot = name;
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for HudState {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        ev: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = ev
        {
            if caps.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for HudState {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        ev: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match ev {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            }
            | wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_x = surface_x;
                state.pointer_y = surface_y;
            }
            wl_pointer::Event::Button {
                button: BTN_LEFT,
                state: WEnum::Value(wl_pointer::ButtonState::Released),
                ..
            } => {
                state.clicked_action = hit_test_hud(state.pointer_x, state.pointer_y);
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for HudState {
    fn event(
        state: &mut Self,
        ls: &ZwlrLayerSurfaceV1,
        ev: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match ev {
            zwlr_layer_surface_v1::Event::Configure { serial, .. } => {
                ls.ack_configure(serial);
                state.configured = true;
            }
            zwlr_layer_surface_v1::Event::Closed => state.closed = true,
            _ => {}
        }
    }
}

macro_rules! noop_hud_dispatch {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl Dispatch<$ty, ()> for HudState {
                fn event(
                    _: &mut Self,
                    _: &$ty,
                    _: <$ty as Proxy>::Event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {}
            }
        )+
    };
}

noop_hud_dispatch!(
    wl_compositor::WlCompositor,
    wl_surface::WlSurface,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
    ZwlrLayerShellV1,
    WpViewporter,
    WpViewport,
);
