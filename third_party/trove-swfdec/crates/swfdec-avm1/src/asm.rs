//! AVM1 p-code assembler: the inverse of [`crate::disassemble`].
//!
//! Lines mirror the disassembly listing (`Push "hello", 1.5`, `Jump 12`,
//! `GetURL "url" "target"`, `Unknown0xNN aa bb` …). Branch targets in the
//! text are *absolute offsets of the original listing*; [`assemble_lines`]
//! resolves them to record indices and re-encodes displacements against the
//! new layout, so re-assembly stays branch-correct even when the original
//! file used nonstandard record lengths. Records re-encode with standard
//! framing (length field present iff code ≥ 0x80).
//!
//! Two known-lossy cases (also not representable in the listing text):
//! `DefineFunction2` preload flags and `Try` embedded code blocks re-encode
//! as defaults/zeros.

use std::collections::HashMap;

use crate::error::{Avm1Error, Result};

/// Assembles a p-code listing where the layout is assumed unchanged.
/// Prefer [`assemble_lines`], which carries the original offsets.
pub fn assemble(source: &str) -> Result<Vec<u8>> {
    let lines: Vec<(usize, String)> = source
        .lines()
        .enumerate()
        .map(|(_, l)| (usize::MAX, l.to_string()))
        .collect();
    assemble_lines(&lines)
}

/// Offset-aware assembly: `lines` are `(original_offset, text)` pairs, as
/// produced by [`crate::disassemble`].
pub fn assemble_lines(lines: &[(usize, String)]) -> Result<Vec<u8>> {
    let name_map = name_map();
    let mut pool_size: usize = usize::MAX;

    struct Rec {
        code: u8,
        data: Vec<u8>,
        orig_offset: usize,
        branch_target: Option<usize>,
    }
    let mut recs: Vec<Rec> = Vec::new();

    for (lineno, (orig_offset, raw)) in lines.iter().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with("//") {
            continue;
        }
        let (name, rest) = line.split_once(' ').unwrap_or((line, ""));
        let name = name.trim();
        let rest = rest.trim();

        let code: u8 = if let Some(hex) = name.strip_prefix("Unknown0x") {
            u8::from_str_radix(hex, 16).map_err(|_| {
                Avm1Error::BadData(format!("line {}: bad Unknown code {name:?}", lineno + 1))
            })?
        } else {
            *name_map.get(name).ok_or_else(|| {
                Avm1Error::BadData(format!("line {}: unknown mnemonic {name:?}", lineno + 1))
            })?
        };

        let mut data: Vec<u8> = Vec::new();
        let mut branch_target: Option<usize> = None;

        match name {
            "End" => {}
            _ if name.starts_with("Unknown0x") => {
                data.extend(parse_hex_bytes(rest)?);
            }
            "GotoFrame" => put_u16(&mut data, parse_usize(rest)? as u16),
            "WaitForFrame" => {
                let (a, b) = two_args(rest)?;
                put_u16(&mut data, parse_usize(&a)? as u16);
                data.push(parse_usize(&b)? as u8);
            }
            "GetURL" => {
                let (a, b) = two_quoted(rest)?;
                data.extend_from_slice(a.as_bytes());
                data.push(0);
                data.extend_from_slice(b.as_bytes());
                data.push(0);
            }
            "SetTarget" | "GoToLabel" => {
                let s = unquote(rest)?;
                data.extend_from_slice(s.as_bytes());
                data.push(0);
            }
            "Push" => {
                if !rest.is_empty() {
                    for token in split_operands(rest) {
                        push_value(&mut data, &token, pool_size, lineno + 1)?;
                    }
                }
            }
            "Jump" | "If" => {
                branch_target = Some(parse_usize(rest)?);
            }
            "GetURL2" => {
                let (lv, lt, sv) = three_args(rest)?;
                let mut flags = 0u8;
                if parse_bool(&lv)? {
                    flags |= 0x80;
                }
                if parse_bool(&lt)? {
                    flags |= 0x40;
                }
                flags |= parse_usize(&sv)? as u8 & 0x03;
                data.push(flags);
            }
            "GotoFrame2" => {
                let parts: Vec<&str> = rest.split(',').map(|p| p.trim()).collect();
                let scene = parse_bool(parts.first().unwrap_or(&"false"))?;
                let play = parse_bool(parts.get(1).unwrap_or(&"false"))?;
                let mut flags = 0u8;
                if scene {
                    flags |= 0x02;
                }
                if play {
                    flags |= 0x01;
                }
                data.push(flags);
                if scene {
                    let bias = parts
                        .get(2)
                        .map(|p| parse_usize(p))
                        .transpose()?
                        .unwrap_or(0);
                    put_u16(&mut data, bias as u16);
                }
            }
            "WaitForFrame2" => data.push(parse_usize(rest)? as u8),
            "StoreRegister" => {
                let r = rest.strip_prefix("r:").unwrap_or(rest);
                data.push(parse_usize(r)? as u8);
            }
            "StrictMode" => data.push(parse_usize(rest)? as u8),
            "ConstantPool" => {
                let constants: Vec<String> = if rest.is_empty() {
                    Vec::new()
                } else {
                    split_operands(rest)
                        .into_iter()
                        .map(|t| unquote(&t))
                        .collect::<Result<Vec<String>>>()?
                };
                put_u16(&mut data, constants.len() as u16);
                for s in &constants {
                    // AVM1 strings are NUL-terminated (no length prefix)
                    data.extend_from_slice(s.as_bytes());
                    data.push(0);
                }
                pool_size = constants.len();
            }
            "DefineFunction" => {
                let (name_part, size_part) = split_last_number(rest)?;
                let (fname, params) = split_function_sig(&name_part);
                put_u16(&mut data, fname.len() as u16);
                data.extend_from_slice(fname.as_bytes());
                put_u16(&mut data, params.len() as u16);
                for p in &params {
                    data.extend_from_slice(p.as_bytes());
                    data.push(0);
                }
                put_u16(&mut data, parse_usize(&size_part)? as u16);
            }
            "DefineFunction2" => {
                // NOTE: preload/assign flags and the register count are not
                // in the listing text and re-encode as zero.
                let (name_part, size_part) = split_last_number(rest)?;
                let (fname, params) = split_function_sig(&name_part);
                put_u16(&mut data, fname.len() as u16);
                data.extend_from_slice(fname.as_bytes());
                data.push(params.len() as u8);
                data.push(0); // register count
                put_u16(&mut data, 0); // flags
                for p in &params {
                    if let Some(reg) = p.strip_prefix("r:").and_then(|r| r.split_once('=')) {
                        data.push(reg.0.parse::<u8>().unwrap_or(0));
                    } else {
                        data.push(0);
                    }
                    let pname = p.rsplit_once('=').map(|(_, n)| n).unwrap_or(p);
                    data.extend_from_slice(pname.as_bytes());
                    data.push(0);
                }
                put_u16(&mut data, parse_usize(&size_part)? as u16);
            }
            "With" => {
                let n = rest
                    .trim_end_matches(" bytes")
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| Avm1Error::BadData(format!("line {}: bad With size", lineno + 1)))?;
                put_u16(&mut data, n as u16);
            }
            "Try" => {
                // `Try try=A catch=B finally=C catch=X` — embedded code
                // blocks are not in the listing and re-encode as zeros.
                let mut try_size = 0usize;
                let mut catch_size = 0usize;
                let mut finally_size = 0usize;
                let mut catch_reg: Option<u8> = None;
                let mut catch_name: Option<String> = None;
                for part in rest.split_whitespace() {
                    if let Some(v) = part.strip_prefix("try=") {
                        try_size = v.parse().unwrap_or(0);
                    } else if let Some(v) = part.strip_prefix("catch_size=") {
                        catch_size = v.parse().unwrap_or(0);
                    } else if let Some(v) = part.strip_prefix("finally=") {
                        finally_size = v.parse().unwrap_or(0);
                    } else if let Some(v) = part.strip_prefix("catch=r:") {
                        catch_reg = v.parse().ok();
                    } else if let Some(v) = part.strip_prefix("catch=") {
                        catch_name = Some(unquote(v)?);
                    }
                }
                let mut flags = 0u8;
                if catch_reg.is_some() {
                    flags |= 0x04;
                }
                if finally_size > 0 {
                    flags |= 0x08;
                }
                data.push(flags);
                put_u16(&mut data, try_size as u16);
                put_u16(&mut data, catch_size as u16);
                put_u16(&mut data, finally_size as u16);
                if let Some(r) = catch_reg {
                    data.push(r);
                } else {
                    let n = catch_name.unwrap_or_default();
                    data.extend_from_slice(n.as_bytes());
                    data.push(0);
                }
                data.extend(std::iter::repeat_n(0u8, try_size + catch_size + finally_size));
            }
            _ => {
                // plain actions: no operands (e.g. NextFrame, Play, Stop…)
                if !rest.is_empty() {
                    return Err(Avm1Error::BadData(format!(
                        "line {}: unexpected operands for {name}",
                        lineno + 1
                    )));
                }
            }
        }

        recs.push(Rec {
            code,
            data,
            orig_offset: *orig_offset,
            branch_target,
        });
    }

    // Pass 2: assign new offsets; branches re-point at record indices.
    let mut new_offsets = Vec::with_capacity(recs.len());
    {
        let mut pos = 0usize;
        for rec in &recs {
            new_offsets.push(pos);
            pos += if rec.code >= 0x80 {
                3 + if rec.branch_target.is_some() { 2 } else { rec.data.len() }
            } else {
                1 + rec.data.len()
            };
        }
    }
    let orig_to_idx: HashMap<usize, usize> = recs
        .iter()
        .enumerate()
        .filter(|(_, r)| r.branch_target.is_none())
        .map(|(i, r)| (r.orig_offset, i))
        .collect();

    let mut out: Vec<u8> = Vec::new();
    for (i, rec) in recs.iter().enumerate() {
        out.push(rec.code);
        if rec.code >= 0x80 {
            let len = if rec.branch_target.is_some() {
                2u16 // branch displacement
            } else {
                rec.data.len() as u16
            };
            out.extend_from_slice(&len.to_le_bytes());
        }
        if let Some(target) = rec.branch_target {
            let target_idx = *orig_to_idx.get(&target).ok_or_else(|| {
                Avm1Error::BadData(format!("branch target {target} does not start a record"))
            })?;
            let record_end = new_offsets[i] + 3 + 2;
            let disp = new_offsets[target_idx] as isize - record_end as isize;
            let disp = i16::try_from(disp).map_err(|_| {
                Avm1Error::BadData(format!("branch to {target} out of s16 range"))
            })?;
            out.extend_from_slice(&disp.to_le_bytes());
        } else {
            out.extend_from_slice(&rec.data);
        }
    }
    Ok(out)
}

fn split_function_sig(name_part: &str) -> (String, Vec<String>) {
    match name_part.split_once('(') {
        Some((n, inner)) => {
            let inner = inner.trim_end_matches(')').trim();
            let params = if inner.is_empty() {
                Vec::new()
            } else {
                inner.split(',').map(|p| p.trim().to_string()).collect()
            };
            (n.trim().to_string(), params)
        }
        None => (name_part.trim().to_string(), Vec::new()),
    }
}

fn push_value(data: &mut Vec<u8>, token: &str, pool_size: usize, lineno: usize) -> Result<()> {
    let t = token.trim();
    if t.starts_with('"') {
        let s = unquote(t)?;
        data.push(0);
        data.extend_from_slice(s.as_bytes());
        data.push(0);
    } else if let Some(r) = t.strip_prefix("r:") {
        data.push(4);
        data.push(
            r.parse()
                .map_err(|_| Avm1Error::BadData(format!("line {lineno}: bad register")))?,
        );
    } else if let Some(c) = t.strip_prefix("c:") {
        let idx: usize = c
            .parse()
            .map_err(|_| Avm1Error::BadData(format!("line {lineno}: bad constant")))?;
        if pool_size <= 256 && idx <= u8::MAX as usize {
            data.push(8);
            data.push(idx as u8);
        } else {
            data.push(9);
            data.extend_from_slice(&(idx as u16).to_le_bytes());
        }
    } else if t == "null" {
        data.push(2);
    } else if t == "undefined" {
        data.push(3);
    } else if t == "TRUE" {
        data.push(5);
        data.push(1);
    } else if t == "FALSE" {
        data.push(5);
        data.push(0);
    } else if t.contains('.') {
        let v: f64 = t
            .parse()
            .map_err(|_| Avm1Error::BadData(format!("line {lineno}: bad number")))?;
        data.push(6);
        data.extend_from_slice(&v.to_le_bytes());
    } else {
        let v: i64 = t
            .parse()
            .map_err(|_| Avm1Error::BadData(format!("line {lineno}: bad int")))?;
        data.push(7);
        data.extend_from_slice(&(v as i32).to_le_bytes());
    }
    Ok(())
}

fn parse_hex_bytes(s: &str) -> Result<Vec<u8>> {
    s.split_whitespace()
        .map(|b| {
            u8::from_str_radix(b, 16).map_err(|e| Avm1Error::BadData(format!("bad hex byte {b:?}: {e}")))
        })
        .collect()
}

fn parse_usize(s: &str) -> Result<usize> {
    s.trim().parse().map_err(|_| Avm1Error::BadData(format!("bad number {s:?}")))
}

fn parse_bool(s: &str) -> Result<bool> {
    match s.trim().trim_end_matches(',') {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(Avm1Error::BadData(format!("bad bool {other:?}"))),
    }
}

fn two_args(s: &str) -> Result<(String, String)> {
    let parts: Vec<&str> = s.split_whitespace().collect();
    if parts.len() != 2 {
        return Err(Avm1Error::BadData(format!("expected 2 args, got {s:?}")));
    }
    Ok((parts[0].to_string(), parts[1].to_string()))
}

fn three_args(s: &str) -> Result<(String, String, String)> {
    let parts: Vec<&str> = s.split_whitespace().collect();
    if parts.len() != 3 {
        return Err(Avm1Error::BadData(format!("expected 3 args, got {s:?}")));
    }
    Ok((
        parts[0].to_string(),
        parts[1].to_string(),
        parts[2].to_string(),
    ))
}

fn two_quoted(s: &str) -> Result<(String, String)> {
    let parts = split_operands(s);
    if parts.len() != 2 {
        return Err(Avm1Error::BadData(format!(
            "expected 2 quoted strings, got {s:?}"
        )));
    }
    Ok((unquote(&parts[0])?, unquote(&parts[1])?))
}

fn split_last_number(s: &str) -> Result<(String, String)> {
    let trimmed = s.trim();
    let stripped = trimmed.strip_suffix(" bytes").unwrap_or(trimmed).trim();
    let idx = stripped
        .rfind(' ')
        .ok_or_else(|| Avm1Error::BadData("missing code size".into()))?;
    let (head, tail) = stripped.split_at(idx);
    Ok((head.trim().to_string(), tail.trim().to_string()))
}

fn unquote(s: &str) -> Result<String> {
    let t = s.trim();
    if !(t.starts_with('"') && t.ends_with('"') && t.len() >= 2) {
        return Err(Avm1Error::BadData(format!(
            "expected quoted string, got {t:?}"
        )));
    }
    Ok(unescape(&t[1..t.len() - 1]))
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('x') => {
                let hex: String = chars.by_ref().take(2).collect();
                if let Ok(v) = u8::from_str_radix(&hex, 16) {
                    out.push(v as char);
                }
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// Splits on commas respecting quotes.
fn split_operands(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_string = false;
    let mut escaped = false;
    for c in s.chars() {
        if escaped {
            cur.push(c);
            escaped = false;
            continue;
        }
        match c {
            '\\' if in_string => {
                cur.push(c);
                escaped = true;
            }
            '"' => {
                in_string = !in_string;
                cur.push(c);
            }
            ',' if !in_string => {
                out.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

fn put_u16(data: &mut Vec<u8>, v: u16) {
    data.extend_from_slice(&v.to_le_bytes());
}

/// mnemonic → action code (first name wins, matching the disassembler).
fn name_map() -> HashMap<&'static str, u8> {
    let mut m = HashMap::new();
    for code in 0u8..=255 {
        if let Some(name) = crate::model::opcode_name(code) {
            m.entry(name).or_insert(code);
        }
    }
    m
}
