//! Thin Wayland `Dispatch` glue for the `zwlr_layer_shell_v1` screenshot selection overlay.

use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm,
    wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{self, WpCursorShapeDeviceV1},
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::ZwlrLayerShellV1,
    zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1},
};

use crate::frame::PixelRect;
use crate::selection::{step_selection, DragState, SelectionEvent, SelectionTransition};

const BTN_LEFT: u32 = 0x110;

/// Terminal result of the interactive selection overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OverlayResult {
    Running,
    Confirmed(PixelRect),
    Cancelled,
}

/// Event-loop state for the full-screen frozen screenshot overlay.
pub(crate) struct OverlayState {
    pub target_output_name: String,
    pub phys_width: u32,
    pub phys_height: u32,
    pub logical_width: u32,
    pub logical_height: u32,
    pub min_selection_px: u32,
    pub compositor: Option<wl_compositor::WlCompositor>,
    pub shm: Option<wl_shm::WlShm>,
    pub seat: Option<wl_seat::WlSeat>,
    pub layer_shell: Option<ZwlrLayerShellV1>,
    pub viewporter: Option<WpViewporter>,
    pub cursor_shape_mgr: Option<WpCursorShapeManagerV1>,
    pub outputs: Vec<(wl_output::WlOutput, String)>,
    pub pointer: Option<wl_pointer::WlPointer>,
    pub keyboard: Option<wl_keyboard::WlKeyboard>,
    pub cursor_device: Option<WpCursorShapeDeviceV1>,
    pub configured: bool,
    pub needs_redraw: bool,
    pub pointer_x: f64,
    pub pointer_y: f64,
    pub drag: DragState,
    pub result: OverlayResult,
    pub slot_busy: [bool; 2],
}

pub(crate) fn init_overlay_state(
    target_output_name: String,
    phys_width: u32,
    phys_height: u32,
    logical_width: u32,
    logical_height: u32,
    min_selection_px: u32,
) -> OverlayState {
    OverlayState {
        target_output_name,
        phys_width,
        phys_height,
        logical_width,
        logical_height,
        min_selection_px,
        compositor: None,
        shm: None,
        seat: None,
        layer_shell: None,
        viewporter: None,
        cursor_shape_mgr: None,
        outputs: Vec::new(),
        pointer: None,
        keyboard: None,
        cursor_device: None,
        configured: false,
        needs_redraw: false,
        pointer_x: 0.0,
        pointer_y: 0.0,
        drag: DragState::default(),
        result: OverlayResult::Running,
        slot_busy: [false, false],
    }
}

fn apply_selection_event(state: &mut OverlayState, event: SelectionEvent) {
    if state.result != OverlayResult::Running {
        return;
    }
    match step_selection(
        &state.drag,
        event,
        state.logical_width,
        state.logical_height,
        state.phys_width,
        state.phys_height,
        state.min_selection_px,
    ) {
        SelectionTransition::Continue(next) => {
            if next != state.drag {
                state.drag = next;
                state.needs_redraw = true;
            }
        }
        SelectionTransition::Confirmed(rect) => {
            state.result = OverlayResult::Confirmed(rect);
        }
        SelectionTransition::Cancelled => {
            state.result = OverlayResult::Cancelled;
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for OverlayState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" if state.compositor.is_none() => {
                    state.compositor = Some(registry.bind::<wl_compositor::WlCompositor, _, _>(
                        name,
                        version.min(6),
                        qh,
                        (),
                    ));
                }
                "wl_shm" if state.shm.is_none() => {
                    state.shm =
                        Some(registry.bind::<wl_shm::WlShm, _, _>(name, version.min(2), qh, ()));
                }
                "wl_seat" if state.seat.is_none() => {
                    state.seat =
                        Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(9), qh, ()));
                }
                "zwlr_layer_shell_v1" if state.layer_shell.is_none() => {
                    state.layer_shell =
                        Some(registry.bind::<ZwlrLayerShellV1, _, _>(name, version.min(4), qh, ()));
                }
                "wp_viewporter" if state.viewporter.is_none() => {
                    state.viewporter = Some(registry.bind::<WpViewporter, _, _>(name, 1, qh, ()));
                }
                "wp_cursor_shape_manager_v1" if state.cursor_shape_mgr.is_none() => {
                    state.cursor_shape_mgr =
                        Some(registry.bind::<WpCursorShapeManagerV1, _, _>(name, 1, qh, ()));
                }
                "wl_output" => {
                    let idx = state.outputs.len();
                    let out =
                        registry.bind::<wl_output::WlOutput, _, _>(name, version.min(4), qh, idx);
                    state.outputs.push((out, String::new()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_output::WlOutput, usize> for OverlayState {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        idx: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            if let Some(slot) = state.outputs.get_mut(*idx) {
                slot.1 = name;
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for OverlayState {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                let ptr = seat.get_pointer(qh, ());
                if let Some(mgr) = state.cursor_shape_mgr.as_ref() {
                    state.cursor_device = Some(mgr.get_pointer(&ptr, qh, ()));
                }
                state.pointer = Some(ptr);
            }
            if caps.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for OverlayState {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_x = surface_x;
                state.pointer_y = surface_y;
                if let Some(dev) = state.cursor_device.as_ref() {
                    dev.set_shape(serial, wp_cursor_shape_device_v1::Shape::Crosshair);
                }
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_x = surface_x;
                state.pointer_y = surface_y;
                apply_selection_event(
                    state,
                    SelectionEvent::PointerMove {
                        x: surface_x,
                        y: surface_y,
                    },
                );
            }
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(btn_state),
                ..
            } => match (button, btn_state) {
                (BTN_LEFT, wl_pointer::ButtonState::Pressed) => {
                    let (x, y) = (state.pointer_x, state.pointer_y);
                    apply_selection_event(state, SelectionEvent::PointerDownLeft { x, y });
                }
                (BTN_LEFT, wl_pointer::ButtonState::Released) => {
                    apply_selection_event(state, SelectionEvent::PointerUpLeft);
                }
                (_, wl_pointer::ButtonState::Pressed) => {
                    apply_selection_event(state, SelectionEvent::PointerDownOther);
                }
                _ => {}
            },
            _ => {}
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for OverlayState {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Key {
            state: WEnum::Value(wl_keyboard::KeyState::Pressed),
            ..
        } = event
        {
            apply_selection_event(state, SelectionEvent::KeyPress);
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for OverlayState {
    fn event(
        state: &mut Self,
        surface: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                surface.ack_configure(serial);
                if width > 0 {
                    state.logical_width = width;
                }
                if height > 0 {
                    state.logical_height = height;
                }
                state.configured = true;
                state.needs_redraw = true;
            }
            zwlr_layer_surface_v1::Event::Closed => {
                state.result = OverlayResult::Cancelled;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, usize> for OverlayState {
    fn event(
        state: &mut Self,
        _: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        slot_idx: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            if let Some(busy) = state.slot_busy.get_mut(*slot_idx) {
                *busy = false;
            }
        }
    }
}

macro_rules! noop_overlay_dispatch {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl Dispatch<$ty, ()> for OverlayState {
                fn event(
                    _: &mut Self,
                    _: &$ty,
                    _: <$ty as Proxy>::Event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                }
            }
        )+
    };
}

noop_overlay_dispatch!(
    wl_compositor::WlCompositor,
    wl_surface::WlSurface,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    ZwlrLayerShellV1,
    WpViewporter,
    WpViewport,
    WpCursorShapeManagerV1,
    WpCursorShapeDeviceV1,
);
