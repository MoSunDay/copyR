//! Unix domain socket IPC server and client with `0600` permissions and clean shutdown.

use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::lock::{try_acquire_instance_lock, InstanceLock, IpcPaths};
use crate::protocol::{
    decode_ndjson_line, encode_ndjson_line, IpcError, IpcRequest, IpcResponse, MAX_IPC_LINE_BYTES,
};

/// Default client IPC request timeout.
pub const DEFAULT_IPC_TIMEOUT: Duration = Duration::from_secs(3);

/// Running single-instance IPC server handle.
pub struct ServerHandle {
    shutdown: Arc<AtomicBool>,
    socket_path: PathBuf,
    join: Option<JoinHandle<()>>,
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

    if let Some(parent) = paths.socket_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let listener = UnixListener::bind(&paths.socket_path)?;
    fs::set_permissions(&paths.socket_path, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(false)?;

    let shutdown = Arc::new(AtomicBool::new(false));
    let shutdown_worker = Arc::clone(&shutdown);
    let socket_path = paths.socket_path.clone();

    let join = thread::Builder::new()
        .name(String::from("copyr-ipc-srv"))
        .spawn(move || {
            run_accept_loop(listener, shutdown_worker, handler);
        })?;

    Ok((
        lock,
        ServerHandle {
            shutdown,
            socket_path,
            join: Some(join),
        },
    ))
}

/// Gracefully stop the background IPC server and join its accept thread.
pub fn shutdown_ipc_server(mut handle: ServerHandle) {
    handle.shutdown.store(true, Ordering::Release);
    // Wake blocking `accept()` immediately via a lightweight local connect.
    let _ = UnixStream::connect(&handle.socket_path);
    if let Some(join) = handle.join.take() {
        let _ = join.join();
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

fn run_accept_loop<F>(listener: UnixListener, shutdown: Arc<AtomicBool>, handler: F)
where
    F: Fn(IpcRequest) -> IpcResponse + Send + Sync + 'static,
{
    for incoming in listener.incoming() {
        if shutdown.load(Ordering::Acquire) {
            break;
        }
        let Ok(mut stream) = incoming else {
            continue;
        };
        if shutdown.load(Ordering::Acquire) {
            break;
        }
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
            Ok(_) => continue,
            Err(err) => IpcResponse::Error {
                code: String::from("read_error"),
                message: err.to_string(),
            },
        };

        if let Ok(encoded) = encode_ndjson_line(&response) {
            let _ = stream.write_all(encoded.as_bytes());
            let _ = stream.flush();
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
