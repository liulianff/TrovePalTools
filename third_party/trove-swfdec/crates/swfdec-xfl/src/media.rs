//! Bitmap media: `DOMBitmapItem` entries, library image files and the
//! `bin/*.dat` cache files Flash uses for bitmap data.

use std::io::Write as _;

use flate2::write::ZlibEncoder;
use flate2::Compression;
use swfdec_core::images::{DecodedImage, ImageKind};

/// `ImageBinDataGenerator`: plain JPEG keeps its raw bytes + frame
/// dimensions; everything else (JPEG-with-alpha converted to PNG included)
/// uses the ABGR pixel blob, chunked in 2048-byte records.
pub fn image_bin_dat(img: &DecodedImage) -> Vec<u8> {
    let w = img.rgba.width();
    let h = img.rgba.height();
    let mut out = Vec::new();
    if img.kind == ImageKind::Jpeg && !img.has_alpha && !img.raw.is_empty() {
        out.extend_from_slice(&img.raw);
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(20 * w as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(20 * h as u32).to_le_bytes());
        return out;
    }

    out.push(0x03);
    out.push(0x05);
    let row_len = (4 * w as u16).to_le_bytes();
    out.extend_from_slice(&row_len);
    out.extend_from_slice(&(w as u16).to_le_bytes());
    out.extend_from_slice(&(h as u16).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(20 * w as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(20 * h as u32).to_le_bytes());
    out.push(0x01); // has transparency
    out.push(0x01); // zlib-compressed variant

    let mut def = ZlibEncoder::new(Vec::new(), Compression::fast());
    for y in 0..h {
        for x in 0..w {
            let p = img.rgba.get_pixel(x, y);
            let (mut r, mut g, mut b, mut a) = (p[0], p[1], p[2], p[3]);
            // Flash's premultiplication quirks (FFDec ImageBinDataGenerator):
            // non-255 alpha premultiplies with floor(c*a/256), and
            // 0 < a < 255 bumps alpha up by one.
            if a != 255 {
                r = ((r as u32 * a as u32) / 256) as u8;
                g = ((g as u32 * a as u32) / 256) as u8;
                b = ((b as u32 * a as u32) / 256) as u8;
            }
            if a != 0 && a != 255 {
                a += 1;
            }
            let _ = def.write(&[a, b, g, r]);
        }
    }
    let compressed = match def.finish() {
        Ok(v) => v,
        Err(_) => return out,
    };
    // Chunked stream: 2048-byte records with a u16 length prefix, then a
    // zero terminator. Larger chunks are known to crash Flash.
    for chunk in compressed.chunks(2048) {
        out.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// Library image bytes: verbatim JPEG/PNG/GIF when available, PNG for
/// lossless tags and JPEG-with-alpha (FFDec getConvertedImageData).
pub fn image_file_bytes(img: &DecodedImage) -> Vec<u8> {
    match img.kind {
        ImageKind::Lossless => {
            swfdec_core::images::encode_png(&img.rgba).unwrap_or_else(|_| Vec::new())
        }
        ImageKind::Jpeg if img.has_alpha => {
            swfdec_core::images::encode_png(&img.rgba).unwrap_or_else(|_| img.raw.clone())
        }
        _ if !img.raw.is_empty() => img.raw.clone(),
        _ => swfdec_core::images::encode_png(&img.rgba).unwrap_or_default(),
    }
}

/// File extension (with dot) matching FFDec `ImageFormat.getExtension`;
/// JPEG with transparency is exported as PNG.
pub fn image_extension(img: &DecodedImage) -> &'static str {
    match img.kind {
        ImageKind::Jpeg if img.has_alpha => ".png",
        ImageKind::Jpeg => ".jpg",
        ImageKind::Gif => ".gif",
        ImageKind::Png | ImageKind::Lossless => ".png",
    }
}

/// Pixel size used for `frameRight`/`frameBottom` (twips).
pub fn image_frame_size(img: &DecodedImage) -> (i64, i64) {
    (img.rgba.width() as i64 * 20, img.rgba.height() as i64 * 20)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbaImage;

    #[test]
    fn dat_header_lossless() {
        let img = DecodedImage {
            char_id: 1,
            kind: ImageKind::Lossless,
            has_alpha: true,
            rgba: RgbaImage::new(2, 1),
            raw: Vec::new(),
        };
        let dat = image_bin_dat(&img);
        assert_eq!(&dat[..2], &[0x03, 0x05]);
        // row len = 4*2 = 8
        assert_eq!(&dat[2..4], &8u16.to_le_bytes());
        assert_eq!(&dat[4..6], &2u16.to_le_bytes());
        assert_eq!(&dat[6..8], &1u16.to_le_bytes());
    }
}
