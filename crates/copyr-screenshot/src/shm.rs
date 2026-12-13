//! POSIX `memfd_create` + `mmap` shared-memory buffer helpers for Wayland `wl_shm`.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::ptr::{self, NonNull};
use std::slice;

use wayland_client::protocol::{wl_buffer, wl_shm, wl_shm_pool};
use wayland_client::{Dispatch, QueueHandle};

use crate::frame::ScreenshotError;

/// Memory-mapped shared buffer backed by an anonymous Linux `memfd`.
pub struct ShmMapping {
    pub fd: OwnedFd,
    ptr: NonNull<u8>,
    pub len: usize,
}

impl Drop for ShmMapping {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` and `self.len` were returned by a matching `libc::mmap` call.
        unsafe {
            libc::munmap(self.ptr.as_ptr().cast(), self.len);
        }
    }
}

/// Allocate an anonymous `memfd` sized to `len` bytes and map it read-write in memory.
pub fn create_shm_mapping(name: &str, len: usize) -> Result<ShmMapping, ScreenshotError> {
    if len == 0 {
        return Err(ScreenshotError::InvalidBuffer(String::from(
            "cannot allocate 0-byte shm buffer",
        )));
    }
    let cname = CString::new(name).unwrap_or_else(|_| CString::new("copyr-shm").expect("static"));
    // SAFETY: `cname` is a valid NUL-terminated string passed to Linux `memfd_create`.
    let raw_fd = unsafe { libc::memfd_create(cname.as_ptr(), libc::MFD_CLOEXEC) };
    if raw_fd < 0 {
        return Err(ScreenshotError::ShmIo(io::Error::last_os_error()));
    }
    // SAFETY: `memfd_create` succeeded and returned a freshly owned fd.
    let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

    // SAFETY: `fd` is open and owned; resize to `len` bytes.
    let trunc_rc = unsafe { libc::ftruncate(fd.as_raw_fd(), len as libc::off_t) };
    if trunc_rc != 0 {
        return Err(ScreenshotError::ShmIo(io::Error::last_os_error()));
    }

    // SAFETY: mapping `len` bytes of a valid `ftruncate`d memfd with MAP_SHARED.
    let mapped = unsafe {
        libc::mmap(
            ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd.as_raw_fd(),
            0,
        )
    };
    if mapped == libc::MAP_FAILED {
        return Err(ScreenshotError::ShmIo(io::Error::last_os_error()));
    }

    let ptr = NonNull::new(mapped.cast::<u8>())
        .ok_or_else(|| ScreenshotError::InvalidBuffer(String::from("mmap returned null")))?;

    Ok(ShmMapping { fd, ptr, len })
}

/// Borrow a read-only byte slice of the mapped shared memory.
pub fn mapping_as_slice(mapping: &ShmMapping) -> &[u8] {
    // SAFETY: `mapping.ptr` points to `mapping.len` valid initialized bytes for the lifetime of `mapping`.
    unsafe { slice::from_raw_parts(mapping.ptr.as_ptr(), mapping.len) }
}

/// Borrow a mutable byte slice of the mapped shared memory (for rendering overlays).
pub fn mapping_as_mut_slice(mapping: &mut ShmMapping) -> &mut [u8] {
    // SAFETY: exclusive `&mut ShmMapping` guarantees unique mutable access to `mapping.len` bytes.
    unsafe { slice::from_raw_parts_mut(mapping.ptr.as_ptr(), mapping.len) }
}

/// Create a `(wl_shm_pool, wl_buffer)` pair bound to `mapping`.
pub fn create_wl_shm_buffer<S>(
    shm: &wl_shm::WlShm,
    mapping: &ShmMapping,
    width: i32,
    height: i32,
    stride: i32,
    format: wl_shm::Format,
    qh: &QueueHandle<S>,
) -> (wl_shm_pool::WlShmPool, wl_buffer::WlBuffer)
where
    S: Dispatch<wl_shm_pool::WlShmPool, ()> + Dispatch<wl_buffer::WlBuffer, ()> + 'static,
{
    let pool = shm.create_pool(mapping.fd.as_fd(), mapping.len as i32, qh, ());
    let buffer = pool.create_buffer(0, width, height, stride, format, qh, ());
    (pool, buffer)
}
