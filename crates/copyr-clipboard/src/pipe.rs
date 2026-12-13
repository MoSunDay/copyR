//! Non-blocking POSIX pipe helpers for Wayland clipboard offer reading and async serving.

use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::mime::ClipboardError;

/// Create a `CLOEXEC` pipe returning `(read_end, write_end)`.
pub fn create_cloexec_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1i32; 2];
    // SAFETY: `fds` is a valid 2-element stack buffer passed to Linux `pipe2`.
    let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `pipe2` succeeded and returned two freshly allocated owned file descriptors.
    unsafe { Ok((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))) }
}

/// Create a `CLOEXEC | NONBLOCK` wake pipe used to interrupt `poll()` when commands arrive.
pub fn create_wake_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1i32; 2];
    // SAFETY: `fds` is a valid 2-element stack buffer passed to Linux `pipe2`.
    let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `pipe2` succeeded and returned two freshly allocated owned file descriptors.
    unsafe { Ok((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))) }
}

/// Write a single wake byte to a non-blocking wake pipe (best-effort).
pub fn signal_wake_fd(fd: RawFd) {
    let byte = [1u8; 1];
    // SAFETY: `fd` is a valid open wake pipe write-end with `O_NONBLOCK`.
    let _ = unsafe { libc::write(fd, byte.as_ptr().cast(), 1) };
}

/// Drain all pending bytes from a non-blocking wake pipe.
pub fn drain_wake_fd(fd: RawFd) {
    let mut buf = [0u8; 64];
    loop {
        // SAFETY: `fd` is a valid open wake pipe read-end with `O_NONBLOCK`.
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            break;
        }
    }
}

/// Poll two file descriptors (`fd_a`, `fd_b`) until readable or `timeout_ms` elapses.
/// Returns `(a_readable, b_readable)`.
pub fn poll_two_fds(fd_a: RawFd, fd_b: RawFd, timeout_ms: i32) -> io::Result<(bool, bool)> {
    let mut pfds = [
        libc::pollfd {
            fd: fd_a,
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            fd: fd_b,
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    loop {
        // SAFETY: `pfds` is a valid 2-element `pollfd` array.
        let rc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, timeout_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        return Ok((
            (pfds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0,
            (pfds[1].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0,
        ));
    }
}

/// Read all bytes from `read_fd` until EOF, enforcing both `max_bytes` and a hard `timeout`.
pub fn read_fd_with_timeout(
    read_fd: OwnedFd,
    max_bytes: usize,
    timeout: Duration,
) -> Result<Vec<u8>, ClipboardError> {
    let raw_fd = read_fd.as_raw_fd();
    let deadline = Instant::now() + timeout;
    let mut file = std::fs::File::from(read_fd);
    let mut out = Vec::new();
    let mut chunk = [0u8; 16 * 1024];

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(ClipboardError::ReadTimeout(timeout.as_millis() as u64));
        }

        let wait_ms = remaining.as_millis().min(i32::MAX as u128) as i32;
        let mut pfd = libc::pollfd {
            fd: raw_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` is a valid stack `pollfd` referencing `raw_fd` owned by `file`.
        let rc = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(ClipboardError::PipeIo(err));
        }
        if rc == 0 {
            return Err(ClipboardError::ReadTimeout(timeout.as_millis() as u64));
        }

        let n = file.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > max_bytes {
            return Err(ClipboardError::PayloadTooLarge(max_bytes));
        }
        out.extend_from_slice(&chunk[..n]);
    }

    Ok(out)
}

/// Spawn a detached writer thread to stream `bytes` to a peer's Wayland pipe fd without blocking
/// the Wayland dispatch loop. Silently exits on `BrokenPipe` if the peer closes early.
pub fn spawn_write_fd(write_fd: OwnedFd, bytes: Arc<Vec<u8>>) {
    let _ = thread::Builder::new()
        .name(String::from("copyr-clip-send"))
        .spawn(move || {
            let mut file = std::fs::File::from(write_fd);
            let _ = file.write_all(&bytes);
            let _ = file.flush();
        });
}
