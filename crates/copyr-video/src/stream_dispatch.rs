//! Wayland `Dispatch` state for persistent continuous screen capture (`ext` / `wlr`).

use std::collections::HashMap;

use copyr_screenshot::{transform_from_wl, OutputInfo, OutputTransform};
use wayland_client::backend::ObjectId;
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
    ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
    ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1,
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};
use wayland_protocols::xdg::xdg_output::zv1::client::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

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

#[derive(Default)]
pub(crate) struct ExtStreamState {
    pub width: u32,
    pub height: u32,
    pub shm_formats: Vec<wl_shm::Format>,
    pub constraints_done: bool,
    pub constraints_revision: u64,
    pub stopped: bool,
    pub frame_transform: OutputTransform,
    pub frame_ready: bool,
    pub frame_failed: Option<String>,
}

#[derive(Default)]
pub(crate) struct WlrStreamState {
    pub shm_format: Option<wl_shm::Format>,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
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
    pub outputs: HashMap<ObjectId, RawStreamOutput>,
    pub output_order: Vec<ObjectId>,
    pub ext: ExtStreamState,
    pub wlr: WlrStreamState,
}

pub(crate) fn finalize_stream_output(raw: &RawStreamOutput) -> OutputInfo {
    let scale_fallback = raw.integer_scale.max(1) as f64;
    let logical_w = if raw.logical_width > 0 {
        raw.logical_width
    } else {
        ((raw.physical_width as f64) / scale_fallback).round() as u32
    };
    let logical_h = if raw.logical_height > 0 {
        raw.logical_height
    } else {
        ((raw.physical_height as f64) / scale_fallback).round() as u32
    };
    let phys_w = if raw.physical_width > 0 {
        raw.physical_width
    } else {
        logical_w
    };
    let phys_h = if raw.physical_height > 0 {
        raw.physical_height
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

impl Dispatch<wl_registry::WlRegistry, ()> for StreamState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_shm" if state.shm.is_none() => {
                    state.shm =
                        Some(registry.bind::<wl_shm::WlShm, _, _>(name, version.min(2), qh, ()));
                }
                "wl_output" => {
                    let output =
                        registry.bind::<wl_output::WlOutput, _, _>(name, version.min(4), qh, ());
                    let id = output.id();
                    state.output_order.push(id.clone());
                    state.outputs.insert(
                        id,
                        RawStreamOutput {
                            proxy: output,
                            name: String::new(),
                            description: String::new(),
                            logical_x: 0,
                            logical_y: 0,
                            logical_width: 0,
                            logical_height: 0,
                            physical_width: 0,
                            physical_height: 0,
                            integer_scale: 1,
                            transform: OutputTransform::Normal,
                        },
                    );
                }
                "zxdg_output_manager_v1" if state.xdg_output_mgr.is_none() => {
                    state.xdg_output_mgr = Some(registry.bind::<ZxdgOutputManagerV1, _, _>(
                        name,
                        version.min(3),
                        qh,
                        (),
                    ));
                }
                "ext_image_copy_capture_manager_v1" if state.ext_capture_mgr.is_none() => {
                    state.ext_capture_mgr =
                        Some(registry.bind::<ExtImageCopyCaptureManagerV1, _, _>(name, 1, qh, ()));
                }
                "ext_output_image_capture_source_manager_v1" if state.ext_source_mgr.is_none() => {
                    state.ext_source_mgr =
                        Some(registry.bind::<ExtOutputImageCaptureSourceManagerV1, _, _>(
                            name,
                            1,
                            qh,
                            (),
                        ));
                }
                "zwlr_screencopy_manager_v1" if state.wlr_screencopy_mgr.is_none() => {
                    state.wlr_screencopy_mgr =
                        Some(registry.bind::<ZwlrScreencopyManagerV1, _, _>(
                            name,
                            version.min(3),
                            qh,
                            (),
                        ));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for StreamState {
    fn event(
        state: &mut Self,
        output: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(entry) = state.outputs.get_mut(&output.id()) else {
            return;
        };
        match event {
            wl_output::Event::Geometry {
                x, y, transform, ..
            } => {
                if entry.logical_x == 0 && entry.logical_y == 0 {
                    entry.logical_x = x;
                    entry.logical_y = y;
                }
                if let WEnum::Value(t) = transform {
                    entry.transform = transform_from_wl(t);
                }
            }
            wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                width,
                height,
                ..
            } if flags.contains(wl_output::Mode::Current) => {
                entry.physical_width = width.max(0) as u32;
                entry.physical_height = height.max(0) as u32;
            }
            wl_output::Event::Scale { factor } => entry.integer_scale = factor.max(1),
            wl_output::Event::Name { name } if entry.name.is_empty() => entry.name = name,
            wl_output::Event::Description { description } if entry.description.is_empty() => {
                entry.description = description;
            }
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputV1, ObjectId> for StreamState {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        output_id: &ObjectId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(entry) = state.outputs.get_mut(output_id) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => {
                entry.logical_x = x;
                entry.logical_y = y;
            }
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                entry.logical_width = width.max(0) as u32;
                entry.logical_height = height.max(0) as u32;
            }
            zxdg_output_v1::Event::Name { name } if !name.is_empty() => entry.name = name,
            zxdg_output_v1::Event::Description { description } if !description.is_empty() => {
                entry.description = description;
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for StreamState {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                state.ext.width = width;
                state.ext.height = height;
            }
            ext_image_copy_capture_session_v1::Event::ShmFormat {
                format: WEnum::Value(fmt),
            } => state.ext.shm_formats.push(fmt),
            ext_image_copy_capture_session_v1::Event::Done => {
                state.ext.constraints_done = true;
                state.ext.constraints_revision = state.ext.constraints_revision.wrapping_add(1);
            }
            ext_image_copy_capture_session_v1::Event::Stopped => state.ext.stopped = true,
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for StreamState {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_frame_v1::Event::Transform {
                transform: WEnum::Value(t),
            } => state.ext.frame_transform = transform_from_wl(t),
            ext_image_copy_capture_frame_v1::Event::Ready => state.ext.frame_ready = true,
            ext_image_copy_capture_frame_v1::Event::Failed { reason } => {
                state.ext.frame_failed = Some(format!("{reason:?}"));
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for StreamState {
    fn event(
        state: &mut Self,
        _: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer {
                format: WEnum::Value(fmt),
                width,
                height,
                stride,
            } => {
                state.wlr.shm_format = Some(fmt);
                state.wlr.width = width;
                state.wlr.height = height;
                state.wlr.stride = stride;
                state.wlr.buffer_ready = true;
            }
            zwlr_screencopy_frame_v1::Event::Flags {
                flags: WEnum::Value(f),
            } => state.wlr.y_invert = f.contains(zwlr_screencopy_frame_v1::Flags::YInvert),
            zwlr_screencopy_frame_v1::Event::Ready { .. } => state.wlr.frame_ready = true,
            zwlr_screencopy_frame_v1::Event::Failed => state.wlr.frame_failed = true,
            _ => {}
        }
    }
}

macro_rules! noop_stream_dispatch {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl Dispatch<$ty, ()> for StreamState {
                fn event(
                    _: &mut Self,
                    _: &$ty,
                    _: <$ty as Proxy>::Event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {}
            }
        )+
    };
}

noop_stream_dispatch!(
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
    ZxdgOutputManagerV1,
    ExtImageCopyCaptureManagerV1,
    ExtOutputImageCaptureSourceManagerV1,
    ExtImageCaptureSourceV1,
    ZwlrScreencopyManagerV1,
);
