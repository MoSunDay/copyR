//! Wayland seat, pointer, `xkbcommon` keyboard, and `zwp_text_input_v3` IME dispatch.

use std::time::Instant;

use copyr_hotkeys::{key_from_xkb_keysym, Shortcut};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_pointer, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3::ZwpTextInputManagerV3,
    zwp_text_input_v3::{self, ZwpTextInputV3},
};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use wayland_protocols::xdg::decoration::zv1::client::{
    zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
    zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::ZwlrLayerShellV1;
use xkbcommon::xkb;

use crate::wayland_win_state::{current_modifiers, WinState, WindowInputEvent};

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

impl Dispatch<wl_seat::WlSeat, ()> for WinState {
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
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
            if caps.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for WinState {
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
                surface_x,
                surface_y,
                ..
            }
            | wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_x = surface_x as f32;
                state.pointer_y = surface_y as f32;
            }
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } => {
                let (x, y) = (state.pointer_x, state.pointer_y);
                if button == BTN_LEFT {
                    let now = Instant::now();
                    let double_click = state.last_click.is_some_and(|(t, lx, ly)| {
                        now.duration_since(t).as_millis() <= 400
                            && (lx - x).abs() < 8.0
                            && (ly - y).abs() < 8.0
                    });
                    state.last_click = if double_click {
                        None
                    } else {
                        Some((now, x, y))
                    };
                    let mods = current_modifiers(state);
                    state
                        .pending_events
                        .push(WindowInputEvent::PointerLeftClick {
                            x,
                            y,
                            ctrl_held: mods.ctrl,
                            shift_held: mods.shift,
                            double_click,
                        });
                } else if button == BTN_RIGHT {
                    state
                        .pending_events
                        .push(WindowInputEvent::PointerRightClick { x, y });
                }
            }
            wl_pointer::Event::Axis {
                axis: WEnum::Value(wl_pointer::Axis::VerticalScroll),
                value,
                ..
            } => {
                state.pending_events.push(WindowInputEvent::ScrollVertical {
                    delta: (value as f32) * 2.5,
                    x: state.pointer_x,
                    y: state.pointer_y,
                });
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for WinState {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap {
                format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
                fd,
                size,
            } => {
                // SAFETY: Wayland compositor provided a valid readable keymap fd of length `size`.
                let keymap = unsafe {
                    xkb::Keymap::new_from_fd(
                        &state.xkb_context,
                        fd,
                        size as usize,
                        xkb::KEYMAP_FORMAT_TEXT_V1,
                        xkb::KEYMAP_COMPILE_NO_FLAGS,
                    )
                };
                if let Ok(Some(km)) = keymap {
                    state.xkb_state = Some(xkb::State::new(&km));
                }
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(xkb_state) = &mut state.xkb_state {
                    xkb_state.update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
                }
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(wl_keyboard::KeyState::Pressed),
                ..
            } => {
                if let Some(xkb_state) = &state.xkb_state {
                    let keycode = xkb::Keycode::new(key + 8);
                    let sym = xkb_state.key_get_one_sym(keycode);
                    let utf8 = xkb_state.key_get_utf8(keycode);
                    let typed_char = utf8.chars().next().filter(|c| !c.is_control());
                    let mods = current_modifiers(state);
                    // Bug #15: when Shift is held with Ctrl/Alt/Super, use unshifted level-0
                    // keysym so `Ctrl+Shift+1` resolves to `Char('1')` instead of `'!'`.
                    let resolved_sym = if mods.shift && (mods.ctrl || mods.alt || mods.super_key) {
                        let layout = xkb_state.key_get_layout(keycode);
                        xkb_state
                            .get_keymap()
                            .key_get_syms_by_level(keycode, layout, 0)
                            .first()
                            .copied()
                            .unwrap_or(sym)
                    } else {
                        sym
                    };
                    if let Some(code) = key_from_xkb_keysym(resolved_sym.raw())
                        .or_else(|| key_from_xkb_keysym(sym.raw()))
                    {
                        let shortcut = Shortcut {
                            modifiers: mods,
                            key: code,
                        };
                        state.pending_events.push(WindowInputEvent::KeyPress {
                            shortcut,
                            typed_char,
                        });
                    } else if !utf8.is_empty()
                        && !mods.ctrl
                        && !mods.alt
                        && !mods.super_key
                        && utf8.chars().any(|c| !c.is_control())
                    {
                        // Support non-ASCII XKB keyboard layouts (umlauts, accents, Cyrillic, etc.).
                        state
                            .pending_events
                            .push(WindowInputEvent::TextInputCommit(utf8));
                    }
                }
            }
            wl_keyboard::Event::Enter { .. } => {
                state.pending_events.push(WindowInputEvent::Focused);
            }
            wl_keyboard::Event::Leave { .. } => {
                // Bug #9: clear stale depressed/latched modifiers on focus leave (keep locked mods/group).
                if let Some(xkb_st) = state.xkb_state.as_mut() {
                    let locked = xkb_st.serialize_mods(xkb::STATE_MODS_LOCKED);
                    let grp = xkb_st.serialize_layout(xkb::STATE_LAYOUT_LOCKED);
                    xkb_st.update_mask(0, 0, locked, 0, 0, grp);
                }
                state.pending_events.push(WindowInputEvent::Unfocused);
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpTextInputV3, ()> for WinState {
    fn event(
        state: &mut Self,
        ti: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { .. } => {
                ti.enable();
                ti.commit();
            }
            zwp_text_input_v3::Event::Leave { .. } => {
                state.pending_ime_commit = None;
                ti.disable();
                ti.commit();
            }
            zwp_text_input_v3::Event::CommitString { text } => {
                state.pending_ime_commit = text;
            }
            zwp_text_input_v3::Event::Done { .. } => {
                if let Some(text) = state.pending_ime_commit.take() {
                    if !text.is_empty() {
                        state
                            .pending_events
                            .push(WindowInputEvent::TextInputCommit(text));
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, (u64, usize)> for WinState {
    fn event(
        state: &mut Self,
        _: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        data: &(u64, usize),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            if data.0 == state.ring_generation {
                if let Some(slot) = state.slot_busy.get_mut(data.1) {
                    *slot = false;
                }
            }
        }
    }
}

macro_rules! noop_win_dispatch {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl Dispatch<$ty, ()> for WinState {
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

noop_win_dispatch!(
    wl_compositor::WlCompositor,
    wl_surface::WlSurface,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    WpViewporter,
    WpViewport,
    WpFractionalScaleManagerV1,
    ZxdgDecorationManagerV1,
    ZxdgToplevelDecorationV1,
    ZwpTextInputManagerV3,
    ZwlrLayerShellV1,
);
