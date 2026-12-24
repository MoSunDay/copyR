//! Single-instance Unix socket IPC server and CLI command protocol.

pub mod lock;
pub mod protocol;
pub mod transport;

#[cfg(test)]
mod tests;

pub const CRATE_NAME: &str = "copyr-ipc";

pub use lock::{
    default_ipc_paths, ipc_paths_in_dir, try_acquire_instance_lock, InstanceLock, IpcPaths,
};
pub use protocol::{
    cli_help_text, decode_ndjson_line, encode_ndjson_line, parse_cli_args, CliAction,
    HistorySummary, IpcError, IpcRequest, IpcResponse, MAX_IPC_LINE_BYTES,
};
pub use transport::{
    send_ipc_request, shutdown_ipc_server, spawn_ipc_server, spawn_ipc_server_with_lock,
    ServerHandle, DEFAULT_IPC_TIMEOUT,
};
