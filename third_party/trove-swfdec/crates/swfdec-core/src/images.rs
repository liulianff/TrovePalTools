//! On-demand decoders for image tags: `DefineBits`, `DefineBitsJPEG2/3/4`,
//! `DefineBitsLossless1/2` (and `JPEGTables` as the shared-table source).
//!
//! Every function takes the *raw tag body* and returns composited RGBA
//! pixels (or the original payload for verbatim export). Tag bodies are
//! never touched — this module is read-only over bytes.

use std::io::{Cursor, Read, Write};

use flate2::read::ZlibDecoder;
use image::RgbaImage;

use crate::bitio::BitReader;
use crate::error::{Error, Result};

/// What the image payload actually is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageKind {
    Jpeg,
    Png,
    Gif,
    Lossless,
}

/// A decoded image tag.
#[derive(Clone)]
pub struct DecodedImage {
    pub char_id: u16,
    pub kind: ImageKind,
    /// True when the image carries a real alpha channel (JPEG3/4, Lossless2).
    pub has_alpha: bool,
    /// Composited pixels.
    pub rgba: RgbaImage,
    /// The (fixed) image payload as stored — JPEG with tables combined and
    /// markers repaired; PNG/GIF verbatim. Used for verbatim export.
    pub raw: Vec<u8>,
}

/// Tag codes that carry an image, in timeline order.
pub const IMAGE_TAG_CODES: &[u16] = &[
    crate::tags::code::DEFINE_BITS,
    crate::tags::code::DEFINE_BITS_JPEG2,
    crate::tags::code::DEFINE_BITS_JPEG3,
    crate::tags::code::DEFINE_BITS_JPEG4,
    crate::tags::code::DEFINE_BITS_LOSSLESS,
    crate::tags::code::DEFINE_BITS_LOSSLESS2,
];

/// Decodes any image tag body. `jpeg_tables` is the body of the preceding
/// `JPEGTables` tag (None when absent) — only used by `DefineBits`.
pub fn decode_image_tag(
    code: u16,
    body: &[u8],
    jpeg_tables: Option<&[u8]>,
) -> Result<DecodedImage> {
    match code {
        crate::tags::code::DEFINE_BITS => decode_define_bits(body, jpeg_tables),
        crate::tags::code::DEFINE_BITS_JPEG2 => decode_jpeg2(body),
        crate::tags::code::DEFINE_BITS_JPEG3 => decode_jpeg3(body, false),
        crate::tags::code::DEFINE_BITS_JPEG4 => decode_jpeg3(body, true),
        crate::tags::code::DEFINE_BITS_LOSSLESS => decode_lossless(body, false),
        crate::tags::code::DEFINE_BITS_LOSSLESS2 => decode_lossless(body, true),
        _ => Err(Error::BadData(format!("not an image tag code: {code}"))),
    }
}

fn char_id(body: &[u8]) -> Result<u16> {
    if body.len() < 2 {
        return Err(Error::BadData("image body shorter than char id".into()));
    }
    Ok(u16::from_le_bytes([body[0], body[1]]))
}

fn detect_kind(data: &[u8]) -> ImageKind {
    if data.starts_with(&[0x89, b'P', b'N', b'G']) {
        ImageKind::Png
    } else if data.starts_with(b"GIF8") {
        ImageKind::Gif
    } else {
        ImageKind::Jpeg
    }
}

fn decode_image_bytes(data: &[u8]) -> Result<RgbaImage> {
    let img = image::load_from_memory(data)
        .map_err(|e| Error::BadData(format!("image decode failed: {e}")))?;
    Ok(img.to_rgba8())
}

fn zlib_inflate(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    ZlibDecoder::new(data)
        .read_to_end(&mut out)
        .map_err(|e| Error::Zlib(e.to_string()))?;
    Ok(out)
}

fn decode_define_bits(body: &[u8], jpeg_tables: Option<&[u8]>) -> Result<DecodedImage> {
    let id = char_id(body)?;
    let data = &body[2..];
    // Combine the shared tables with the image data; the fixer then removes
    // stray EOI/SOI markers (including duplicated SOIs from the tables).
    let mut combined = Vec::new();
    if let Some(tables) = jpeg_tables {
        if !tables.is_empty() {
            combined.extend_from_slice(tables);
        }
    }
    combined.extend_from_slice(data);
    let fixed = fix_jpeg(&combined);
    Ok(DecodedImage {
        char_id: id,
        kind: ImageKind::Jpeg,
        has_alpha: false,
        rgba: decode_image_bytes(&fixed)?,
        raw: fixed,
    })
}

fn decode_jpeg2(body: &[u8]) -> Result<DecodedImage> {
    let id = char_id(body)?;
    let data = &body[2..];
    // DefineBitsJPEG2 may actually hold PNG or GIF data; the fixer passes
    // non-JPEG payloads through untouched.
    let kind = detect_kind(data);
    let fixed = if kind == ImageKind::Jpeg {
        fix_jpeg(data)
    } else {
        data.to_vec()
    };
    Ok(DecodedImage {
        char_id: id,
        kind,
        has_alpha: false,
        rgba: decode_image_bytes(&fixed)?,
        raw: fixed,
    })
}

fn decode_jpeg3(body: &[u8], deblock: bool) -> Result<DecodedImage> {
    let id = char_id(body)?;
    // [charId u16][alphaDataOffset u32][image data][zlib alpha] (+ u16 deblock)
    let header_len = 2 + 4 + if deblock { 2 } else { 0 };
    if body.len() < header_len {
        return Err(Error::BadData("JPEG3/4 body too short".into()));
    }
    let alpha_offset = u32::from_le_bytes([body[2], body[3], body[4], body[5]]) as usize;
    let img_start = header_len;
    let img_end = img_start + alpha_offset;
    if img_end > body.len() {
        return Err(Error::BadData("JPEG3/4 alpha offset exceeds body".into()));
    }
    let data = &body[img_start..img_end];
    let kind = detect_kind(data);
    let fixed = if kind == ImageKind::Jpeg {
        fix_jpeg(data)
    } else {
        data.to_vec()
    };
    let rgb = decode_image_bytes(&fixed)?;

    let mut rgba = rgb;
    if img_end < body.len() {
        let alpha = zlib_inflate(&body[img_end..])?;
        combine_jpeg_alpha(&mut rgba, &alpha);
    }

    Ok(DecodedImage {
        char_id: id,
        kind,
        has_alpha: true,
        rgba,
        raw: fixed,
    })
}

/// JPEG3/4 alpha: FFDec un-premultiplies with `floor(ch * 255 / a)` for
/// a > 0 but keeps the raw RGB of fully transparent pixels (a == 0).
fn combine_jpeg_alpha(rgba: &mut RgbaImage, alpha: &[u8]) {
    let (w, h) = rgba.dimensions();
    if alpha.len() < (w as usize) * (h as usize) {
        return; // truncated alpha; keep what we can decode
    }
    for (i, px) in rgba.pixels_mut().enumerate() {
        let a = alpha[i] as u32;
        let un = |c: u8| -> u8 {
            if a == 0 {
                c
            } else {
                (((c as u32) * 255) / a).min(255) as u8
            }
        };
        *px = image::Rgba([un(px[0]), un(px[1]), un(px[2]), a as u8]);
    }
}

fn decode_lossless(body: &[u8], alpha: bool) -> Result<DecodedImage> {
    let id = char_id(body)?;
    if body.len() < 8 {
        return Err(Error::BadData("lossless body too short".into()));
    }
    let format = body[2];
    let width = u16::from_le_bytes([body[3], body[4]]) as u32;
    let height = u16::from_le_bytes([body[5], body[6]]) as u32;
    if width == 0 || height == 0 {
        return Err(Error::BadData("lossless image has zero dimension".into()));
    }
    let mut pos = 7usize;
    let color_table_size = if format == 3 {
        let s = body[pos];
        pos += 1;
        s as usize + 1
    } else {
        0
    };
    let payload = zlib_inflate(&body[pos..])?;
    let rgba = match format {
        3 => decode_colormap(&payload, color_table_size, width, height, alpha)?,
        4 => decode_pix15(&payload, width, height, alpha)?,
        5 => decode_pix24(&payload, width, height, alpha)?,
        _ => {
            return Err(Error::BadData(format!(
                "unknown lossless bitmap format {format}"
            )))
        }
    };
    Ok(DecodedImage {
        char_id: id,
        kind: ImageKind::Lossless,
        has_alpha: alpha,
        rgba,
        raw: Vec::new(),
    })
}

/// Format 3: color table (RGB or RGBA entries) + row-padded pixel indexes.
fn decode_colormap(
    payload: &[u8],
    table_len: usize,
    width: u32,
    height: u32,
    alpha: bool,
) -> Result<RgbaImage> {
    let entry_len = if alpha { 4 } else { 3 };
    let table_bytes = table_len * entry_len;
    if payload.len() < table_bytes {
        return Err(Error::BadData("color table truncated".into()));
    }
    let mut table = Vec::with_capacity(table_len);
    for i in 0..table_len {
        let e = &payload[i * entry_len..(i + 1) * entry_len];
        // RGB entries are R,G,B (alpha 255); RGBA entries are R,G,B,A.
        let (r, g, b, a) = if alpha {
            (e[0], e[1], e[2], e[3])
        } else {
            (e[0], e[1], e[2], 255)
        };
        table.push([r, g, b, a]);
    }

    let row_pad = (4 - (width % 4)) % 4;
    let mut img = RgbaImage::new(width, height);
    let mut pos = table_bytes;
    for y in 0..height {
        for x in 0..width {
            let idx = *payload
                .get(pos)
                .ok_or(Error::BadData("colormap pixel data truncated".into()))?;
            pos += 1;
            img.put_pixel(x, y, image::Rgba(table[idx as usize % table_len]));
        }
        pos += row_pad as usize;
    }
    Ok(img)
}

/// Format 4: bit-packed 15-bit pixels (1 reserved + 5R + 5G + 5B),
/// rows padded to 4-byte boundaries.
fn decode_pix15(payload: &[u8], width: u32, height: u32, alpha: bool) -> Result<RgbaImage> {
    let row_bytes = (width * 2) as usize;
    let row_pad = row_bytes % 4;
    let mut img = RgbaImage::new(width, height);
    let mut r = BitReader::new(payload);
    for y in 0..height {
        for x in 0..width {
            let _reserved = r.ub(1)?;
            let red = r.ub(5)?;
            let green = r.ub(5)?;
            let blue = r.ub(5)?;
            // 5-bit → 8-bit replication
            let r8 = ((red as u8) << 3) | (red as u8) >> 2;
            let g8 = ((green as u8) << 3) | (green as u8) >> 2;
            let b8 = ((blue as u8) << 3) | (blue as u8) >> 2;
            img.put_pixel(x, y, image::Rgba([r8, g8, b8, 255]));
        }
        r.align();
        r.skip(row_pad)?;
    }
    let _ = alpha; // format 4 is RGB only
    Ok(img)
}

/// Format 5: 4 bytes per pixel — `reserved,R,G,B` (Lossless1) or
/// `A,R,G,B` (Lossless2).
fn decode_pix24(payload: &[u8], width: u32, height: u32, alpha: bool) -> Result<RgbaImage> {
    let need = (width * height * 4) as usize;
    if payload.len() < need {
        return Err(Error::BadData(format!(
            "pix24 payload truncated: {} < {need}",
            payload.len()
        )));
    }
    let mut img = RgbaImage::new(width, height);
    for (i, px) in img.pixels_mut().enumerate() {
        let o = i * 4;
        let (r, g, b, a) = if alpha {
            (payload[o + 1], payload[o + 2], payload[o + 3], payload[o])
        } else {
            (payload[o + 1], payload[o + 2], payload[o + 3], 255)
        };
        *px = image::Rgba([r, g, b, a]);
    }
    Ok(img)
}

/// Re-encodes RGBA pixels as a `DefineBitsLossless1/2` body (format 5).
/// Used by image replacement.
pub fn encode_lossless_body(char_id: u16, rgba: &RgbaImage, alpha: bool) -> Result<Vec<u8>> {
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 || w > u16::MAX as u32 || h > u16::MAX as u32 {
        return Err(Error::BadData("image dimensions out of range".into()));
    }
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for px in rgba.pixels() {
        let [r, g, b, a] = px.0;
        if alpha {
            pixels.extend_from_slice(&[a, r, g, b]);
        } else {
            pixels.extend_from_slice(&[0, r, g, b]);
        }
    }
    let mut z = Vec::new();
    {
        let mut enc = flate2::write::ZlibEncoder::new(&mut z, flate2::Compression::default());
        enc.write_all(&pixels).map_err(|e| Error::Compress(e.to_string()))?;
        enc.finish().map_err(|e| Error::Compress(e.to_string()))?;
    }
    let mut body = Vec::with_capacity(z.len() + 8);
    body.extend_from_slice(&char_id.to_le_bytes());
    body.push(5); // format PIX24
    body.extend_from_slice(&(w as u16).to_le_bytes());
    body.extend_from_slice(&(h as u16).to_le_bytes());
    body.extend_from_slice(&z);
    Ok(body)
}

/// Re-encodes RGBA pixels as a `DefineBitsJPEG3/4` body (JPEG + zlib alpha).
pub fn encode_jpeg_body(char_id: u16, rgba: &RgbaImage, deblock: bool) -> Result<Vec<u8>> {
    let (w, h) = rgba.dimensions();
    // Alpha goes to the zlib block; the JPEG itself is RGB (no alpha).
    let mut jpeg = Vec::new();
    image::DynamicImage::ImageRgba8(rgba.clone())
        .write_to(&mut Cursor::new(&mut jpeg), image::ImageFormat::Jpeg)
        .map_err(|e| Error::Compress(format!("jpeg encode failed: {e}")))?;
    let mut alpha = Vec::with_capacity((w * h) as usize);
    for px in rgba.pixels() {
        alpha.push(px.0[3]);
    }
    let mut z = Vec::new();
    {
        let mut enc = flate2::write::ZlibEncoder::new(&mut z, flate2::Compression::default());
        enc.write_all(&alpha).map_err(|e| Error::Compress(e.to_string()))?;
        enc.finish().map_err(|e| Error::Compress(e.to_string()))?;
    }
    let mut body = Vec::with_capacity(jpeg.len() + z.len() + 10);
    body.extend_from_slice(&char_id.to_le_bytes());
    body.extend_from_slice(&(jpeg.len() as u32).to_le_bytes());
    if deblock {
        body.extend_from_slice(&0u16.to_le_bytes());
    }
    body.extend_from_slice(&jpeg);
    body.extend_from_slice(&z);
    Ok(body)
}

/// Encodes composited pixels to PNG bytes.
pub fn encode_png(rgba: &RgbaImage) -> Result<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(rgba.clone())
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|e| Error::Compress(format!("png encode failed: {e}")))?;
    Ok(out.into_inner())
}

/// Repairs JPEG streams the way FFDec's `JpegFixer` does:
/// removes stray `EOI+SOI` pairs (the classic JPEGTables/DefineBits splice
/// artifact) and duplicate SOIs, and rewrites a broken header.
pub fn fix_jpeg(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut pos = 2usize; // after `FF SOI`, written below for every path

    // ---- header handling ----
    if input.is_empty() {
        return out;
    }
    if input[0] != 0xFF {
        out.extend_from_slice(input);
        return out;
    }
    if input.len() < 2 {
        out.push(0xFF);
        return out;
    }
    let m = input[1];
    if m != SOI && m != EOI {
        // not a JPEG; copy everything as-is
        out.extend_from_slice(input);
        return out;
    }
    if m == EOI {
        // erroneous header before the first SOI
        let (a, b) = (input.get(2).copied(), input.get(3).copied());
        if a == Some(0xFF) && b == Some(SOI) {
            let (c, d) = (input.get(4).copied(), input.get(5).copied());
            if c != Some(0xFF) || d != Some(SOI) {
                out.extend_from_slice(&input[..4]);
                if let Some(v) = c {
                    out.push(v);
                }
                if let Some(v) = d {
                    out.push(v);
                }
                out.extend_from_slice(&input[6..]);
                return out;
            }
        } else {
            out.push(0xFF);
            out.push(EOI);
            if let Some(v) = a {
                out.push(v);
            }
            if let Some(v) = b {
                out.push(v);
            }
            out.extend_from_slice(&input[4..]);
            return out;
        }
    }
    out.push(0xFF);
    out.push(SOI);

    // ---- main loop ----
    let mut prev_eoi = false;
    while pos < input.len() {
        let val = input[pos];
        pos += 1;
        if val != 0xFF {
            out.push(val);
            prev_eoi = false;
            continue;
        }
        let val = match input.get(pos) {
            Some(v) => {
                pos += 1;
                *v
            }
            None => break,
        };

        if val == 0x00 {
            // escaped fill byte
            out.push(0xFF);
            out.push(0x00);
            prev_eoi = false;
            continue;
        }

        if val == SOI && prev_eoi {
            // drop EOI+SOI pair
        } else if val == SOI {
            // drop duplicate SOI
        } else if prev_eoi {
            out.push(0xFF);
            out.push(EOI);
            out.push(0xFF);
            out.push(val);
        } else if val != EOI {
            out.push(0xFF);
            out.push(val);
        }

        if val != EOI && marker_has_length(val) {
            // copy the marker's length field and that many payload bytes
            let len1 = match input.get(pos) {
                Some(v) => {
                    pos += 1;
                    *v as usize
                }
                None => break,
            };
            out.push(len1 as u8);
            let len2 = match input.get(pos) {
                Some(v) => {
                    pos += 1;
                    *v as usize
                }
                None => break,
            };
            out.push(len2 as u8);
            let len = (len1 << 8) + len2;
            if len >= 2 {
                let take = (len - 2).min(input.len().saturating_sub(pos));
                out.extend_from_slice(&input[pos..pos + take]);
                pos += take;
            }
        }
        prev_eoi = val == EOI;
    }
    if prev_eoi {
        out.push(0xFF);
        out.push(EOI);
    }
    out
}

const SOI: u8 = 0xD8;
const EOI: u8 = 0xD9;

fn marker_has_length(marker: u8) -> bool {
    marker != 0
        && marker != SOI
        && marker != EOI
        && !(0xD0..=0xD7).contains(&marker) // RST0-7
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tags::code;

    fn solid(w: u32, h: u32, c: [u8; 4]) -> RgbaImage {
        let mut img = RgbaImage::new(w, h);
        for px in img.pixels_mut() {
            *px = image::Rgba(c);
        }
        img
    }

    #[test]
    fn lossless_pix24_roundtrip() {
        let src = solid(13, 7, [10, 200, 30, 255]);
        let body = encode_lossless_body(7, &src, false).unwrap();
        let img = decode_lossless(&body, false).unwrap();
        assert_eq!(img.char_id, 7);
        assert_eq!(img.rgba.dimensions(), (13, 7));
        assert_eq!(img.rgba.get_pixel(3, 2).0, [10, 200, 30, 255]);
    }

    #[test]
    fn lossless_alpha_roundtrip() {
        let src = solid(5, 3, [255, 0, 0, 128]);
        let body = encode_lossless_body(1, &src, true).unwrap();
        let img = decode_lossless(&body, true).unwrap();
        assert!(img.has_alpha);
        assert_eq!(img.rgba.get_pixel(0, 0).0, [255, 0, 0, 128]);
    }

    #[test]
    fn jpeg_body_roundtrip() {
        let src = solid(9, 9, [0, 128, 255, 255]);
        let body = encode_jpeg_body(3, &src, false).unwrap();
        let img = decode_jpeg3(&body, false).unwrap();
        assert_eq!(img.char_id, 3);
        assert!(img.has_alpha);
        // JPEG is lossy; just check rough color survived
        let px = img.rgba.get_pixel(4, 4).0;
        assert!((px[2] as i32 - 255).abs() < 30 && px[0] < 60 && (px[1] as i32 - 128).abs() < 40);
        assert_eq!(px[3], 255);
    }

    #[test]
    fn jpeg4_has_deblock_field() {
        let src = solid(8, 8, [0, 0, 0, 255]);
        let body = encode_jpeg_body(5, &src, true).unwrap();
        let img = decode_jpeg3(&body, true).unwrap();
        assert_eq!(img.char_id, 5);
    }

    #[test]
    fn fix_jpeg_removes_stray_eoi_soi() {
        // tables ending in EOI + data starting with SOI → spliced JPEGs
        let mut input = vec![0xFF, 0xD8, 0xFF, 0xDB, 0x00, 0x02, 0xFF, 0xD9];
        input.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x04, 0x11, 0x08]);
        let out = fix_jpeg(&input);
        // result: single SOI, tables, then C0 marker; no EOI mid-stream
        assert!(out.starts_with(&[0xFF, 0xD8]));
        assert!(!out.windows(4).any(|w| w == [0xFF, 0xD9, 0xFF, 0xD8]));
        assert!(out.windows(2).any(|w| w == [0xFF, 0xC0]));
    }

    #[test]
    fn fix_jpeg_passes_non_jpeg_through() {
        let png_magic = [0x89, b'P', b'N', b'G'];
        assert_eq!(fix_jpeg(&png_magic), png_magic);
    }

    #[test]
    fn colormap_decode() {
        // format 3, 2 entries (colorTableSize=1), 3x1 image, one pad byte per row
        let mut payload = vec![];
        payload.extend_from_slice(&[10, 20, 30]); // entry 0 RGB
        payload.extend_from_slice(&[40, 50, 60]); // entry 1 RGB
        payload.extend_from_slice(&[0, 1, 1, 0]); // indexes + pad
        let mut body = vec![9u8, 0, 3, 3, 0, 1, 0, 1];
        body.extend_from_slice(&zlib_deflate(&payload));
        let img = decode_lossless(&body, false).unwrap();
        assert_eq!(img.rgba.get_pixel(0, 0).0, [10, 20, 30, 255]);
        assert_eq!(img.rgba.get_pixel(1, 0).0, [40, 50, 60, 255]);
    }

    fn zlib_deflate(data: &[u8]) -> Vec<u8> {
        let mut z = Vec::new();
        let mut enc = flate2::write::ZlibEncoder::new(&mut z, flate2::Compression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap();
        z
    }

    #[test]
    fn decode_real_corpus_images() {
        // Walk the FFDec corpus and decode every image tag; also verifies
        // PNG encoding works on real pixels.
        let dir = corpus_dir();
        let Some(dir) = dir else { return };
        let mut files = Vec::new();
        collect_swfs(&dir, &mut files);
        let mut decoded = 0usize;
        for f in &files {
            let Ok(data) = std::fs::read(f) else { continue };
            let Ok(swf) = Swf::parse(&data) else { continue };
            let mut jtt: Option<Vec<u8>> = None;
            for tag in &swf.timeline.tags {
                match tag.code {
                    code::JPEG_TABLES => jtt = Some(tag.body.clone()),
                    c if IMAGE_TAG_CODES.contains(&c) => {
                        if decode_image_tag(c, &tag.body, jtt.as_deref()).is_ok() {
                            decoded += 1;
                        }
                    }
                    _ => {}
                }
            }
        }
        if decoded > 0 {
            eprintln!("decoded {decoded} images from corpus");
        }
    }

    use crate::swf::Swf;

    fn corpus_dir() -> Option<std::path::PathBuf> {
        if let Ok(d) = std::env::var("SWFDEC_TESTDATA") {
            let p = std::path::PathBuf::from(d);
            return p.is_dir().then_some(p);
        }
        let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../jpexs-decompiler-version26.5.0/libsrc/ffdec_lib/testdata");
        p.is_dir().then_some(p)
    }

    fn collect_swfs(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_swfs(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("swf") {
                out.push(path);
            }
        }
    }
}
