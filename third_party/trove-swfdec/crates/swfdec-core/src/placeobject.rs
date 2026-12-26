//! On-demand decoders for display-list tags: `PlaceObject1–4`,
//! `RemoveObject1/2`, `CLIPACTIONS`.

use crate::bitio::BitReader;
use crate::error::{Error, Result};
use crate::filters::{read_filter, Filter};
use crate::tags;
use crate::types::{ColorTransform, Matrix, Rgba};

#[derive(Debug, Clone, Default)]
pub struct PlaceObject {
    pub version: u8, // 1..=4
    pub depth: u16,
    pub character_id: Option<u16>,
    pub matrix: Option<Matrix>,
    pub color_transform: Option<ColorTransform>,
    pub ratio: Option<u16>,
    pub name: Option<String>,
    pub clip_depth: Option<u16>,
    pub class_name: Option<String>,
    pub filters: Vec<Filter>,
    pub blend_mode: Option<u8>,
    pub bitmap_cache: Option<u8>,
    pub visible: Option<u8>,
    pub opaque_background: Option<Rgba>,
    pub has_image: bool,
    pub move_: bool,
    pub clip_actions: Vec<ClipActionRecord>,
}

#[derive(Debug, Clone, Default)]
pub struct ClipEventFlags {
    pub raw: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ClipActionRecord {
    /// Event flags as read (32 bits for SWF6+, 16 for older).
    pub event_flags: u64,
    pub key_code: Option<u8>,
    /// Raw AVM1 action stream for this event (parsed by swfdec-avm1).
    pub actions: Vec<u8>,
}

pub const PLACE_TAG_CODES: &[u16] = &[
    crate::tags::code::PLACE_OBJECT,
    crate::tags::code::PLACE_OBJECT2,
    crate::tags::code::PLACE_OBJECT3,
    crate::tags::code::PLACE_OBJECT4,
];

pub const REMOVE_TAG_CODES: &[u16] = &[crate::tags::code::REMOVE_OBJECT, crate::tags::code::REMOVE_OBJECT2];

pub fn decode_place_tag(code: u16, body: &[u8], version: u8) -> Result<PlaceObject> {
    decode_place_tag_impl(code, body, version, None)
}

/// Resolve the two HasImage encodings against the movie's displayable
/// character dictionary. Scaleform also uses the short form for sprites,
/// shapes and text, not only for bitmap instances.
pub fn decode_place_tag_with_dictionary(
    code: u16,
    body: &[u8],
    version: u8,
    is_placeable: impl Fn(u16) -> bool,
) -> Result<PlaceObject> {
    decode_place_tag_impl(code, body, version, Some(&is_placeable))
}

/// Decode the variant that omits the implicit class name when an image is
/// placed. Callers should only choose this when they can validate the resulting
/// character against the movie dictionary.
pub fn decode_place_tag_explicit_class(code: u16, body: &[u8], version: u8) -> Result<PlaceObject> {
    read_place_tag(code, body, version, false).map(|(po, _)| po)
}

fn decode_place_tag_impl(
    code: u16,
    body: &[u8],
    version: u8,
    dictionary: Option<&dyn Fn(u16) -> bool>,
) -> Result<PlaceObject> {
    let standard = read_place_tag(code, body, version, true);
    // FFDec's PlaceObject3Tag.readData reads a class string only for
    // HasClassName. Also support the spec's implicit class with HasImage.
    if matches!(code, tags::code::PLACE_OBJECT3 | tags::code::PLACE_OBJECT4)
        && body.len() >= 6
        && body[0] & 2 != 0
        && body[1] & 0x18 == 0x10
    {
        let resolved = standard.as_ref().is_ok_and(|(po, rest)| {
            dictionary.map_or(*rest == 0 || code == tags::code::PLACE_OBJECT4, |has| {
                po.character_id.is_some_and(has)
            })
        });
        if !resolved {
            if let Ok((po, rest)) = read_place_tag(code, body, version, false) {
                // PlaceObject4 may carry an AMF payload after the placement.
                if (rest == 0 || code == tags::code::PLACE_OBJECT4)
                    && po.character_id.is_some_and(|id| {
                        id != 0 && dictionary.is_none_or(|has| has(id))
                    })
                {
                    return Ok(po);
                }
            }
        }
    }
    standard.map(|(po, _)| po)
}

fn read_place_tag(
    code: u16,
    body: &[u8],
    version: u8,
    implicit_class: bool,
) -> Result<(PlaceObject, usize)> {
    let mut po = PlaceObject {
        version: match code {
            tags::code::PLACE_OBJECT => 1,
            tags::code::PLACE_OBJECT2 => 2,
            tags::code::PLACE_OBJECT3 => 3,
            tags::code::PLACE_OBJECT4 => 4,
            _ => return Err(Error::BadData(format!("not a place tag: {code}"))),
        },
        ..Default::default()
    };
    let mut r = BitReader::new(body);

    if code == tags::code::PLACE_OBJECT {
        po.character_id = Some(r.u16()?);
        po.depth = r.u16()?;
        po.matrix = Some(Matrix::read(&mut r)?);
        r.align();
        if r.remaining() != 0 {
            po.color_transform = Some(ColorTransform::read(&mut r, false)?);
        }
        r.align();
        return Ok((po, r.remaining()));
    }

    let has_clip_actions = r.ub(1)? == 1;
    let has_clip_depth = r.ub(1)? == 1;
    let has_name = r.ub(1)? == 1;
    let has_ratio = r.ub(1)? == 1;
    let has_color_transform = r.ub(1)? == 1;
    let has_matrix = r.ub(1)? == 1;
    let has_character = r.ub(1)? == 1;
    po.move_ = r.ub(1)? == 1;

    if po.version >= 3 {
        let _reserved = r.ub(1)?;
        let has_opaque_bg = r.ub(1)? == 1;
        let has_visible = r.ub(1)? == 1;
        po.has_image = r.ub(1)? == 1;
        let has_class_name = r.ub(1)? == 1;
        let has_cache = r.ub(1)? == 1;
        let has_blend = r.ub(1)? == 1;
        let has_filters = r.ub(1)? == 1;

        po.depth = r.u16()?;
        if has_class_name || (implicit_class && po.has_image && has_character) {
            po.class_name = Some(read_cstring(&mut r)?);
        }
        if has_character {
            po.character_id = Some(r.u16()?);
        }
        if has_matrix {
            po.matrix = Some(Matrix::read(&mut r)?);
        }
        if has_color_transform {
            po.color_transform = Some(ColorTransform::read(&mut r, true)?);
        }
        if has_ratio {
            po.ratio = Some(r.u16()?);
        }
        if has_name {
            po.name = Some(read_cstring(&mut r)?);
        }
        if has_clip_depth {
            po.clip_depth = Some(r.u16()?);
        }
        if has_filters {
            let count = r.u8()? as usize;
            for _ in 0..count {
                let id = r.u8()?;
                po.filters.push(read_filter(&mut r, id)?);
            }
        }
        if has_blend {
            po.blend_mode = Some(r.u8()?);
        }
        if has_cache {
            po.bitmap_cache = Some(r.u8()?);
        }
        if has_visible {
            po.visible = Some(r.u8()?);
        }
        if has_opaque_bg {
            po.opaque_background = Some(Rgba::read(&mut r)?);
        }
    } else {
        po.depth = r.u16()?;
        if has_character {
            po.character_id = Some(r.u16()?);
        }
        if has_matrix {
            po.matrix = Some(Matrix::read(&mut r)?);
        }
        if has_color_transform {
            po.color_transform = Some(ColorTransform::read(&mut r, true)?);
        }
        if has_ratio {
            po.ratio = Some(r.u16()?);
        }
        if has_name {
            po.name = Some(read_cstring(&mut r)?);
        }
        if has_clip_depth {
            po.clip_depth = Some(r.u16()?);
        }
    }

    if has_clip_actions {
        po.clip_actions = read_clip_actions(&mut r, version)?;
    }
    r.align();
    Ok((po, r.remaining()))
}

pub fn decode_remove_tag(code: u16, body: &[u8]) -> Result<(Option<u16>, u16)> {
    let mut r = BitReader::new(body);
    if code == tags::code::REMOVE_OBJECT {
        let id = r.u16()?;
        let depth = r.u16()?;
        Ok((Some(id), depth))
    } else {
        Ok((None, r.u16()?))
    }
}

/// `CLIPACTIONS`: reserved UI16 + allEventFlags + records.
/// Bit 17 of FFDec's flags layout is `ClipEventKeyPress`.
const EVENT_KEY_PRESS: u64 = 1 << 17;

pub fn read_clip_actions(r: &mut BitReader, version: u8) -> Result<Vec<ClipActionRecord>> {
    let _reserved = r.u16()?;
    let _all_flags = read_clip_event_flags(r, version)?;
    let mut flags = read_clip_event_flags(r, version)?;
    let mut out = Vec::new();
    while flags != 0 {
        let size = r.u32()? as usize;
        let mut rec = ClipActionRecord {
            event_flags: flags,
            ..Default::default()
        };
        let mut n = size;
        if flags & EVENT_KEY_PRESS != 0 {
            n = n.checked_sub(1).ok_or_else(|| {
                Error::BadData("ClipActionRecord keypress size excludes key code".into())
            })?;
            rec.key_code = Some(r.u8()?);
        }
        rec.actions = r.read_bytes(n)?.to_vec();
        out.push(rec);
        flags = read_clip_event_flags(r, version)?;
    }
    Ok(out)
}

/// FFDec's `CLIPEVENTFLAGS`: 16 bits (KeyUp..Data), then for SWF6+
/// 16 more bits (5 reserved, Construct, KeyPress, DragOut, 8 reserved).
fn read_clip_event_flags(r: &mut BitReader, version: u8) -> Result<u64> {
    let mut v: u64 = 0;
    for i in 0..16u64 {
        v |= (r.ub(1)? as u64) << i;
    }
    // FFDec accepts an abbreviated zero terminator at the end of a clip.
    if version >= 6 && (v != 0 || r.remaining() > 0) {
        let _reserved = r.ub(5)?;
        let construct = r.ub(1)?;
        let key_press = r.ub(1)?;
        let drag_out = r.ub(1)?;
        let _reserved2 = r.ub(8)?;
        v |= (construct as u64) << 16 | (key_press as u64) << 17 | (drag_out as u64) << 18;
    }
    Ok(v)
}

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

/// `SetBackgroundColor` (tag 9).
pub fn decode_set_background_color(body: &[u8]) -> Result<crate::types::Rgb> {
    let mut r = BitReader::new(body);
    crate::types::Rgb::read(&mut r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitio::BitWriter;

    #[test]
    fn placeobject2_fields() {
        let mut w = BitWriter::new();
        w.ub(1, 0); // no clip actions
        w.ub(1, 0); // no clip depth
        w.ub(1, 1); // has name
        w.ub(1, 0); // no ratio
        w.ub(1, 0); // no cxform
        w.ub(1, 1); // has matrix
        w.ub(1, 1); // has character
        w.ub(1, 0); // no move
        w.u16(4); // depth
        w.u16(42); // char id
        // identity matrix: no scale, no rotate, zero-length translate
        w.ub(1, 0); // hasScale
        w.ub(1, 0); // hasRotate
        w.ub(5, 0); // translate nbits
        w.u8(b'n');
        w.u8(b'o');
        w.u8(0);
        let body = w.into_vec();
        let po = decode_place_tag(tags::code::PLACE_OBJECT2, &body, 8).unwrap();
        assert_eq!(po.depth, 4);
        assert_eq!(po.character_id, Some(42));
        assert_eq!(po.name.as_deref(), Some("no"));
    }

    #[test]
    fn remove_object() {
        let mut w = BitWriter::new();
        w.u16(9);
        w.u16(3);
        let (id, depth) = decode_remove_tag(tags::code::REMOVE_OBJECT, &w.into_vec()).unwrap();
        assert_eq!((id, depth), (Some(9), 3));
    }
}

#[cfg(test)]
mod placed_class_tests {
    use super::*;

    #[test]
    fn place3_retains_character_after_class_name() {
        for flags in [0x08, 0x10] {
            let body = [0x02, flags, 1, 0, b'C', 0, 7, 0];
            let p = decode_place_tag(tags::code::PLACE_OBJECT3, &body, 10).unwrap();
            assert_eq!(p.class_name.as_deref(), Some("C"));
            assert_eq!(p.character_id, Some(7));
        }
    }
}
