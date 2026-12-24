//! Bounded lazy cache for XWayland/Qt JPEG/BMP transcoding and zero-copy PNG/Text send views.

use std::collections::VecDeque;
use std::ops::Deref;
use std::sync::{Arc, Mutex, OnceLock};

use crate::mime::{
    encode_payload_for_mime, path_to_file_uri, ClipboardPayload, INTERNAL_MARKER_MIME,
};

const MAX_ENCODED_MIME_CACHE: usize = 4;

type CacheKey = (String, &'static str);
type MimeCache = VecDeque<(CacheKey, Arc<Vec<u8>>)>;

/// Zero-copy borrowed or cached encoded payload bytes for Wayland `data_source.send`.
pub enum EncodedMimeBytes<'a> {
    Borrowed(&'a [u8]),
    Shared(Arc<Vec<u8>>),
    Owned(Vec<u8>),
}

impl Deref for EncodedMimeBytes<'_> {
    type Target = [u8];

    #[inline]
    fn deref(&self) -> &[u8] {
        match self {
            Self::Borrowed(s) => s,
            Self::Shared(a) => a.as_slice(),
            Self::Owned(v) => v.as_slice(),
        }
    }
}

impl AsRef<[u8]> for EncodedMimeBytes<'_> {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self
    }
}

fn transcode_cache() -> &'static Mutex<MimeCache> {
    static CACHE: OnceLock<Mutex<MimeCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(VecDeque::with_capacity(MAX_ENCODED_MIME_CACHE)))
}

/// Return zero-copy borrowed bytes for native PNG/Text/Internal MIME targets, or a bounded-LRU
/// cached transcode (`Arc<Vec<u8>>`) for repeated XWayland/Qt `image/jpeg` and `image/bmp` pastes.
pub fn encode_payload_for_mime_cached<'a>(
    payload: &'a ClipboardPayload,
    mime: &str,
) -> EncodedMimeBytes<'a> {
    if mime == INTERNAL_MARKER_MIME {
        return EncodedMimeBytes::Borrowed(b"copyr");
    }
    match payload {
        ClipboardPayload::Text { text, .. } => EncodedMimeBytes::Borrowed(text.as_bytes()),
        ClipboardPayload::FileUri { path, .. } => match mime {
            "text/uri-list" => {
                EncodedMimeBytes::Owned(format!("{}\r\n", path_to_file_uri(path)).into_bytes())
            }
            "x-special/gnome-copied-files" => {
                EncodedMimeBytes::Owned(format!("copy\n{}", path_to_file_uri(path)).into_bytes())
            }
            _ => EncodedMimeBytes::Borrowed(path.as_bytes()),
        },
        ClipboardPayload::ImagePng {
            png_bytes,
            content_hash,
            ..
        } => {
            let canonical = match mime {
                "image/bmp" | "image/x-bmp" => "image/bmp",
                "image/jpeg" | "image/jpg" | "image/pjpeg" => "image/jpeg",
                _ => return EncodedMimeBytes::Borrowed(png_bytes.as_slice()),
            };
            if let Ok(mut guard) = transcode_cache().lock() {
                if let Some(pos) = guard
                    .iter()
                    .position(|((h, m), _)| h == content_hash && *m == canonical)
                {
                    if let Some(entry) = guard.remove(pos) {
                        let hit = Arc::clone(&entry.1);
                        guard.push_back(entry);
                        return EncodedMimeBytes::Shared(hit);
                    }
                }
            }
            let encoded = Arc::new(encode_payload_for_mime(payload, canonical));
            if let Ok(mut guard) = transcode_cache().lock() {
                while guard.len() >= MAX_ENCODED_MIME_CACHE {
                    guard.pop_front();
                }
                guard.push_back(((content_hash.clone(), canonical), Arc::clone(&encoded)));
            }
            EncodedMimeBytes::Shared(encoded)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use image::{ImageFormat, Rgba, RgbaImage};

    use super::*;
    use crate::mime::make_image_payload;

    #[test]
    fn cached_mime_send_borrows_png_and_reuses_jpeg_bmp_arc() {
        let img = RgbaImage::from_pixel(32, 24, Rgba([40, 120, 210, 255]));
        let mut png = Vec::new();
        img.write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .expect("png");
        let payload = make_image_payload(png, 32, 24);

        let png_view = encode_payload_for_mime_cached(&payload, "image/png");
        assert!(matches!(png_view, EncodedMimeBytes::Borrowed(_)));

        let j1 = encode_payload_for_mime_cached(&payload, "image/jpeg");
        let j2 = encode_payload_for_mime_cached(&payload, "image/jpg");
        match (j1, j2) {
            (EncodedMimeBytes::Shared(a), EncodedMimeBytes::Shared(b)) => {
                assert!(Arc::ptr_eq(&a, &b));
                assert!(a.starts_with(&[0xFF, 0xD8]));
            }
            _ => panic!("expected cached Shared JPEG Arc"),
        }

        let b1 = encode_payload_for_mime_cached(&payload, "image/bmp");
        let b2 = encode_payload_for_mime_cached(&payload, "image/x-bmp");
        match (b1, b2) {
            (EncodedMimeBytes::Shared(a), EncodedMimeBytes::Shared(b)) => {
                assert!(Arc::ptr_eq(&a, &b));
                assert!(a.starts_with(b"BM"));
            }
            _ => panic!("expected cached Shared BMP Arc"),
        }
    }
}
