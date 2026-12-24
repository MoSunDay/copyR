//! Pure MIME negotiation, password-manager filtering, and PNG image normalization.

use std::io::Cursor;

use copyr_core::{hash_image_png, hash_text};
use image::{GenericImageView, ImageFormat};
use thiserror::Error;

/// Internal MIME marker attached to selections published by copyR to prevent self-capture loops.
pub const INTERNAL_MARKER_MIME: &str = "application/x-copyr-internal";

/// KDE/Wayland convention signaling sensitive password manager payloads.
pub const PASSWORD_HINT_MIME: &str = "x-kde-passwordManagerHint";

/// KeePassXC secret marker MIME.
pub const KEEPASS_SECRET_MIME: &str = "application/x-keepassxc-secret";

/// Default upper limit for single clipboard payloads (25 MiB).
pub const DEFAULT_MAX_PAYLOAD_BYTES: usize = 25 * 1024 * 1024;

/// Standardized clipboard payload transferred into or out of Wayland.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipboardPayload {
    Text {
        text: String,
        content_hash: String,
    },
    ImagePng {
        png_bytes: Vec<u8>,
        width: u32,
        height: u32,
        content_hash: String,
    },
    FileUri {
        path: String,
        content_hash: String,
    },
}

/// High-level events emitted by the Wayland clipboard monitor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipboardEvent {
    Captured(ClipboardPayload),
    SkippedSensitive,
    Cleared,
    Error(String),
}

/// Selected MIME target from an incoming Wayland data offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MimeChoice {
    Image { mime: String },
    Text { mime: String },
}

/// Active Wayland data-control protocol selected at runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataControlProtocol {
    ExtV1,
    WlrV1,
}

/// Runtime options for the Wayland clipboard monitor/owner engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorOptions {
    pub max_payload_bytes: usize,
    pub read_timeout_ms: u64,
    pub take_ownership_on_clear: bool,
}

/// Default monitor options (25 MiB cap, 2s read timeout, survive source exit).
pub fn default_monitor_options() -> MonitorOptions {
    MonitorOptions {
        max_payload_bytes: DEFAULT_MAX_PAYLOAD_BYTES,
        read_timeout_ms: 2_000,
        take_ownership_on_clear: true,
    }
}

/// Unified error type for `copyr-clipboard`.
#[derive(Debug, Error)]
pub enum ClipboardError {
    #[error("failed to connect to Wayland display: {0}")]
    WaylandConnect(String),
    #[error("Wayland compositor missing required globals: {0}")]
    MissingProtocol(String),
    #[error("Wayland dispatch error: {0}")]
    WaylandDispatch(String),
    #[error("pipe I/O error: {0}")]
    PipeIo(#[from] std::io::Error),
    #[error("clipboard read timed out after {0}ms")]
    ReadTimeout(u64),
    #[error("clipboard payload exceeded max size ({0} bytes)")]
    PayloadTooLarge(usize),
    #[error("failed to decode or normalize clipboard image ({mime}): {message}")]
    ImageDecode { mime: String, message: String },
    #[error("clipboard worker channel disconnected")]
    Disconnected,
}

/// Construct a [`ClipboardPayload::Text`] with domain-separated content hash.
pub fn make_text_payload(text: String) -> ClipboardPayload {
    let content_hash = hash_text(&text);
    ClipboardPayload::Text { text, content_hash }
}

/// Construct a [`ClipboardPayload::ImagePng`] from validated PNG bytes and dimensions.
pub fn make_image_payload(png_bytes: Vec<u8>, width: u32, height: u32) -> ClipboardPayload {
    let content_hash = hash_image_png(&png_bytes);
    make_image_payload_with_hash(png_bytes, width, height, content_hash)
}

/// Construct a [`ClipboardPayload::ImagePng`] reusing a precomputed `content_hash`.
pub fn make_image_payload_with_hash(
    png_bytes: Vec<u8>,
    width: u32,
    height: u32,
    content_hash: String,
) -> ClipboardPayload {
    ClipboardPayload::ImagePng {
        png_bytes,
        width,
        height,
        content_hash,
    }
}

/// Validate PNG signature + IHDR chunk CRC and extract `(width, height)` without decoding `IDAT`.
pub fn parse_png_ihdr(bytes: &[u8]) -> Option<(u32, u32)> {
    let reader = png::Decoder::new(Cursor::new(bytes)).read_info().ok()?;
    let info = reader.info();
    if info.width == 0 || info.height == 0 {
        return None;
    }
    Some((info.width, info.height))
}

/// Construct a [`ClipboardPayload::FileUri`] for copying a local media file (e.g. `.mp4`).
pub fn make_file_uri_payload(path: String, content_hash: String) -> ClipboardPayload {
    ClipboardPayload::FileUri { path, content_hash }
}

/// Encode a local filesystem path as an RFC 3986 `file://` URI (percent-encoding spaces/UTF-8).
pub fn path_to_file_uri(path: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::from("file://");
    if !path.starts_with('/') {
        out.push('/');
    }
    for &b in path.as_bytes() {
        let safe = b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

/// Return true if an offer was published by copyR itself.
pub fn is_internal_offer(offered_mimes: &[String]) -> bool {
    offered_mimes.iter().any(|m| m == INTERNAL_MARKER_MIME)
}

/// Return true if an offer unconditionally indicates a secret password manager payload.
pub fn has_unconditional_secret_mime(offered_mimes: &[String]) -> bool {
    offered_mimes.iter().any(|m| m == KEEPASS_SECRET_MIME)
}

/// Return true if an offer provides `x-kde-passwordManagerHint`.
pub fn has_password_hint_mime(offered_mimes: &[String]) -> bool {
    offered_mimes.iter().any(|m| m == PASSWORD_HINT_MIME)
}

/// Interpret the bytes of `x-kde-passwordManagerHint` (`"secret"` => skip).
pub fn is_secret_hint_bytes(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes)
        .map(|s| s.trim().eq_ignore_ascii_case("secret"))
        .unwrap_or(false)
}

/// Return an ordered fallback chain of candidate MIMEs from an offer.
/// All supported raster image MIMEs are ordered before text MIMEs so browser/WeChat image copies
/// never degrade to HTML snippets and can fall back if one image MIME returns empty bytes.
pub fn select_candidate_mimes(offered_mimes: &[String]) -> Vec<MimeChoice> {
    const IMAGE_PRIORITY: &[&str] = &[
        "image/png",
        "image/x-png",
        "image/webp",
        "image/jpeg",
        "image/jpg",
        "image/pjpeg",
        "image/bmp",
        "image/x-bmp",
    ];
    const TEXT_PRIORITY: &[&str] = &[
        "text/plain;charset=utf-8",
        "text/plain; charset=utf-8",
        "UTF8_STRING",
        "text/plain",
        "TEXT",
        "STRING",
    ];

    let mut out = Vec::new();
    for candidate in IMAGE_PRIORITY {
        if offered_mimes.iter().any(|m| m == candidate) {
            out.push(MimeChoice::Image {
                mime: (*candidate).to_string(),
            });
        }
    }
    for candidate in TEXT_PRIORITY {
        if offered_mimes.iter().any(|m| m == candidate) {
            out.push(MimeChoice::Text {
                mime: (*candidate).to_string(),
            });
        }
    }
    out
}

/// Choose the highest-priority MIME from an offer.
/// Images take precedence over HTML/URI/text so browser & WeChat image copies are never lost.
pub fn select_preferred_mime(offered_mimes: &[String]) -> Option<MimeChoice> {
    select_candidate_mimes(offered_mimes).into_iter().next()
}

/// Decode raw bytes of an offered image MIME and normalize them to lossless `image/png`.
pub fn normalize_image_to_png(
    mime: &str,
    raw_bytes: &[u8],
    max_bytes: usize,
) -> Result<ClipboardPayload, ClipboardError> {
    if raw_bytes.is_empty() {
        return Err(ClipboardError::ImageDecode {
            mime: mime.to_string(),
            message: String::from("empty image buffer"),
        });
    }
    if raw_bytes.len() > max_bytes {
        return Err(ClipboardError::PayloadTooLarge(max_bytes));
    }

    let format = format_from_mime(mime).ok_or_else(|| ClipboardError::ImageDecode {
        mime: mime.to_string(),
        message: String::from("unsupported image MIME"),
    })?;

    if format == ImageFormat::Png {
        let (width, height) =
            parse_png_ihdr(raw_bytes).ok_or_else(|| ClipboardError::ImageDecode {
                mime: mime.to_string(),
                message: String::from("invalid PNG signature or IHDR header"),
            })?;
        return Ok(make_image_payload(raw_bytes.to_vec(), width, height));
    }

    let decoded = image::load_from_memory_with_format(raw_bytes, format).map_err(|err| {
        ClipboardError::ImageDecode {
            mime: mime.to_string(),
            message: err.to_string(),
        }
    })?;
    let (width, height) = decoded.dimensions();
    if width == 0 || height == 0 {
        return Err(ClipboardError::ImageDecode {
            mime: mime.to_string(),
            message: String::from("zero image dimensions"),
        });
    }

    let mut buf = Cursor::new(Vec::new());
    decoded
        .write_to(&mut buf, ImageFormat::Png)
        .map_err(|err| ClipboardError::ImageDecode {
            mime: mime.to_string(),
            message: err.to_string(),
        })?;
    let png_bytes = buf.into_inner();
    if png_bytes.len() > max_bytes {
        return Err(ClipboardError::PayloadTooLarge(max_bytes));
    }

    Ok(make_image_payload(png_bytes, width, height))
}

/// Return the standard MIME list advertised when copyR publishes a payload to Wayland
/// (including XWayland/Qt compatibility targets `UTF8_STRING`/`STRING`/`TEXT`/`image/bmp`/`image/jpeg`).
pub fn advertised_mimes_for_payload(payload: &ClipboardPayload) -> Vec<&'static str> {
    match payload {
        ClipboardPayload::Text { .. } => vec![
            "text/plain;charset=utf-8",
            "text/plain; charset=utf-8",
            "UTF8_STRING",
            "TEXT",
            "STRING",
            "text/plain",
            INTERNAL_MARKER_MIME,
        ],
        ClipboardPayload::ImagePng { .. } => {
            vec!["image/png", "image/bmp", "image/jpeg", INTERNAL_MARKER_MIME]
        }
        ClipboardPayload::FileUri { .. } => vec![
            "text/uri-list",
            "x-special/gnome-copied-files",
            "text/plain;charset=utf-8",
            "text/plain; charset=utf-8",
            "UTF8_STRING",
            "text/plain",
            INTERNAL_MARKER_MIME,
        ],
    }
}

/// Return the raw byte slice to serve for a requested MIME type on a published payload.
pub fn payload_bytes_for_mime<'a>(payload: &'a ClipboardPayload, mime: &str) -> &'a [u8] {
    if mime == INTERNAL_MARKER_MIME {
        return b"copyr";
    }
    match payload {
        ClipboardPayload::Text { text, .. } => text.as_bytes(),
        ClipboardPayload::ImagePng { png_bytes, .. } => png_bytes.as_slice(),
        ClipboardPayload::FileUri { path, .. } => path.as_bytes(),
    }
}

/// Encode `payload` into the exact requested MIME format (zero re-encode for `image/png` and text;
/// lazy on-demand BMP/JPEG conversion for XWayland/Qt/Wine peers requesting non-PNG image targets).
pub fn encode_payload_for_mime(payload: &ClipboardPayload, mime: &str) -> Vec<u8> {
    if mime == INTERNAL_MARKER_MIME {
        return b"copyr".to_vec();
    }
    match payload {
        ClipboardPayload::Text { text, .. } => text.as_bytes().to_vec(),
        ClipboardPayload::FileUri { path, .. } => match mime {
            "text/uri-list" => format!("{}\r\n", path_to_file_uri(path)).into_bytes(),
            "x-special/gnome-copied-files" => {
                format!("copy\n{}", path_to_file_uri(path)).into_bytes()
            }
            _ => path.as_bytes().to_vec(),
        },
        ClipboardPayload::ImagePng { png_bytes, .. } => {
            let target_fmt = match mime {
                "image/bmp" | "image/x-bmp" => Some(ImageFormat::Bmp),
                "image/jpeg" | "image/jpg" | "image/pjpeg" => Some(ImageFormat::Jpeg),
                _ => None,
            };
            let Some(fmt) = target_fmt else {
                return png_bytes.clone();
            };
            let Ok(img) = image::load_from_memory_with_format(png_bytes, ImageFormat::Png) else {
                return png_bytes.clone();
            };
            let mut buf = Cursor::new(Vec::new());
            let write_res = if fmt == ImageFormat::Jpeg {
                image::DynamicImage::ImageRgb8(img.to_rgb8()).write_to(&mut buf, fmt)
            } else {
                img.write_to(&mut buf, fmt)
            };
            if write_res.is_ok() {
                buf.into_inner()
            } else {
                png_bytes.clone()
            }
        }
    }
}

fn format_from_mime(mime: &str) -> Option<ImageFormat> {
    match mime {
        "image/png" | "image/x-png" => Some(ImageFormat::Png),
        "image/jpeg" | "image/jpg" | "image/pjpeg" => Some(ImageFormat::Jpeg),
        "image/webp" => Some(ImageFormat::WebP),
        "image/bmp" | "image/x-bmp" => Some(ImageFormat::Bmp),
        _ => None,
    }
}
