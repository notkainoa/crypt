//! Pictures from outside, decoded within limits: they hold for all of a file, not only for the size it says it has.

use std::borrow::Cow;
use std::io::Cursor;

/// The most pixels one picture may have, and the longest side. The same as in `crates/inbox-domain/src/pictures.rs`.
pub const MAX_PIXELS: u64 = 26_000_000;
pub const MAX_SIDE: u32 = 16_384;
/// The most memory one picture's decoder may take: a picture that large with sixteen bits a colour.
const MAX_DECODE: u64 = 160 * 1024 * 1024;
/// The most pictures an icon may hold, of which one is taken.
const MAX_IN_ICON: usize = 64;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// A picture's size as its decoder has it; None for what can't be decoded here, or is too large.
pub fn decoded_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let bytes = plain(bytes)?;
    let (width, height) = reader(&bytes)?.into_dimensions().ok()?;
    (!too_large(width, height)).then_some((width, height))
}

/// A picture's size and its pixels as RGBA, or why there are none.
pub fn decode_picture(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    use image::ImageDecoder as _;
    let bytes = plain(bytes).ok_or("not an icon to take a picture from")?;
    let decoder = reader(&bytes)
        .ok_or("no picture that is known here")?
        .into_decoder()
        .map_err(|e| e.to_string())?;
    let (width, height) = decoder.dimensions();
    if too_large(width, height) || decoder.total_bytes() > MAX_DECODE {
        return Err("picture too large to decode".into());
    }
    let image = image::DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    Ok((width, height, image.into_rgba8().into_raw()))
}

fn reader<'a>(bytes: &'a [u8]) -> Option<image::ImageReader<Cursor<&'a [u8]>>> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_DECODE);
    reader.limits(limits);
    Some(reader)
}

fn too_large(width: u32, height: u32) -> bool {
    width > MAX_SIDE || height > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS
}

/// The file as it is given to its decoder: an icon with its best picture alone, and a PNG with its pixels alone.
#[doc(hidden)]
pub fn plain(bytes: &[u8]) -> Option<Cow<'_, [u8]>> {
    if bytes.starts_with(PNG) {
        return Some(pixels_only(bytes));
    }
    if !bytes.starts_with(&[0, 0, 1, 0]) {
        return Some(Cow::Borrowed(bytes));
    }
    let count = usize::from(u16::from_le_bytes([*bytes.get(4)?, *bytes.get(5)?]));
    if count > MAX_IN_ICON {
        return None;
    }
    // Sixteen bytes for each picture: its sides (0 for 256), its colours' bits, how long it is and where it lies.
    let best = bytes.get(6..6 + count * 16)?.chunks_exact(16).max_by_key(|entry| {
        let side = |n: usize| if entry[n] == 0 { 256 } else { u32::from(entry[n]) };
        (u16::from_le_bytes([entry[6], entry[7]]), side(0) * side(1))
    })?;
    let number = |at: usize| u32::from_le_bytes([best[at], best[at + 1], best[at + 2], best[at + 3]]) as usize;
    let picture = bytes.get(number(12)..number(12).checked_add(number(8))?)?;
    let picture = if picture.starts_with(PNG) { pixels_only(picture) } else { Cow::Borrowed(picture) };
    let mut icon = vec![0, 0, 1, 0, 1, 0];
    icon.extend(&best[..8]);
    icon.extend((picture.len() as u32).to_le_bytes());
    icon.extend(22_u32.to_le_bytes());
    icon.extend(picture.iter());
    Some(Cow::Owned(icon))
}

/// A PNG without its colour profile and its words, which nothing here uses.
fn pixels_only(png: &[u8]) -> Cow<'_, [u8]> {
    let extra = |name: &[u8]| matches!(name, b"iCCP" | b"zTXt" | b"iTXt" | b"tEXt");
    let mut kept: Vec<&[u8]> = Vec::new();
    let (mut from, mut at) = (0, PNG.len());
    while let Some(head) = png.get(at..at + 8) {
        let long = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let end = at.saturating_add(12).saturating_add(long).min(png.len());
        if extra(&head[4..8]) {
            kept.push(&png[from..at]);
            from = end;
        }
        at = end;
    }
    if kept.is_empty() {
        return Cow::Borrowed(png);
    }
    kept.push(&png[from..]);
    Cow::Owned(kept.concat())
}

/// A drawing's text, unpacked if it's packed; none past `most` bytes.
#[cfg(feature = "svg")]
pub(crate) fn unpacked(data: &[u8], most: usize) -> Option<Cow<'_, [u8]>> {
    use std::io::Read as _;
    if !data.starts_with(&[0x1f, 0x8b]) {
        return (data.len() <= most).then_some(Cow::Borrowed(data));
    }
    let mut text = Vec::new();
    flate2::read::GzDecoder::new(data)
        .take(most as u64 + 1)
        .read_to_end(&mut text)
        .ok()?;
    (text.len() <= most).then_some(Cow::Owned(text))
}
