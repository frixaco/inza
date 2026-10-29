//! Images from the local media store, decoded once per blob.
//!
//! The painter gets ready `RenderImage`s keyed by asset path, so an image
//! draws in the same frame as the card (no asynchronous loading, which also
//! keeps the offscreen screenshots complete).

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

#[derive(Default)]
pub struct ImageCache {
    by_sha: HashMap<String, Option<Arc<RenderImage>>>,
}

impl ImageCache {
    /// The image of a blob, from the store on first use. `None` while the
    /// blob is not on this device or does not decode.
    pub fn get(&mut self, store: &Store, sha256: &str) -> Option<Arc<RenderImage>> {
        if let Some(hit) = self.by_sha.get(sha256) {
            return hit.clone();
        }
        let bytes = store.get_media(sha256).ok().flatten();
        let Some(bytes) = bytes else {
            // Not here yet: ask again next time (a sync may bring it).
            return None;
        };
        let img = decode(&bytes);
        self.by_sha.insert(sha256.to_string(), img.clone());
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
