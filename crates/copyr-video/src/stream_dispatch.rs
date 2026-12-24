//! Wayland `Dispatch` implementations for persistent continuous screen capture (`ext` / `wlr`).

use copyr_screenshot::{transform_from_wl, OutputTransform, WlrBufferCandidate};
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

pub(crate) use crate::stream_state::{
    finalize_stream_output, ExtFrameFailure, RawStreamOutput, StreamState,
};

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
                    let ver = version.min(3);
                    state.wlr_version = ver;
                    state.wlr_screencopy_mgr =
                        Some(registry.bind::<ZwlrScreencopyManagerV1, _, _>(name, ver, qh, ()));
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
                if !state.ext.shm_formats_collecting {
                    state.ext.shm_formats.clear();
                    state.ext.shm_formats_collecting = true;
                }
                state.ext.width = width;
                state.ext.height = height;
            }
            ext_image_copy_capture_session_v1::Event::ShmFormat {
                format: WEnum::Value(fmt),
            } => {
                if !state.ext.shm_formats_collecting {
                    state.ext.shm_formats.clear();
                    state.ext.shm_formats_collecting = true;
                }
                state.ext.shm_formats.push(fmt);
            }
            ext_image_copy_capture_session_v1::Event::Done => {
                state.ext.shm_formats_collecting = false;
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
        proxy: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Bug #7: ignore stale events from destroyed/timed-out/renegotiated frames.
        if state.ext.active_frame_id.as_ref() != Some(&proxy.id()) {
            return;
        }
        match event {
            ext_image_copy_capture_frame_v1::Event::Transform {
                transform: WEnum::Value(t),
            } => state.ext.frame_transform = transform_from_wl(t),
            ext_image_copy_capture_frame_v1::Event::Damage {
                x,
                y,
                width,
                height,
            } => {
                if width > 0 && height > 0 {
                    let x0 = x.max(0) as u32;
                    let y0 = y.max(0) as u32;
                    let x1 = x.saturating_add(width).max(0) as u32;
                    let y1 = y.saturating_add(height).max(0) as u32;
                    if x1 > x0 && y1 > y0 {
                        state.ext.damage_rects.push(copyr_screenshot::PixelRect {
                            x: x0,
                            y: y0,
                            width: x1 - x0,
                            height: y1 - y0,
                        });
                    }
                }
            }
            ext_image_copy_capture_frame_v1::Event::Ready => state.ext.frame_ready = true,
            ext_image_copy_capture_frame_v1::Event::Failed { reason } => {
                state.ext.frame_failed = match reason {
                    WEnum::Value(
                        ext_image_copy_capture_frame_v1::FailureReason::BufferConstraints,
                    ) => Some(ExtFrameFailure::BufferConstraints),
                    other => Some(ExtFrameFailure::Other(format!("{other:?}"))),
                };
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for StreamState {
    fn event(
        state: &mut Self,
        proxy: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if state.wlr.active_frame_id.as_ref() != Some(&proxy.id()) {
            return;
        }
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer {
                format: WEnum::Value(fmt),
                width,
                height,
                stride,
            } => {
                state.wlr.buffers.push(WlrBufferCandidate {
                    format: fmt,
                    width,
                    height,
                    stride,
                });
                if state.wlr_version < 3 {
                    state.wlr.buffer_ready = true;
                }
            }
            zwlr_screencopy_frame_v1::Event::BufferDone => {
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
