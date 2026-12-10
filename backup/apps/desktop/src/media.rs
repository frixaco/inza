//! Decoded images, by blob.
//!
//! A blob decodes off the main thread the first time a card shows it
//! (`AppState::card_images`); until then the painter draws a placeholder
//! of the image's size, so the card does not move when it arrives.
//!
//! Decoded pixels are large (a 4000×3000 photo is 48 MB), so the cache
//! keeps at most [`BUDGET`] bytes and drops the least recently used images
//! first. GPUI keeps a texture for every image it painted; the dropped
//! images wait in [`ImageCache::evicted`] until the window frees their
//! textures.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui_kit::RenderImage;
use inza_core::study::MediaInfo;
use inza_render::{Card, MediaKind, Section};

/// The longest side a decoded image keeps. A card draws an image at most
/// about 720 points wide (1440 pixels on a Retina screen); a 48 MP photo
/// from a phone would hold 190 MB of pixels and a texture of that size.
pub const MAX_SIDE: u32 = 2048;

/// The most pixels an image may have to decode: 50 megapixels, more than
/// a 48 MP phone photo. A file of a few bytes can claim a picture of
/// 10 000 × 10 000 (400 MB decoded); such an image shows as a
/// placeholder.
pub const MAX_PIXELS: u64 = 50_000_000;

/// Decodes PNG, JPEG, WebP, or GIF bytes (first frame) for GPUI, which
/// wants BGRA, at most [`MAX_SIDE`] on its longest side. The painter
/// sizes images by their natural size from the core, so a smaller decode
/// draws the same.
///
/// One decode runs at a time: a card with several large images decoded
/// them on every core at once, each up to [`MAX_PIXELS`] × 4 bytes.
pub fn decode(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let reader = || image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format();
    let (w, h) = reader().ok()?.into_dimensions().ok()?;
    if u64::from(w) * u64::from(h) > MAX_PIXELS {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_PIXELS * 4 + (1 << 20));
    let mut r = reader().ok()?;
    r.limits(limits);
    let mut img = r.decode().ok()?;
    if img.width().max(img.height()) > MAX_SIDE {
        // Box sampling: no float copy of the whole picture, as a filter
        // resize makes.
        img = img.thumbnail(MAX_SIDE, MAX_SIDE);
    }
    let mut rgba = img.into_rgba8();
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
    /// Blobs being decoded.
    pub decoding: HashSet<String>,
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
            decoding: HashSet::new(),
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

    /// The image of a blob, if it was decoded: `Some(None)` for a blob
    /// that does not decode. Counts as a use.
    pub fn get(&mut self, sha256: &str) -> Option<Option<Arc<RenderImage>>> {
        self.clock += 1;
        let hit = self.by_sha.get_mut(sha256)?;
        hit.used = self.clock;
        Some(hit.img.clone())
    }

    /// Keeps a decoded image (`None`: the blob does not decode). The least
    /// recently used go first; the new one stays even when it alone is
    /// over the budget.
    pub fn insert(&mut self, sha256: &str, img: Option<Arc<RenderImage>>) {
        self.clock += 1;
        let size = img.as_ref().map_or(0, |i| {
            let s = i.size(0);
            s.width.0 as usize * s.height.0 as usize * 4
        });
        if let Some(old) = self.by_sha.insert(
            sha256.to_string(),
            Entry {
                img,
                bytes: size,
                used: self.clock,
            },
        ) {
            self.bytes -= old.bytes;
            self.evicted.extend(old.img);
        }
        self.bytes += size;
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
    }
}

/// The blobs of every image slot and occlusion image of a card that are on
/// this device: (asset path, SHA-256).
pub fn card_images(
    card: &Card,
    media: &std::collections::BTreeMap<String, MediaInfo>,
) -> Vec<(String, String)> {
    image_srcs(card)
        .into_iter()
        .filter_map(|src| {
            let info = media.get(&src).filter(|i| i.available)?;
            Some((src, info.sha256.clone()))
        })
        .collect()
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

    fn image(w: u32, h: u32) -> Arc<RenderImage> {
        Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::new(w, h),
        )]))
    }

    /// Three 100×100 images (40 000 bytes each) in a cache for two: the
    /// least recently used one goes, and goes to `evicted`.
    #[test]
    fn the_least_recently_used_image_goes_over_the_budget() {
        let size = |i: u32| 100 * (100 + i as usize) * 4;
        let mut c = ImageCache::with_budget(size(0) + size(2) + 100);
        let a = image(100, 100);
        c.insert("a", Some(a.clone()));
        c.insert("b", Some(image(100, 101)));
        // A is used again, so B is now the oldest.
        assert!(c.get("a").is_some());
        c.insert("c", Some(image(100, 102)));
        assert_eq!(c.bytes(), size(0) + size(2));
        assert_eq!(c.evicted.len(), 1);
        assert_eq!(c.evicted[0].size(0).height.0, 101);
        assert!(Arc::ptr_eq(&c.get("a").unwrap().unwrap(), &a), "A stayed");
        // B decodes again on its next use.
        assert!(c.get("b").is_none());
    }

    /// A photo larger than any card decodes at most 2048 pixels on its
    /// longest side, with its aspect ratio.
    #[test]
    fn a_huge_image_decodes_at_most_max_side() {
        let mut png = Vec::new();
        image::DynamicImage::new_rgb8(6000, 1500)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let s = decode(&png).unwrap().size(0);
        assert_eq!((s.width.0, s.height.0), (2048, 512));
        // A small one keeps its size.
        let mut png = Vec::new();
        image::DynamicImage::new_rgb8(300, 200)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let s = decode(&png).unwrap().size(0);
        assert_eq!((s.width.0, s.height.0), (300, 200));
    }

    /// A 42-byte GIF whose screen is `w`×`h` with one 1×1 frame.
    fn gif_bomb(w: u16, h: u16) -> Vec<u8> {
        let mut g = b"GIF89a".to_vec();
        g.extend(w.to_le_bytes());
        g.extend(h.to_le_bytes());
        g.extend([0, 0, 0]);
        // One 1×1 frame with a local table of two colors.
        g.push(0x2c);
        g.extend([0, 0, 0, 0, 1, 0, 1, 0, 0x80]);
        g.extend([0, 0, 0, 255, 255, 255]);
        // LZW, code size 2: clear, pixel 0, end.
        g.extend([2, 2, 0x44, 0x01, 0, 0x3b]);
        g
    }

    /// A tiny file that claims a huge picture (a GIF screen of 10 000 ×
    /// 10 000 is 400 MB of pixels) is not decoded: a card with a few of
    /// them made the app take gigabytes at once, one decode per core. A
    /// photo of 48 megapixels still decodes.
    #[test]
    fn a_tiny_file_with_a_huge_picture_is_not_decoded() {
        let small = gif_bomb(300, 200);
        let s = decode(&small).expect("a small GIF decodes").size(0);
        assert_eq!((s.width.0, s.height.0), (300, 200));
        assert!(decode(&gif_bomb(10_000, 10_000)).is_none());
        let photo = gif_bomb(8000, 6000);
        let s = decode(&photo).expect("48 megapixels decode").size(0);
        assert_eq!((s.width.0, s.height.0), (2048, 1536));
    }

    /// One image larger than the whole budget still shows.
    #[test]
    fn an_image_over_the_budget_alone_stays() {
        let mut c = ImageCache::with_budget(1000);
        c.insert("a", Some(image(64, 64)));
        assert!(c.get("a").unwrap().is_some());
        assert!(c.evicted.is_empty());
    }
}
