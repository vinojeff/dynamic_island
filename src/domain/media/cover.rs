use std::collections::HashMap;
use std::sync::Mutex;

pub(super) fn thumbnail_bytes(
    props: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties,
) -> Option<Vec<u8>> {
    use windows::Storage::Streams::{Buffer, DataReader, InputStreamOptions};
    let reference = props.Thumbnail().ok()?;
    let stream = reference.OpenReadAsync().ok()?.join().ok()?;
    let size = u32::try_from(stream.Size().ok()?).ok()?;
    if size == 0 {
        return None;
    }
    let buffer = Buffer::Create(size).ok()?;
    let filled = stream.ReadAsync(&buffer, size, InputStreamOptions::None).ok()?.join().ok()?;
    let length = filled.Length().ok()?;
    let reader = DataReader::FromBuffer(&filled).ok()?;
    let mut bytes = vec![0_u8; length as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    Some(bytes)
}

/// Decode PNG or JPEG bytes into the BGRA frame GPUI renders. `None` on bad input.
#[must_use]
pub fn decode_cover(bytes: &[u8]) -> Option<std::sync::Arc<gpui_kit::RenderImage>> {
    let image = image::load_from_memory(bytes).ok()?.into_rgba8();
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let raw = image.into_raw();
    let mut bgra = Vec::with_capacity(raw.len());
    for chunk in raw.chunks_exact(4) {
        let Some(&[red, green, blue, alpha]) = chunk.get(..4) else {
            break;
        };
        bgra.extend_from_slice(&[blue, green, red, alpha]);
    }
    let buffer = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(width, height, bgra)?;
    let frame = image::Frame::new(buffer);
    Some(std::sync::Arc::new(gpui_kit::RenderImage::new(
        smallvec::smallvec![frame],
    )))
}

/// Remembers covers by `title + artist` so a repeated poll does not decode again.
///
/// `slots` is the map and `order` is the insertion order. A hit moves the key
/// to the back. Past twenty entries the front is dropped. Hand-rolled LRU, no
/// cache crate.
pub struct CoverCache {
    slots: HashMap<u64, std::sync::Arc<gpui_kit::RenderImage>>,
    order: Vec<u64>,
}

impl CoverCache {
    /// An empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self { slots: HashMap::new(), order: Vec::new() }
    }

    /// The cached cover, if this track was decoded before.
    #[must_use]
    pub fn get(&mut self, key: u64) -> Option<std::sync::Arc<gpui_kit::RenderImage>> {
        let found = self.slots.get(&key).cloned();
        if found.is_some() {
            self.order.retain(|slot| *slot != key);
            self.order.push(key);
        }
        found
    }

    /// Store a cover, dropping the oldest once twenty are kept.
    pub fn insert(&mut self, key: u64, cover: std::sync::Arc<gpui_kit::RenderImage>) {
        if self.slots.contains_key(&key) {
            return;
        }
        self.slots.insert(key, cover);
        self.order.push(key);
        while self.order.len() > 20 {
            if let Some(oldest) = self.order.first().copied() {
                let _removed = self.order.remove(0);
                let _cover = self.slots.remove(&oldest);
            }
        }
    }
}

impl Default for CoverCache {
    fn default() -> Self {
        Self::new()
    }
}

fn track_key(title: &str, artist: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    title.hash(&mut hasher);
    artist.hash(&mut hasher);
    hasher.finish()
}

pub(super) fn cached_cover(title: &str, artist: &str, bytes: &[u8]) -> Option<std::sync::Arc<gpui_kit::RenderImage>> {
    let key = track_key(title, artist);
    let mut cache = cover_cache().lock().ok()?;
    if let Some(hit) = cache.get(key) {
        return Some(hit);
    }
    let decoded = decode_cover(bytes)?;
    cache.insert(key, std::sync::Arc::clone(&decoded));
    Some(decoded)
}

fn cover_cache() -> &'static Mutex<CoverCache> {
    // Process-global and lazy. `OnceLock` runs the initializer once even if
    // several poll threads arrive together (`pthread_once` /
    // `InitOnceExecuteOnce`). The mutex is inside because the map is mutated
    // after that one-time init.
    static CACHE: std::sync::OnceLock<Mutex<CoverCache>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(CoverCache::new()))
}
