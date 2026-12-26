//! AVM1 action-record framing and structured operand decoding.
//!
//! Framing ([`parse_actions_with_trailing`]) is deliberately resilient: it
//! never fails and never loses bytes, so an unmodified stream can be
//! re-serialized byte-exactly even when records are truncated or followed by
//! junk after the End record. Operand decoding ([`decode`]) is a pure
//! function from record bytes to [`ActionData`].

use crate::error::{Avm1Error, Result};
use crate::model::{
    Action, ActionData, DefineFunction, DefineFunction2, Function2Param, PushValue, TryBlock,
    TryCatch,
};

/// Parses an action stream into records, framing only.
///
/// Reading ends at the End record (`code 0x00`) or at the end of the stream.
/// The End record itself is included as the last [`Action`] (so that
/// re-serialization reproduces the terminating `0x00` byte); any bytes after
/// it are *not* part of the records and must be preserved separately.
///
/// Use [`parse_actions_with_trailing`] when the trailing bytes matter; this
/// function simply discards them.
///
/// Truncated records (stream cut off mid-record) are kept with their
/// [`Action::truncated`] flag set instead of failing — see the model
/// documentation for the two truncation shapes.
pub fn parse_actions(data: &[u8]) -> Result<Vec<Action>> {
    Ok(parse_actions_with_trailing(data).0)
}

/// Like [`parse_actions`], but also returns the bytes found after the
/// terminating End record.
///
/// Returns `(records, trailing)` where `records` ends with the End record
/// when one was present. If the stream has no End record (it was cut off),
/// everything is consumed as records and `trailing` is empty.
///
/// Invariant: `serialize(&records, &trailing)` reproduces `data` byte for
/// byte for every input (see [`crate::write::serialize`]).
pub fn parse_actions_with_trailing(data: &[u8]) -> (Vec<Action>, Vec<u8>) {
    let mut actions = Vec::new();
    let mut pos = 0usize;

    while pos < data.len() {
        let code = data[pos];
        if code == 0x00 {
            // End record: single byte, terminates the stream. Everything
            // after it is trailing junk that must be preserved verbatim.
            actions.push(Action::end());
            pos += 1;
            return (actions, data[pos..].to_vec());
        }
        if code < 0x80 {
            // Short record: no length field, no operands.
            actions.push(Action::simple(code));
            pos += 1;
            continue;
        }

        // Long record: code byte + u16 length + `length` operand bytes.
        let header = pos + 1;
        if data.len() - header < 2 {
            // Even the 2-byte length field was cut off. Keep the partial
            // header bytes in `data` (with `stored_len == 0`) so that
            // serialization can emit exactly these bytes back.
            actions.push(Action {
                code,
                stored_len: 0,
                has_length_field: true,
                truncated: true,
                data: data[header..].to_vec(),
            });
            return (actions, Vec::new());
        }
        let declared =
            u16::from_le_bytes([data[header], data[header + 1]]);
        let body = header + 2;
        if declared as usize > data.len() - body {
            // Length field read, but the record is cut off before its
            // declared number of operand bytes. Keep what is there.
            actions.push(Action {
                code,
                stored_len: declared,
                has_length_field: true,
                truncated: true,
                data: data[body..].to_vec(),
            });
            return (actions, Vec::new());
        }
        let end = body + declared as usize;
        actions.push(Action {
            code,
            stored_len: declared,
            has_length_field: true,
            truncated: false,
            data: data[body..end].to_vec(),
        });
        pos = end;
    }

    (actions, Vec::new())
}

/// Decodes the structured operands of one record.
///
/// `pool` is the constant pool currently in effect (the most recent
/// `ConstantPool` record, when available). For `Push` values of type 8/9 the
/// constant index is resolved through `pool` into [`PushValue::Str`] when in
/// range; otherwise it is kept as [`PushValue::Constant8`] /
/// [`PushValue::Constant16`].
///
/// Opcodes without modeled operands decode to [`ActionData::Raw`]; their raw
/// bytes stay available in [`Action::data`]. Decoding never panics; records
/// whose operands are incomplete or inconsistent yield an
/// [`Avm1Error`] instead.
pub fn decode(action: &Action, pool: Option<&[String]>) -> Result<ActionData> {
    decode_inner(action, pool, true)
}

/// Like [`decode`], but keeps `Push` constant references as
/// [`PushValue::Constant8`]/[`PushValue::Constant16`] instead of resolving
/// them through the pool — the loss-free form used by the p-code listing
/// and assembler.
pub fn decode_raw(action: &Action, pool: Option<&[String]>) -> Result<ActionData> {
    decode_inner(action, pool, false)
}

fn decode_inner(action: &Action, pool: Option<&[String]>, resolve: bool) -> Result<ActionData> {
    let mut r = Reader {
        data: &action.data,
        pos: 0,
    };
    match action.code {
        0x00 => Ok(ActionData::End),
        0x81 => Ok(ActionData::GotoFrame { frame: r.u16()? }),
        0x83 => {
            let url = r.string()?;
            let target = r.string()?;
            Ok(ActionData::GetURL { url, target })
        }
        0x8A => {
            let frame = r.u16()?;
            let skip_count = r.u8()?;
            Ok(ActionData::WaitForFrame { frame, skip_count })
        }
        0x8B => Ok(ActionData::SetTarget { target: r.string()? }),
        0x8C => Ok(ActionData::GoToLabel { label: r.string()? }),
        0x96 => {
            let mut values = Vec::new();
            while r.pos < r.data.len() {
                let ty = r.u8()?;
                let value = match ty {
                    0 => PushValue::Str(r.string()?),
                    1 => PushValue::Float(f32::from_bits(r.u32()?)),
                    2 => PushValue::Null,
                    3 => PushValue::Undefined,
                    4 => PushValue::Register(r.u8()?),
                    5 => PushValue::Bool(r.u8()? != 0),
                    6 => PushValue::Double(f64::from_bits(r.u64()?)),
                    7 => PushValue::Int(r.i32()?),
                    8 => {
                        let index = r.u8()?;
                        if resolve {
                            resolve_constant(pool, index as u16)
                                .unwrap_or(PushValue::Constant8(index))
                        } else {
                            PushValue::Constant8(index)
                        }
                    }
                    9 => {
                        let index = r.u16()?;
                        if resolve {
                            resolve_constant(pool, index).unwrap_or(PushValue::Constant16(index))
                        } else {
                            PushValue::Constant16(index)
                        }
                    }
                    // Unknown type byte: like FFDec, keep the values decoded
                    // so far and stop (the raw bytes stay in Action::data).
                    _ => break,
                };
                values.push(value);
            }
            Ok(ActionData::Push { values })
        }
        0x99 => Ok(ActionData::Jump { offset: r.i16()? }),
        0x9D => Ok(ActionData::If { offset: r.i16()? }),
        0x9A => Ok(ActionData::GetURL2 { flags: r.u8()? }),
        0x9F => {
            let flags = r.u8()?;
            let scene_bias_flag = flags & 0x02 != 0;
            let scene_bias = if scene_bias_flag { Some(r.u16()?) } else { None };
            Ok(ActionData::GotoFrame2 { flags, scene_bias })
        }
        0x8D => Ok(ActionData::WaitForFrame2 { skip_count: r.u8()? }),
        0x87 => Ok(ActionData::StoreRegister { register: r.u8()? }),
        0x89 => Ok(ActionData::StrictMode { mode: r.u8()? }),
        0x88 => {
            let count = r.u16()?;
            let mut constants = Vec::with_capacity(count as usize);
            for _ in 0..count {
                constants.push(r.string()?);
            }
            Ok(ActionData::ConstantPool { constants })
        }
        0x9B => {
            let name = r.string()?;
            let param_count = r.u16()?;
            let mut params = Vec::with_capacity(param_count as usize);
            for _ in 0..param_count {
                params.push(r.string()?);
            }
            let code_size = r.u16()?;
            Ok(ActionData::DefineFunction(DefineFunction {
                name,
                params,
                code_size,
            }))
        }
        0x8E => {
            let name = r.string()?;
            let param_count = r.u16()?;
            let register_count = r.u8()?;
            let flags1 = r.u8()?;
            let flags2 = r.u8()?;
            let mut params = Vec::with_capacity(param_count as usize);
            for _ in 0..param_count {
                let register = r.u8()?;
                let pname = r.string()?;
                params.push(Function2Param {
                    register,
                    name: pname,
                });
            }
            let code_size = r.u16()?;
            Ok(ActionData::DefineFunction2(DefineFunction2 {
                name,
                register_count,
                flags: ((flags1 as u16) << 8) | flags2 as u16,
                params,
                code_size,
            }))
        }
        0x94 => Ok(ActionData::With { code_size: r.u16()? }),
        0x8F => {
            let flags = r.u8()?;
            let try_size = r.u16()?;
            let catch_size = r.u16()?;
            let finally_size = r.u16()?;
            let catch_in_register = flags & 0x04 != 0;
            let catch = if catch_in_register {
                TryCatch::Register(r.u8()?)
            } else {
                TryCatch::Name(r.string()?)
            };
            Ok(ActionData::Try(TryBlock {
                flags,
                try_size,
                catch_size,
                finally_size,
                catch,
            }))
        }
        _ => Ok(ActionData::Raw),
    }
}

/// Resolves a constant-pool index, if the pool covers it.
fn resolve_constant(pool: Option<&[String]>, index: u16) -> Option<PushValue> {
    pool.and_then(|p| p.get(index as usize))
        .map(|s| PushValue::Str(s.clone()))
}

/// Cursor over a record's operand bytes. All reads are bounds-checked and
/// report [`Avm1Error::Eof`] instead of panicking.
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn u8(&mut self) -> Result<u8> {
        let b = *self
            .data
            .get(self.pos)
            .ok_or(Avm1Error::Eof { offset: self.pos })?;
        self.pos += 1;
        Ok(b)
    }

    fn u16(&mut self) -> Result<u16> {
        let lo = self.u8()? as u16;
        let hi = self.u8()? as u16;
        Ok(lo | (hi << 8))
    }

    fn i16(&mut self) -> Result<i16> {
        Ok(self.u16()? as i16)
    }

    fn u32(&mut self) -> Result<u32> {
        let mut v = 0u32;
        for i in 0..4 {
            v |= (self.u8()? as u32) << (8 * i);
        }
        Ok(v)
    }

    fn i32(&mut self) -> Result<i32> {
        Ok(self.u32()? as i32)
    }

    fn u64(&mut self) -> Result<u64> {
        let mut v = 0u64;
        for i in 0..8 {
            v |= (self.u8()? as u64) << (8 * i);
        }
        Ok(v)
    }

    /// Reads a NUL-terminated string. SWF files below version 6 store such
    /// strings in a locale code page; those bytes are decoded lossily here.
    /// The raw bytes remain authoritative in [`Action::data`].
    fn string(&mut self) -> Result<String> {
        let start = self.pos;
        let rest = self
            .data
            .get(start..)
            .ok_or(Avm1Error::Eof { offset: self.pos })?;
        let len = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or(Avm1Error::Eof { offset: start })?;
        self.pos = start + len + 1;
        Ok(String::from_utf8_lossy(&rest[..len]).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::opcode_name;
    use crate::write::serialize;

    /// Builds a long record: code + u16 length + data.
    fn rec(code: u8, data: &[u8]) -> Vec<u8> {
        let mut v = vec![code, data.len() as u8, 0];
        v.extend_from_slice(data);
        v
    }

    #[test]
    fn empty_stream() {
        let (actions, trailing) = parse_actions_with_trailing(&[]);
        assert!(actions.is_empty());
        assert!(trailing.is_empty());
        assert_eq!(serialize(&actions, &trailing), Vec::<u8>::new());
    }

    #[test]
    fn simple_records_and_end_with_trailing_junk() {
        // Stop, Play, End, junk
        let data = [0x07, 0x06, 0x00, 0xDE, 0xAD, 0x01];
        let (actions, trailing) = parse_actions_with_trailing(&data);
        assert_eq!(actions.len(), 3);
        assert_eq!(actions[0].code, 0x07);
        assert!(!actions[0].has_length_field);
        assert_eq!(actions[1].code, 0x06);
        assert!(actions[2].is_end());
        assert_eq!(trailing, vec![0xDE, 0xAD, 0x01]);
        assert_eq!(serialize(&actions, &trailing), data.to_vec());
    }

    #[test]
    fn long_record_framing() {
        let mut data = rec(0x8C, b"frame1\0");
        data.push(0x00); // End
        data.extend_from_slice(b"\xFF garbage");
        let (actions, trailing) = parse_actions_with_trailing(&data);
        assert_eq!(actions.len(), 2);
        let a = &actions[0];
        assert_eq!(a.code, 0x8C);
        assert!(a.has_length_field);
        assert_eq!(a.stored_len, 7);
        assert_eq!(a.data, b"frame1\0");
        assert!(actions[1].is_end());
        assert_eq!(trailing, b"\xFF garbage");
        assert_eq!(serialize(&actions, &trailing), data);
    }

    #[test]
    fn truncated_operand_data_is_kept() {
        // Declares 4 operand bytes but only 2 arrive before EOF.
        let data = [0x96, 0x04, 0x00, 0x05, 0x01];
        let (actions, trailing) = parse_actions_with_trailing(&data);
        assert_eq!(actions.len(), 1);
        let a = &actions[0];
        assert!(a.truncated);
        assert_eq!(a.stored_len, 4);
        assert_eq!(a.data, vec![0x05, 0x01]);
        assert!(trailing.is_empty());
        assert_eq!(serialize(&actions, &trailing), data.to_vec());
    }

    #[test]
    fn truncated_length_header_is_kept() {
        // Only one byte of the length field arrives.
        let data = [0x96, 0x02];
        let (actions, _) = parse_actions_with_trailing(&data);
        assert_eq!(actions.len(), 1);
        let a = &actions[0];
        assert!(a.truncated);
        assert!(a.has_length_field);
        assert_eq!(a.stored_len, 0);
        assert_eq!(a.data, vec![0x02]);
        assert_eq!(serialize(&actions, &[]), data.to_vec());
        // Zero bytes of the length field arrive: just the code byte.
        let data = [0x96];
        let (actions, _) = parse_actions_with_trailing(&data);
        assert_eq!(actions.len(), 1);
        assert!(actions[0].truncated);
        assert!(actions[0].data.is_empty());
        assert_eq!(serialize(&actions, &[]), data.to_vec());
    }

    #[test]
    fn short_records_at_eof_without_end() {
        let data = [0x04, 0x07];
        let (actions, trailing) = parse_actions_with_trailing(&data);
        assert_eq!(actions.len(), 2);
        assert!(trailing.is_empty());
        assert_eq!(serialize(&actions, &trailing), data.to_vec());
    }

    #[test]
    fn end_flag_only_stream() {
        let data = [0x00, 0x01, 0x02];
        let (actions, trailing) = parse_actions_with_trailing(&data);
        assert_eq!(actions.len(), 1);
        assert!(actions[0].is_end());
        assert_eq!(trailing, vec![0x01, 0x02]);
        assert_eq!(serialize(&actions, &trailing), data.to_vec());
    }

    #[test]
    fn decode_push_all_value_types() {
        // Push: str "hi", float 1.5, null, undefined, register 2, bool false,
        // double 3.5, int -1, constant8 4, constant16 300
        let mut data = Vec::new();
        data.push(0x00);
        data.extend_from_slice(b"hi\0");
        data.push(0x01);
        data.extend_from_slice(&1.5f32.to_bits().to_le_bytes());
        data.push(0x02);
        data.push(0x03);
        data.push(0x04);
        data.push(0x02);
        data.push(0x05);
        data.push(0x00);
        data.push(0x06);
        data.extend_from_slice(&3.5f64.to_bits().to_le_bytes());
        data.push(0x07);
        data.extend_from_slice(&(-1i32).to_le_bytes());
        data.push(0x08);
        data.push(0x04);
        data.push(0x09);
        data.extend_from_slice(&300u16.to_le_bytes());
        let actions = [Action {
            code: 0x96,
            stored_len: data.len() as u16,
            has_length_field: true,
            truncated: false,
            data,
        }];
        let d = decode(&actions[0], None).unwrap();
        let ActionData::Push { values } = d else {
            panic!("expected Push");
        };
        assert_eq!(
            values,
            vec![
                PushValue::Str("hi".into()),
                PushValue::Float(1.5),
                PushValue::Null,
                PushValue::Undefined,
                PushValue::Register(2),
                PushValue::Bool(false),
                PushValue::Double(3.5),
                PushValue::Int(-1),
                PushValue::Constant8(4),
                PushValue::Constant16(300),
            ]
        );
    }

    #[test]
    fn decode_push_resolves_pool_indices() {
        let pool = vec!["alpha".to_string(), "beta".to_string()];
        let data = vec![0x08, 0x01, 0x09, 0x01, 0x00, 0x09, 0x09, 0x00, 0x08, 0x05];
        let action = Action {
            code: 0x96,
            stored_len: data.len() as u16,
            has_length_field: true,
            truncated: false,
            data,
        };
        let ActionData::Push { values } = decode(&action, Some(&pool)).unwrap() else {
            panic!("expected Push");
        };
        assert_eq!(
            values,
            vec![
                PushValue::Str("beta".into()),
                PushValue::Str("beta".into()),
                PushValue::Constant16(9),
                PushValue::Constant8(5),
            ]
        );
    }

    #[test]
    fn decode_push_stops_at_unknown_type() {
        // Valid string value, then an unknown type byte, then garbage that
        // must not be interpreted as another value.
        let data = vec![0x00, b'a', 0x00, 0x63, 0x01, 0xFF, 0xEE];
        let action = Action {
            code: 0x96,
            stored_len: data.len() as u16,
            has_length_field: true,
            truncated: false,
            data,
        };
        let ActionData::Push { values } = decode(&action, None).unwrap() else {
            panic!("expected Push");
        };
        assert_eq!(values, vec![PushValue::Str("a".into())]);
    }

    #[test]
    fn decode_constant_pool() {
        let data = vec![0x02, 0x00, b'x', 0x00, b'y', b'z', 0x00];
        let action = Action {
            code: 0x88,
            stored_len: data.len() as u16,
            has_length_field: true,
            truncated: false,
            data,
        };
        let ActionData::ConstantPool { constants } = decode(&action, None).unwrap() else {
            panic!("expected ConstantPool");
        };
        assert_eq!(constants, vec!["x".to_string(), "yz".to_string()]);
    }

    #[test]
    fn decode_define_function() {
        // name "", 2 params "a","b", body 16 bytes
        let mut data = vec![0x00];
        data.extend_from_slice(&2u16.to_le_bytes());
        data.extend_from_slice(b"a\0");
        data.extend_from_slice(b"b\0");
        data.extend_from_slice(&16u16.to_le_bytes());
        let action = Action {
            code: 0x9B,
            stored_len: data.len() as u16,
            has_length_field: true,
            truncated: false,
            data,
        };
        let ActionData::DefineFunction(f) = decode(&action, None).unwrap() else {
            panic!("expected DefineFunction");
        };
        assert_eq!(f.name, "");
        assert_eq!(f.params, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(f.code_size, 16);
    }

    #[test]
    fn decode_define_function2() {
        // name "f", 1 param (register 1, "x"), registerCount 2,
        // flags bytes 0x10, 0x01, body 8 bytes
        let mut data = b"f\0".to_vec();
        data.extend_from_slice(&1u16.to_le_bytes());
        data.push(0x02);
        data.push(0x10);
        data.push(0x01);
        data.push(0x01);
        data.extend_from_slice(b"x\0");
        data.extend_from_slice(&8u16.to_le_bytes());
        let action = Action {
            code: 0x8E,
            stored_len: data.len() as u16,
            has_length_field: true,
            truncated: false,
            data,
        };
        let ActionData::DefineFunction2(f) = decode(&action, None).unwrap() else {
            panic!("expected DefineFunction2");
        };
        assert_eq!(f.name, "f");
        assert_eq!(f.register_count, 2);
        assert_eq!(f.flags, 0x1001);
        assert_eq!(f.params.len(), 1);
        assert_eq!(f.params[0].register, 1);
        assert_eq!(f.params[0].name, "x");
        assert_eq!(f.code_size, 8);
    }

    #[test]
    fn decode_try_register_and_name() {
        // flags: catchInRegister=1 (0x04), sizes 10/20/30, register 3
        let mut data = vec![0x04];
        data.extend_from_slice(&10u16.to_le_bytes());
        data.extend_from_slice(&20u16.to_le_bytes());
        data.extend_from_slice(&30u16.to_le_bytes());
        data.push(0x03);
        let action = Action {
            code: 0x8F,
            stored_len: data.len() as u16,
            has_length_field: true,
            truncated: false,
            data,
        };
        let ActionData::Try(t) = decode(&action, None).unwrap() else {
            panic!("expected Try");
        };
        assert_eq!(t.catch, TryCatch::Register(3));
        assert_eq!(t.try_size, 10);
        assert_eq!(t.catch_size, 20);
        assert_eq!(t.finally_size, 30);
    }

    #[test]
    fn decode_goto_frame2_scene_bias() {
        // flags byte: sceneBiasFlag (0x02) + playFlag (0x01), bias 7
        let mut data = vec![0x03];
        data.extend_from_slice(&7u16.to_le_bytes());
        let action = Action {
            code: 0x9F,
            stored_len: data.len() as u16,
            has_length_field: true,
            truncated: false,
            data,
        };
        let ActionData::GotoFrame2 { flags, scene_bias } = decode(&action, None).unwrap() else {
            panic!("expected GotoFrame2");
        };
        assert_eq!(flags, 0x03);
        assert_eq!(scene_bias, Some(7));
    }

    #[test]
    fn decode_eof_on_truncated_operands() {
        // GotoFrame declares u16 operand but data holds one byte.
        let action = Action {
            code: 0x81,
            stored_len: 1,
            has_length_field: true,
            truncated: false,
            data: vec![0x05],
        };
        assert!(matches!(decode(&action, None), Err(Avm1Error::Eof { .. })));
        // String without NUL terminator.
        let action = Action {
            code: 0x8C,
            stored_len: 3,
            has_length_field: true,
            truncated: false,
            data: b"abc".to_vec(),
        };
        assert!(matches!(decode(&action, None), Err(Avm1Error::Eof { .. })));
    }

    #[test]
    fn unknown_opcode_decodes_to_raw() {
        // 0x16 is not part of the FFDec-covered opcode set.
        assert_eq!(opcode_name(0x16), None);
        let action = Action::simple(0x16);
        assert_eq!(decode(&action, None).unwrap(), ActionData::Raw);
        // Unknown long record keeps its data and still decodes to Raw.
        let action = Action {
            code: 0xF0,
            stored_len: 2,
            has_length_field: true,
            truncated: false,
            data: vec![0xAA, 0xBB],
        };
        assert_eq!(decode(&action, None).unwrap(), ActionData::Raw);
    }
}
