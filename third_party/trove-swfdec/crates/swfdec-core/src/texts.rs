//! On-demand decoders for text tags: `DefineText1/2` (static text) and
//! `DefineEditText` (dynamic text fields, with re-encoding for editing).

use crate::bitio::{BitReader, BitWriter};
use crate::error::{Error, Result};
use crate::types::{Matrix, Rgb, Rgba, Rect};

/// One style run of static text.
#[derive(Debug, Clone, Default)]
pub struct TextRecord {
    pub font_id: u16,
    pub color: Option<Rgba>,
    pub x_offset: i16,
    pub y_offset: i16,
    pub has_x_offset: bool,
    pub has_y_offset: bool,
    pub text_height: u16,
    /// (glyph index, advance) pairs.
    pub glyphs: Vec<(u16, i32)>,
}

#[derive(Clone)]
pub struct DecodedText {
    pub char_id: u16,
    /// Bounds and placement matrix from the tag header; needed by XFL export.
    pub bounds: Rect,
    pub matrix: Matrix,
    /// RGBA always; alpha is 255 for DefineText1.
    pub records: Vec<TextRecord>,
}

pub const STATIC_TEXT_TAG_CODES: &[u16] = &[crate::tags::code::DEFINE_TEXT, crate::tags::code::DEFINE_TEXT2];

pub fn decode_text_tag(code: u16, body: &[u8]) -> Result<DecodedText> {
    let is2 = code == crate::tags::code::DEFINE_TEXT2;
    if body.len() < 2 {
        return Err(Error::BadData("text body too short".into()));
    }
    let char_id = u16::from_le_bytes([body[0], body[1]]);
    let mut r = BitReader::new(&body[2..]);
    let bounds = Rect::read(&mut r)?;
    let matrix = Matrix::read(&mut r)?;
    let glyph_bits = u32::from(r.u8()?);
    let advance_bits = u32::from(r.u8()?);
    if glyph_bits > 16 || advance_bits > 32 {
        return Err(Error::BadData("invalid text glyph bit width".into()));
    }

    let mut records = Vec::new();
    loop {
        let first = r.ub(1)?;
        let _reserved = r.ub(3)?;
        let has_font = r.ub(1)? == 1;
        let has_color = r.ub(1)? == 1;
        let has_y = r.ub(1)? == 1;
        let has_x = r.ub(1)? == 1;
        if first == 0 && !has_font && !has_color && !has_y && !has_x {
            break;
        }
        let mut rec = TextRecord { has_x_offset: has_x, has_y_offset: has_y, ..Default::default() };
        if has_font {
            rec.font_id = r.u16()?;
        }
        if has_color {
            rec.color = Some(if is2 {
                Rgba::read(&mut r)?
            } else {
                let rgb = Rgb::read(&mut r)?;
                Rgba { r: rgb.r, g: rgb.g, b: rgb.b, a: 255 }
            });
        }
        if has_x {
            rec.x_offset = r.i16()?;
        }
        if has_y {
            rec.y_offset = r.i16()?;
        }
        if has_font {
            rec.text_height = r.u16()?;
        }
        let count = r.u8()? as usize;
        for _ in 0..count {
            let index = r.ub(glyph_bits)?;
            let advance = r.sb(advance_bits)?;
            rec.glyphs.push((index as u16, advance));
        }
        r.align();
        records.push(rec);
    }

    Ok(DecodedText { char_id, bounds, matrix, records })
}

/// A parsed `DefineEditText` — kept as explicit fields so `replace-text`
/// can rewrite the initial text and re-encode the body.
#[derive(Debug, Clone)]
pub struct EditText {
    pub char_id: u16,
    pub bounds: Rect,
    pub has_text: bool,
    pub word_wrap: bool,
    pub multiline: bool,
    pub password: bool,
    pub read_only: bool,
    pub has_text_color: bool,
    pub has_max_length: bool,
    pub has_font: bool,
    pub has_font_class: bool,
    pub auto_size: bool,
    pub has_layout: bool,
    pub no_select: bool,
    pub border: bool,
    pub was_static: bool,
    pub html: bool,
    pub use_outlines: bool,
    pub font_id: u16,
    pub font_class: String,
    pub font_height: u16,
    pub text_color: Rgba,
    pub max_length: u16,
    pub layout_align: u8,
    pub left_margin: u16,
    pub right_margin: u16,
    pub indent: u16,
    pub leading: i16,
    pub variable_name: String,
    pub initial_text: String,
}

pub fn decode_edit_text(body: &[u8]) -> Result<EditText> {
    if body.len() < 2 {
        return Err(Error::BadData("edit text body too short".into()));
    }
    let char_id = u16::from_le_bytes([body[0], body[1]]);
    let mut r = BitReader::new(&body[2..]);
    let bounds = Rect::read(&mut r)?;
    let has_text = r.ub(1)? == 1;
    let word_wrap = r.ub(1)? == 1;
    let multiline = r.ub(1)? == 1;
    let password = r.ub(1)? == 1;
    let read_only = r.ub(1)? == 1;
    let has_text_color = r.ub(1)? == 1;
    let has_max_length = r.ub(1)? == 1;
    let has_font = r.ub(1)? == 1;
    let has_font_class = r.ub(1)? == 1;
    let auto_size = r.ub(1)? == 1;
    let has_layout = r.ub(1)? == 1;
    let no_select = r.ub(1)? == 1;
    let border = r.ub(1)? == 1;
    let was_static = r.ub(1)? == 1;
    let html = r.ub(1)? == 1;
    let use_outlines = r.ub(1)? == 1;

    let font_id = if has_font { r.u16()? } else { 0 };
    let font_class = if has_font_class {
        read_cstring(&mut r)?
    } else {
        String::new()
    };
    let font_height = if has_font || has_font_class { r.u16()? } else { 0 };
    let text_color = if has_text_color { Rgba::read(&mut r)? } else { Rgba { r: 0, g: 0, b: 0, a: 255 } };
    let max_length = if has_max_length { r.u16()? } else { 0 };
    let (align, lm, rm, indent, leading) = if has_layout {
        (r.u8()?, r.u16()?, r.u16()?, r.u16()?, r.i16()?)
    } else {
        (0, 0, 0, 0, 0)
    };
    let variable_name = read_cstring(&mut r)?;
    let initial_text = if has_text { read_cstring(&mut r)? } else { String::new() };

    Ok(EditText {
        char_id,
        bounds,
        has_text,
        word_wrap,
        multiline,
        password,
        read_only,
        has_text_color,
        has_max_length,
        has_font,
        has_font_class,
        auto_size,
        has_layout,
        no_select,
        border,
        was_static,
        html,
        use_outlines,
        font_id,
        font_class,
        font_height,
        text_color,
        max_length,
        layout_align: align,
        left_margin: lm,
        right_margin: rm,
        indent,
        leading,
        variable_name,
        initial_text,
    })
}

/// Strings in text tags are NUL-terminated (FFDec `readString`).
fn read_cstring(r: &mut BitReader) -> Result<String> {
    let mut bytes = Vec::new();
    loop {
        let b = r.u8()?;
        if b == 0 {
            break;
        }
        bytes.push(b);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn write_cstring(w: &mut BitWriter, s: &str) {
    w.bytes(s.as_bytes());
    w.u8(0);
}

/// Re-encodes an `EditText` body (used by text replacement).
pub fn encode_edit_text(t: &EditText) -> Result<Vec<u8>> {
    let mut w = BitWriter::new();
    w.u16(t.char_id);
    t.bounds.write(&mut w);
    w.ub(1, t.has_text as u32);
    w.ub(1, t.word_wrap as u32);
    w.ub(1, t.multiline as u32);
    w.ub(1, t.password as u32);
    w.ub(1, t.read_only as u32);
    w.ub(1, t.has_text_color as u32);
    w.ub(1, t.has_max_length as u32);
    w.ub(1, t.has_font as u32);
    w.ub(1, t.has_font_class as u32);
    w.ub(1, t.auto_size as u32);
    w.ub(1, t.has_layout as u32);
    w.ub(1, t.no_select as u32);
    w.ub(1, t.border as u32);
    w.ub(1, t.was_static as u32);
    w.ub(1, t.html as u32);
    w.ub(1, t.use_outlines as u32);
    if t.has_font {
        w.u16(t.font_id);
    }
    if t.has_font_class {
        write_cstring(&mut w, &t.font_class);
    }
    if t.has_font || t.has_font_class {
        w.u16(t.font_height);
    }
    if t.has_text_color {
        w.u8(t.text_color.r);
        w.u8(t.text_color.g);
        w.u8(t.text_color.b);
        w.u8(t.text_color.a);
    }
    if t.has_max_length {
        w.u16(t.max_length);
    }
    if t.has_layout {
        w.u8(t.layout_align);
        w.u16(t.left_margin);
        w.u16(t.right_margin);
        w.u16(t.indent);
        w.i16(t.leading);
    }
    write_cstring(&mut w, &t.variable_name);
    if t.has_text {
        write_cstring(&mut w, &t.initial_text);
    }
    Ok(w.into_vec())
}

#[cfg(test)]
mod static_text_tests {
    use super::*;

    #[test]
    fn static_text_reads_byte_widths_and_explicit_zero_offset() {
        let bytes = [1, 0, 8, 0, 0, 3, 4, 0x89, 9, 0, 0, 0, 20, 0, 1, 0x2a, 0];
        let text = decode_text_tag(crate::tags::code::DEFINE_TEXT, &bytes).unwrap();
        let run = &text.records[0];
        assert_eq!(run.font_id, 9);
        assert!(run.has_x_offset);
        assert_eq!(run.x_offset, 0);
        assert_eq!(run.glyphs, [(1, 5)]);
    }
}
