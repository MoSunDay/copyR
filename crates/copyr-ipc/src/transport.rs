//! Unix domain socket IPC server and client with `0600` permissions and clean shutdown.

use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::lock::{ensure_private_ipc_dir, try_acquire_instance_lock, InstanceLock, IpcPaths};
use crate::protocol::{
    decode_ndjson_line, encode_ndjson_line, IpcError, IpcRequest, IpcResponse, MAX_IPC_LINE_BYTES,
};

/// Default client IPC request timeout.
pub const DEFAULT_IPC_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_CONCURRENT_IPC_WORKERS: usize = 16;

/// Running single-instance IPC server handle.
pub struct ServerHandle {
    shutdown: Arc<AtomicBool>,
    socket_path: PathBuf,
    active_workers: Arc<(Mutex<usize>, Condvar)>,
    join: Option<JoinHandle<()>>,
}

struct WorkerSlotGuard {
    active: Arc<(Mutex<usize>, Condvar)>,
}

impl Drop for WorkerSlotGuard {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.active;
        if let Ok(mut count) = lock.lock() {
            *count = count.saturating_sub(1);
            cvar.notify_all();
        }
    }
}

/// Bind a `0600` Unix socket using an already-acquired [`InstanceLock`] and serve IPC requests.
pub fn spawn_ipc_server_with_lock<F>(
    lock: InstanceLock,
    paths: &IpcPaths,
    handler: F,
) -> Result<(InstanceLock, ServerHandle), IpcError>
where
    F: Fn(IpcRequest) -> IpcResponse + Send + Sync + 'static,
{
    if let Some(parent) = paths.socket_path.parent() {
        ensure_private_ipc_dir(parent)?;
    }

    let listener = UnixListener::bind(&paths.socket_path)?;
    fs::set_permissions(&paths.socket_path, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(false)?;

    let shutdown = Arc::new(AtomicBool::new(false));
    let shutdown_worker = Arc::clone(&shutdown);
    let active_workers = Arc::new((Mutex::new(0usize), Condvar::new()));
    let active_for_loop = Arc::clone(&active_workers);
    let socket_path = paths.socket_path.clone();
    let shared_handler = Arc::new(handler);

    let join = thread::Builder::new()
        .name(String::from("copyr-ipc-srv"))
        .spawn(move || {
            run_accept_loop(listener, shutdown_worker, active_for_loop, shared_handler);
        })?;

    Ok((
        lock,
        ServerHandle {
            shutdown,
            socket_path,
            active_workers,
            join: Some(join),
        },
    ))
}

/// Acquire the single-instance lock, bind a `0600` Unix socket, and serve IPC requests in a
/// background thread. Returns `Err(IpcError::AlreadyRunning)` if another daemon is active.
pub fn spawn_ipc_server<F>(
    paths: &IpcPaths,
    handler: F,
) -> Result<(InstanceLock, ServerHandle), IpcError>
where
    F: Fn(IpcRequest) -> IpcResponse + Send + Sync + 'static,
{
    let Some(lock) = try_acquire_instance_lock(paths)? else {
        return Err(IpcError::AlreadyRunning);
    };
    spawn_ipc_server_with_lock(lock, paths, handler)
}

/// Gracefully stop the background IPC server, join its accept thread, and wait briefly
/// for in-flight request workers (such as `copyr exit`) to finish flushing their responses.
pub fn shutdown_ipc_server(mut handle: ServerHandle) {
    handle.shutdown.store(true, Ordering::Release);
    // Wake blocking `accept()` immediately via a lightweight local connect.
    let _ = UnixStream::connect(&handle.socket_path);
    if let Some(join) = handle.join.take() {
        let _ = join.join();
    }
    let (lock, cvar) = &*handle.active_workers;
    let deadline = Instant::now() + Duration::from_millis(500);
    if let Ok(mut guard) = lock.lock() {
        while *guard > 0 {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            match cvar.wait_timeout(guard, rem) {
                Ok((next, res)) => {
                    guard = next;
                    if res.timed_out() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    }
}

/// Send one [`IpcRequest`] to a running copyR daemon over Unix domain socket and decode its response.
pub fn send_ipc_request(
    socket_path: &Path,
    request: &IpcRequest,
    timeout: Duration,
) -> Result<IpcResponse, IpcError> {
    let mut stream = UnixStream::connect(socket_path).map_err(|err| match err.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => {
            IpcError::NotRunning(socket_path.display().to_string())
        }
        _ => IpcError::Io(err),
    })?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;

    let encoded = encode_ndjson_line(request)?;
    stream.write_all(encoded.as_bytes())?;
    stream.flush()?;

    let line = read_bounded_line(&mut stream, MAX_IPC_LINE_BYTES)?;
    decode_ndjson_line(&line)
}

fn run_accept_loop<F>(
    listener: UnixListener,
    shutdown: Arc<AtomicBool>,
    active_workers: Arc<(Mutex<usize>, Condvar)>,
    handler: Arc<F>,
) where
    F: Fn(IpcRequest) -> IpcResponse + Send + Sync + 'static,
{
    for incoming in listener.incoming() {
        if shutdown.load(Ordering::Acquire) {
            break;
        }
        let Ok(stream) = incoming else {
            continue;
        };
        if shutdown.load(Ordering::Acquire) {
            break;
        }
        let reserved = {
            let (lock, _) = &*active_workers;
            if let Ok(mut count) = lock.lock() {
                if *count >= MAX_CONCURRENT_IPC_WORKERS {
                    false
                } else {
                    *count += 1;
                    true
                }
            } else {
                false
            }
        };
        if !reserved {
            write_ipc_response(
                stream,
                &IpcResponse::Error {
                    code: String::from("busy"),
                    message: String::from("too many concurrent IPC requests"),
                },
            );
            continue;
        }
        let h = Arc::clone(&handler);
        let guard = WorkerSlotGuard {
            active: Arc::clone(&active_workers),
        };
        let _ = thread::Builder::new()
            .name(String::from("copyr-ipc-req"))
            .spawn(move || {
                let _slot = guard;
                handle_ipc_stream(stream, h.as_ref());
            });
    }
}

fn handle_ipc_stream<F>(mut stream: UnixStream, handler: &F)
where
    F: Fn(IpcRequest) -> IpcResponse,
{
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    let response = match read_bounded_line(&mut stream, MAX_IPC_LINE_BYTES) {
        Ok(line) if !line.trim().is_empty() => match decode_ndjson_line::<IpcRequest>(&line) {
            Ok(req) => handler(req),
            Err(err) => IpcResponse::Error {
                code: String::from("invalid_request"),
                message: err.to_string(),
            },
        },
        Ok(_) => return,
        Err(err) => IpcResponse::Error {
            code: String::from("read_error"),
            message: err.to_string(),
        },
    };
    write_ipc_response(stream, &response);
}

fn write_ipc_response(mut stream: UnixStream, response: &IpcResponse) {
    match encode_ndjson_line(response) {
        Ok(encoded) => {
            let _ = stream.write_all(encoded.as_bytes());
            let _ = stream.flush();
        }
        Err(err) => {
            let fallback = IpcResponse::Error {
                code: String::from("response_too_large"),
                message: err.to_string(),
            };
            if let Ok(encoded) = encode_ndjson_line(&fallback) {
                let _ = stream.write_all(encoded.as_bytes());
                let _ = stream.flush();
            }
        }
    }
}

fn read_bounded_line(stream: &mut UnixStream, max_bytes: usize) -> Result<String, IpcError> {
    let mut reader = BufReader::new(stream.take((max_bytes + 1) as u64));
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    if n > max_bytes {
        return Err(IpcError::MessageTooLarge(max_bytes));
    }
    Ok(line)
}
