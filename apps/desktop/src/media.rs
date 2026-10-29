//! Images from the local media store, decoded once per blob.
//!
//! The painter gets ready `RenderImage`s keyed by asset path, so an image
//! draws in the same frame as the card (no asynchronous loading, which also
//! keeps the offscreen screenshots complete).
//!
//! Decoded pixels are large (a 4000×3000 photo is 48 MB), so the cache
//! keeps at most [`BUDGET`] bytes and drops the least recently used images
//! first. GPUI keeps a texture for every image it painted; the dropped
//! images wait in [`ImageCache::evicted`] until the window frees their
//! textures.

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::RenderImage;
use inza_core::Store;
use inza_core::study::MediaInfo;
use inza_render::{Card, MediaKind, Section};

/// Decodes PNG, JPEG, WebP, or GIF bytes (first frame) for GPUI, which
/// wants BGRA.
pub fn decode(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let mut rgba = image::load_from_memory(bytes).ok()?.into_rgba8();
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}

/// Decoded bytes the cache keeps.
pub const BUDGET: usize = 192 << 20;

struct Entry {
    /// `None`: the blob does not decode.
    img: Option<Arc<RenderImage>>,
    bytes: usize,
    used: u64,
}

pub struct ImageCache {
    by_sha: HashMap<String, Entry>,
    budget: usize,
    bytes: usize,
    clock: u64,
    /// Images dropped from the cache whose textures the window frees.
    pub evicted: Vec<Arc<RenderImage>>,
}

impl Default for ImageCache {
    fn default() -> Self {
        ImageCache::with_budget(BUDGET)
    }
}

impl ImageCache {
    pub fn with_budget(budget: usize) -> Self {
        ImageCache {
            by_sha: HashMap::new(),
            budget,
            bytes: 0,
            clock: 0,
            evicted: Vec::new(),
        }
    }

    /// Decoded bytes in the cache.
    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// The image of a blob, from the store on first use. `None` while the
    /// blob is not on this device or does not decode.
    pub fn get(&mut self, store: &Store, sha256: &str) -> Option<Arc<RenderImage>> {
        self.clock += 1;
        if let Some(hit) = self.by_sha.get_mut(sha256) {
            hit.used = self.clock;
            return hit.img.clone();
        }
        let bytes = store.get_media(sha256).ok().flatten();
        let Some(bytes) = bytes else {
            // Not here yet: ask again next time (a sync may bring it).
            return None;
        };
        let img = decode(&bytes);
        let size = img.as_ref().map_or(0, |i| {
            let s = i.size(0);
            s.width.0 as usize * s.height.0 as usize * 4
        });
        self.bytes += size;
        self.by_sha.insert(
            sha256.to_string(),
            Entry {
                img: img.clone(),
                bytes: size,
                used: self.clock,
            },
        );
        // The least recently used go first; the image just decoded stays
        // even when it alone is over the budget.
        while self.bytes > self.budget {
            let Some(old) = self
                .by_sha
                .iter()
                .filter(|(k, _)| k.as_str() != sha256)
                .min_by_key(|(_, e)| e.used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            let e = self.by_sha.remove(&old).expect("found above");
            self.bytes -= e.bytes;
            self.evicted.extend(e.img);
        }
        img
    }

    /// Images for every image slot and occlusion image of a card, by asset
    /// path.
    pub fn for_card(
        &mut self,
        store: &Store,
        card: &Card,
        media: &std::collections::BTreeMap<String, MediaInfo>,
    ) -> HashMap<String, Arc<RenderImage>> {
        let mut out = HashMap::new();
        for src in image_srcs(card) {
            if let Some(info) = media.get(&src)
                && info.available
                && let Some(img) = self.get(store, &info.sha256)
            {
                out.insert(src, img);
            }
        }
        out
    }
}

fn image_srcs(card: &Card) -> Vec<String> {
    fn slots(media: &[inza_render::MediaSlot], out: &mut Vec<String>) {
        out.extend(
            media
                .iter()
                .filter(|m| m.kind == MediaKind::Image)
                .map(|m| m.src.clone()),
        );
    }
    let mut out = Vec::new();
    for s in card.front.iter().chain(&card.answer) {
        match s {
            Section::Content { parts, .. } => parts.iter().for_each(|p| slots(&p.media, &mut out)),
            Section::Occlusion { occlusion } => out.push(occlusion.src.clone()),
            _ => {}
        }
    }
    card.personal.iter().for_each(|p| slots(&p.media, &mut out));
    slots(&card.note_media, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(w, h)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    /// Three 100×100 images (40 000 bytes each) in a cache for two: the
    /// least recently used one goes, and goes to `evicted`.
    #[test]
    fn the_least_recently_used_image_goes_over_the_budget() {
        let dir = crate::tests::TempDir::new();
        let mut store = Store::open_path(dir.0.join("s.sqlite")).unwrap();
        let shas: Vec<String> = (0..3)
            .map(|i| store.put_media(&png(100, 100 + i)).unwrap())
            .collect();
        let size = |i: u32| 100 * (100 + i as usize) * 4;
        let mut c = ImageCache::with_budget(size(0) + size(2) + 100);
        let a = c.get(&store, &shas[0]).unwrap();
        c.get(&store, &shas[1]).unwrap();
        // A is used again, so B is now the oldest.
        assert!(c.get(&store, &shas[0]).is_some());
        c.get(&store, &shas[2]).unwrap();
        assert_eq!(c.bytes(), size(0) + size(2));
        assert_eq!(c.evicted.len(), 1);
        assert_eq!(c.evicted[0].size(0).height.0, 101);
        assert!(
            Arc::ptr_eq(&c.get(&store, &shas[0]).unwrap(), &a),
            "A stayed"
        );
        // B decodes again on its next use.
        assert!(c.get(&store, &shas[1]).is_some());
        assert_eq!(c.evicted.len(), 2);
    }

    /// One image larger than the whole budget still shows.
    #[test]
    fn an_image_over_the_budget_alone_stays() {
        let dir = crate::tests::TempDir::new();
        let mut store = Store::open_path(dir.0.join("s.sqlite")).unwrap();
        let sha = store.put_media(&png(64, 64)).unwrap();
        let mut c = ImageCache::with_budget(1000);
        assert!(c.get(&store, &sha).is_some());
        assert!(c.get(&store, &sha).is_some());
        assert!(c.evicted.is_empty());
    }
}
