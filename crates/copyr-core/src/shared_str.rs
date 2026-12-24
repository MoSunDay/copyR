//! Immutable `Arc<str>` newtype with `ptr_eq`-accelerated equality for zero-copy history sharing.

use std::borrow::Borrow;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Deref;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Cheap-to-clone immutable UTF-8 string backed by `Arc<str>`.
///
/// Cloning is an `O(1)` atomic refcount bump and equality short-circuits via `Arc::ptr_eq`,
/// eliminating megabytes of heap copies and `memcmp` scans across history transitions and DB diffs.
#[derive(Clone, Eq, Ord, PartialOrd)]
pub struct SharedStr(Arc<str>);

impl Hash for SharedStr {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.as_ref().hash(state);
    }
}

impl SharedStr {
    /// Borrow the underlying `&str`.
    #[inline]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Return `true` when two `SharedStr` values point to the exact same allocation.
    #[inline]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Default for SharedStr {
    fn default() -> Self {
        static EMPTY: OnceLock<Arc<str>> = OnceLock::new();
        Self(Arc::clone(EMPTY.get_or_init(|| Arc::from(""))))
    }
}

impl Deref for SharedStr {
    type Target = str;

    #[inline]
    fn deref(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for SharedStr {
    #[inline]
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl AsRef<[u8]> for SharedStr {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl AsRef<Path> for SharedStr {
    #[inline]
    fn as_ref(&self) -> &Path {
        Path::new(self.0.as_ref())
    }
}

impl Borrow<str> for SharedStr {
    #[inline]
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl PartialEq for SharedStr {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0.as_ref() == other.0.as_ref()
    }
}

impl PartialEq<str> for SharedStr {
    #[inline]
    fn eq(&self, other: &str) -> bool {
        self.0.as_ref() == other
    }
}

impl PartialEq<&str> for SharedStr {
    #[inline]
    fn eq(&self, other: &&str) -> bool {
        self.0.as_ref() == *other
    }
}

impl PartialEq<String> for SharedStr {
    #[inline]
    fn eq(&self, other: &String) -> bool {
        self.0.as_ref() == other.as_str()
    }
}

impl PartialEq<SharedStr> for String {
    #[inline]
    fn eq(&self, other: &SharedStr) -> bool {
        self.as_str() == other.as_str()
    }
}

impl PartialEq<SharedStr> for &str {
    #[inline]
    fn eq(&self, other: &SharedStr) -> bool {
        *self == other.as_str()
    }
}

impl fmt::Debug for SharedStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl fmt::Display for SharedStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<&str> for SharedStr {
    #[inline]
    fn from(s: &str) -> Self {
        if s.is_empty() {
            Self::default()
        } else {
            Self(Arc::from(s))
        }
    }
}

impl From<String> for SharedStr {
    #[inline]
    fn from(s: String) -> Self {
        if s.is_empty() {
            Self::default()
        } else {
            Self(Arc::from(s))
        }
    }
}

impl From<Arc<str>> for SharedStr {
    #[inline]
    fn from(s: Arc<str>) -> Self {
        Self(s)
    }
}

impl From<SharedStr> for String {
    #[inline]
    fn from(s: SharedStr) -> Self {
        s.as_str().to_owned()
    }
}

impl Serialize for SharedStr {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for SharedStr {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::from)
    }
}

#[cfg(test)]
mod tests {
    use super::SharedStr;
    use crate::{
        default_history_policy, empty_history, filter_items, hash_video_mp4, push_item, text_draft,
        video_draft_from_mp4, ItemContent, ItemSource, VideoMeta,
    };

    #[test]
    fn shared_str_structural_sharing_and_unicode_ascii_fold_work() {
        let policy = default_history_policy();
        let s1 = push_item(
            &empty_history(),
            text_draft("Kelv\u{212A}n \u{0130}zm 中文测试", ItemSource::Clipboard),
            &policy,
            10,
        )
        .state;
        let s2 = push_item(
            &s1,
            text_draft("second", ItemSource::Clipboard),
            &policy,
            20,
        )
        .state;
        if let (ItemContent::Text { body: b1, .. }, ItemContent::Text { body: b2, .. }) =
            (&s1.items[0].content, &s2.items[1].content)
        {
            assert!(b1.ptr_eq(b2));
        } else {
            panic!("expected text items");
        }
        assert_eq!(filter_items(&s2, "kelvkn", true).len(), 1);
        assert_eq!(filter_items(&s2, "i", true).len(), 1);
    }

    #[test]
    fn duplicate_video_promotion_refreshes_file_path() {
        let policy = default_history_policy();
        let hash = hash_video_mp4(b"dup-video-bytes");
        let meta1 = VideoMeta {
            width: 1280,
            height: 720,
            duration_ms: 2_000,
            frame_count: 60,
            fps: 30,
            byte_len: 100_000,
            mime: SharedStr::from("video/mp4"),
            file_path: SharedStr::from("/tmp/old.mp4"),
        };
        let meta2 = VideoMeta {
            file_path: SharedStr::from("/tmp/new.mp4"),
            ..meta1.clone()
        };
        let s1 = push_item(
            &empty_history(),
            video_draft_from_mp4(hash.clone(), meta1, ItemSource::VideoCapture),
            &policy,
            10,
        )
        .state;
        let s2 = push_item(
            &s1,
            video_draft_from_mp4(hash, meta2, ItemSource::VideoCapture),
            &policy,
            20,
        )
        .state;
        match &s2.items[0].content {
            ItemContent::Video { meta } => assert_eq!(meta.file_path, "/tmp/new.mp4"),
            _ => panic!("expected video item"),
        }
    }
}
