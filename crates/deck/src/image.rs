//! Image header sniffing: pixel dimensions and animation, without decoding.
//!
//! [`ImageHead`] reads the header from a stream, chunk by chunk, and keeps
//! only the bytes it still needs: a window from the current position of
//! the parse (a JPEG segment is at most 64 KiB), the root tag of an SVG
//! (at most [`SVG_TAG_MAX`]), and up to three bytes of a UTF-8 character
//! cut between chunks. Skipped data (image data, PNG chunks, GIF frames)
//! is never held. [`image_info`] runs it on bytes in memory.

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

/// The longest SVG root start tag (`<svg ...>`) that is read for its
/// `width` and `height`; an SVG with a longer one has no image info.
pub const SVG_TAG_MAX: usize = 64 * 1024;

/// Reads the format, natural size, and animation flag of a PNG, JPEG, GIF,
/// WebP, or SVG file. Returns `None` for other formats, truncated headers, a
/// zero size, or an SVG without an absolute `width` and `height`.
pub fn image_info(bytes: &[u8]) -> Option<ImageInfo> {
    let mut h = ImageHead::new();
    h.update(bytes);
    h.finish()
}

/// [`image_info`] of a stream: feed it the chunks with
/// [`ImageHead::update`], then [`ImageHead::finish`].
pub struct ImageHead {
    w: Window,
    /// The parse needs no byte before this offset any more.
    keep_from: u64,
    fmt: Fmt,
    result: Option<Option<ImageInfo>>,
}

enum Fmt {
    /// The first 12 bytes tell the format.
    Sniff,
    Png(Png),
    Jpeg(Jpeg),
    Gif(Gif),
    Webp,
    Svg(Box<Svg>),
}

/// The bytes of a stream from `start` on; offsets are from the start of
/// the stream.
#[derive(Default)]
struct Window {
    buf: Vec<u8>,
    start: u64,
    /// Bytes received.
    len: u64,
    eof: bool,
}

/// Why bytes are not there.
enum Miss {
    /// Not received yet.
    Pending,
    /// Past the end of the stream.
    Eof,
}

impl Window {
    fn push(&mut self, chunk: &[u8], keep_from: u64) {
        self.buf.extend_from_slice(chunk);
        self.len += chunk.len() as u64;
        self.drop_before(keep_from);
    }

    fn drop_before(&mut self, keep_from: u64) {
        if keep_from > self.start {
            let n = (keep_from - self.start).min(self.buf.len() as u64);
            self.buf.drain(..n as usize);
            self.start += n;
        }
    }

    /// Bytes `at..at + n`.
    fn get(&self, at: u64, n: u64) -> Result<&[u8], Miss> {
        let end = at.checked_add(n).ok_or(Miss::Eof)?;
        self.have(end)?;
        if at < self.start {
            // A parse never reads before its `keep_from`.
            debug_assert!(false, "read at {at} before {}", self.start);
            return Err(Miss::Eof);
        }
        let i = (at - self.start) as usize;
        Ok(&self.buf[i..i + n as usize])
    }

    fn byte(&self, at: u64) -> Result<u8, Miss> {
        Ok(self.get(at, 1)?[0])
    }

    /// The stream has at least `end` bytes.
    fn have(&self, end: u64) -> Result<(), Miss> {
        if end <= self.len {
            Ok(())
        } else if self.eof {
            Err(Miss::Eof)
        } else {
            Err(Miss::Pending)
        }
    }
}

/// What a parse step found.
enum Poll {
    Ready(Option<ImageInfo>),
    /// Waiting for more bytes; none before this offset is needed.
    Pending(u64),
}

/// `?` for a window read inside a parser: waits for more bytes, or ends
/// the parse with no info at the end of the stream (a truncated header).
macro_rules! get {
    ($self:ident, $e:expr) => {
        match $e {
            Ok(v) => v,
            Err(Miss::Pending) => return Poll::Pending($self.i),
            Err(Miss::Eof) => return Poll::Ready(None),
        }
    };
}

/// `?` for a value that a header lacks.
macro_rules! some {
    ($e:expr) => {
        match $e {
            Some(v) => v,
            None => return Poll::Ready(None),
        }
    };
}

impl Default for ImageHead {
    fn default() -> Self {
        ImageHead::new()
    }
}

impl ImageHead {
    pub fn new() -> ImageHead {
        ImageHead {
            w: Window::default(),
            keep_from: 0,
            fmt: Fmt::Sniff,
            result: None,
        }
    }

    /// The next bytes of the stream.
    pub fn update(&mut self, chunk: &[u8]) {
        if let Fmt::Svg(svg) = &mut self.fmt {
            svg.feed(chunk);
            return;
        }
        if self.result.is_some() {
            return;
        }
        self.w.push(chunk, self.keep_from);
        self.poll();
    }

    /// The end of the stream: what the header says.
    pub fn finish(mut self) -> Option<ImageInfo> {
        if !matches!(self.fmt, Fmt::Svg(_)) {
            self.w.eof = true;
            if self.result.is_none() {
                self.poll();
            }
        }
        let info = match &mut self.fmt {
            Fmt::Svg(svg) => svg.finish(),
            _ => self.result.flatten(),
        };
        info.filter(|i| i.width > 0 && i.height > 0)
    }

    fn poll(&mut self) {
        loop {
            let p = match &mut self.fmt {
                Fmt::Sniff => {
                    let n = self.w.len.min(12);
                    if n < 12 && !self.w.eof {
                        return;
                    }
                    let b = &self.w.buf[..n as usize];
                    self.fmt = if b.starts_with(b"\x89PNG\r\n\x1a\n") {
                        Fmt::Png(Png::default())
                    } else if b.starts_with(&[0xFF, 0xD8]) {
                        Fmt::Jpeg(Jpeg {
                            i: 2,
                            orientation: 1,
                        })
                    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
                        Fmt::Gif(Gif::default())
                    } else if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
                        Fmt::Webp
                    } else {
                        let mut svg = Box::new(Svg::new());
                        svg.feed(&self.w.buf);
                        self.w = Window::default();
                        self.fmt = Fmt::Svg(svg);
                        return;
                    };
                    continue;
                }
                Fmt::Png(p) => p.poll(&self.w),
                Fmt::Jpeg(j) => j.poll(&self.w),
                Fmt::Gif(g) => g.poll(&self.w),
                // Every field is in the first 30 bytes.
                Fmt::Webp => match self.w.have(30) {
                    Err(Miss::Pending) => Poll::Pending(0),
                    _ => Poll::Ready(webp(&self.w.buf)),
                },
                Fmt::Svg(_) => return,
            };
            match p {
                Poll::Ready(r) => {
                    self.result = Some(r);
                    self.w = Window::default();
                }
                Poll::Pending(keep_from) => {
                    self.keep_from = keep_from;
                    self.w.drop_before(keep_from);
                }
            }
            return;
        }
    }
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

/// PNG: the `IHDR` chunk, then an `acTL` chunk before the first `IDAT`
/// makes an APNG.
#[derive(Default)]
struct Png {
    /// The size, once `IHDR` is read.
    size: Option<(u32, u32)>,
    /// The next chunk.
    i: u64,
}

impl Png {
    fn poll(&mut self, w: &Window) -> Poll {
        let (width, height) = match self.size {
            Some(s) => s,
            None => {
                let b = get!(self, w.get(12, 12));
                if &b[0..4] != b"IHDR" {
                    return Poll::Ready(None);
                }
                let s = (some!(be32(b, 4)), some!(be32(b, 8)));
                self.size = Some(s);
                self.i = 8;
                s
            }
        };
        let info = |animated| {
            Poll::Ready(Some(ImageInfo {
                format: ImageFormat::Png,
                width,
                height,
                animated,
            }))
        };
        loop {
            let head = match w.get(self.i, 8) {
                Ok(b) => b,
                Err(Miss::Pending) => return Poll::Pending(self.i),
                // No chunk header left.
                Err(Miss::Eof) => return info(false),
            };
            let len = u64::from(some!(be32(head, 0)));
            match &head[4..8] {
                b"acTL" => return info(true),
                b"IDAT" | b"IEND" => return info(false),
                _ => self.i = some!(self.i.checked_add(12 + len)),
            }
        }
    }
}

/// JPEG: segments up to the first start-of-frame; an EXIF segment before
/// it can turn the image.
struct Jpeg {
    /// The next marker (or fill byte).
    i: u64,
    orientation: u16,
}

impl Jpeg {
    fn poll(&mut self, w: &Window) -> Poll {
        loop {
            // Skip fill bytes.
            while get!(self, w.byte(self.i)) == 0xFF && get!(self, w.byte(self.i + 1)) == 0xFF {
                self.i += 1;
            }
            if get!(self, w.byte(self.i)) != 0xFF {
                return Poll::Ready(None);
            }
            let marker = get!(self, w.byte(self.i + 1));
            let i = self.i + 2;
            if marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
                self.i = i;
                continue;
            }
            if marker == 0xD9 || marker == 0xDA {
                return Poll::Ready(None);
            }
            let len = u64::from(some!(be16(get!(self, w.get(i, 2)), 0)));
            if len < 2 {
                return Poll::Ready(None);
            }
            let sof = (0xC0..=0xCF).contains(&marker) && ![0xC4, 0xC8, 0xCC].contains(&marker);
            if marker == 0xE1 || sof {
                let seg = get!(self, w.get(i + 2, len - 2));
                if sof {
                    let height = u32::from(some!(be16(seg, 1)));
                    let width = u32::from(some!(be16(seg, 3)));
                    let (width, height) = if (5..=8).contains(&self.orientation) {
                        (height, width)
                    } else {
                        (width, height)
                    };
                    return Poll::Ready(Some(ImageInfo {
                        format: ImageFormat::Jpeg,
                        width,
                        height,
                        animated: false,
                    }));
                }
                if seg.starts_with(b"Exif\0\0") {
                    self.orientation = exif_orientation(&seg[6..]).unwrap_or(1);
                }
            } else {
                // The whole segment must be there, as for the others.
                get!(self, w.have(i + len));
            }
            self.i = i + len;
        }
    }
}

/// GIF: the screen size, then the blocks up to a second image (animated).
#[derive(Default)]
struct Gif {
    size: Option<(u32, u32)>,
    i: u64,
    frames: u32,
    /// In the data sub-blocks of an extension or an image.
    in_sub_blocks: bool,
}

impl Gif {
    fn poll(&mut self, w: &Window) -> Poll {
        let (width, height) = match self.size {
            Some(s) => s,
            None => {
                let b = get!(self, w.get(0, 13));
                let s = (u32::from(some!(le16(b, 6))), u32::from(some!(le16(b, 8))));
                let flags = b[10];
                self.i = 13;
                if flags & 0x80 != 0 {
                    self.i += 3 * (1 << ((flags & 7) + 1));
                }
                self.size = Some(s);
                s
            }
        };
        loop {
            if self.in_sub_blocks {
                let n = u64::from(get!(self, w.byte(self.i)));
                self.i += 1 + n;
                self.in_sub_blocks = n != 0;
                continue;
            }
            match w.byte(self.i) {
                Err(Miss::Pending) => return Poll::Pending(self.i),
                Ok(0x21) => {
                    self.i += 2;
                    self.in_sub_blocks = true;
                }
                Ok(0x2C) => {
                    if self.frames >= 1 {
                        self.frames += 1;
                        break;
                    }
                    let f = get!(self, w.byte(self.i + 9));
                    self.frames = 1;
                    self.i += 10;
                    if f & 0x80 != 0 {
                        self.i += 3 * (1 << ((f & 7) + 1));
                    }
                    // The LZW code size, then the data.
                    self.i += 1;
                    self.in_sub_blocks = true;
                }
                // The trailer, or a truncated file after the header: use
                // what there is.
                _ => break,
            }
        }
        if self.frames == 0 {
            return Poll::Ready(None);
        }
        Poll::Ready(Some(ImageInfo {
            format: ImageFormat::Gif,
            width,
            height,
            animated: self.frames > 1,
        }))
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

/// SVG: UTF-8 text whose root `<svg` tag comes after only whitespace,
/// declarations (`<?...>`, `<!...>`) and comments, with an absolute
/// `width` and `height`. The whole file must be UTF-8. Read character by
/// character: only the root tag is kept.
struct Svg {
    /// The bytes of a character cut at the end of the last chunk.
    partial: Vec<u8>,
    at_start: bool,
    st: SvgState,
    /// Not UTF-8: no info.
    invalid: bool,
}

enum SvgState {
    /// Whitespace between the items before the root.
    Between,
    /// The first characters of an item (at most 4).
    Head(String),
    /// In a comment (`<!--`, `comment`) or a declaration, with the last
    /// three characters.
    Item {
        comment: bool,
        last: [char; 3],
    },
    /// The root tag so far.
    Root(String),
    Done(Option<ImageInfo>),
}

impl Svg {
    fn new() -> Svg {
        Svg {
            partial: Vec::new(),
            at_start: true,
            st: SvgState::Between,
            invalid: false,
        }
    }

    fn feed(&mut self, chunk: &[u8]) {
        if self.invalid {
            return;
        }
        let joined;
        let bytes = if self.partial.is_empty() {
            chunk
        } else {
            joined = [std::mem::take(&mut self.partial).as_slice(), chunk].concat();
            &joined
        };
        let (text, rest) = match std::str::from_utf8(bytes) {
            Ok(t) => (t, &[][..]),
            // A character cut at the end of the chunk.
            Err(e) if e.error_len().is_none() => (
                std::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or_default(),
                &bytes[e.valid_up_to()..],
            ),
            Err(_) => {
                self.invalid = true;
                return;
            }
        };
        if !matches!(self.st, SvgState::Done(_)) {
            for c in text.chars() {
                self.char(c);
                if matches!(self.st, SvgState::Done(_)) {
                    break;
                }
            }
        }
        self.partial = rest.to_vec();
    }

    fn finish(&mut self) -> Option<ImageInfo> {
        match &self.st {
            SvgState::Done(info) if !self.invalid && self.partial.is_empty() => *info,
            _ => None,
        }
    }

    fn char(&mut self, c: char) {
        if std::mem::take(&mut self.at_start) && c == '\u{feff}' {
            return;
        }
        let none = SvgState::Done(None);
        self.st = match std::mem::replace(&mut self.st, SvgState::Between) {
            SvgState::Between if c.is_whitespace() => SvgState::Between,
            SvgState::Between if c == '<' => SvgState::Head("<".into()),
            SvgState::Between => none,
            SvgState::Head(mut h) => {
                h.push(c);
                match h.as_str() {
                    "<svg" => SvgState::Root(h),
                    "<s" | "<sv" | "<!" | "<!-" => SvgState::Head(h),
                    _ if h.starts_with("<s") => none,
                    _ if h.starts_with("<?") || h.starts_with("<!") => {
                        // Read the item from its start: its third
                        // character on can end it.
                        let comment = h == "<!--";
                        let cs: Vec<char> = h.chars().collect();
                        let mut st = SvgState::Item {
                            comment,
                            last: ['\0', cs[0], cs[1]],
                        };
                        for &c in &cs[2..] {
                            st = item(st, c);
                        }
                        st
                    }
                    _ => none,
                }
            }
            st @ SvgState::Item { .. } => item(st, c),
            SvgState::Root(mut tag) => {
                if c == '>' {
                    let size = svg_attr(&tag, "width")
                        .and_then(svg_length)
                        .zip(svg_attr(&tag, "height").and_then(svg_length));
                    SvgState::Done(size.map(|(width, height)| ImageInfo {
                        format: ImageFormat::Svg,
                        width,
                        height,
                        animated: false,
                    }))
                } else if tag.len() + c.len_utf8() > SVG_TAG_MAX {
                    none
                } else {
                    tag.push(c);
                    SvgState::Root(tag)
                }
            }
            st @ SvgState::Done(_) => st,
        };
    }
}

/// One more character of a comment or declaration before the root.
fn item(st: SvgState, c: char) -> SvgState {
    let SvgState::Item { comment, last } = st else {
        return st;
    };
    // The first `<svg` is the root: inside an item, the file has none.
    if last == ['<', 's', 'v'] && c == 'g' {
        return SvgState::Done(None);
    }
    let end = c == '>' && (!comment || last[1..] == ['-', '-']);
    if end {
        SvgState::Between
    } else {
        SvgState::Item {
            comment,
            last: [last[1], last[2], c],
        }
    }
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

    /// The bytes an [`ImageHead`] holds at most while it reads `f` in
    /// chunks of 64 KiB, and what it found.
    fn held(f: &[u8]) -> (usize, Option<ImageInfo>) {
        let mut h = ImageHead::new();
        let mut most = 0;
        for c in f.chunks(64 * 1024) {
            h.update(c);
            let svg = match &h.fmt {
                Fmt::Svg(s) => {
                    s.partial.len()
                        + match &s.st {
                            SvgState::Root(t) | SvgState::Head(t) => t.len(),
                            _ => 0,
                        }
                }
                _ => 0,
            };
            most = most.max(h.w.buf.len() + svg);
        }
        (most, h.finish())
    }

    /// A header after or among large parts of a file is read without
    /// holding them: the window keeps at most one JPEG segment and one
    /// chunk of the stream.
    #[test]
    fn large_files_are_not_held() {
        let big = 20 * 1024 * 1024;
        let limit = 64 * 1024 + 65_536 + 8;
        // An APNG whose acTL comes after a 20 MiB text chunk.
        let mut png = png_bytes(5, 6, true);
        let mut text = (big as u32).to_be_bytes().to_vec();
        text.extend_from_slice(b"tEXt");
        text.resize(8 + big + 4, b'x');
        png.splice(33..33, text);
        let (most, info) = held(&png);
        assert!(info.unwrap().animated);
        assert!(most <= limit, "{most}");
        // A JPEG after 300 APP2 segments of 64 KiB.
        let mut jpeg = crate::testutil::jpeg(10, 20, Some(6));
        let mut seg = vec![0xFF, 0xE2, 0xFF, 0xFF];
        seg.resize(4 + 65_533, 7);
        let segs: Vec<u8> = seg.iter().copied().cycle().take(seg.len() * 300).collect();
        jpeg.splice(2..2, segs);
        let (most, info) = held(&jpeg);
        assert_eq!(info.map(|i| (i.width, i.height)), Some((20, 10)));
        assert!(most <= limit, "{most}");
        // A GIF whose first frame has 20 MiB of data, then a second one.
        let mut gif = crate::testutil::gif(4, 3, 2);
        let mut data = Vec::new();
        for _ in 0..big / 256 {
            data.push(255);
            data.extend_from_slice(&[1; 255]);
        }
        let first_data = 13 + 6 + 8 + 10 + 1;
        gif.splice(first_data..first_data, data);
        let (most, info) = held(&gif);
        assert!(info.unwrap().animated);
        assert!(most <= limit, "{most}");
        // An SVG after a 20 MiB comment, with 20 MiB of content; and a
        // text file that starts with `<`.
        let mut svg = b"<!--".to_vec();
        svg.resize(big, b'-');
        svg.extend_from_slice(b"-->\n<svg width=\"3\" height=\"4\">");
        svg.resize(2 * big, b'a');
        let (most, info) = held(&svg);
        assert_eq!(info.map(|i| (i.width, i.height)), Some((3, 4)));
        assert!(most <= limit, "{most}");
        let mut html = b"<html>".to_vec();
        html.resize(big, b'a');
        let (most, info) = held(&html);
        assert_eq!(info, None);
        assert!(most <= limit, "{most}");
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
