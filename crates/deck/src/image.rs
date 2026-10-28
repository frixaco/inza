//! Image header sniffing: pixel dimensions and animation, without decoding.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageFormat {
    Png,
    Jpeg,
    Gif,
    Webp,
    Svg,
}

/// What an image header says about the image.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageInfo {
    pub format: ImageFormat,
    /// Natural width in pixels, after JPEG EXIF orientation is applied.
    pub width: u32,
    pub height: u32,
    pub animated: bool,
}

/// Reads the format, natural size, and animation flag of a PNG, JPEG, GIF,
/// WebP, or SVG file. Returns `None` for other formats, truncated headers, a
/// zero size, or an SVG without an absolute `width` and `height`.
pub fn image_info(bytes: &[u8]) -> Option<ImageInfo> {
    let info = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(bytes)
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        jpeg(bytes)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        gif(bytes)
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        webp(bytes)
    } else {
        svg(bytes)
    }?;
    (info.width > 0 && info.height > 0).then_some(info)
}

fn be32(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?))
}
fn be16(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(i..i + 2)?.try_into().ok()?))
}
fn le16(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}
fn le24(b: &[u8], i: usize) -> Option<u32> {
    let s = b.get(i..i + 3)?;
    Some(u32::from(s[0]) | u32::from(s[1]) << 8 | u32::from(s[2]) << 16)
}
fn le32(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

fn png(b: &[u8]) -> Option<ImageInfo> {
    if b.get(12..16)? != b"IHDR" {
        return None;
    }
    let width = be32(b, 16)?;
    let height = be32(b, 20)?;
    // APNG: an acTL chunk before the first IDAT.
    let mut i = 8;
    let mut animated = false;
    while i + 8 <= b.len() {
        let len = be32(b, i)? as usize;
        let kind = &b[i + 4..i + 8];
        if kind == b"acTL" {
            animated = true;
            break;
        }
        if kind == b"IDAT" || kind == b"IEND" {
            break;
        }
        i = i.checked_add(12 + len)?;
    }
    Some(ImageInfo {
        format: ImageFormat::Png,
        width,
        height,
        animated,
    })
}

fn jpeg(b: &[u8]) -> Option<ImageInfo> {
    let mut i = 2;
    let mut orientation = 1;
    loop {
        // Skip fill bytes.
        while *b.get(i)? == 0xFF && *b.get(i + 1)? == 0xFF {
            i += 1;
        }
        if *b.get(i)? != 0xFF {
            return None;
        }
        let marker = *b.get(i + 1)?;
        i += 2;
        if marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        if marker == 0xD9 || marker == 0xDA {
            return None;
        }
        let len = be16(b, i)? as usize;
        if len < 2 {
            return None;
        }
        let seg = b.get(i + 2..i + len)?;
        if marker == 0xE1 && seg.starts_with(b"Exif\0\0") {
            orientation = exif_orientation(&seg[6..]).unwrap_or(1);
        }
        let sof = (0xC0..=0xCF).contains(&marker) && ![0xC4, 0xC8, 0xCC].contains(&marker);
        if sof {
            let height = u32::from(be16(seg, 1)?);
            let width = u32::from(be16(seg, 3)?);
            let (width, height) = if (5..=8).contains(&orientation) {
                (height, width)
            } else {
                (width, height)
            };
            return Some(ImageInfo {
                format: ImageFormat::Jpeg,
                width,
                height,
                animated: false,
            });
        }
        i += len;
    }
}

fn exif_orientation(t: &[u8]) -> Option<u16> {
    let le = match t.get(0..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |i: usize| if le { le16(t, i) } else { be16(t, i) };
    let u32_at = |i: usize| if le { le32(t, i) } else { be32(t, i) };
    let ifd = u32_at(4)? as usize;
    let count = u16_at(ifd)? as usize;
    for n in 0..count {
        let e = ifd + 2 + n * 12;
        if u16_at(e)? == 0x0112 {
            return u16_at(e + 8);
        }
    }
    None
}

fn gif(b: &[u8]) -> Option<ImageInfo> {
    let width = u32::from(le16(b, 6)?);
    let height = u32::from(le16(b, 8)?);
    let flags = *b.get(10)?;
    let mut i = 13;
    if flags & 0x80 != 0 {
        i += 3 * (1 << ((flags & 7) + 1));
    }
    let mut frames = 0;
    let skip_sub_blocks = |mut i: usize| -> Option<usize> {
        loop {
            let n = *b.get(i)? as usize;
            i += 1;
            if n == 0 {
                return Some(i);
            }
            i += n;
        }
    };
    loop {
        match b.get(i) {
            Some(0x21) => i = skip_sub_blocks(i + 2)?,
            Some(0x2C) => {
                frames += 1;
                if frames > 1 {
                    break;
                }
                let f = *b.get(i + 9)?;
                i += 10;
                if f & 0x80 != 0 {
                    i += 3 * (1 << ((f & 7) + 1));
                }
                i = skip_sub_blocks(i + 1)?;
            }
            // Trailer, or a truncated file after the header: use what we have.
            _ => break,
        }
    }
    if frames == 0 {
        return None;
    }
    Some(ImageInfo {
        format: ImageFormat::Gif,
        width,
        height,
        animated: frames > 1,
    })
}

fn webp(b: &[u8]) -> Option<ImageInfo> {
    let chunk = b.get(12..16)?;
    let data = 20;
    let (width, height, animated) = match chunk {
        b"VP8 " => {
            if b.get(data + 3..data + 6)? != [0x9D, 0x01, 0x2A] {
                return None;
            }
            (
                u32::from(le16(b, data + 6)? & 0x3FFF),
                u32::from(le16(b, data + 8)? & 0x3FFF),
                false,
            )
        }
        b"VP8L" => {
            if *b.get(data)? != 0x2F {
                return None;
            }
            let bits = le32(b, data + 1)?;
            ((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1, false)
        }
        b"VP8X" => {
            let flags = *b.get(data)?;
            (
                le24(b, data + 4)? + 1,
                le24(b, data + 7)? + 1,
                flags & 0x02 != 0,
            )
        }
        _ => return None,
    };
    Some(ImageInfo {
        format: ImageFormat::Webp,
        width,
        height,
        animated,
    })
}

fn svg(b: &[u8]) -> Option<ImageInfo> {
    let text = std::str::from_utf8(b).ok()?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let start = text.find("<svg")?;
    // Only declarations, comments, and whitespace may come before the root.
    let before = &text[..start];
    let mut rest = before.trim();
    while !rest.is_empty() {
        let end = if rest.starts_with("<!--") {
            rest.find("-->")? + 3
        } else if rest.starts_with("<?") || rest.starts_with("<!") {
            rest.find('>')? + 1
        } else {
            return None;
        };
        rest = rest[end..].trim_start();
    }
    let tag_end = text[start..].find('>')? + start;
    let tag = &text[start..tag_end];
    let width = svg_length(svg_attr(tag, "width")?)?;
    let height = svg_length(svg_attr(tag, "height")?)?;
    Some(ImageInfo {
        format: ImageFormat::Svg,
        width,
        height,
        animated: false,
    })
}

fn svg_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut search = tag;
    loop {
        let i = search.find(name)?;
        let before = search[..i].chars().last();
        let after = &search[i + name.len()..];
        let after_trim = after.trim_start();
        if before.is_some_and(char::is_whitespace) && after_trim.starts_with('=') {
            let v = after_trim[1..].trim_start();
            let q = v.chars().next()?;
            if q == '"' || q == '\'' {
                let end = v[1..].find(q)?;
                return Some(&v[1..1 + end]);
            }
            return None;
        }
        search = &search[i + name.len()..];
    }
}

fn svg_length(v: &str) -> Option<u32> {
    let v = v.trim();
    let n = v.strip_suffix("px").unwrap_or(v).trim();
    let f: f64 = n.parse().ok()?;
    (f.is_finite() && f > 0.0).then(|| f.round() as u32)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A minimal valid PNG of the given size (one grey pixel row repeated).
    pub fn png_bytes(w: u32, h: u32, animated: bool) -> Vec<u8> {
        crate::testutil::png(w, h, animated)
    }

    #[test]
    fn png_sizes() {
        let i = image_info(&png_bytes(30, 20, false)).unwrap();
        assert_eq!(
            (i.format, i.width, i.height, i.animated),
            (ImageFormat::Png, 30, 20, false)
        );
        assert!(image_info(&png_bytes(30, 20, true)).unwrap().animated);
    }

    #[test]
    fn gif_frames() {
        let one = crate::testutil::gif(4, 3, 1);
        let two = crate::testutil::gif(4, 3, 2);
        assert_eq!(image_info(&one).unwrap().width, 4);
        assert!(!image_info(&one).unwrap().animated);
        assert!(image_info(&two).unwrap().animated);
    }

    #[test]
    fn webp_and_jpeg() {
        let w = crate::testutil::webp_vp8x(640, 480, false);
        let i = image_info(&w).unwrap();
        assert_eq!((i.width, i.height, i.animated), (640, 480, false));
        assert!(
            image_info(&crate::testutil::webp_vp8x(640, 480, true))
                .unwrap()
                .animated
        );
        let j = crate::testutil::jpeg(100, 50, None);
        assert_eq!(image_info(&j).map(|i| (i.width, i.height)), Some((100, 50)));
        let rotated = crate::testutil::jpeg(100, 50, Some(6));
        assert_eq!(
            image_info(&rotated).map(|i| (i.width, i.height)),
            Some((50, 100))
        );
    }

    #[test]
    fn svg_sizes() {
        let s = br#"<?xml version="1.0"?><!-- x --><svg xmlns="http://www.w3.org/2000/svg" width="200" height="100px"></svg>"#;
        assert_eq!(image_info(s).map(|i| (i.width, i.height)), Some((200, 100)));
        let no_size = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"></svg>"#;
        assert_eq!(image_info(no_size), None);
        let em = br#"<svg width="10em" height="10em"></svg>"#;
        assert_eq!(image_info(em), None);
        assert_eq!(image_info(b"not an image"), None);
        assert_eq!(image_info(b"ID3\x03mp3"), None);
    }
}
