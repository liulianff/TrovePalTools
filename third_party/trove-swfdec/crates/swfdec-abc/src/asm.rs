//! AVM2 p-code assembler: the inverse of [`crate::disassemble`].
//!
//! Accepts the same FFDec-style text the disassembler produces, with two
//! conveniences:
//! - any cpool reference may be given as its rendered form (e.g.
//!   `pushstring "hello"`, `callproperty QName(PackageNamespace(""),"int"), 1`)
//!   or as a raw pool index (`pushstring 48`);
//! - jump targets are absolute offsets (`ofs123` or a plain number).
//!
//! Operands re-encode minimally; `Abc::serialize` rebuilds the ABC.

use std::collections::HashMap;

use crate::disasm::{
    escape_pcode_string, multiname_to_string, namespace_to_string, opcode_def, Operand,
};
use crate::error::{AbcError, Result};
use crate::model::Abc;
use crate::read::write_u32_buf;

struct Jump {
    /// Byte position of the s24 field.
    at: usize,
    /// Byte position the target is relative to.
    base: usize,
    target: i64,
}

/// Assembles p-code text into AVM2 bytecode.
pub fn assemble(abc: &Abc, source: &str) -> Result<Vec<u8>> {
    let lookup = CpoolLookup::build(abc);
    let name_map = name_map();

    // Pass 1: tokenize into (opcode, operand strings).
    let mut instrs: Vec<(u8, Vec<String>)> = Vec::new();
    for (lineno, raw) in source.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with("//") {
            continue;
        }
        let (name, rest) = line.split_once(' ').unwrap_or((line, ""));
        let name = name.trim();
        let code = *name_map.get(name).ok_or_else(|| {
            AbcError::BadData(format!("line {}: unknown mnemonic {name:?}", lineno + 1))
        })?;
        let mut operands = Vec::new();
        if name == "lookupswitch" {
            let rest = rest.trim();
            let (tgt, list) = rest.split_once('[').ok_or_else(|| {
                AbcError::BadData(format!("line {}: lookupswitch needs `[…]`", lineno + 1))
            })?;
            operands.push(tgt.trim().to_string());
            for part in list.trim_end_matches(']').split(',') {
                let p = part.trim();
                if !p.is_empty() {
                    operands.push(p.to_string());
                }
            }
        } else if !rest.trim().is_empty() {
            operands.extend(split_operands(rest.trim()));
        }
        instrs.push((code, operands));
    }

    // Pass 2: resolve operands, emit bytes, collect jump patches.
    let mut out: Vec<u8> = Vec::new();
    let mut jumps: Vec<Jump> = Vec::new();

    for (lineno, (code, operands)) in instrs.iter().enumerate() {
        let start = out.len();
        let def = opcode_def(*code).expect("known opcode");
        out.push(*code);

        if *code == 0x1B {
            // lookupswitch: [default s24][count u30][(count+1) s24]
            let target = parse_offset(&operands[0])?;
            let cases: Vec<i64> = operands[1..]
                .iter()
                .map(|s| parse_offset(s))
                .collect::<Result<_>>()?;
            let count = (cases.len() as u32).saturating_sub(1);
            if count > 126 {
                return Err(AbcError::Unsupported(format!(
                    "lookupswitch with more than 127 cases is not supported by the assembler"
                )));
            }
            jumps.push(Jump { at: start + 1, base: start, target });
            write_s24(&mut out, 0);
            write_u30(&mut out, count);
            for i in 0..=count as usize {
                let t = if i < cases.len() { cases[i] } else { cases[cases.len() - 1] };
                let at = out.len();
                jumps.push(Jump { at, base: start, target: t });
                write_s24(&mut out, 0);
            }
            continue;
        }

        if operands.len() != def.operands.len() {
            return Err(AbcError::BadData(format!(
                "line {}: {} expects {} operand(s), got {}",
                lineno + 1,
                def.name,
                def.operands.len(),
                operands.len()
            )));
        }
        for (kind, token) in def.operands.iter().zip(operands.iter()) {
            match kind {
                Operand::Offset => {
                    let target = parse_offset(token)?;
                    let at = out.len();
                    jumps.push(Jump { at, base: at + 3, target });
                    out.extend_from_slice(&[0, 0, 0]);
                }
                Operand::U30 => write_u30(&mut out, resolve_int(abc, token, &lookup)? as u32),
                Operand::U8 => out.push(resolve_int(abc, token, &lookup)? as u8),
                Operand::S8 => out.push(resolve_int(abc, token, &lookup)? as i8 as u8),
                Operand::S16 => {
                    write_u30(&mut out, (resolve_int(abc, token, &lookup)? as i16 as i32) as u32)
                }
                Operand::S24 => write_s24(&mut out, resolve_int(abc, token, &lookup)? as i32),
                Operand::Multiname => {
                    write_u30(&mut out, resolve_pool(&lookup.multinames, token)?)
                }
                Operand::String => write_u30(&mut out, resolve_string(abc, token, &lookup)?),
                Operand::Namespace => {
                    write_u30(&mut out, resolve_pool(&lookup.namespaces, token)?)
                }
                Operand::Int | Operand::UInt => {
                    let v = resolve_int(abc, token, &lookup)?;
                    let idx = lookup.by_int.get(&v).copied().unwrap_or(0);
                    write_u30(&mut out, idx);
                }
                Operand::Double | Operand::Float => {
                    write_u30(&mut out, parse_cpool_index(token, 'D', 'F')?);
                }
                Operand::Float4 | Operand::Decimal | Operand::NumberContext => {
                    let v = token.trim().parse::<u32>().map_err(|_| {
                        AbcError::BadData(format!("expected raw pool index, got {token:?}"))
                    })?;
                    write_u30(&mut out, v);
                }
            }
        }
    }

    // Pass 3: patch jumps (now that instruction sizes are final).
    for j in &jumps {
        let rel = j.target - j.base as i64;
        if !(-8_388_608..=8_388_607).contains(&rel) {
            return Err(AbcError::BadData(format!(
                "jump target {} out of s24 range",
                j.target
            )));
        }
        let bytes = (rel as i32).to_le_bytes();
        out[j.at] = bytes[0];
        out[j.at + 1] = bytes[1];
        out[j.at + 2] = bytes[2];
    }
    Ok(out)
}

/// Strips a disambiguation suffix (`… @123`) appended by the disassembler
/// when several pool entries render identically.
fn strip_disambiguation(t: &str) -> &str {
    if let Some(pos) = t.rfind(" @") {
        if t[pos + 2..].chars().all(|c| c.is_ascii_digit()) && !t[pos + 2..].is_empty() {
            return t[..pos].trim();
        }
    }
    t
}

fn parse_offset(token: &str) -> Result<i64> {
    let t = token.trim();
    let n = t.strip_prefix("ofs").unwrap_or(t);
    n.parse::<i64>()
        .map_err(|_| AbcError::BadData(format!("bad jump target {token:?}")))
}

fn parse_cpool_index(token: &str, p1: char, p2: char) -> Result<u32> {
    let t = token.trim();
    if let Some(rest) = t.strip_prefix(p1).or_else(|| t.strip_prefix(p2)) {
        let num = rest.split('=').next().unwrap_or(rest).trim();
        return num
            .parse::<u32>()
            .map_err(|_| AbcError::BadData(format!("bad pool index {token:?}")));
    }
    t.parse::<u32>()
        .map_err(|_| AbcError::BadData(format!("bad pool index {token:?}")))
}

fn resolve_int(_abc: &Abc, token: &str, lookup: &CpoolLookup) -> Result<i64> {
    let t = token.trim();
    if let Ok(v) = t.parse::<i64>() {
        return Ok(v);
    }
    if let Some(idx) = lookup.by_int_text.get(t) {
        return Ok(_abc.pool.int(*idx as u32).unwrap_or(0) as i64);
    }
    Err(AbcError::BadData(format!("expected integer, got {t:?}")))
}

fn resolve_pool(map: &HashMap<String, u32>, token: &str) -> Result<u32> {
    let t = strip_disambiguation(token.trim());
    if let Ok(v) = t.parse::<u32>() {
        return Ok(v);
    }
    map.get(t)
        .copied()
        .ok_or_else(|| AbcError::BadData(format!("unresolvable pool reference {t:?}")))
}

fn resolve_string(abc: &Abc, token: &str, lookup: &CpoolLookup) -> Result<u32> {
    let t = strip_disambiguation(token.trim());
    if let Ok(v) = t.parse::<u32>() {
        return Ok(v);
    }
    if let Some(idx) = lookup.by_string.get(t) {
        return Ok(*idx);
    }
    if t == "null" {
        return Ok(0);
    }
    if t.starts_with('"') && t.ends_with('"') && t.len() >= 2 {
        let inner = unescape(&t[1..t.len() - 1]);
        for (i, s) in abc.pool.strings.iter().enumerate() {
            if s == &inner {
                return Ok(i as u32);
            }
        }
        return Err(AbcError::BadData(format!(
            "string {inner:?} not found in constant pool"
        )));
    }
    Err(AbcError::BadData(format!("bad string operand {t:?}")))
}

/// Replaces a method body's code bytes with re-assembled ones.
pub fn replace_method_body(abc: &mut Abc, body_idx: usize, new_code: Vec<u8>) -> Result<()> {
    let body = abc.bodies.get_mut(body_idx).ok_or_else(|| {
        AbcError::BadData(format!("no method body {body_idx}"))
    })?;
    body.code = new_code;
    Ok(())
}

/// Splits an operand list on commas, respecting quotes and brackets.
fn split_operands(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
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
            '(' | '[' if !in_string => {
                depth += 1;
                cur.push(c);
            }
            ')' | ']' if !in_string => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth == 0 && !in_string => {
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
            Some('b') => out.push('\u{8}'),
            Some('f') => out.push('\u{c}'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('u') => {
                let hex: String = chars.by_ref().take_while(|c| c.is_ascii_hexdigit()).collect();
                if let Ok(v) = u32::from_str_radix(&hex, 16) {
                    if let Some(ch) = char::from_u32(v) {
                        out.push(ch);
                    }
                }
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

struct CpoolLookup {
    multinames: HashMap<String, u32>,
    namespaces: HashMap<String, u32>,
    by_string: HashMap<String, u32>,
    by_int: HashMap<i64, u32>,
    by_int_text: HashMap<String, usize>,
}

impl CpoolLookup {
    fn build(abc: &Abc) -> Self {
        // Constant pool accessors are 1-based (index 0 is the implicit
        // entry), so the lookup maps must be built over the same domain.
        let mut multinames = HashMap::new();
        for i in 1..=abc.pool.multinames.len() as u32 {
            multinames
                .entry(multiname_to_string(&abc.pool, i))
                .or_insert(i);
        }
        let mut namespaces = HashMap::new();
        for i in 1..=abc.pool.namespaces.len() as u32 {
            namespaces
                .entry(namespace_to_string(&abc.pool, i))
                .or_insert(i);
        }
        let mut by_string = HashMap::new();
        for i in 1..=abc.pool.strings.len() as u32 {
            if let Some(s) = abc.pool.string(i) {
                by_string
                    .entry(format!("\"{}\"", escape_pcode_string(s)))
                    .or_insert(i);
            }
        }
        let mut by_int = HashMap::new();
        for i in 1..=abc.pool.ints.len() as u32 {
            if let Some(v) = abc.pool.int(i) {
                by_int.entry(v as i64).or_insert(i);
            }
        }
        let mut by_int_text = HashMap::new();
        for i in 1..=abc.pool.ints.len() as u32 {
            if let Some(v) = abc.pool.int(i) {
                by_int_text.entry(v.to_string()).or_insert(i as usize);
            }
        }
        CpoolLookup {
            multinames,
            namespaces,
            by_string,
            by_int,
            by_int_text,
        }
    }
}

/// mnemonic → opcode byte (first definition wins, matching the disassembler).
fn name_map() -> HashMap<&'static str, u8> {
    let mut m = HashMap::new();
    for code in 0u8..=255 {
        if let Some(def) = opcode_def(code) {
            m.entry(def.name).or_insert(code);
        }
    }
    m
}

fn write_u30(out: &mut Vec<u8>, v: u32) {
    write_u32_buf(out, v);
}

fn write_s24(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&(v as i32).to_le_bytes()[..3]);
}
