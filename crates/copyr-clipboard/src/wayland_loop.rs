//! Pure Wayland background clipboard monitor and ownership-takeover runtime.

use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use wayland_client::{Connection, EventQueue, QueueHandle};

use crate::mime::{
    ClipboardError, ClipboardEvent, ClipboardPayload, DataControlProtocol, MonitorOptions,
};
use crate::pipe::{create_wake_pipe, drain_wake_fd, poll_two_fds, signal_wake_fd};
use crate::wayland_offer::process_pending_selection;
use crate::wayland_state::{empty_loop_state, publish_selection, AnyDevice, AnyManager, LoopState};

enum WorkerCommand {
    SetContent {
        payload: ClipboardPayload,
        reply: Sender<Result<(), ClipboardError>>,
    },
    ReadCurrent {
        reply: Sender<Option<ClipboardPayload>>,
    },
    Shutdown,
}

const CLIPBOARD_CMD_TIMEOUT_MS: u64 = 3_000;

/// Cloneable lightweight client handle for sending commands to the clipboard worker lock-free.
#[derive(Clone)]
pub struct ClipboardClient {
    cmd_tx: Sender<WorkerCommand>,
    wake_tx: Arc<OwnedFd>,
}

/// Handle to a running pure Wayland clipboard monitor/owner background worker.
pub struct ClipboardHandle {
    protocol: DataControlProtocol,
    client: ClipboardClient,
    join: Option<JoinHandle<()>>,
}

/// Clone a lightweight [`ClipboardClient`] that can be used outside daemon state locks.
pub fn clipboard_client(handle: &ClipboardHandle) -> ClipboardClient {
    handle.client.clone()
}

/// Return the Wayland protocol negotiated by a running clipboard handle.
pub fn active_protocol(handle: &ClipboardHandle) -> DataControlProtocol {
    handle.protocol
}

/// Spawn the pure Wayland clipboard monitor and ownership server on a dedicated background thread.
pub fn spawn_wayland_clipboard(
    options: MonitorOptions,
    event_tx: Sender<ClipboardEvent>,
) -> Result<ClipboardHandle, ClipboardError> {
    let (wake_rx, wake_tx) = create_wake_pipe()?;
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<DataControlProtocol, ClipboardError>>();

    let join = thread::Builder::new()
        .name(String::from("copyr-wl-clip"))
        .spawn(move || {
            run_worker_thread(options, cmd_rx, wake_rx, event_tx, ready_tx);
        })?;

    let protocol = ready_rx
        .recv()
        .map_err(|_| ClipboardError::Disconnected)??;

    Ok(ClipboardHandle {
        protocol,
        client: ClipboardClient {
            cmd_tx,
            wake_tx: Arc::new(wake_tx),
        },
        join: Some(join),
    })
}

/// Write a payload using a cloneable [`ClipboardClient`] with bounded worker reply timeout.
pub fn set_clipboard_payload_via(
    client: &ClipboardClient,
    payload: ClipboardPayload,
) -> Result<(), ClipboardError> {
    let (reply_tx, reply_rx) = mpsc::channel();
    client
        .cmd_tx
        .send(WorkerCommand::SetContent {
            payload,
            reply: reply_tx,
        })
        .map_err(|_| ClipboardError::Disconnected)?;
    signal_wake_fd(client.wake_tx.as_raw_fd());
    match reply_rx.recv_timeout(Duration::from_millis(CLIPBOARD_CMD_TIMEOUT_MS)) {
        Ok(res) => res,
        Err(RecvTimeoutError::Timeout) => {
            Err(ClipboardError::ReadTimeout(CLIPBOARD_CMD_TIMEOUT_MS))
        }
        Err(RecvTimeoutError::Disconnected) => Err(ClipboardError::Disconnected),
    }
}

/// Query the latest cached/owned clipboard payload using a cloneable [`ClipboardClient`].
pub fn read_current_payload_via(
    client: &ClipboardClient,
) -> Result<Option<ClipboardPayload>, ClipboardError> {
    let (reply_tx, reply_rx) = mpsc::channel();
    client
        .cmd_tx
        .send(WorkerCommand::ReadCurrent { reply: reply_tx })
        .map_err(|_| ClipboardError::Disconnected)?;
    signal_wake_fd(client.wake_tx.as_raw_fd());
    match reply_rx.recv_timeout(Duration::from_millis(CLIPBOARD_CMD_TIMEOUT_MS)) {
        Ok(payload) => Ok(payload),
        Err(RecvTimeoutError::Timeout) => {
            Err(ClipboardError::ReadTimeout(CLIPBOARD_CMD_TIMEOUT_MS))
        }
        Err(RecvTimeoutError::Disconnected) => Err(ClipboardError::Disconnected),
    }
}

/// Write a text or PNG image payload to the Wayland clipboard and take ownership.
pub fn set_clipboard_payload(
    handle: &ClipboardHandle,
    payload: ClipboardPayload,
) -> Result<(), ClipboardError> {
    set_clipboard_payload_via(&handle.client, payload)
}

/// Query the latest cached/owned clipboard payload snapshot (`Ctrl+Shift+C`).
pub fn read_current_payload(
    handle: &ClipboardHandle,
) -> Result<Option<ClipboardPayload>, ClipboardError> {
    read_current_payload_via(&handle.client)
}

/// Gracefully stop the Wayland clipboard background worker and join its thread.
pub fn shutdown_clipboard(mut handle: ClipboardHandle) {
    let _ = handle.client.cmd_tx.send(WorkerCommand::Shutdown);
    signal_wake_fd(handle.client.wake_tx.as_raw_fd());
    if let Some(join) = handle.join.take() {
        let _ = join.join();
    }
}

fn run_worker_thread(
    options: MonitorOptions,
    cmd_rx: Receiver<WorkerCommand>,
    wake_rx: OwnedFd,
    event_tx: Sender<ClipboardEvent>,
    ready_tx: Sender<Result<DataControlProtocol, ClipboardError>>,
) {
    let (conn, mut queue, mut state, manager, device, protocol) = match connect_and_bind() {
        Ok(tuple) => tuple,
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    let _ = ready_tx.send(Ok(protocol));
    let qh = queue.handle();
    let mut last_payload: Option<ClipboardPayload> = None;

    process_pending_selection(
        &conn,
        &manager,
        &device,
        &qh,
        &mut state,
        options,
        &mut last_payload,
        &event_tx,
    );

    loop {
        if state.device_finished {
            break;
        }
        if drain_commands(
            &conn,
            &manager,
            &device,
            &qh,
            &mut state,
            &cmd_rx,
            &mut last_payload,
        ) {
            break;
        }
        if conn.flush().is_err() {
            let _ = event_tx.send(ClipboardEvent::Error(String::from("Wayland flush failed")));
            break;
        }

        if let Some(guard) = queue.prepare_read() {
            let wl_fd = guard.connection_fd().as_raw_fd();
            match poll_two_fds(wl_fd, wake_rx.as_raw_fd(), -1) {
                Ok((wl_ready, wake_ready)) => {
                    if wake_ready {
                        drain_wake_fd(wake_rx.as_raw_fd());
                    }
                    if wl_ready {
                        if let Err(err) = guard.read() {
                            let is_would_block = matches!(
                                &err,
                                wayland_client::backend::WaylandError::Io(io_err)
                                    if io_err.kind() == std::io::ErrorKind::WouldBlock
                            );
                            if !is_would_block {
                                let _ = event_tx.send(ClipboardEvent::Error(err.to_string()));
                                break;
                            }
                        }
                    } else {
                        drop(guard);
                    }
                }
                Err(err) => {
                    drop(guard);
                    let _ = event_tx.send(ClipboardEvent::Error(err.to_string()));
                    break;
                }
            }
        }

        if let Err(err) = queue.dispatch_pending(&mut state) {
            let _ = event_tx.send(ClipboardEvent::Error(err.to_string()));
            break;
        }

        process_pending_selection(
            &conn,
            &manager,
            &device,
            &qh,
            &mut state,
            options,
            &mut last_payload,
            &event_tx,
        );
    }
}

type BoundWayland = (
    Connection,
    EventQueue<LoopState>,
    LoopState,
    AnyManager,
    AnyDevice,
    DataControlProtocol,
);

fn connect_and_bind() -> Result<BoundWayland, ClipboardError> {
    let conn = Connection::connect_to_env()
        .map_err(|err| ClipboardError::WaylandConnect(err.to_string()))?;
    let mut queue: EventQueue<LoopState> = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = empty_loop_state();

    conn.display().get_registry(&qh, ());
    queue
        .roundtrip(&mut state)
        .map_err(|err| ClipboardError::WaylandDispatch(err.to_string()))?;

    let seat = state
        .seat
        .clone()
        .ok_or_else(|| ClipboardError::MissingProtocol(String::from("wl_seat")))?;

    let (manager, device, protocol) = if let Some(ext) = state.ext_manager.clone() {
        let dev = ext.get_data_device(&seat, &qh, ());
        (
            AnyManager::Ext(ext),
            AnyDevice::Ext(dev),
            DataControlProtocol::ExtV1,
        )
    } else if let Some(wlr) = state.wlr_manager.clone() {
        let dev = wlr.get_data_device(&seat, &qh, ());
        (
            AnyManager::Wlr(wlr),
            AnyDevice::Wlr(dev),
            DataControlProtocol::WlrV1,
        )
    } else {
        return Err(ClipboardError::MissingProtocol(String::from(
            "ext_data_control_manager_v1 / zwlr_data_control_manager_v1",
        )));
    };

    queue
        .roundtrip(&mut state)
        .map_err(|err| ClipboardError::WaylandDispatch(err.to_string()))?;

    Ok((conn, queue, state, manager, device, protocol))
}

fn drain_commands(
    conn: &Connection,
    manager: &AnyManager,
    device: &AnyDevice,
    qh: &QueueHandle<LoopState>,
    state: &mut LoopState,
    cmd_rx: &Receiver<WorkerCommand>,
    last_payload: &mut Option<ClipboardPayload>,
) -> bool {
    while let Ok(cmd) = cmd_rx.try_recv() {
        match cmd {
            WorkerCommand::SetContent { payload, reply } => {
                *last_payload = Some(payload.clone());
                publish_selection(manager, device, state, qh, payload);
                let res = conn
                    .flush()
                    .map_err(|e| ClipboardError::WaylandDispatch(e.to_string()));
                let _ = reply.send(res);
            }
            WorkerCommand::ReadCurrent { reply } => {
                let _ = reply.send(last_payload.clone());
            }
            WorkerCommand::Shutdown => return true,
        }
    }
    false
}
