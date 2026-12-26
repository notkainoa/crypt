//! What a picture is and how large, from its first bytes: one rule for the reader, the pictures that are fetched
//! ahead, and those handed to the phone. Nothing is decoded here.

/// The most pixels one picture may decode to (104 MB as RGBA), and the longest side: a phone's photo in the size
/// it takes by default (5712 × 4284) is inside it. The same as in `vendor/blitz-dom/src/pictures.rs`.
/// Bounds decoded image dimensions so oversized headers cannot allocate unbounded RGBA memory.
pub const MAX_IMAGE_PIXELS: u64 = 26_000_000;
pub const MAX_IMAGE_SIDE: u32 = 16_384;
/// The most pixels of a picture that is handed on: a phone's largest photos (48 million) are inside it.
pub const MAX_SERVED_PIXELS: u64 = 50_000_000;
/// A raster picture's size from its header, without decoding it: PNG, GIF, JPEG, WebP, BMP, ICO, TIFF, and
/// AVIF or HEIC. `None` for anything else (an SVG, which is drawn at its laid-out size, or bytes no decoder
/// takes), and for one whose header can't be read.
pub fn image_size(b: &[u8]) -> Option<(u32, u32)> {
    let be16 = |i: usize| b.get(i..).and_then(|s| s.get(..2)).map(|s| u16::from_be_bytes([s[0], s[1]]) as u32);
    let le16 = |i: usize| b.get(i..).and_then(|s| s.get(..2)).map(|s| u16::from_le_bytes([s[0], s[1]]) as u32);
    let be32 = |i: usize| b.get(i..).and_then(|s| s.get(..4)).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]));
    let le32 = |i: usize| b.get(i..).and_then(|s| s.get(..4)).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]));
    let le24 = |i: usize| b.get(i..).and_then(|s| s.get(..3)).map(|s| u32::from_le_bytes([s[0], s[1], s[2], 0]));
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some((be32(16)?, be32(20)?));
    }
    if b.starts_with(b"GIF8") {
        return Some((le16(6)?, le16(8)?));
    }
    if b.starts_with(b"BM") {
        let dib = le32(14)?;
        if dib == 12 {
            // BITMAPCOREHEADER (OS/2 1.x): 16-bit unsigned width & height.
            return Some((le16(18)?, le16(20)?));
        }
        if dib >= 40 {
            // BITMAPINFOHEADER and newer: 32-bit signed width & height (negative height = top-down).
            let w = (le32(18)? as i32).unsigned_abs();
            let h = (le32(22)? as i32).unsigned_abs();
            return Some((w, h));
        }
        return None;
    }
    if b.starts_with(&[0, 0, 1, 0]) {
        // An icon holds several pictures, each a PNG or a bitmap: the largest counts.
        let count = le16(4)? as usize;
        if count > 64 {
            return None;
        }
        let one = |n: usize| {
            let picture = b.get(le32(6 + n * 16 + 12)? as usize..)?;
            if picture.starts_with(b"\x89PNG\r\n\x1a\n") {
                return image_size(picture);
            }
            let number = |at: usize| picture.get(at..at + 4).map(|s| i32::from_le_bytes([s[0], s[1], s[2], s[3]]));
            (number(0)? >= 40).then_some((number(4)?.unsigned_abs(), number(8)?.unsigned_abs()))
        };
        let sizes: Option<Vec<_>> = (0..count).map(one).collect();
        return sizes?.into_iter().max_by_key(|(w, h)| u64::from(*w) * u64::from(*h));
    }
    if is_heif(b) {
        // The sizes of what it's made of, of the whole among them.
        let about = part(part(part(b, b"meta")?.get(4..)?, b"iprp")?, b"ipco")?;
        let sizes = parts(about).filter(|(name, _)| *name == b"ispe").map(|(_, size)| {
            let side = |at: usize| size.get(at..at + 4).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]));
            side(4).zip(side(8))
        });
        return sizes.collect::<Option<Vec<_>>>()?.into_iter().max_by_key(|(w, h)| u64::from(*w) * u64::from(*h));
    }
    if b.starts_with(&[0xff, 0xd8]) {
        let mut i = 2;
        while i + 4 <= b.len() {
            if b[i] != 0xff {
                return None;
            }
            let m = b[i + 1];
            if m == 0xff {
                i += 1;
                continue;
            }
            match m {
                0xc0..=0xc2 => return Some((be16(i + 7)?, be16(i + 5)?)),
                // Kinds that no decoder here takes, and marks that don't come before the size.
                0x00 | 0x01 | 0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf | 0xd0..=0xd9 => return None,
                _ => {}
            }
            i += 2 + be16(i + 2)? as usize;
        }
        return None;
    }
    if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") {
        return match b.get(12..16)? {
            b"VP8 " | b"VP8L" => webp_part(b, 12),
            b"VP8X" if le32(16)? == 10 => {
                let whole = (le24(24)? + 1, le24(27)? + 1);
                // The pictures in it, each of the size that is said before it.
                let (mut at, mut any) = (30, false);
                while let Some(name) = b.get(at..).and_then(|rest| rest.get(..4)) {
                    let long = le32(at + 4)? as usize;
                    match name {
                        b"VP8 " | b"VP8L" if webp_part(b, at)? != whole => return None,
                        b"VP8 " | b"VP8L" => any = true,
                        b"ANMF" => {
                            let frame = (le24(at + 14)? + 1, le24(at + 17)? + 1);
                            let picture = if b.get(at + 24..at + 28)? == b"ALPH" {
                                let skip = le32(at + 28)? as usize;
                                (at + 32).checked_add(skip)?.checked_add(skip & 1)?
                            } else {
                                at + 24
                            };
                            if frame.0 > whole.0 || frame.1 > whole.1 || webp_part(b, picture)? != frame {
                                return None;
                            }
                            any = true;
                        }
                        _ => {}
                    }
                    at = (at + 8).checked_add(long)?.checked_add(long & 1)?;
                }
                any.then_some(whole)
            }
            _ => None,
        };
    }
    type Read<'a> = &'a dyn Fn(usize) -> Option<u32>;
    let (rd16, rd32): (Read, Read) = if b.starts_with(b"II*\0") {
        (&le16, &le32)
    } else if b.starts_with(b"MM\0*") {
        (&be16, &be32)
    } else {
        return None;
    };
    let ifd = rd32(4)? as usize;
    let (mut w, mut h) = (None, None);
    for e in 0..rd16(ifd)? as usize {
        let at = ifd.checked_add(2)?.checked_add(e.checked_mul(12)?)?;
        let value = match rd16(at + 2)? {
            3 => rd16(at + 8)?,
            4 => rd32(at + 8)?,
            _ => 0,
        };
        // (Said twice, or in a way that isn't usual: not measured.)
        match rd16(at)? {
            256 if value == 0 || w.replace(value).is_some() => return None,
            257 if value == 0 || h.replace(value).is_some() => return None,
            _ => {}
        }
    }
    Some((w?, h?))
}

/// The parts that an AVIF or HEIC file, or one of its parts, is made of.
fn parts(b: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut rest = b;
    std::iter::from_fn(move || {
        let head = rest.get(..8)?;
        let (from, to) = match u32::from_be_bytes([head[0], head[1], head[2], head[3]]) {
            // As far as the file goes; or with a longer number after the name.
            0 => (8, rest.len()),
            1 => (16, usize::try_from(u64::from_be_bytes(rest.get(8..16)?.try_into().ok()?)).ok()?),
            long => (8, long as usize),
        };
        let inside = rest.get(from..to)?;
        rest = &rest[to..];
        Some((&head[4..], inside))
    })
}

fn part<'a>(b: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    parts(b).find(|(n, _)| *n == name).map(|(_, inside)| inside)
}

/// The size of the WebP picture whose part begins at `at`.
fn webp_part(b: &[u8], at: usize) -> Option<(u32, u32)> {
    let le16 = |i: usize| b.get(i..).and_then(|s| s.get(..2)).map(|s| u32::from(u16::from_le_bytes([s[0], s[1]])) & 0x3fff);
    let data = at.checked_add(8)?;
    match b.get(at..data)?.get(..4)? {
        b"VP8 " => Some((le16(data + 6)?, le16(data + 8)?)),
        b"VP8L" => {
            let s = b.get(data + 1..data + 5)?;
            let v = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
            Some(((v & 0x3fff) + 1, ((v >> 14) & 0x3fff) + 1))
        }
        _ => None,
    }
}

fn too_large_for(b: &[u8], max_pixels: u64) -> bool {
    match image_size(b) {
        Some((w, h)) => w == 0 || h == 0 || w > MAX_IMAGE_SIDE || h > MAX_IMAGE_SIDE || u64::from(w) * u64::from(h) > max_pixels,
        None => is_raster(b),
    }
}

/// Whether a picture is too large to decode: over `MAX_IMAGE_PIXELS` or `MAX_IMAGE_SIDE`, or a raster whose
/// size can't be read.
pub fn image_too_large(b: &[u8]) -> bool {
    too_large_for(b, MAX_IMAGE_PIXELS)
}

/// Whether a picture is too large to hand on: over `MAX_SERVED_PIXELS` or `MAX_IMAGE_SIDE`, or a raster whose
/// size can't be read. Drawings are unaffected.
pub fn too_large_to_serve(b: &[u8]) -> bool {
    too_large_for(b, MAX_SERVED_PIXELS)
}

/// Bytes that are a picture: PNG, GIF, JPEG, WebP, AVIF/HEIF, BMP, ICO, TIFF, or SVG (an XML
/// document whose first element is `svg`).
pub fn is_picture(b: &[u8]) -> bool {
    let raster = b.starts_with(b"\x89PNG\r\n\x1a\n")
        || b.starts_with(b"GIF87a")
        || b.starts_with(b"GIF89a")
        || b.starts_with(&[0xff, 0xd8, 0xff])
        || (b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP"))
        || is_heif(b)
        || b.starts_with(b"BM")
        || b.starts_with(&[0, 0, 1, 0])
        || b.starts_with(b"II*\0")
        || b.starts_with(b"MM\0*");
    if raster {
        return true;
    }
    // SVG: past a byte-order mark, white space, an XML declaration, comments and a doctype, the
    // first element is <svg.
    // (Some programs write a long list of names into the doctype.)
    let head = String::from_utf8_lossy(&b[..b.len().min(65_536)]).to_ascii_lowercase();
    let mut t = head.trim_start_matches('\u{feff}').trim_start();
    loop {
        if let Some(rest) = t.strip_prefix("<?") {
            t = rest.find("?>").map_or("", |e| &rest[e + 2..]).trim_start();
        } else if let Some(rest) = t.strip_prefix("<!--") {
            t = rest.find("-->").map_or("", |e| &rest[e + 3..]).trim_start();
        } else if let Some(rest) = t.strip_prefix("<!doctype") {
            let names = rest.find('[').filter(|at| rest.find('>').is_none_or(|end| *at < end));
            let from = names.map_or(0, |at| rest[at..].find(']').map_or(rest.len(), |end| at + end));
            t = rest[from..].find('>').map_or("", |e| &rest[from + e + 1..]).trim_start();
        } else {
            break;
        }
    }
    t.starts_with("<svg")
}

/// AVIF or HEIC, by the kind the file says it is.
fn is_heif(b: &[u8]) -> bool {
    b.get(4..8) == Some(b"ftyp") && b.get(8..12).is_some_and(|t| matches!(t, b"avif" | b"avis" | b"heic" | b"heix" | b"mif1"))
}

/// Bytes that are a picture made of pixels, as `is_picture` has them, but no drawing.
pub fn is_raster(b: &[u8]) -> bool {
    b.starts_with(b"\x89PNG")
        || b.starts_with(b"GIF8")
        || b.starts_with(&[0xff, 0xd8])
        || (b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP"))
        || is_heif(b)
        || b.starts_with(b"BM")
        || b.starts_with(&[0, 0, 1, 0])
        || b.starts_with(b"II*\0")
        || b.starts_with(b"MM\0*")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        [b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".as_slice(), &w.to_be_bytes(), &h.to_be_bytes()].concat()
    }
    /// An icon with these bytes as its one picture.
    fn icon(inside: &[u8]) -> Vec<u8> {
        [&[0, 0, 1, 0, 1, 0, 48, 32, 0, 0, 1, 0, 32, 0][..], &(inside.len() as u32).to_le_bytes(), &22u32.to_le_bytes(), inside].concat()
    }
    fn bitmap(w: i32, h: i32) -> Vec<u8> {
        [&40u32.to_le_bytes()[..], &w.to_le_bytes(), &h.to_le_bytes()].concat()
    }
    fn avif(sizes: &[(u32, u32)]) -> Vec<u8> {
        let part = |name: &[u8], inside: &[u8]| [&(inside.len() as u32 + 8).to_be_bytes()[..], name, inside].concat();
        let sizes = sizes.iter().flat_map(|(w, h)| part(b"ispe", &[&[0; 4][..], &w.to_be_bytes(), &h.to_be_bytes()].concat())).collect::<Vec<_>>();
        [part(b"ftyp", b"avif\0\0\0\0mif1"), part(b"free", &[0; 9]), part(b"meta", &[&[0; 4][..], &part(b"iprp", &part(b"ipco", &sizes))].concat())].concat()
    }

    /// A WebP of the longer kind: the whole's size, then a still picture or the first one of an animation.
    fn webp(whole: (u32, u32), one: (u32, u32), moves: bool) -> Vec<u8> {
        let part = |name: &[u8], inside: &[u8]| [name, &(inside.len() as u32).to_le_bytes(), inside].concat();
        let side = |n: u32| (n - 1).to_le_bytes()[..3].to_vec();
        let picture = part(b"VP8L", &[&[0x2f][..], &((one.0 - 1) | (one.1 - 1) << 14).to_le_bytes(), &[0]].concat());
        let picture = if moves { part(b"ANMF", &[&[0; 6][..], &side(one.0), &side(one.1), &[0; 4], &picture].concat()) } else { picture };
        let head = part(b"VP8X", &[&[0; 4][..], &side(whole.0), &side(whole.1)].concat());
        [&b"RIFF\0\0\0\0WEBP"[..], &head, &part(b"ICCP", &[1, 2, 3, 0]), &picture].concat()
    }

    #[test]
    fn every_kind_of_picture_is_measured() {
        let bmp = [b"BM".as_slice(), &[0; 12], &bitmap(40, -30)].concat();
        for (kind, bytes, size) in [
            ("PNG", png(40, 30), (40, 30)),
            ("GIF", b"GIF89a\x28\0\x1e\0".to_vec(), (40, 30)),
            ("BMP, from the top down", bmp, (40, 30)),
            ("an icon's PNG", icon(&png(48, 32)), (48, 32)),
            ("an icon's bitmap, twice as high for its mask", icon(&bitmap(48, 64)), (48, 64)),
            ("WebP", webp((40, 30), (40, 30), false), (40, 30)),
            ("WebP that moves", webp((40, 30), (20, 10), true), (40, 30)),
            ("AVIF, the largest of its parts", avif(&[(20, 10), (40, 30)]), (40, 30)),
        ] {
            assert_eq!(image_size(&bytes), Some(size), "{kind}");
            assert!(is_picture(&bytes) && is_raster(&bytes) && !image_too_large(&bytes), "{kind}");
        }
    }

    #[test]
    fn phone_photos_are_shown_and_handed_on_and_oversized_rasters_are_not() {
        let phone = png(5712, 4284);
        let huge = png(9000, 9000);
        assert!(!image_too_large(&phone));
        assert!(image_too_large(&png(8064, 6048)), "the largest a phone takes: on the phone only");
        assert!(image_too_large(&huge));
        assert!(!too_large_to_serve(&phone));
        assert!(too_large_to_serve(&huge));
        assert!(!too_large_to_serve(b"<svg/>"));
    }
}
