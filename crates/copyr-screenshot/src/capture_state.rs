//! Internal Wayland capture session state for `ext_image_copy_capture_v1` and `zwlr_screencopy_v1`.

use std::collections::HashMap;

use wayland_client::backend::ObjectId;
use wayland_client::protocol::{wl_output, wl_shm};
use wayland_protocols::ext::image_capture_source::v1::client::ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1;

use crate::frame::{effective_physical_size, OutputInfo, OutputTransform, WlrBufferCandidate};

/// Per-output metadata accumulated from `wl_output` and `zxdg_output_v1`.
#[derive(Clone, Debug)]
pub(crate) struct RawOutput {
    pub proxy: wl_output::WlOutput,
    pub name: String,
    pub description: String,
    pub logical_x: i32,
    pub logical_y: i32,
    pub logical_width: u32,
    pub logical_height: u32,
    pub physical_width: u32,
    pub physical_height: u32,
    pub integer_scale: i32,
    pub transform: OutputTransform,
}

/// Constraints collected during an `ext_image_copy_capture_session_v1` handshake.
#[derive(Default)]
pub(crate) struct ExtSessionState {
    pub width: u32,
    pub height: u32,
    pub shm_formats: Vec<wl_shm::Format>,
    pub constraints_done: bool,
    pub stopped: bool,
    pub frame_transform: OutputTransform,
    pub frame_ready: bool,
    pub frame_failed: Option<String>,
}

/// Metadata collected during a `zwlr_screencopy_frame_v1` capture.
#[derive(Default)]
pub(crate) struct WlrFrameState {
    pub buffers: Vec<WlrBufferCandidate>,
    pub buffer_ready: bool,
    pub y_invert: bool,
    pub frame_ready: bool,
    pub frame_failed: bool,
}

/// Combined Wayland event-queue state for output discovery and single-frame capture.
#[derive(Default)]
pub(crate) struct CaptureState {
    pub shm: Option<wl_shm::WlShm>,
    pub xdg_output_mgr: Option<ZxdgOutputManagerV1>,
    pub ext_capture_mgr: Option<ExtImageCopyCaptureManagerV1>,
    pub ext_source_mgr: Option<ExtOutputImageCaptureSourceManagerV1>,
    pub wlr_screencopy_mgr: Option<ZwlrScreencopyManagerV1>,
    pub wlr_version: u32,
    pub outputs: HashMap<ObjectId, RawOutput>,
    pub output_order: Vec<ObjectId>,
    pub ext: ExtSessionState,
    pub wlr: WlrFrameState,
}

/// Convert accumulated `wl_output` + `zxdg_output_v1` metadata into a clean [`OutputInfo`].
pub(crate) fn finalize_output_info(raw: &RawOutput) -> OutputInfo {
    let scale_fallback = raw.integer_scale.max(1) as f64;
    let (eff_phys_w, eff_phys_h) =
        effective_physical_size(raw.physical_width, raw.physical_height, raw.transform);
    let logical_w = if raw.logical_width > 0 {
        raw.logical_width
    } else if eff_phys_w > 0 {
        ((eff_phys_w as f64) / scale_fallback).round() as u32
    } else {
        0
    };
    let logical_h = if raw.logical_height > 0 {
        raw.logical_height
    } else if eff_phys_h > 0 {
        ((eff_phys_h as f64) / scale_fallback).round() as u32
    } else {
        0
    };
    let phys_w = if eff_phys_w > 0 {
        eff_phys_w
    } else {
        logical_w
    };
    let phys_h = if eff_phys_h > 0 {
        eff_phys_h
    } else {
        logical_h
    };
    let scale_x = if logical_w > 0 && phys_w > 0 {
        f64::from(phys_w) / f64::from(logical_w)
    } else {
        scale_fallback
    };
    let scale_y = if logical_h > 0 && phys_h > 0 {
        f64::from(phys_h) / f64::from(logical_h)
    } else {
        scale_fallback
    };

    OutputInfo {
        name: raw.name.clone(),
        description: raw.description.clone(),
        logical_x: raw.logical_x,
        logical_y: raw.logical_y,
        logical_width: logical_w,
        logical_height: logical_h,
        physical_width: phys_w,
        physical_height: phys_h,
        scale_x,
        scale_y,
        transform: raw.transform,
    }
}
