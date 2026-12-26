//! On-demand decoders for button tags: `DefineButton1/2` (+ their
//! color transform / sound companions), and `CLIPACTIONRECORD` helpers
//! shared with PlaceObject.

use crate::bitio::BitReader;
use crate::error::{Error, Result};
use crate::filters::read_filter_list;
use crate::tags;
use crate::types::{ColorTransform, Matrix};

#[derive(Debug, Clone, Default)]
pub struct ButtonRecord {
    pub states: u8, // bit 0 up, 1 over, 2 down, 3 hit test
    pub character_id: u16,
    pub place_depth: u16,
    pub place_matrix: Option<Matrix>,
    pub color_transform: Option<ColorTransform>,
    pub filters: usize,
    pub blend_mode: Option<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct CondAction {
    /// Raw condition byte pair contents (8 flags + key code).
    pub cond: u32,
    /// Raw AVM1 action stream (parsed further by swfdec-avm1).
    pub actions: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct DecodedButton {
    pub char_id: u16,
    pub is2: bool,
    pub records: Vec<ButtonRecord>,
    /// DefineButton2 conditional actions.
    pub cond_actions: Vec<CondAction>,
    /// DefineButton1 trailing action stream (raw).
    pub actions: Vec<u8>,
}

pub const BUTTON_TAG_CODES: &[u16] = &[crate::tags::code::DEFINE_BUTTON, crate::tags::code::DEFINE_BUTTON2];

fn read_button_record(r: &mut BitReader, is2: bool) -> Result<Option<ButtonRecord>> {
    let _reserved = r.ub(2)?;
    let has_blend = r.ub(1)? == 1;
    let has_filters = r.ub(1)? == 1;
    let hit = r.ub(1)? == 1;
    let down = r.ub(1)? == 1;
    let over = r.ub(1)? == 1;
    let up = r.ub(1)? == 1;
    if !has_blend && !has_filters && !hit && !down && !over && !up && _reserved == 0 {
        return Ok(None);
    }
    let mut rec = ButtonRecord {
        states: (hit as u8) | ((down as u8) << 1) | ((over as u8) << 2) | ((up as u8) << 3),
        ..Default::default()
    };
    rec.character_id = r.u16()?;
    rec.place_depth = r.u16()?;
    rec.place_matrix = Some(Matrix::read(r)?);
    if is2 {
        rec.color_transform = Some(ColorTransform::read(r, true)?);
    }
    if has_filters {
        rec.filters = read_filter_list(r)?.len();
    }
    if has_blend {
        rec.blend_mode = Some(r.u8()?);
    }
    Ok(Some(rec))
}

pub fn decode_button_tag(code: u16, body: &[u8], version: u8) -> Result<DecodedButton> {
    let is2 = code == tags::code::DEFINE_BUTTON2;
    if body.len() < 2 {
        return Err(Error::BadData("button body too short".into()));
    }
    let char_id = u16::from_le_bytes([body[0], body[1]]);
    let mut r = BitReader::new(&body[2..]);

    let mut cond_action_offset = None;
    if is2 {
        let has_offset = r.ub(1)? == 1;
        let _reserved = r.ub(7)?;
        if has_offset {
            cond_action_offset = Some(r.u16()? as usize);
        }
    }

    let mut records = Vec::new();
    while let Some(rec) = read_button_record(&mut r, is2)? {
        records.push(rec);
    }

    let mut cond_actions = Vec::new();
    let mut actions = Vec::new();
    if is2 {
        if cond_action_offset.is_some() {
            // conditional actions run to the end of the body
            while r.remaining() > 0 {
                let size_pos = r.pos();
                let size = r.u16()? as usize;
                let mut flags = 0u32;
                for i in 0..8u32 {
                    flags |= (r.ub(1)? as u32) << i;
                }
                let key_press = r.ub(7)?;
                let _overdown_to_idle = r.ub(1)?;
                let cond = flags | (key_press << 8);
                // size counts from the size field itself; 0 = last, runs to end
                let end = if size == 0 { body.len() } else { size_pos + size };
                let bytes = if end >= r.pos() && end <= body.len() {
                    let n = end - r.pos();
                    r.read_bytes(n)?.to_vec()
                } else {
                    r.read_bytes(r.remaining())?.to_vec()
                };
                cond_actions.push(CondAction { cond, actions: bytes });
                if size == 0 {
                    break;
                }
            }
        }
    } else {
        actions = r.read_bytes(r.remaining())?.to_vec();
        let _ = version;
    }

    Ok(DecodedButton {
        char_id,
        is2,
        records,
        cond_actions,
        actions,
    })
}

/// `DefineButtonCxform` (tag 23): per-button color transforms.
pub fn decode_button_cxform(body: &[u8]) -> Result<Vec<(u16, ColorTransform)>> {
    let mut r = BitReader::new(body);
    let mut out = Vec::new();
    while r.remaining() >= 6 {
        let id = r.u16()?;
        out.push((id, ColorTransform::read(&mut r, false)?));
    }
    Ok(out)
}
