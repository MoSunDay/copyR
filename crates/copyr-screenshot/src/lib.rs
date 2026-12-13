//! Pure Wayland screen capture, layer-shell selection overlay, and PNG encoding.

pub mod capture_dispatch;
pub mod capture_state;
pub mod frame;
pub mod shm;
pub mod wayland_capture;

#[cfg(test)]
mod tests;

pub const CRATE_NAME: &str = "copyr-screenshot";

pub use frame::{
    apply_output_transform, convert_shm_to_rgba, crop_rgba, pixel_format_from_wl,
    pixel_format_to_wl, select_best_shm_format, transform_from_wl, CaptureProtocol, CapturedFrame,
    OutputInfo, OutputTransform, PixelFormat, PixelRect, ScreenshotError,
};
pub use shm::{
    create_shm_mapping, create_wl_shm_buffer, mapping_as_mut_slice, mapping_as_slice, ShmMapping,
};
pub use wayland_capture::{capture_output_frame, enumerate_outputs};
