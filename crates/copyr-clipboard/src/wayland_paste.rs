//! Pure Wayland active-window query (`zwlr_foreign_toplevel_manager_v1`) and
//! virtual-keyboard paste synthesis (`zwp_virtual_keyboard_manager_v1`).

use std::collections::HashMap;
use std::ffi::CString;
use std::io::{self, Write};
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::thread;
use std::time::{Duration, Instant};

use wayland_client::backend::ObjectId;
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{event_created_child, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

use crate::mime::ClipboardError;
use crate::paste_policy::{
    choose_paste_shortcut, key_sequence_for_shortcut, minimal_paste_xkb_keymap, PasteOutcome,
    PastePlan, PasteShortcut, ToplevelInfo, WL_KEYMAP_FORMAT_XKB_V1,
};

const STATE_ACTIVATED: u32 = 2;

#[derive(Default)]
struct ToplevelEntry {
    app_id: String,
    title: String,
    activated: bool,
}

#[derive(Default)]
struct PasteWaylandState {
    seat: Option<wl_seat::WlSeat>,
    vk_manager: Option<ZwpVirtualKeyboardManagerV1>,
    toplevel_manager: Option<ZwlrForeignToplevelManagerV1>,
    toplevels: HashMap<ObjectId, ToplevelEntry>,
}

/// Query the currently active Wayland toplevel window (`app_id`, `title`) via
/// `zwlr_foreign_toplevel_manager_v1`. Returns `Ok(None)` if unavailable or none active.
pub fn query_active_toplevel() -> Result<Option<ToplevelInfo>, ClipboardError> {
    let conn =
        Connection::connect_to_env().map_err(|e| ClipboardError::WaylandConnect(e.to_string()))?;
    let mut queue: EventQueue<PasteWaylandState> = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = PasteWaylandState::default();

    conn.display().get_registry(&qh, ());
    queue
        .roundtrip(&mut state)
        .map_err(|e| ClipboardError::WaylandDispatch(e.to_string()))?;

    if state.toplevel_manager.is_none() {
        return Ok(None);
    }

    // Two roundtrips: first collects `toplevel` handles, second collects `app_id`/`state`/`done`.
    queue
        .roundtrip(&mut state)
        .map_err(|e| ClipboardError::WaylandDispatch(e.to_string()))?;
    queue
        .roundtrip(&mut state)
        .map_err(|e| ClipboardError::WaylandDispatch(e.to_string()))?;

    let active = state
        .toplevels
        .values()
        .find(|entry| entry.activated)
        .map(|entry| ToplevelInfo {
            app_id: entry.app_id.clone(),
            title: entry.title.clone(),
        });

    if let Some(mgr) = state.toplevel_manager.take() {
        mgr.stop();
        let _ = conn.flush();
    }

    Ok(active)
}

/// Synthesize a Wayland paste shortcut (`Ctrl+V` or `Ctrl+Shift+V`) via
/// `zwp_virtual_keyboard_manager_v1`, ensuring all keys and modifiers are released cleanly.
pub fn send_virtual_paste(
    shortcut: PasteShortcut,
    key_press_time_ms: u64,
) -> Result<(), ClipboardError> {
    let conn =
        Connection::connect_to_env().map_err(|e| ClipboardError::WaylandConnect(e.to_string()))?;
    let mut queue: EventQueue<PasteWaylandState> = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = PasteWaylandState::default();

    conn.display().get_registry(&qh, ());
    queue
        .roundtrip(&mut state)
        .map_err(|e| ClipboardError::WaylandDispatch(e.to_string()))?;

    let seat = state
        .seat
        .clone()
        .ok_or_else(|| ClipboardError::MissingProtocol(String::from("wl_seat")))?;
    let vk_mgr = state.vk_manager.clone().ok_or_else(|| {
        ClipboardError::MissingProtocol(String::from("zwp_virtual_keyboard_manager_v1"))
    })?;

    let vk = vk_mgr.create_virtual_keyboard(&seat, &qh, ());
    let keymap = minimal_paste_xkb_keymap();
    let memfd = create_keymap_memfd(keymap)?;
    vk.keymap(WL_KEYMAP_FORMAT_XKB_V1, memfd.as_fd(), keymap.len() as u32);
    drop(memfd);

    let (mod_mask, keycodes) = key_sequence_for_shortcut(shortcut);
    let t0 = Instant::now();
    let hold_ms = key_press_time_ms.clamp(10, 250);

    // Flush keymap + modifier state first so XWayland updates XKB state before `V` arrives.
    queue
        .roundtrip(&mut state)
        .map_err(|e| ClipboardError::WaylandDispatch(e.to_string()))?;
    vk.modifiers(mod_mask, 0, 0, 0);
    if let Some((&primary_key, mod_keys)) = keycodes.split_last() {
        for &code in mod_keys {
            vk.key(elapsed_ms(t0), code, 1);
        }
        conn.flush()
            .map_err(|e| ClipboardError::WaylandDispatch(e.to_string()))?;
        thread::sleep(Duration::from_millis(12));
        vk.key(elapsed_ms(t0), primary_key, 1);
    } else {
        for &code in &keycodes {
            vk.key(elapsed_ms(t0), code, 1);
        }
    }
    conn.flush()
        .map_err(|e| ClipboardError::WaylandDispatch(e.to_string()))?;

    thread::sleep(Duration::from_millis(hold_ms));

    // Release in strict reverse order and zero all modifiers to prevent stuck keys.
    for &code in keycodes.iter().rev() {
        vk.key(elapsed_ms(t0), code, 0);
    }
    vk.modifiers(0, 0, 0, 0);
    queue
        .roundtrip(&mut state)
        .map_err(|e| ClipboardError::WaylandDispatch(e.to_string()))?;
    thread::sleep(Duration::from_millis(15));

    vk.destroy();
    let _ = conn.flush();
    Ok(())
}

/// Verify that `zwp_virtual_keyboard_manager_v1` accepts our minimal XKB v1 keymap without
/// emitting any key press events (safe for diagnostics and live integration probes).
pub fn probe_virtual_keyboard_keymap() -> Result<(), ClipboardError> {
    let conn =
        Connection::connect_to_env().map_err(|e| ClipboardError::WaylandConnect(e.to_string()))?;
    let mut queue: EventQueue<PasteWaylandState> = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = PasteWaylandState::default();

    conn.display().get_registry(&qh, ());
    queue
        .roundtrip(&mut state)
        .map_err(|e| ClipboardError::WaylandDispatch(e.to_string()))?;

    let seat = state
        .seat
        .clone()
        .ok_or_else(|| ClipboardError::MissingProtocol(String::from("wl_seat")))?;
    let vk_mgr = state.vk_manager.clone().ok_or_else(|| {
        ClipboardError::MissingProtocol(String::from("zwp_virtual_keyboard_manager_v1"))
    })?;

    let vk = vk_mgr.create_virtual_keyboard(&seat, &qh, ());
    let keymap = minimal_paste_xkb_keymap();
    let memfd = create_keymap_memfd(keymap)?;
    vk.keymap(WL_KEYMAP_FORMAT_XKB_V1, memfd.as_fd(), keymap.len() as u32);
    drop(memfd);
    vk.modifiers(0, 0, 0, 0);
    queue
        .roundtrip(&mut state)
        .map_err(|e| ClipboardError::WaylandDispatch(e.to_string()))?;
    vk.destroy();
    let _ = conn.flush();
    Ok(())
}

/// Execute CopyQ-aligned focus-restore wait + terminal-aware auto-paste sequence.
pub fn execute_wayland_paste(plan: &PastePlan) -> Result<PasteOutcome, ClipboardError> {
    if !plan.activate_pastes {
        return Ok(PasteOutcome::SkippedDisabled);
    }
    if plan.wait_after_raised_ms > 0 {
        thread::sleep(Duration::from_millis(plan.wait_after_raised_ms.min(2_000)));
    }

    let active = query_active_toplevel().ok().flatten();
    let shortcut = choose_paste_shortcut(active.as_ref(), &plan.paste_ctrl_shift_v_apps);
    send_virtual_paste(shortcut, plan.key_press_time_ms)?;

    Ok(PasteOutcome::Sent {
        shortcut,
        target_app_id: active.map(|a| a.app_id),
    })
}

fn elapsed_ms(t0: Instant) -> u32 {
    t0.elapsed().as_millis().min(u32::MAX as u128) as u32
}

fn create_keymap_memfd(bytes: &[u8]) -> Result<OwnedFd, ClipboardError> {
    let name = CString::new("copyr-vk-keymap").expect("static name has no interior NUL");
    // SAFETY: `name` is a valid NUL-terminated C string passed to Linux `memfd_create`.
    let raw_fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    if raw_fd < 0 {
        return Err(ClipboardError::PipeIo(io::Error::last_os_error()));
    }
    // SAFETY: `memfd_create` succeeded and returned a freshly owned file descriptor.
    let owned = unsafe { OwnedFd::from_raw_fd(raw_fd) };
    let mut file = std::fs::File::from(owned);
    file.write_all(bytes)?;
    file.flush()?;
    // Seek back to offset 0 so the compositor can mmap/read from the start of the keymap.
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(0))?;
    Ok(OwnedFd::from(file))
}

fn state_array_contains_activated(bytes: &[u8]) -> bool {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .any(|chunk| u32::from_ne_bytes(*chunk) == STATE_ACTIVATED)
}

impl Dispatch<wl_registry::WlRegistry, ()> for PasteWaylandState {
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
                "wl_seat" if state.seat.is_none() => {
                    state.seat =
                        Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(9), qh, ()));
                }
                "zwp_virtual_keyboard_manager_v1" if state.vk_manager.is_none() => {
                    state.vk_manager =
                        Some(registry.bind::<ZwpVirtualKeyboardManagerV1, _, _>(name, 1, qh, ()));
                }
                "zwlr_foreign_toplevel_manager_v1" if state.toplevel_manager.is_none() => {
                    state.toplevel_manager =
                        Some(registry.bind::<ZwlrForeignToplevelManagerV1, _, _>(
                            name,
                            version.min(3),
                            qh,
                            (),
                        ));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for PasteWaylandState {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpVirtualKeyboardManagerV1, ()> for PasteWaylandState {
    fn event(
        _: &mut Self,
        _: &ZwpVirtualKeyboardManagerV1,
        _: <ZwpVirtualKeyboardManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpVirtualKeyboardV1, ()> for PasteWaylandState {
    fn event(
        _: &mut Self,
        _: &ZwpVirtualKeyboardV1,
        _: <ZwpVirtualKeyboardV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for PasteWaylandState {
    fn event(
        state: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } = event {
            state.toplevels.entry(toplevel.id()).or_default();
        }
    }

    event_created_child!(PasteWaylandState, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for PasteWaylandState {
    fn event(
        state: &mut Self,
        handle: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                state.toplevels.entry(handle.id()).or_default().app_id = app_id;
            }
            zwlr_foreign_toplevel_handle_v1::Event::Title { title } => {
                state.toplevels.entry(handle.id()).or_default().title = title;
            }
            zwlr_foreign_toplevel_handle_v1::Event::State { state: raw } => {
                state.toplevels.entry(handle.id()).or_default().activated =
                    state_array_contains_activated(&raw);
            }
            zwlr_foreign_toplevel_handle_v1::Event::Closed => {
                state.toplevels.remove(&handle.id());
                handle.destroy();
            }
            _ => {}
        }
    }
}
