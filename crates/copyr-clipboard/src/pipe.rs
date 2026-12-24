//! Non-blocking POSIX pipe helpers for Wayland clipboard offer reading and async serving.

use std::io::{self, Read};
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

        let wait_ms = remaining.as_millis().clamp(1, i32::MAX as u128) as i32;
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

        let n = match file.read(&mut chunk) {
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(ClipboardError::PipeIo(err)),
        };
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

/// Maximum payload size attempted inline on the Wayland dispatch thread before spawning a writer thread.
pub const INLINE_PIPE_WRITE_MAX_BYTES: usize = 64 * 1024;

/// Try writing a small payload (`<= 64 KiB`) to a peer pipe inline with `O_NONBLOCK` and zero thread spawn.
/// Returns `Ok(())` when fully written (or peer closed), or `Err((fd, written))` when a background thread
/// is needed to stream the remaining bytes.
pub fn try_write_nonblocking_inline(
    write_fd: OwnedFd,
    bytes: &[u8],
) -> Result<(), (OwnedFd, usize)> {
    if bytes.is_empty() {
        return Ok(());
    }
    if bytes.len() > INLINE_PIPE_WRITE_MAX_BYTES {
        return Err((write_fd, 0));
    }
    let raw_fd = write_fd.as_raw_fd();
    // SAFETY: `raw_fd` is owned by `write_fd`.
    let flags = unsafe { libc::fcntl(raw_fd, libc::F_GETFL) };
    if flags >= 0 && (flags & libc::O_NONBLOCK) == 0 {
        // SAFETY: setting `O_NONBLOCK` on owned pipe fd.
        let _ = unsafe { libc::fcntl(raw_fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
    }
    let mut written = 0usize;
    while written < bytes.len() {
        // SAFETY: `raw_fd` is owned by `write_fd` and slice bounds are valid.
        let n = unsafe {
            libc::write(
                raw_fd,
                bytes.as_ptr().add(written).cast(),
                bytes.len() - written,
            )
        };
        if n > 0 {
            written += n as usize;
            continue;
        }
        if n == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        match err.kind() {
            io::ErrorKind::Interrupted => continue,
            io::ErrorKind::WouldBlock => return Err((write_fd, written)),
            _ => return Ok(()),
        }
    }
    Ok(())
}

/// Write all `bytes` to `write_fd` reliably even when the peer sets `O_NONBLOCK`
/// (as wlroots' XWayland `INCR` clipboard bridge does for >64 KiB PNG transfers).
pub fn write_all_nonblocking_fd(
    write_fd: OwnedFd,
    bytes: &[u8],
    timeout: Duration,
) -> io::Result<()> {
    write_slice_nonblocking_fd(write_fd, bytes, 0, timeout)
}

/// Write `bytes[start_offset..]` to `write_fd` reliably with `O_NONBLOCK` and `timeout`.
pub fn write_slice_nonblocking_fd(
    write_fd: OwnedFd,
    bytes: &[u8],
    start_offset: usize,
    timeout: Duration,
) -> io::Result<()> {
    let raw_fd = write_fd.as_raw_fd();
    // Enforce O_NONBLOCK so a stalled peer on a blocking pipe can never bypass `timeout`.
    // SAFETY: `raw_fd` is owned by `write_fd`.
    let flags = unsafe { libc::fcntl(raw_fd, libc::F_GETFL) };
    if flags >= 0 && (flags & libc::O_NONBLOCK) == 0 {
        // SAFETY: setting `O_NONBLOCK` on owned pipe fd.
        let _ = unsafe { libc::fcntl(raw_fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
    }
    let deadline = Instant::now() + timeout;
    let mut offset = start_offset.min(bytes.len());

    while offset < bytes.len() {
        // SAFETY: `raw_fd` is owned by `write_fd` and slice bounds are valid.
        let n = unsafe {
            libc::write(
                raw_fd,
                bytes.as_ptr().add(offset).cast(),
                bytes.len() - offset,
            )
        };
        if n > 0 {
            offset += n as usize;
            continue;
        }
        if n == 0 {
            break;
        }
        let err = io::Error::last_os_error();
        match err.kind() {
            io::ErrorKind::Interrupted => continue,
            io::ErrorKind::WouldBlock => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "clipboard send timed out waiting for peer to drain pipe",
                    ));
                }
                let wait_ms = remaining.as_millis().min(i32::MAX as u128) as i32;
                let mut pfd = libc::pollfd {
                    fd: raw_fd,
                    events: libc::POLLOUT,
                    revents: 0,
                };
                // SAFETY: `pfd` is a valid stack `pollfd` referencing `raw_fd`.
                let rc = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
                if rc < 0 {
                    let perr = io::Error::last_os_error();
                    if perr.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(perr);
                }
                if rc == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "clipboard send poll timed out",
                    ));
                }
                if (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "clipboard peer closed read end",
                    ));
                }
            }
            _ => return Err(err),
        }
    }
    Ok(())
}

/// Spawn a detached writer thread to stream `bytes` to a peer's Wayland/XWayland pipe fd
/// without blocking the Wayland dispatch loop, handling `O_NONBLOCK` / `EAGAIN` properly.
pub fn spawn_write_fd(write_fd: OwnedFd, bytes: Arc<Vec<u8>>) {
    let _ = thread::Builder::new()
        .name(String::from("copyr-clip-send"))
        .spawn(move || {
            let _ = write_all_nonblocking_fd(write_fd, &bytes, Duration::from_secs(15));
        });
}

#[cfg(test)]
mod inline_tests {
    use super::*;

    #[test]
    fn inline_nonblocking_write_handles_small_and_defers_large_payloads() {
        let (rfd, wfd) = create_cloexec_pipe().expect("pipe");
        let small = b"hello inline wayland clipboard";
        assert!(try_write_nonblocking_inline(wfd, small).is_ok());
        let got = read_fd_with_timeout(rfd, 1024, Duration::from_secs(1)).expect("read");
        assert_eq!(got, small);

        let (_rfd2, wfd2) = create_cloexec_pipe().expect("pipe2");
        let large = vec![0x41u8; INLINE_PIPE_WRITE_MAX_BYTES + 1];
        let deferred = try_write_nonblocking_inline(wfd2, &large);
        assert!(matches!(deferred, Err((_, 0))));
    }
}
