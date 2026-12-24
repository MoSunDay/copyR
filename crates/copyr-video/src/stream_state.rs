//! Internal Wayland stream capture state structs and post-transform output normalization.

use std::collections::HashMap;

use copyr_screenshot::{
    effective_physical_size, OutputInfo, OutputTransform, WlrBufferCandidate,
};
use wayland_client::backend::ObjectId;
use wayland_client::protocol::{wl_output, wl_shm};
use wayland_protocols::ext::image_capture_source::v1::client::ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1;

#[derive(Clone, Debug)]
pub(crate) struct RawStreamOutput {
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

#[derive(Clone, Debug)]
pub(crate) enum ExtFrameFailure {
    BufferConstraints,
    Other(String),
}

#[derive(Default)]
pub(crate) struct ExtStreamState {
    pub width: u32,
    pub height: u32,
    pub shm_formats: Vec<wl_shm::Format>,
    pub shm_formats_collecting: bool,
    pub constraints_done: bool,
    pub constraints_revision: u64,
    pub stopped: bool,
    pub active_frame_id: Option<ObjectId>,
    pub frame_transform: OutputTransform,
    pub damage_rects: Vec<copyr_screenshot::PixelRect>,
    pub frame_ready: bool,
    pub frame_failed: Option<ExtFrameFailure>,
}

#[derive(Default)]
pub(crate) struct WlrStreamState {
    pub active_frame_id: Option<ObjectId>,
    pub buffers: Vec<WlrBufferCandidate>,
    pub buffer_ready: bool,
    pub y_invert: bool,
    pub frame_ready: bool,
    pub frame_failed: bool,
}

#[derive(Default)]
pub(crate) struct StreamState {
    pub shm: Option<wl_shm::WlShm>,
    pub xdg_output_mgr: Option<ZxdgOutputManagerV1>,
    pub ext_capture_mgr: Option<ExtImageCopyCaptureManagerV1>,
    pub ext_source_mgr: Option<ExtOutputImageCaptureSourceManagerV1>,
    pub wlr_screencopy_mgr: Option<ZwlrScreencopyManagerV1>,
    pub wlr_version: u32,
    pub outputs: HashMap<ObjectId, RawStreamOutput>,
    pub output_order: Vec<ObjectId>,
    pub ext: ExtStreamState,
    pub wlr: WlrStreamState,
}

pub(crate) fn finalize_stream_output(raw: &RawStreamOutput) -> OutputInfo {
    let scale_fallback = raw.integer_scale.max(1) as f64;
    let (eff_phys_w, eff_phys_h) =
        effective_physical_size(raw.physical_width, raw.physical_height, raw.transform);
    let logical_w = if raw.logical_width > 0 {
        raw.logical_width
    } else {
        ((eff_phys_w as f64) / scale_fallback).round() as u32
    };
    let logical_h = if raw.logical_height > 0 {
        raw.logical_height
    } else {
        ((eff_phys_h as f64) / scale_fallback).round() as u32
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

pub(crate) fn pick_stream_output<'a>(
    state: &'a StreamState,
    output_name: Option<&str>,
    region_hint: Option<crate::model::LogicalRegion>,
) -> Result<&'a RawStreamOutput, crate::model::VideoError> {
    if let Some(wanted) = output_name {
        return state
            .output_order
            .iter()
            .filter_map(|id| state.outputs.get(id))
            .find(|o| o.name == wanted)
            .ok_or_else(|| {
                crate::model::VideoError::Wayland(format!("output not found: {wanted}"))
            });
    }
    if let Some(region) = region_hint {
        if let Some(found) = state
            .output_order
            .iter()
            .filter_map(|id| state.outputs.get(id))
            .find(|o| {
                let info = finalize_stream_output(o);
                let x1 = info.logical_x.saturating_add(info.logical_width as i32);
                let y1 = info.logical_y.saturating_add(info.logical_height as i32);
                region.x >= info.logical_x
                    && region.x < x1
                    && region.y >= info.logical_y
                    && region.y < y1
            })
        {
            return Ok(found);
        }
    }
    state
        .output_order
        .first()
        .and_then(|id| state.outputs.get(id))
        .ok_or_else(|| {
            crate::model::VideoError::Wayland(String::from("no Wayland outputs available"))
        })
}

#[cfg(test)]
mod region_tests {
    use copyr_screenshot::{OutputInfo, OutputTransform, PixelRect};

    use crate::model::{logical_region_to_physical, parse_region_spec, LogicalRegion};
    use crate::stream_damage::find_output_containing_region;

    #[test]
    fn multi_monitor_negative_and_offset_fixed_region_maps_to_target_output() {
        let reg = parse_region_spec("-1200,100 640x480").expect("negative x");
        assert_eq!(
            reg,
            LogicalRegion {
                x: -1200,
                y: 100,
                width: 640,
                height: 480
            }
        );
        let left = OutputInfo {
            name: String::from("DP-1"),
            description: String::new(),
            logical_x: -1920,
            logical_y: 0,
            logical_width: 1920,
            logical_height: 1080,
            physical_width: 2880,
            physical_height: 1620,
            scale_x: 1.5,
            scale_y: 1.5,
            transform: OutputTransform::Normal,
        };
        let right = OutputInfo {
            name: String::from("DP-2"),
            description: String::new(),
            logical_x: 0,
            logical_y: 0,
            logical_width: 1920,
            logical_height: 1080,
            physical_width: 1920,
            physical_height: 1080,
            scale_x: 1.0,
            scale_y: 1.0,
            transform: OutputTransform::Normal,
        };
        let outputs = [right, left];
        let picked = find_output_containing_region(&outputs, reg).expect("pick left");
        assert_eq!(picked.name, "DP-1");
        let phys = logical_region_to_physical(reg, picked).expect("phys");
        assert_eq!(
            phys,
            PixelRect {
                x: 1080,
                y: 150,
                width: 960,
                height: 720
            }
        );
    }
}
