//! On-demand decoders for Scaleform GFX extension tags (1000–1009) and the
//! Iggy external image tag (513). The DefineCompactedFont structure
//! (texture-atlas fonts) is intentionally left raw — see module docs.

use crate::bitio::BitReader;
use crate::error::{Error, Result};

/// `ExporterInfo` (tag 1000) — identifies the GFX exporter version.
pub struct ExporterInfo {
    pub version: u16,
    pub flags: Option<u32>,
    pub bitmap_format: u16,
    pub prefix: String,
    pub swf_name: String,
    pub code_offsets: Vec<u32>,
}

pub fn decode_exporter_info(body: &[u8]) -> Result<ExporterInfo> {
    let mut r = BitReader::new(body);
    let version = r.u16()?;
    let flags = if version >= 0x10a { Some(r.u32()?) } else { None };
    let bitmap_format = r.u16()?;
    let prefix = read_net_string(&mut r)?;
    let swf_name = read_net_string(&mut r)?;
    let mut code_offsets = Vec::new();
    if r.remaining() > 0 {
        let n = r.u16()? as usize;
        for _ in 0..n {
            code_offsets.push(r.u32()?);
        }
    }
    Ok(ExporterInfo {
        version,
        flags,
        bitmap_format,
        prefix,
        swf_name,
        code_offsets,
    })
}

/// `DefineExternalImage` (tag 1001): reference to an image file beside the SWF.
pub struct ExternalImage {
    pub char_id: u16,
    /// GFX file format id (0 = JPEG, 1 = PNG, 2 = GIF, 3 = DDS, ...).
    pub bitmap_format: u16,
    pub target_width: u16,
    pub target_height: u16,
    pub export_name: String,
    pub file_name: Option<String>,
}

pub fn decode_external_image(body: &[u8]) -> Result<ExternalImage> {
    let mut r = BitReader::new(body);
    let char_id = r.u16()?;
    let bitmap_format = r.u16()?;
    let target_width = r.u16()?;
    let target_height = r.u16()?;
    let export_name = read_net_string(&mut r)?;
    let file_name = if r.remaining() > 0 {
        Some(read_net_string(&mut r)?)
    } else {
        None
    };
    Ok(ExternalImage {
        char_id,
        bitmap_format,
        target_width,
        target_height,
        export_name,
        file_name,
    })
}

/// `DefineExternalImage2` (tag 1009).
pub struct ExternalImage2 {
    pub image_id: u16,
    pub id_type: u16,
    pub bitmap_format: u16,
    pub target_width: u16,
    pub target_height: u16,
    pub export_name: String,
    pub file_name: Option<String>,
}

pub fn decode_external_image2(body: &[u8]) -> Result<ExternalImage2> {
    let mut r = BitReader::new(body);
    let image_id = r.u16()?;
    let id_type = r.u16()?;
    let bitmap_format = r.u16()?;
    let target_width = r.u16()?;
    let target_height = r.u16()?;
    let export_name = read_net_string(&mut r)?;
    let file_name = if r.remaining() > 0 {
        Some(read_net_string(&mut r)?)
    } else {
        None
    };
    Ok(ExternalImage2 {
        image_id,
        id_type,
        bitmap_format,
        target_width,
        target_height,
        export_name,
        file_name,
    })
}

/// `DefineSubImage` (tag 1008): a rectangular sub-region of an external image.
pub struct SubImage {
    pub char_id: u16,
    pub image_id: u16,
    pub x1: u16,
    pub y1: u16,
    pub x2: u16,
    pub y2: u16,
}

pub fn decode_sub_image(body: &[u8]) -> Result<SubImage> {
    let mut r = BitReader::new(body);
    Ok(SubImage {
        char_id: r.u16()?,
        image_id: r.u16()?,
        x1: r.u16()?,
        y1: r.u16()?,
        x2: r.u16()?,
        y2: r.u16()?,
    })
}

/// `FontTextureInfo` (tag 1002) header fields (glyph atlas metadata).
pub struct FontTextureInfo {
    pub texture_id: u16,
    pub id_type: u16,
    pub texture_format: u16,
    pub texture_width: u16,
    pub texture_height: u16,
    pub pad_pixels: u8,
    pub nominal_glyph_size: u16,
    pub num_tex_glyphs: u16,
    pub num_fonts: u16,
}

pub fn decode_font_texture_info(body: &[u8]) -> Result<FontTextureInfo> {
    let mut r = BitReader::new(body);
    let t = FontTextureInfo {
        texture_id: r.u16()?,
        id_type: r.u16()?,
        texture_format: r.u16()?,
        texture_width: r.u16()?,
        texture_height: r.u16()?,
        pad_pixels: r.u8()?,
        nominal_glyph_size: r.u16()?,
        num_tex_glyphs: r.u16()?,
        num_fonts: r.u16()?,
    };
    Ok(t)
}

/// Human-readable name for the GFX bitmap format ids.
pub fn bitmap_format_name(format: u16) -> &'static str {
    match format {
        0 => "JPEG",
        1 => "PNG",
        2 => "GIF",
        3 => "DDS",
        4 => "RAW",
        5 => "TGA",
        _ => "Unknown",
    }
}

fn read_net_string(r: &mut BitReader) -> Result<String> {
    let len = r.u8()? as usize;
    let bytes = r.read_bytes(len)?;
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

/// Iggy external image tag (513): parseable prefix documented by FFDec's
/// iggy profile — body starts with a byte then a char-id u16.
pub fn decode_iggy_external_image(body: &[u8]) -> Result<(u8, u16)> {
    if body.len() < 3 {
        return Err(Error::BadData("iggy external image too short".into()));
    }
    Ok((body[0], u16::from_le_bytes([body[1], body[2]])))
}
