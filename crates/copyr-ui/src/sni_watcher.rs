//! Dynamic `org.kde.StatusNotifierWatcher` registration and `NameOwnerChanged` re-registration.
//!
//! Ensures copyR stays visible in top-bar system trays (`m0-panel` / KDE / XFCE / Waybar)
//! even when copyR starts before the panel during login or when the panel restarts later.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use zbus::blocking::proxy::SignalIterator;
use zbus::blocking::{Connection, Proxy};

/// Well-known D-Bus name of the StatusNotifierWatcher service.
pub const WATCHER_BUS_NAME: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_OBJECT_PATH: &str = "/StatusNotifierWatcher";
const WATCHER_IFACE: &str = "org.kde.StatusNotifierWatcher";

const DBUS_BUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_OBJECT_PATH: &str = "/org/freedesktop/DBus";
const DBUS_IFACE: &str = "org.freedesktop.DBus";

const RETRY_DELAYS_MS: &[u64] = &[50, 150, 400];

/// Pure predicate deciding whether a D-Bus `NameOwnerChanged` event requires re-registering
/// our SNI item with `org.kde.StatusNotifierWatcher`.
pub fn should_reregister_for_owner_change(name: &str, new_owner: &str) -> bool {
    name == WATCHER_BUS_NAME && !new_owner.trim().is_empty()
}

/// Bounded retry backoff schedule (in milliseconds) when a newly started watcher
/// owns `org.kde.StatusNotifierWatcher` slightly before exporting its object path.
pub fn watcher_retry_delays_ms() -> &'static [u64] {
    RETRY_DELAYS_MS
}

/// Register our SNI item with `org.kde.StatusNotifierWatcher` on the same D-Bus connection
/// that owns `bus_name` so the watcher records the matching unique sender name.
pub fn register_with_watcher(conn: &Connection, bus_name: &str) -> Result<(), zbus::Error> {
    let proxy = Proxy::new(conn, WATCHER_BUS_NAME, WATCHER_OBJECT_PATH, WATCHER_IFACE)?;
    proxy
        .call_method("RegisterStatusNotifierItem", &(bus_name,))
        .map(|_| ())
}

/// Attempt SNI watcher registration with bounded backoff while respecting `stop_flag`.
pub fn register_with_watcher_retry(
    conn: &Connection,
    bus_name: &str,
    stop_flag: &AtomicBool,
) -> bool {
    if register_with_watcher(conn, bus_name).is_ok() {
        return true;
    }
    for &delay_ms in watcher_retry_delays_ms() {
        if stop_flag.load(Ordering::Relaxed) {
            return false;
        }
        thread::sleep(Duration::from_millis(delay_ms));
        if stop_flag.load(Ordering::Relaxed) {
            return false;
        }
        if register_with_watcher(conn, bus_name).is_ok() {
            return true;
        }
    }
    false
}

/// Subscribe to `org.freedesktop.DBus.NameOwnerChanged` filtered server-side to
/// `org.kde.StatusNotifierWatcher` BEFORE initial registration (zero boot race window),
/// perform the initial registration attempt, and spawn a background re-registration watcher.
pub fn start_watcher_re_registrator(
    conn: &Connection,
    bus_name: &str,
    stop_flag: Arc<AtomicBool>,
) -> Option<JoinHandle<()>> {
    let signal_iter = subscribe_watcher_owner_changes(conn).ok();
    let initial_ok = register_with_watcher(conn, bus_name).is_ok();
    let signal_iter = signal_iter?;

    let watch_conn = conn.clone();
    let watch_bus = bus_name.to_string();
    thread::Builder::new()
        .name(String::from("copyr-sni-watcher"))
        .spawn(move || {
            run_watcher_loop(&watch_conn, &watch_bus, &stop_flag, signal_iter, initial_ok);
        })
        .ok()
}

fn subscribe_watcher_owner_changes(
    conn: &Connection,
) -> Result<SignalIterator<'static>, zbus::Error> {
    let dbus = Proxy::new(conn, DBUS_BUS_NAME, DBUS_OBJECT_PATH, DBUS_IFACE)?;
    dbus.receive_signal_with_args("NameOwnerChanged", &[(0, WATCHER_BUS_NAME)])
}

fn watcher_has_owner(conn: &Connection) -> bool {
    let Ok(dbus) = Proxy::new(conn, DBUS_BUS_NAME, DBUS_OBJECT_PATH, DBUS_IFACE) else {
        return false;
    };
    dbus.call_method("NameHasOwner", &(WATCHER_BUS_NAME,))
        .ok()
        .and_then(|msg| msg.body().deserialize::<bool>().ok())
        .unwrap_or(false)
}

fn run_watcher_loop(
    conn: &Connection,
    bus_name: &str,
    stop_flag: &AtomicBool,
    signal_iter: SignalIterator<'static>,
    initial_ok: bool,
) {
    if !initial_ok && !stop_flag.load(Ordering::Relaxed) && watcher_has_owner(conn) {
        let _ = register_with_watcher_retry(conn, bus_name, stop_flag);
    }
    for msg in signal_iter {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        let Ok((name, _old_owner, new_owner)) =
            msg.body().deserialize::<(String, String, String)>()
        else {
            continue;
        };
        if should_reregister_for_owner_change(&name, &new_owner) {
            let _ = register_with_watcher_retry(conn, bus_name, stop_flag);
        }
    }
}
