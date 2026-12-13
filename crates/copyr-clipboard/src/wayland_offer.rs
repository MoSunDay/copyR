//! Pending Wayland offer reader, sensitive-content guard, and source-exit ownership takeover.

use std::sync::mpsc::Sender;
use std::time::Duration;

use wayland_client::{Connection, QueueHandle};

use crate::mime::{
    has_password_hint_mime, has_unconditional_secret_mime, is_internal_offer, is_secret_hint_bytes,
    make_text_payload, normalize_image_to_png, select_candidate_mimes, ClipboardError,
    ClipboardEvent, ClipboardPayload, MimeChoice, MonitorOptions, PASSWORD_HINT_MIME,
};
use crate::pipe::{create_cloexec_pipe, read_fd_with_timeout};
use crate::wayland_state::{
    destroy_offer, offer_receive, publish_selection, AnyDevice, AnyManager, AnyOffer, LoopState,
    PendingSelection,
};

/// Process any pending selection offer or clear event outside the Wayland `Dispatch` callback.
#[allow(clippy::too_many_arguments)]
pub(crate) fn process_pending_selection(
    conn: &Connection,
    manager: &AnyManager,
    device: &AnyDevice,
    qh: &QueueHandle<LoopState>,
    state: &mut LoopState,
    options: MonitorOptions,
    last_payload: &mut Option<ClipboardPayload>,
    event_tx: &Sender<ClipboardEvent>,
) {
    let Some(pending) = state.pending_selection.take() else {
        return;
    };

    match pending {
        PendingSelection::Cleared => {
            if options.take_ownership_on_clear && state.active_source_id.is_none() {
                if let Some(payload) = last_payload.clone() {
                    publish_selection(manager, device, state, qh, payload);
                    let _ = conn.flush();
                    return;
                }
            }
            let _ = event_tx.send(ClipboardEvent::Cleared);
        }
        PendingSelection::Offer { offer, mimes } => {
            if is_internal_offer(&mimes) {
                destroy_offer(offer);
                return;
            }
            if has_unconditional_secret_mime(&mimes) {
                destroy_offer(offer);
                let _ = event_tx.send(ClipboardEvent::SkippedSensitive);
                return;
            }
            if has_password_hint_mime(&mimes) {
                if let Ok(bytes) = read_offer_mime(
                    conn,
                    &offer,
                    PASSWORD_HINT_MIME,
                    64,
                    Duration::from_millis(300),
                ) {
                    if is_secret_hint_bytes(&bytes) {
                        destroy_offer(offer);
                        let _ = event_tx.send(ClipboardEvent::SkippedSensitive);
                        return;
                    }
                }
            }
            match read_selected_payload(conn, &offer, &mimes, options) {
                Ok(Some(payload)) => {
                    *last_payload = Some(payload.clone());
                    let _ = event_tx.send(ClipboardEvent::Captured(payload));
                }
                Ok(None) => {}
                Err(err) => {
                    let _ = event_tx.send(ClipboardEvent::Error(err.to_string()));
                }
            }
            destroy_offer(offer);
        }
    }
}

fn read_selected_payload(
    conn: &Connection,
    offer: &AnyOffer,
    mimes: &[String],
    options: MonitorOptions,
) -> Result<Option<ClipboardPayload>, ClipboardError> {
    let candidates = select_candidate_mimes(mimes);
    if candidates.is_empty() {
        return Ok(None);
    }
    let timeout = Duration::from_millis(options.read_timeout_ms);
    let mut last_err: Option<ClipboardError> = None;

    for choice in candidates {
        match choice {
            MimeChoice::Image { mime } => {
                match read_offer_mime(conn, offer, &mime, options.max_payload_bytes, timeout) {
                    Ok(raw) if !raw.is_empty() => {
                        match normalize_image_to_png(&mime, &raw, options.max_payload_bytes) {
                            Ok(payload) => return Ok(Some(payload)),
                            Err(err) => last_err = Some(err),
                        }
                    }
                    Ok(_) => continue,
                    Err(err) => last_err = Some(err),
                }
            }
            MimeChoice::Text { mime } => {
                match read_offer_mime(conn, offer, &mime, options.max_payload_bytes, timeout) {
                    Ok(raw) if !raw.is_empty() => {
                        let text = String::from_utf8_lossy(&raw).into_owned();
                        if !text.is_empty() {
                            return Ok(Some(make_text_payload(text)));
                        }
                    }
                    Ok(_) => continue,
                    Err(err) => last_err = Some(err),
                }
            }
        }
    }

    match last_err {
        Some(err) => Err(err),
        None => Ok(None),
    }
}

fn read_offer_mime(
    conn: &Connection,
    offer: &AnyOffer,
    mime: &str,
    max_bytes: usize,
    timeout: Duration,
) -> Result<Vec<u8>, ClipboardError> {
    let (read_fd, write_fd) = create_cloexec_pipe()?;
    offer_receive(offer, mime.to_string(), &write_fd);
    drop(write_fd);
    conn.flush()
        .map_err(|err| ClipboardError::WaylandDispatch(err.to_string()))?;
    read_fd_with_timeout(read_fd, max_bytes, timeout)
}
