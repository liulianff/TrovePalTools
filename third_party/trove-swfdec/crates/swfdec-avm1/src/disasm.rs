//! FFDec-style disassembly of an AVM1 action stream.
//!
//! [`disassemble`] walks the records (same resilient framing as
//! [`crate::parse::parse_actions_with_trailing`]) and renders one
//! [`Line`] per record, tracking the most recent `ConstantPool` so `Push`
//! constant references can be shown resolved. The listing is best-effort:
//! unknown opcodes and undecodable operands are rendered as such instead of
//! aborting, since real-world AVM1 streams often contain junk after the End
//! record or truncated tails.

use crate::model::{opcode_name, Action, ActionData, PushValue, TryCatch};
use crate::parse::{decode_raw, parse_actions_with_trailing};
use crate::Result;

/// One rendered line of the listing: the record's byte offset within the
/// stream and its text (without any trailing newline).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// Byte offset of the record's code byte within the disassembled stream.
    pub offset: usize,
    /// Rendered text, e.g. `Push "hello", 1.5, TRUE, r:1, c:3`.
    pub text: String,
}

/// Disassembles an action stream into a line listing.
///
/// Rendering notes:
///
/// - `Push` constant references always render as `c:index` (not resolved
///   through the pool) so the listing round-trips through the assembler.
/// - `Jump` / `If` targets are rendered as the absolute byte offset of the
///   branch destination (next record's offset plus the signed displacement).
/// - Truncated records carry a `;truncated` note; bytes after the End record
///   produce a final `;N trailing byte(s)` comment line.
/// - Unknown opcodes render as `Unknown0xNN` (plus a hex preview of their
///   operand bytes) and disassembly continues with the next record.
pub fn disassemble(data: &[u8]) -> Result<Vec<Line>> {
    let (actions, trailing) = parse_actions_with_trailing(data);
    let mut lines = Vec::with_capacity(actions.len() + 1);
    let mut pool: Option<Vec<String>> = None;
    let mut pos = 0usize;

    for action in &actions {
        let offset = pos;
        pos += action.record_len();
        let mut text = render_record(action, pool.as_deref(), offset);
        if action.truncated {
            if action.has_length_field && action.stored_len == 0 {
                text.push_str(" ;truncated (length header incomplete)");
            } else {
                text.push_str(&format!(
                    " ;truncated (have {} of {} bytes)",
                    action.data.len(),
                    action.stored_len
                ));
            }
        }
        lines.push(Line { offset, text });

        // Track the most recent constant pool for Push resolution.
        if action.code == 0x88 {
            if let Ok(ActionData::ConstantPool { constants }) = decode_raw(action, None) {
                pool = Some(constants);
            }
        }
    }

    if !trailing.is_empty() {
        lines.push(Line {
            offset: pos,
            text: format!(
                "; {} trailing byte(s) after End: {}",
                trailing.len(),
                hex_bytes(&trailing, 16)
            ),
        });
    }

    Ok(lines)
}

fn render_record(action: &Action, pool: Option<&[String]>, offset: usize) -> String {
    match opcode_name(action.code) {
        Some(name) => render_named(name, action, pool, offset),
        None => {
            let mut text = format!("Unknown0x{:02X}", action.code);
            if !action.data.is_empty() {
                text.push(' ');
                text.push_str(&hex_bytes(&action.data, 64));
            }
            text
        }
    }
}

fn render_named(name: &str, action: &Action, pool: Option<&[String]>, offset: usize) -> String {
    match decode_raw(action, pool) {
        Ok(ActionData::Raw) => name.to_string(),
        Ok(ActionData::End) => "End".to_string(),
        Ok(ActionData::GotoFrame { frame }) => format!("{name} {frame}"),
        Ok(ActionData::GetURL { url, target }) => {
            format!("{name} {} {}", quote(&url), quote(&target))
        }
        Ok(ActionData::WaitForFrame {
            frame,
            skip_count,
        }) => format!("{name} {frame} {skip_count}"),
        Ok(ActionData::SetTarget { target }) => format!("{name} {}", quote(&target)),
        Ok(ActionData::GoToLabel { label }) => format!("{name} {}", quote(&label)),
        Ok(ActionData::Push { values }) => {
            if values.is_empty() {
                name.to_string()
            } else {
                let rendered: Vec<String> = values.iter().map(render_push_value).collect();
                format!("{name} {}", rendered.join(", "))
            }
        }
        Ok(ActionData::Jump { offset: disp }) | Ok(ActionData::If { offset: disp }) => {
            format!("{name} {}", branch_target(disp, action, offset))
        }
        Ok(ActionData::GetURL2 { flags }) => {
            // Mirrors FFDec: loadVariablesFlag, loadTargetFlag, sendVarsMethod.
            let load_variables = flags & 0x80 != 0;
            let load_target = flags & 0x40 != 0;
            let send_vars_method = flags & 0x03;
            format!("{name} {load_variables}, {load_target}, {send_vars_method}")
        }
        Ok(ActionData::GotoFrame2 { flags, scene_bias }) => {
            let scene_bias_flag = flags & 0x02 != 0;
            let play_flag = flags & 0x01 != 0;
            let mut text = format!("{name} {scene_bias_flag}, {play_flag}");
            if let Some(bias) = scene_bias {
                text.push_str(&format!(", {bias}"));
            }
            text
        }
        Ok(ActionData::WaitForFrame2 { skip_count }) => format!("{name} {skip_count}"),
        Ok(ActionData::StoreRegister { register }) => format!("{name} r:{register}"),
        Ok(ActionData::StrictMode { mode }) => format!("{name} {mode}"),
        Ok(ActionData::ConstantPool { constants }) => {
            if constants.is_empty() {
                name.to_string()
            } else {
                let rendered: Vec<String> = constants.iter().map(|s| quote(s)).collect();
                format!("{name} {}", rendered.join(", "))
            }
        }
        Ok(ActionData::DefineFunction(f)) => format!(
            "{name} {}({}) {} bytes",
            f.name,
            f.params.join(", "),
            f.code_size
        ),
        Ok(ActionData::DefineFunction2(f)) => {
            let params: Vec<String> = f.params.iter().map(render_function2_param).collect();
            format!("{name} {}({}) {} bytes", f.name, params.join(", "), f.code_size)
        }
        Ok(ActionData::With { code_size }) => format!("{name} {code_size} bytes"),
        Ok(ActionData::Try(t)) => {
            let catch = match &t.catch {
                TryCatch::Register(n) => format!("r:{n}"),
                TryCatch::Name(s) => quote(s),
            };
            format!(
                "{name} try={} catch={} finally={} catch={}",
                t.try_size, t.catch_size, t.finally_size, catch
            )
        }
        Err(_) => format!("{name} ;undecodable operands ({})", hex_bytes(&action.data, 64)),
    }
}

/// Renders a `Push` stack value the way FFDec does (with this crate's
/// compact register/constant notation).
fn render_push_value(value: &PushValue) -> String {
    match value {
        PushValue::Str(s) => quote(s),
        PushValue::Float(f) => format_f32(*f),
        PushValue::Null => "null".to_string(),
        PushValue::Undefined => "undefined".to_string(),
        PushValue::Register(n) => format!("r:{n}"),
        PushValue::Bool(b) => {
            if *b {
                "TRUE".to_string()
            } else {
                "FALSE".to_string()
            }
        }
        PushValue::Double(d) => format_f64(*d),
        PushValue::Int(i) => i.to_string(),
        PushValue::Constant8(i) => format!("c:{i}"),
        PushValue::Constant16(i) => format!("c:{i}"),
    }
}

fn render_function2_param(p: &crate::model::Function2Param) -> String {
    if p.register == 0 {
        p.name.clone()
    } else {
        format!("r:{}={}", p.register, p.name)
    }
}

/// Absolute offset of a branch destination: the end of the branch record
/// plus its signed displacement.
fn branch_target(displacement: i16, action: &Action, record_offset: usize) -> String {
    let target = record_offset as isize + action.record_len() as isize + displacement as isize;
    target.to_string()
}

fn quote(s: &str) -> String {
    format!("\"{}\"", escape_action_string(s))
}

/// Escapes a string for display inside double quotes.
fn escape_action_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || (c as u32) == 0x7F => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// Shortest round-trip float rendering, kept distinguishable from integers
/// by ensuring a decimal point; non-finite values use ActionScript names.
/// `f32` values are formatted from their own shortest representation so
/// e.g. `0.1f32` does not grow into its exact `f64` expansion.
fn format_f32(v: f32) -> String {
    if v.is_nan() {
        return "NaN".to_string();
    }
    if v.is_infinite() {
        return if v > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let s = format!("{v}");
    if s.contains('.') || s.contains('e') || s.contains('E') {
        s
    } else {
        format!("{s}.0")
    }
}

/// Same rendering rules as [`format_f32`], for `f64` doubles.
fn format_f64(v: f64) -> String {
    if v.is_nan() {
        return "NaN".to_string();
    }
    if v.is_infinite() {
        return if v > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let s = format!("{v}");
    if s.contains('.') || s.contains('e') || s.contains('E') {
        s
    } else {
        format!("{s}.0")
    }
}

fn hex_bytes(data: &[u8], max: usize) -> String {
    let mut parts = Vec::new();
    for b in data.iter().take(max) {
        parts.push(format!("{b:02X}"));
    }
    let mut s = parts.join(" ");
    if data.len() > max {
        s.push_str(" ...");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Action;

    fn long_rec(code: u8, data: &[u8]) -> Action {
        Action {
            code,
            stored_len: data.len() as u16,
            has_length_field: true,
            truncated: false,
            data: data.to_vec(),
        }
    }

    fn texts(lines: &[Line]) -> Vec<&str> {
        lines.iter().map(|l| l.text.as_str()).collect()
    }

    /// ConstantPool "a","b"; Push "hello", 1.5, TRUE, r:1, c:3; End
    fn sample_stream() -> Vec<u8> {
        let mut push = vec![
            0x00, b'h', b'e', b'l', b'l', b'o', 0x00, // str "hello"
            0x01, 0x00, 0x00, 0xC0, 0x3F, // float 1.5
            0x05, 0x01, // TRUE
            0x04, 0x01, // register 1
            0x08, 0x03, // constant8 #3 (unresolved: pool has 2 entries)
        ];
        // ConstantPool record: len 6, count 2, strings "a", "b"
        let mut v = vec![0x88, 0x06, 0x00, 0x02, 0x00, b'a', 0x00, b'b', 0x00];
        v.push(0x96);
        v.extend_from_slice(&(push.len() as u16).to_le_bytes());
        v.append(&mut push);
        v.push(0x00); // End
        v
    }

    #[test]
    fn disassembles_push_sample() {
        let data = sample_stream();
        let lines = disassemble(&data).unwrap();
        assert_eq!(
            texts(&lines),
            vec![
                "ConstantPool \"a\", \"b\"",
                "Push \"hello\", 1.5, TRUE, r:1, c:3",
                "End",
            ]
        );
        assert_eq!(lines[0].offset, 0);
        assert_eq!(lines[1].offset, 9);
        assert_eq!(lines[2].offset, 30);
    }

    #[test]
    fn resolved_constant_stays_symbolic() {
        // pool of 4 entries, Push constant8 #3 -> 4th string.
        // The listing keeps refs symbolic so the assembler can round-trip.
        let pool_data = [0x04, 0x00, b'w', 0x00, b'x', 0x00, b'y', 0x00, b'z', 0x00];
        let mut v = vec![0x88];
        v.extend_from_slice(&(pool_data.len() as u16).to_le_bytes());
        v.extend_from_slice(&pool_data);
        v.extend_from_slice(&[0x96, 0x02, 0x00, 0x08, 0x03]);
        v.push(0x00);
        let lines = disassemble(&v).unwrap();
        assert_eq!(lines[1].text, "Push c:3");
        // and assembling that listing reproduces the original bytes
        let text = lines.iter().map(|l| l.text.clone()).collect::<Vec<_>>().join("
");
        let re = crate::assemble(&text).unwrap();
        assert_eq!(re, v);
    }

    #[test]
    fn jump_target_is_absolute_offset() {
        // Jump +8: record occupies 5 bytes (offset 0), target = 0 + 5 + 8 = 13
        let mut v = vec![0x99, 0x02, 0x00, 0x08, 0x00];
        // 8 filler Pop records, so the target lands on the End record
        v.extend_from_slice(&[0x17; 8]);
        v.push(0x00);
        let lines = disassemble(&v).unwrap();
        assert_eq!(lines[0].text, "Jump 13");
        assert_eq!(lines[1].offset, 5);
        assert_eq!(lines[1].text, "Pop");
        assert_eq!(lines[9].text, "End");
        assert_eq!(lines[9].offset, 13);
    }

    #[test]
    fn get_url_and_set_target() {
        let mut v = Vec::new();
        let url_data = b"http://x/\0_root\0";
        v.extend_from_slice(&[0x83, url_data.len() as u8, 0]);
        v.extend_from_slice(url_data);
        v.push(0x00);
        let lines = disassemble(&v).unwrap();
        assert_eq!(lines[0].text, "GetURL \"http://x/\" \"_root\"");
    }

    #[test]
    fn define_function_line() {
        let mut body = Vec::new();
        body.push(0x00); // name ""
        body.extend_from_slice(&2u16.to_le_bytes());
        body.extend_from_slice(b"a\0");
        body.extend_from_slice(b"b\0");
        body.extend_from_slice(&16u16.to_le_bytes());
        let action = long_rec(0x9B, &body);
        let mut stream = Vec::new();
        stream.push(action.code);
        stream.extend_from_slice(&action.stored_len.to_le_bytes());
        stream.extend_from_slice(&action.data);
        stream.push(0x00);
        let lines = disassemble(&stream).unwrap();
        assert_eq!(lines[0].text, "DefineFunction (a, b) 16 bytes");
    }

    #[test]
    fn unknown_opcode_renders_and_continues() {
        let mut v = vec![0xF0, 0x02, 0x00, 0xAA, 0xBB];
        v.push(0x17); // Pop
        v.push(0x00); // End
        let lines = disassemble(&v).unwrap();
        assert_eq!(lines[0].text, "Unknown0xF0 AA BB");
        assert_eq!(lines[1].text, "Pop");
        assert_eq!(lines[2].text, "End");
    }

    #[test]
    fn truncated_record_note() {
        // Push declares 4 operand bytes, only [0x00, 0x05] arrive.
        let v = [0x96, 0x04, 0x00, 0x00, 0x05];
        let lines = disassemble(&v).unwrap();
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].text.starts_with("Push ;undecodable operands (00 05)"),
            "got: {}",
            lines[0].text
        );
        assert!(lines[0].text.contains(";truncated (have 2 of 4 bytes)"));
    }

    #[test]
    fn trailing_bytes_reported() {
        let v = [0x06, 0x00, 0xFF, 0x10];
        let lines = disassemble(&v).unwrap();
        assert_eq!(
            texts(&lines),
            vec!["Play", "End", "; 2 trailing byte(s) after End: FF 10"]
        );
        assert_eq!(lines[2].offset, 2);
    }

    #[test]
    fn float_rendering() {
        assert_eq!(format_f32(1.5), "1.5");
        assert_eq!(format_f64(2.0), "2.0");
        assert_eq!(format_f64(-0.25), "-0.25");
        assert_eq!(format_f32(0.1), "0.1");
        assert_eq!(format_f64(f64::NAN), "NaN");
        assert_eq!(format_f64(f64::INFINITY), "Infinity");
        assert_eq!(format_f64(f64::NEG_INFINITY), "-Infinity");
        assert_eq!(render_push_value(&PushValue::Float(1.5)), "1.5");
    }

    #[test]
    fn string_escaping() {
        assert_eq!(quote("a\"b\\c\nd"), "\"a\\\"b\\\\c\\nd\"");
        assert_eq!(quote("tab\there"), "\"tab\\there\"");
        assert_eq!(quote("ctl\u{1}"), "\"ctl\\x01\"");
    }
}
