//! Pure Wayland screen capture, layer-shell selection overlay, and PNG encoding.

pub mod capture_dispatch;
pub mod capture_state;
pub mod encode;
pub mod frame;
pub mod overlay;
pub mod overlay_dispatch;
pub mod selection;
pub mod shm;
pub mod wayland_capture;

#[cfg(test)]
mod overlay_tests;
#[cfg(test)]
mod tests;

pub const CRATE_NAME: &str = "copyr-screenshot";

pub use encode::{
    capture_screenshot, encode_captured_region, encode_rgba_to_png_fast, EncodedScreenshot,
    ScreenshotMode,
};
pub use frame::{
    apply_output_transform, convert_shm_to_rgba, crop_rgba, pixel_format_from_wl,
    pixel_format_to_wl, select_best_shm_format, transform_from_wl, CaptureProtocol, CapturedFrame,
    OutputInfo, OutputTransform, PixelFormat, PixelRect, ScreenshotError,
};
pub use overlay::{select_region_on_frame, try_acquire_overlay_slot};
pub use selection::{
    default_overlay_options, logical_drag_to_physical_rect, precompute_backdrop,
    render_overlay_frame, step_selection, DragState, OverlayOptions, PrecomputedBackdrop,
    SelectionEvent, SelectionTransition, DEFAULT_MIN_SELECTION_PX,
};
pub use shm::{
    create_shm_mapping, create_wl_shm_buffer, mapping_as_mut_slice, mapping_as_slice, ShmMapping,
};
pub use wayland_capture::{capture_output_frame, enumerate_outputs};
