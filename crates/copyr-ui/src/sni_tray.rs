//! Pure-Rust SNI (`org.kde.StatusNotifierItem`) + `com.canonical.dbusmenu` tray service (`zbus`).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};

use thiserror::Error;
use zbus::blocking::Connection;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::OwnedObjectPath;

use crate::sni_dbusmenu::{DbusMenuInterface, SharedTrayState};
use crate::sni_icon::{build_sni_icon_pixmaps_with_recording, TrayAction};
use crate::sni_watcher::start_watcher_re_registrator;

type SniPixmap = (i32, i32, Vec<u8>);
type SniToolTip = (String, Vec<SniPixmap>, String, String);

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
    UpdateRecording(bool),
    Shutdown,
}

/// Handle to a running background SNI + DBusMenu tray service.
pub struct SniTrayHandle {
    ctrl_tx: mpsc::Sender<SniControl>,
    bus_name: String,
    join: Option<JoinHandle<()>>,
}

struct SniInterface {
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
        let storing = self.shared.storing_enabled.load(Ordering::Relaxed);
        let recording = self.shared.recording_active.load(Ordering::Relaxed);
        build_sni_icon_pixmaps_with_recording(storing, recording)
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
        let recording = self.shared.recording_active.load(Ordering::Relaxed);
        let subtitle = if recording {
            "正在录屏生成 MP4（右键停止或按 Ctrl+Alt+R）"
        } else if active {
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
        recording_active: AtomicBool::new(false),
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

/// Update the tray icon & menu label immediately when video recording starts or finishes.
pub fn update_sni_recording_state(handle: &SniTrayHandle, recording_active: bool) {
    let _ = handle
        .ctrl_tx
        .send(SniControl::UpdateRecording(recording_active));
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
            SniControl::UpdateRecording(recording) => {
                shared.recording_active.store(recording, Ordering::Relaxed);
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
