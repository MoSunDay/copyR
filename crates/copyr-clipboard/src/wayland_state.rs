//! Shared Wayland data-control state, unified ext/wlr wrappers, and publishing helpers.

use std::collections::HashMap;
use std::os::fd::{AsFd, OwnedFd};
use std::sync::Arc;

use wayland_client::backend::ObjectId;
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::ExtDataControlDeviceV1,
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::ExtDataControlOfferV1,
    ext_data_control_source_v1::ExtDataControlSourceV1,
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::ZwlrDataControlDeviceV1,
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::ZwlrDataControlOfferV1,
    zwlr_data_control_source_v1::ZwlrDataControlSourceV1,
};

use crate::mime::{advertised_mimes_for_payload, ClipboardPayload, INTERNAL_MARKER_MIME};
use crate::mime_cache::encode_payload_for_mime_cached;
use crate::pipe::{
    try_write_nonblocking_inline, write_all_nonblocking_fd, write_slice_nonblocking_fd,
    INLINE_PIPE_WRITE_MAX_BYTES,
};

/// Unified wrapper over `ext` and `wlr` data-control offers.
pub enum AnyOffer {
    Ext(ExtDataControlOfferV1),
    Wlr(ZwlrDataControlOfferV1),
}

/// Unified wrapper over `ext` and `wlr` data-control managers.
pub enum AnyManager {
    Ext(ExtDataControlManagerV1),
    Wlr(ZwlrDataControlManagerV1),
}

/// Unified wrapper over `ext` and `wlr` data-control devices.
pub enum AnyDevice {
    Ext(ExtDataControlDeviceV1),
    Wlr(ZwlrDataControlDeviceV1),
}

/// Unified wrapper over `ext` and `wlr` data-control sources.
pub enum AnySource {
    Ext(ExtDataControlSourceV1),
    Wlr(ZwlrDataControlSourceV1),
}

/// Pending selection notification queued during `dispatch_pending` and processed after flush.
pub enum PendingSelection {
    Offer { offer: AnyOffer, mimes: Vec<String> },
    Cleared,
}

/// State held on the dedicated Wayland clipboard event-queue thread.
pub struct LoopState {
    pub seat: Option<wl_seat::WlSeat>,
    pub ext_manager: Option<ExtDataControlManagerV1>,
    pub wlr_manager: Option<ZwlrDataControlManagerV1>,
    pub pending_offers: HashMap<ObjectId, Vec<String>>,
    pub pending_selection: Option<PendingSelection>,
    pub published_sources: HashMap<ObjectId, Arc<ClipboardPayload>>,
    pub active_source_id: Option<ObjectId>,
    pub device_finished: bool,
}

/// Create an empty initial [`LoopState`].
pub fn empty_loop_state() -> LoopState {
    LoopState {
        seat: None,
        ext_manager: None,
        wlr_manager: None,
        pending_offers: HashMap::new(),
        pending_selection: None,
        published_sources: HashMap::new(),
        active_source_id: None,
        device_finished: false,
    }
}

/// Request `mime_type` bytes from an offer into `write_fd`.
pub fn offer_receive(offer: &AnyOffer, mime_type: String, write_fd: &impl AsFd) {
    match offer {
        AnyOffer::Ext(o) => o.receive(mime_type, write_fd.as_fd()),
        AnyOffer::Wlr(o) => o.receive(mime_type, write_fd.as_fd()),
    }
}

/// Destroy an offer proxy on the compositor.
pub fn destroy_offer(offer: AnyOffer) {
    match offer {
        AnyOffer::Ext(o) => o.destroy(),
        AnyOffer::Wlr(o) => o.destroy(),
    }
}

/// Publish `payload` as the active Wayland clipboard selection and register it for async `send`.
pub fn publish_selection(
    manager: &AnyManager,
    device: &AnyDevice,
    state: &mut LoopState,
    qh: &QueueHandle<LoopState>,
    payload: ClipboardPayload,
) {
    let mimes = advertised_mimes_for_payload(&payload);
    let payload_arc = Arc::new(payload);
    match (manager, device) {
        (AnyManager::Ext(mgr), AnyDevice::Ext(dev)) => {
            let source = mgr.create_data_source(qh, ());
            for mime in mimes {
                source.offer(mime.to_string());
            }
            let id = source.id();
            state.published_sources.insert(id.clone(), payload_arc);
            state.active_source_id = Some(id);
            dev.set_selection(Some(&source));
        }
        (AnyManager::Wlr(mgr), AnyDevice::Wlr(dev)) => {
            let source = mgr.create_data_source(qh, ());
            for mime in mimes {
                source.offer(mime.to_string());
            }
            let id = source.id();
            state.published_sources.insert(id.clone(), payload_arc);
            state.active_source_id = Some(id);
            dev.set_selection(Some(&source));
        }
        _ => {}
    }
}

pub(crate) fn replace_pending_selection(state: &mut LoopState, next: PendingSelection) {
    if let Some(PendingSelection::Offer { offer, .. }) = state.pending_selection.replace(next) {
        destroy_offer(offer);
    }
}

pub(crate) fn handle_source_send(
    state: &LoopState,
    source_id: &ObjectId,
    mime_type: &str,
    fd: OwnedFd,
) {
    let Some(payload) = state.published_sources.get(source_id) else {
        return;
    };
    let can_try_inline = mime_type == INTERNAL_MARKER_MIME
        || matches!(
            payload.as_ref(),
            ClipboardPayload::Text { .. } | ClipboardPayload::FileUri { .. }
        )
        || matches!(
            payload.as_ref(),
            ClipboardPayload::ImagePng { png_bytes, .. }
                if mime_type == "image/png" && png_bytes.len() <= INLINE_PIPE_WRITE_MAX_BYTES
        );
    if can_try_inline {
        let bytes = encode_payload_for_mime_cached(payload, mime_type);
        match try_write_nonblocking_inline(fd, &bytes) {
            Ok(()) => return,
            Err((rem_fd, written)) => {
                let payload = Arc::clone(payload);
                let mime = mime_type.to_string();
                let _ = std::thread::Builder::new()
                    .name(String::from("copyr-clip-send"))
                    .spawn(move || {
                        let bytes = encode_payload_for_mime_cached(&payload, &mime);
                        let _ = write_slice_nonblocking_fd(
                            rem_fd,
                            &bytes,
                            written,
                            std::time::Duration::from_secs(15),
                        );
                    });
                return;
            }
        }
    }
    let payload = Arc::clone(payload);
    let mime = mime_type.to_string();
    let _ = std::thread::Builder::new()
        .name(String::from("copyr-clip-send"))
        .spawn(move || {
            let bytes = encode_payload_for_mime_cached(&payload, &mime);
            let _ = write_all_nonblocking_fd(fd, &bytes, std::time::Duration::from_secs(15));
        });
}

pub(crate) fn handle_source_cancelled(state: &mut LoopState, source: AnySource) {
    let id = match &source {
        AnySource::Ext(s) => s.id(),
        AnySource::Wlr(s) => s.id(),
    };
    state.published_sources.remove(&id);
    if state.active_source_id.as_ref() == Some(&id) {
        state.active_source_id = None;
    }
    match source {
        AnySource::Ext(s) => s.destroy(),
        AnySource::Wlr(s) => s.destroy(),
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for LoopState {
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
                "wl_seat" if state.seat.is_none() => {
                    state.seat =
                        Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(9), qh, ()));
                }
                "ext_data_control_manager_v1" if state.ext_manager.is_none() => {
                    state.ext_manager =
                        Some(registry.bind::<ExtDataControlManagerV1, _, _>(name, 1, qh, ()));
                }
                "zwlr_data_control_manager_v1" if state.wlr_manager.is_none() => {
                    state.wlr_manager = Some(registry.bind::<ZwlrDataControlManagerV1, _, _>(
                        name,
                        version.min(2),
                        qh,
                        (),
                    ));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for LoopState {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
