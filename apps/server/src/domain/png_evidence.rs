//! Whether a published PNG shows a real surface. Port of `blankPngReason` in
//! `apps/plugin-host/src/domain/png-evidence.ts`, which keeps its copy for the
//! captures the TypeScript API still takes. Only 8-bit, non-interlaced
//! RGB/RGBA images are decoded; any other image is left to the normal checks.

use std::collections::HashMap;
use std::io::Read;

struct PngInfo {
    width: u32,
    height: u32,
    bit_depth: u8,
    color_type: u8,
    interlace: u8,
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([bytes[offset], bytes[offset + 1], bytes[offset + 2], bytes[offset + 3]])
}

fn is_png(bytes: &[u8]) -> bool {
    bytes.len() >= 8 && bytes[0] == 0x89 && &bytes[1..4] == b"PNG"
}

fn png_info(bytes: &[u8]) -> Option<PngInfo> {
    if bytes.len() < 33 || !is_png(bytes) || bytes[4] != 0x0d || &bytes[12..16] != b"IHDR" {
        return None;
    }
    Some(PngInfo { width: read_u32(bytes, 16), height: read_u32(bytes, 20), bit_depth: bytes[24], color_type: bytes[25], interlace: bytes[28] })
}

fn paeth(left: i32, up: i32, up_left: i32) -> i32 {
    let p = left + up - up_left;
    let (pa, pb, pc) = ((p - left).abs(), (p - up).abs(), (p - up_left).abs());
    if pa <= pb && pa <= pc {
        left
    } else if pb <= pc {
        up
    } else {
        up_left
    }
}

/// The pixels as RGB triples and whether any is not fully transparent.
fn pixels(bytes: &[u8], info: &PngInfo) -> Option<(Vec<u8>, bool)> {
    if info.bit_depth != 8 || info.interlace != 0 || (info.color_type != 2 && info.color_type != 6) {
        return None;
    }
    let channels = if info.color_type == 6 { 4 } else { 3 };
    let (width, height) = (info.width as usize, info.height as usize);
    let stride = width * channels;
    let mut compressed = Vec::new();
    let mut offset = 8;
    while offset + 8 <= bytes.len() {
        let length = read_u32(bytes, offset) as usize;
        let kind = &bytes[offset + 4..offset + 8];
        let start = offset + 8;
        if start + length + 4 > bytes.len() {
            return None;
        }
        if kind == b"IDAT" {
            compressed.extend_from_slice(&bytes[start..start + length]);
        }
        if kind == b"IEND" {
            break;
        }
        offset = start + length + 4;
    }
    if compressed.is_empty() {
        return None;
    }
    let mut inflated = Vec::new();
    flate2::read::ZlibDecoder::new(compressed.as_slice()).read_to_end(&mut inflated).ok()?;
    if inflated.len() < height * (stride + 1) {
        return None;
    }
    let mut rgb = vec![0u8; width * height * 3];
    let mut opaque = false;
    let mut previous = vec![0u8; stride];
    let mut cursor = 0;
    for y in 0..height {
        let filter = inflated[cursor];
        cursor += 1;
        let mut row = vec![0u8; stride];
        for x in 0..stride {
            let left = if x >= channels { i32::from(row[x - channels]) } else { 0 };
            let up = i32::from(previous[x]);
            let up_left = if x >= channels { i32::from(previous[x - channels]) } else { 0 };
            let value = i32::from(inflated[cursor + x]);
            row[x] = (match filter {
                1 => value + left,
                2 => value + up,
                3 => value + (left + up) / 2,
                4 => value + paeth(left, up, up_left),
                _ => value,
            } & 0xff) as u8;
        }
        cursor += stride;
        for x in 0..width {
            let source = x * channels;
            let target = (y * width + x) * 3;
            rgb[target..target + 3].copy_from_slice(&row[source..source + 3]);
            if channels == 3 || row[source + 3] != 0 {
                opaque = true;
            }
        }
        previous = row;
    }
    Some((rgb, opaque))
}

/// `pngProblem`: why bytes are not a usable PNG at all, or `None`.
pub fn png_problem(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 8 {
        return Some("the screenshot was empty");
    }
    if !is_png(bytes) {
        return Some("the capture was not a PNG");
    }
    match png_info(bytes) {
        None => Some("the PNG header is incomplete"),
        Some(info) if info.width < 1 || info.height < 1 => Some("the screenshot has no pixels"),
        Some(_) => None,
    }
}

/// A PNG's width and height.
pub fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    png_info(bytes).map(|info| (info.width, info.height))
}

/// Why a capture is blank or unusable as evidence, or `None` when it holds a
/// real surface. A mostly white product screen passes: only a frame with no
/// visible detail is refused.
pub fn blank_png_reason(bytes: &[u8]) -> Option<String> {
    if !is_png(bytes) {
        return None;
    }
    let Some(info) = png_info(bytes) else { return Some("the PNG header is incomplete".into()) };
    if info.width < 1 || info.height < 1 {
        return Some("the screenshot has no pixels".into());
    }
    if info.width < 4 || info.height < 4 {
        return Some(format!("the screenshot is only {}x{}, too small to show a surface", info.width, info.height));
    }
    let (rgb, opaque) = pixels(bytes, &info)?;
    if !opaque {
        return Some("the screenshot is fully transparent".into());
    }
    // Quantized to 4 bits per channel: compression noise in a flat frame is not detail.
    let mut counts: HashMap<u16, usize> = HashMap::new();
    for pixel in rgb.as_chunks::<3>().0 {
        let key = (u16::from(pixel[0] >> 4) << 8) | (u16::from(pixel[1] >> 4) << 4) | u16::from(pixel[2] >> 4);
        *counts.entry(key).or_default() += 1;
    }
    let total = rgb.len() / 3;
    let dominant = counts.values().copied().max().unwrap_or(0);
    if counts.len() < 2 || dominant as f64 / total as f64 >= 0.999 {
        return Some("the screenshot is blank (one flat colour, as a locked or asleep screen produces)".into());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let mut raw = Vec::new();
        for y in 0..height {
            raw.push(0);
            for x in 0..width {
                raw.extend_from_slice(&pixel(x, y));
            }
        }
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&raw).unwrap();
        let data = encoder.finish().unwrap();
        let chunk = |kind: &[u8], body: &[u8]| [&(body.len() as u32).to_be_bytes()[..], kind, body, &[0, 0, 0, 0]].concat();
        let header = [&width.to_be_bytes()[..], &height.to_be_bytes(), &[8, 6, 0, 0, 0]].concat();
        [&b"\x89PNG\r\n\x1a\n"[..], &chunk(b"IHDR", &header), &chunk(b"IDAT", &data), &chunk(b"IEND", &[])].concat()
    }

    #[test]
    fn blank_frames_are_refused_and_real_ones_pass() {
        assert_eq!(blank_png_reason(b"GIF89a"), None);
        assert_eq!(blank_png_reason(&png(2, 2, |_, _| [0, 0, 0, 255])).unwrap(), "the screenshot is only 2x2, too small to show a surface");
        assert_eq!(blank_png_reason(&png(8, 8, |_, _| [0, 0, 0, 0])).unwrap(), "the screenshot is fully transparent");
        assert!(blank_png_reason(&png(8, 8, |_, _| [250, 250, 250, 255])).unwrap().starts_with("the screenshot is blank"));
        assert_eq!(blank_png_reason(&png(8, 8, |x, y| [(x * 30) as u8, (y * 30) as u8, 90, 255])), None);
    }
}
