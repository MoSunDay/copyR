//! Pure-Rust SNI (`org.kde.StatusNotifierItem`) + `com.canonical.dbusmenu` tray service (`zbus`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};

use thiserror::Error;
use zbus::blocking::Connection;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Structure, Value};

use crate::sni_icon::{
    build_sni_icon_pixmaps, build_tray_menu_entries, tray_action_for_menu_id, TrayAction,
};
use crate::sni_watcher::start_watcher_re_registrator;

type SniPixmap = (i32, i32, Vec<u8>);
type SniToolTip = (String, Vec<SniPixmap>, String, String);
type DbusMenuItem = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

/// Errors raised when registering the SNI tray service on the user session D-Bus.
#[derive(Debug, Error)]
pub enum SniTrayError {
    #[error("session D-Bus error: {0}")]
    Dbus(#[from] zbus::Error),
    #[error("failed to spawn SNI tray thread: {0}")]
    Spawn(String),
}

enum SniControl {
    UpdateStoring(bool),
    Shutdown,
}

/// Handle to a running background SNI + DBusMenu tray service.
pub struct SniTrayHandle {
    ctrl_tx: mpsc::Sender<SniControl>,
    bus_name: String,
    join: Option<JoinHandle<()>>,
}

/// Shared atomic tray state read by D-Bus protocol handlers.
struct SharedTrayState {
    storing_enabled: AtomicBool,
    menu_revision: AtomicU32,
    tx: mpsc::Sender<TrayAction>,
}

struct SniInterface {
    shared: Arc<SharedTrayState>,
}

struct DbusMenuInterface {
    shared: Arc<SharedTrayState>,
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl SniInterface {
    #[zbus(property)]
    fn category(&self) -> &'static str {
        "ApplicationStatus"
    }

    #[zbus(property)]
    fn id(&self) -> &'static str {
        "copyR"
    }

    #[zbus(property)]
    fn title(&self) -> &'static str {
        "copyR"
    }

    #[zbus(property)]
    fn status(&self) -> &'static str {
        "Active"
    }

    #[zbus(property)]
    fn window_id(&self) -> i32 {
        0
    }

    #[zbus(property)]
    fn icon_name(&self) -> &'static str {
        ""
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> &'static str {
        ""
    }

    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<SniPixmap> {
        build_sni_icon_pixmaps(self.shared.storing_enabled.load(Ordering::Relaxed))
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn menu(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from("/MenuBar").expect("static dbus path")
    }

    #[zbus(property)]
    fn tool_tip(&self) -> SniToolTip {
        let active = self.shared.storing_enabled.load(Ordering::Relaxed);
        let subtitle = if active {
            "监听剪贴板中（左键切换主窗口，右键菜单）"
        } else {
            "已暂停剪贴板监控（右键或 Ctrl+Shift+X 恢复）"
        };
        (
            String::new(),
            Vec::new(),
            String::from("copyR"),
            String::from(subtitle),
        )
    }

    fn activate(&self, _x: i32, _y: i32) {
        let _ = self.shared.tx.send(TrayAction::ToggleMainWindow);
    }

    fn secondary_activate(&self, _x: i32, _y: i32) {
        let _ = self.shared.tx.send(TrayAction::ToggleStoring);
    }

    fn context_menu(&self, _x: i32, _y: i32) {
        let _ = self.shared.tx.send(TrayAction::ShowQuickMenu);
    }

    fn scroll(&self, _delta: i32, _orientation: &str) {}

    #[zbus(signal)]
    async fn new_icon(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_tool_tip(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_status(emitter: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl DbusMenuInterface {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn status(&self) -> &'static str {
        "normal"
    }

    #[zbus(property)]
    fn text_direction(&self) -> &'static str {
        "ltr"
    }

    fn get_layout(
        &self,
        parent_id: i32,
        _recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> (u32, DbusMenuItem) {
        let rev = self.shared.menu_revision.load(Ordering::Relaxed);
        let active = self.shared.storing_enabled.load(Ordering::Relaxed);
        (rev, build_dbusmenu_root(parent_id, active))
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        _property_names: Vec<String>,
    ) -> Vec<(i32, HashMap<String, OwnedValue>)> {
        let active = self.shared.storing_enabled.load(Ordering::Relaxed);
        let entries = build_tray_menu_entries(active);
        entries
            .into_iter()
            .filter(|e| ids.is_empty() || ids.contains(&e.id))
            .map(|e| (e.id, entry_props(&e.label, e.is_separator)))
            .collect()
    }

    fn get_property(&self, id: i32, name: String) -> OwnedValue {
        let active = self.shared.storing_enabled.load(Ordering::Relaxed);
        let entry = build_tray_menu_entries(active)
            .into_iter()
            .find(|e| e.id == id);
        let Some(entry) = entry else {
            return OwnedValue::from(zbus::zvariant::Str::from(""));
        };
        entry_props(&entry.label, entry.is_separator)
            .remove(&name)
            .unwrap_or_else(|| OwnedValue::from(zbus::zvariant::Str::from("")))
    }

    fn event(&self, id: i32, event_id: String, _data: OwnedValue, _timestamp: u32) {
        if event_id == "clicked" {
            if let Some(action) = tray_action_for_menu_id(id) {
                let _ = self.shared.tx.send(action);
            }
        }
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    #[zbus(signal)]
    async fn layout_updated(
        emitter: &SignalEmitter<'_>,
        revision: u32,
        parent: i32,
    ) -> zbus::Result<()>;
}

fn entry_props(label: &str, is_separator: bool) -> HashMap<String, OwnedValue> {
    let mut props = HashMap::new();
    if is_separator {
        props.insert(
            String::from("type"),
            OwnedValue::from(zbus::zvariant::Str::from("separator")),
        );
    } else {
        props.insert(
            String::from("label"),
            OwnedValue::from(zbus::zvariant::Str::from(label.to_string())),
        );
        props.insert(String::from("enabled"), OwnedValue::from(true));
        props.insert(String::from("visible"), OwnedValue::from(true));
    }
    props
}

fn build_dbusmenu_root(parent_id: i32, storing_enabled: bool) -> DbusMenuItem {
    if parent_id != 0 {
        return (parent_id, HashMap::new(), Vec::new());
    }
    let mut root_props = HashMap::new();
    root_props.insert(
        String::from("children-display"),
        OwnedValue::from(zbus::zvariant::Str::from("submenu")),
    );
    let children = build_tray_menu_entries(storing_enabled)
        .into_iter()
        .map(|entry| {
            let props = entry_props(&entry.label, entry.is_separator);
            let empty_children: Vec<Value<'_>> = Vec::new();
            let tup = Structure::from((entry.id, props, empty_children));
            Value::from(tup)
                .try_to_owned()
                .expect("dbusmenu child struct")
        })
        .collect();
    (0, root_props, children)
}

/// Spawn the SNI + DBusMenu tray service on a background thread and register it with
/// `org.kde.StatusNotifierWatcher` (`m0-panel` / XFCE / KDE).
pub fn spawn_sni_tray(
    storing_enabled: bool,
    tx: mpsc::Sender<TrayAction>,
) -> Result<SniTrayHandle, SniTrayError> {
    static INSTANCE_SEQ: AtomicU32 = AtomicU32::new(1);
    let seq = INSTANCE_SEQ.fetch_add(1, Ordering::Relaxed);
    let bus_name = format!("org.kde.StatusNotifierItem-{}-{seq}", std::process::id());
    let shared = Arc::new(SharedTrayState {
        storing_enabled: AtomicBool::new(storing_enabled),
        menu_revision: AtomicU32::new(1),
        tx,
    });
    let (ctrl_tx, ctrl_rx) = mpsc::channel::<SniControl>();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), SniTrayError>>();
    let bus_clone = bus_name.clone();

    let join = thread::Builder::new()
        .name(String::from("copyr-sni-tray"))
        .spawn(move || run_sni_thread(&bus_clone, shared, ctrl_rx, ready_tx))
        .map_err(|e| SniTrayError::Spawn(e.to_string()))?;

    match ready_rx.recv() {
        Ok(Ok(())) => Ok(SniTrayHandle {
            ctrl_tx,
            bus_name,
            join: Some(join),
        }),
        Ok(Err(err)) => {
            let _ = join.join();
            Err(err)
        }
        Err(_) => {
            let _ = join.join();
            Err(SniTrayError::Spawn(String::from(
                "SNI thread exited before initialization",
            )))
        }
    }
}

/// Return the well-known D-Bus name owned by this SNI tray instance.
pub fn sni_bus_name(handle: &SniTrayHandle) -> &str {
    &handle.bus_name
}

/// Update the tray icon & menu label immediately when clipboard monitoring is paused or resumed.
pub fn update_sni_storing_state(handle: &SniTrayHandle, storing_enabled: bool) {
    let _ = handle
        .ctrl_tx
        .send(SniControl::UpdateStoring(storing_enabled));
}

/// Stop the background SNI tray thread and release its D-Bus name cleanly.
pub fn shutdown_sni_tray(mut handle: SniTrayHandle) {
    let _ = handle.ctrl_tx.send(SniControl::Shutdown);
    if let Some(join) = handle.join.take() {
        let _ = join.join();
    }
}

fn run_sni_thread(
    bus_name: &str,
    shared: Arc<SharedTrayState>,
    ctrl_rx: mpsc::Receiver<SniControl>,
    ready_tx: mpsc::Sender<Result<(), SniTrayError>>,
) {
    let conn = match Connection::session() {
        Ok(c) => c,
        Err(err) => {
            let _ = ready_tx.send(Err(SniTrayError::Dbus(err)));
            return;
        }
    };
    let sni = SniInterface {
        shared: Arc::clone(&shared),
    };
    let menu = DbusMenuInterface {
        shared: Arc::clone(&shared),
    };
    if let Err(err) = conn.object_server().at("/StatusNotifierItem", sni) {
        let _ = ready_tx.send(Err(SniTrayError::Dbus(err)));
        return;
    }
    if let Err(err) = conn.object_server().at("/MenuBar", menu) {
        let _ = ready_tx.send(Err(SniTrayError::Dbus(err)));
        return;
    }
    if let Err(err) = conn.request_name(bus_name) {
        let _ = ready_tx.send(Err(SniTrayError::Dbus(err)));
        return;
    }
    let stop_flag = Arc::new(AtomicBool::new(false));
    let watcher_join = start_watcher_re_registrator(&conn, bus_name, Arc::clone(&stop_flag));
    let _ = ready_tx.send(Ok(()));

    while let Ok(cmd) = ctrl_rx.recv() {
        match cmd {
            SniControl::UpdateStoring(enabled) => {
                shared.storing_enabled.store(enabled, Ordering::Relaxed);
                let rev = shared.menu_revision.fetch_add(1, Ordering::Relaxed) + 1;
                emit_tray_refresh_signals(&conn, rev);
            }
            SniControl::Shutdown => break,
        }
    }

    stop_flag.store(true, Ordering::Relaxed);
    let _ = zbus::block_on(conn.inner().clone().close());
    if let Some(join) = watcher_join {
        let _ = join.join();
    }
}

fn emit_tray_refresh_signals(conn: &Connection, rev: u32) {
    if let Ok(iface) = conn
        .object_server()
        .interface::<_, SniInterface>("/StatusNotifierItem")
    {
        let _ = zbus::block_on(SniInterface::new_icon(iface.signal_emitter()));
        let _ = zbus::block_on(SniInterface::new_tool_tip(iface.signal_emitter()));
        let _ = zbus::block_on(SniInterface::new_status(iface.signal_emitter(), "Active"));
    }
    if let Ok(menu_iface) = conn
        .object_server()
        .interface::<_, DbusMenuInterface>("/MenuBar")
    {
        let _ = zbus::block_on(DbusMenuInterface::layout_updated(
            menu_iface.signal_emitter(),
            rev,
            0,
        ));
    }
}
