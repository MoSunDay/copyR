//! Single-instance advisory `flock` lock and XDG runtime Unix socket path resolution.

use std::env;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::protocol::IpcError;

/// Socket and lock file paths for a copyR single-instance daemon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IpcPaths {
    pub socket_path: PathBuf,
    pub lock_path: PathBuf,
}

/// RAII handle holding an exclusive non-blocking `flock` on `copyr.lock`.
/// Dropping this handle releases the kernel lock and cleans up the owned socket path.
pub struct InstanceLock {
    _file: File,
    socket_path: PathBuf,
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket_path);
    }
}

/// Resolve default runtime IPC paths (`$XDG_RUNTIME_DIR/copyr.{sock,lock}`, falling back to `/tmp`).
pub fn default_ipc_paths() -> Result<IpcPaths, IpcError> {
    if let Ok(xdg) = env::var("XDG_RUNTIME_DIR") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return Ok(ipc_paths_in_dir(Path::new(trimmed)));
        }
    }
    // SAFETY: `getuid` is always safe to call on Linux.
    let uid = unsafe { libc::getuid() };
    let dir = env::temp_dir().join(format!("copyr-run-{uid}"));
    Ok(ipc_paths_in_dir(&dir))
}

/// Construct isolated [`IpcPaths`] inside a given runtime directory (ideal for tests).
pub fn ipc_paths_in_dir(dir: &Path) -> IpcPaths {
    IpcPaths {
        socket_path: dir.join("copyr.sock"),
        lock_path: dir.join("copyr.lock"),
    }
}

/// Ensure an IPC runtime directory exists, is not a symlink, is owned by the current UID,
/// and has private `0700` permissions (never world/group traversable).
pub(crate) fn ensure_private_ipc_dir(dir: &Path) -> Result<(), IpcError> {
    // SAFETY: `getuid` is always safe to call on Linux.
    let my_uid = unsafe { libc::getuid() };
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(IpcError::Io(std::io::Error::new(
                    ErrorKind::PermissionDenied,
                    format!(
                        "IPC runtime path is not a real directory: {}",
                        dir.display()
                    ),
                )));
            }
            if meta.uid() != my_uid {
                return Err(IpcError::Io(std::io::Error::new(
                    ErrorKind::PermissionDenied,
                    format!(
                        "IPC runtime directory not owned by uid {my_uid}: {}",
                        dir.display()
                    ),
                )));
            }
            if (meta.mode() & 0o077) != 0 {
                fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
            }
            Ok(())
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
            Ok(())
        }
        Err(err) => Err(IpcError::Io(err)),
    }
}

/// Atomically acquire the single-instance process lock via `flock(LOCK_EX | LOCK_NB)`.
/// Returns `Ok(None)` if another live daemon currently holds the lock.
/// If acquired and a stale dead socket file remains on disk, it is removed safely.
pub fn try_acquire_instance_lock(paths: &IpcPaths) -> Result<Option<InstanceLock>, IpcError> {
    if let Some(parent) = paths.lock_path.parent() {
        ensure_private_ipc_dir(parent)?;
    }

    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .open(&paths.lock_path)?;
    let _ = fs::set_permissions(&paths.lock_path, fs::Permissions::from_mode(0o600));

    // SAFETY: `file.as_raw_fd()` is a valid open file descriptor for Linux `flock`.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::WouldBlock
            || err.raw_os_error() == Some(libc::EWOULDBLOCK)
        {
            return Ok(None);
        }
        return Err(IpcError::Io(err));
    }

    // Record owning PID for human diagnostics (best-effort).
    let _ = file.set_len(0);
    let _ = writeln!(file, "{}", std::process::id());
    let _ = file.flush();

    // Since we hold the exclusive flock, any pre-existing socket file is guaranteed stale.
    if paths.socket_path.exists() {
        let _ = fs::remove_file(&paths.socket_path);
    }

    Ok(Some(InstanceLock {
        _file: file,
        socket_path: paths.socket_path.clone(),
    }))
}
