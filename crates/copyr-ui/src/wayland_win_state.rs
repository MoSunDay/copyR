//! Pure Wayland `xdg_wm_base` window state, shell lifecycle, and HiDPI fractional scale dispatch.

use std::time::Instant;

use copyr_hotkeys::{Modifiers, Shortcut};
use wayland_client::protocol::{
    wl_compositor, wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_shm,
};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_manager_v3::ZwpTextInputManagerV3;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::decoration::zv1::client::zxdg_decoration_manager_v1::ZxdgDecorationManagerV1;
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::ZwlrLayerShellV1,
    zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1},
};
use xkbcommon::xkb;

/// High-level window events emitted by the pure Wayland `xdg_wm_base` shell.
#[derive(Clone, Debug, PartialEq)]
pub enum WindowInputEvent {
    KeyPress {
        shortcut: Shortcut,
        typed_char: Option<char>,
    },
    TextInputCommit(String),
    PointerLeftClick {
        x: f32,
        y: f32,
        ctrl_held: bool,
        shift_held: bool,
        double_click: bool,
    },
    PointerRightClick {
        x: f32,
        y: f32,
    },
    ScrollVertical {
        delta: f32,
        x: f32,
        y: f32,
    },
    Resized {
        width: u32,
        height: u32,
    },
    Focused,
    Unfocused,
    CloseRequested,
}

/// Wayland event-queue state for an `xdg_toplevel` window.
pub(crate) struct WinState {
    pub compositor: Option<wl_compositor::WlCompositor>,
    pub shm: Option<wl_shm::WlShm>,
    pub seat: Option<wl_seat::WlSeat>,
    pub wm_base: Option<XdgWmBase>,
    pub layer_shell: Option<ZwlrLayerShellV1>,
    pub viewporter: Option<WpViewporter>,
    pub frac_scale_mgr: Option<WpFractionalScaleManagerV1>,
    pub decoration_mgr: Option<ZxdgDecorationManagerV1>,
    pub text_input_mgr: Option<ZwpTextInputManagerV3>,
    pub pointer: Option<wl_pointer::WlPointer>,
    pub keyboard: Option<wl_keyboard::WlKeyboard>,
    pub xkb_context: xkb::Context,
    pub xkb_state: Option<xkb::State>,
    pub pending_ime_commit: Option<String>,
    pub logical_width: u32,
    pub logical_height: u32,
    pub scale: f32,
    pub configured: bool,
    pub was_activated: bool,
    pub pointer_x: f32,
    pub pointer_y: f32,
    pub last_click: Option<(Instant, f32, f32)>,
    pub pending_events: Vec<WindowInputEvent>,
    pub needs_redraw: bool,
    pub ring_generation: u64,
    pub slot_busy: [bool; 2],
}

pub(crate) fn init_win_state(width: u32, height: u32) -> WinState {
    WinState {
        compositor: None,
        shm: None,
        seat: None,
        wm_base: None,
        layer_shell: None,
        viewporter: None,
        frac_scale_mgr: None,
        decoration_mgr: None,
        text_input_mgr: None,
        pointer: None,
        keyboard: None,
        xkb_context: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
        xkb_state: None,
        pending_ime_commit: None,
        logical_width: width.max(320),
        logical_height: height.max(240),
        scale: 1.0,
        configured: false,
        was_activated: false,
        pointer_x: 0.0,
        pointer_y: 0.0,
        last_click: None,
        pending_events: Vec::new(),
        needs_redraw: true,
        ring_generation: 0,
        slot_busy: [false, false],
    }
}

pub(crate) fn current_modifiers(state: &WinState) -> Modifiers {
    let Some(xkb_state) = &state.xkb_state else {
        return Modifiers::default();
    };
    Modifiers {
        ctrl: xkb_state.mod_name_is_active(xkb::MOD_NAME_CTRL, xkb::STATE_MODS_EFFECTIVE),
        alt: xkb_state.mod_name_is_active(xkb::MOD_NAME_ALT, xkb::STATE_MODS_EFFECTIVE),
        shift: xkb_state.mod_name_is_active(xkb::MOD_NAME_SHIFT, xkb::STATE_MODS_EFFECTIVE),
        super_key: xkb_state.mod_name_is_active(xkb::MOD_NAME_LOGO, xkb::STATE_MODS_EFFECTIVE),
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for WinState {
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
                "xdg_wm_base" if state.wm_base.is_none() => {
                    state.wm_base =
                        Some(registry.bind::<XdgWmBase, _, _>(name, version.min(6), qh, ()));
                }
                "zwlr_layer_shell_v1" if state.layer_shell.is_none() => {
                    state.layer_shell =
                        Some(registry.bind::<ZwlrLayerShellV1, _, _>(name, version.min(4), qh, ()));
                }
                "wp_viewporter" if state.viewporter.is_none() => {
                    state.viewporter = Some(registry.bind::<WpViewporter, _, _>(name, 1, qh, ()));
                }
                "wp_fractional_scale_manager_v1" if state.frac_scale_mgr.is_none() => {
                    state.frac_scale_mgr =
                        Some(registry.bind::<WpFractionalScaleManagerV1, _, _>(name, 1, qh, ()));
                }
                "zxdg_decoration_manager_v1" if state.decoration_mgr.is_none() => {
                    state.decoration_mgr =
                        Some(registry.bind::<ZxdgDecorationManagerV1, _, _>(name, 1, qh, ()));
                }
                "zwp_text_input_manager_v3" if state.text_input_mgr.is_none() => {
                    state.text_input_mgr =
                        Some(registry.bind::<ZwpTextInputManagerV3, _, _>(name, 1, qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<XdgWmBase, ()> for WinState {
    fn event(
        _: &mut Self,
        wm_base: &XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for WinState {
    fn event(
        state: &mut Self,
        surface: &XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            if !state.configured {
                state.configured = true;
                state.needs_redraw = true;
            }
        }
    }
}

impl Dispatch<XdgToplevel, ()> for WinState {
    fn event(
        state: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure {
                width,
                height,
                states,
            } => {
                let w = if width > 0 {
                    width as u32
                } else {
                    state.logical_width
                };
                let h = if height > 0 {
                    height as u32
                } else {
                    state.logical_height
                };
                if w != state.logical_width || h != state.logical_height {
                    state.logical_width = w;
                    state.logical_height = h;
                    state.needs_redraw = true;
                    state.pending_events.push(WindowInputEvent::Resized {
                        width: w,
                        height: h,
                    });
                }
                let activated = states
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|c| u32::from_ne_bytes(*c) == xdg_toplevel::State::Activated as u32);
                if state.was_activated && !activated {
                    state.pending_events.push(WindowInputEvent::Unfocused);
                } else if !state.was_activated && activated {
                    state.pending_events.push(WindowInputEvent::Focused);
                }
                state.was_activated = activated;
            }
            xdg_toplevel::Event::Close => {
                state.pending_events.push(WindowInputEvent::CloseRequested);
            }
            _ => {}
        }
    }
}

impl Dispatch<WpFractionalScaleV1, ()> for WinState {
    fn event(
        state: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            let next_scale = (scale as f32 / 120.0).clamp(1.0, 4.0);
            if (next_scale - state.scale).abs() > 0.01 {
                state.scale = next_scale;
                state.needs_redraw = true;
            }
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for WinState {
    fn event(
        state: &mut Self,
        layer_surface: &ZwlrLayerSurfaceV1,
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
                layer_surface.ack_configure(serial);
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
                state.pending_events.push(WindowInputEvent::CloseRequested);
            }
            _ => {}
        }
    }
}
