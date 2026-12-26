//! AVM2 disassembler producing FFDec-style P-code lines.
//!
//! The opcode table mirrors FFDec's `InstructionDefinition` set (including
//! its choice between version-dependent duplicates such as `convert_f` /
//! `convert_m`), and cpool references are rendered the way FFDec renders
//! them: strings as `"..."` (escaped), namespaces as
//! `PackageNamespace("flash.display")`, multinames as
//! `QName(PackageNamespace("flash.display"),"Sprite")`, and so on.
//! Jump targets render as absolute decimal offsets (`ofs123`), and doubles
//! as `D(idx)=value`. Unknown opcodes are an error, never silently skipped.

use crate::error::{AbcError, Result};
use crate::model::{Abc, ConstantPool};

/// One disassembled instruction.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    /// Byte offset of the opcode within the method body code.
    pub offset: usize,
    /// Rendered instruction text (mnemonic plus operands).
    pub text: String,
}

/// Operand encoding and rendering class.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Operand {
    /// U30-encoded raw number (arg count, method index, register, ...).
    U30,
    /// Raw unsigned byte.
    U8,
    /// Raw signed byte (`pushbyte`).
    S8,
    /// U30-encoded signed 16-bit value (`pushshort`).
    S16,
    /// Signed 24-bit number rendered as-is.
    S24,
    /// S24 jump offset relative to the end of the instruction.
    Offset,
    /// Multiname pool index.
    Multiname,
    /// String pool index.
    String,
    /// Namespace pool index.
    Namespace,
    /// Signed integer pool index (rendered as its value).
    Int,
    /// Unsigned integer pool index (rendered as its value).
    UInt,
    /// Double pool index (rendered as `D(idx)=value`).
    Double,
    /// Float pool index (rendered as `F(idx)=value`).
    Float,
    /// Float4 pool index (not parsed; rendered as a raw index).
    Float4,
    /// Decimal pool index (not parsed numerically; rendered raw).
    Decimal,
    /// U30 number rendered as a `NumberContext(...)`.
    NumberContext,
}

/// Static opcode definition.
#[derive(Clone, Copy)]
pub struct OpDef {
    /// Instruction mnemonic (FFDec name).
    pub name: &'static str,
    /// Operand layout.
    pub operands: &'static [Operand],
}



/// Decodes the raw operand values of one instruction whose opcode byte is at
/// `code[pos - 1]` (i.e. `pos` points just past the opcode byte). Returns the
/// values in operand order and the number of bytes consumed. Shared by the
/// disassembler and the decompiler so operand semantics live in one place.
pub fn decode_operand_values(
    code: &[u8],
    mut pos: usize,
    operands: &[Operand],
) -> Result<(Vec<i64>, usize)> {
    let start = pos;
    let mut values: Vec<i64> = Vec::with_capacity(operands.len());
    for kind in operands {
        match fetch_kind(*kind) {
            Fetch::U8 => {
                if pos >= code.len() {
                    return Err(AbcError::Eof { pos });
                }
                values.push(code[pos] as i64);
                pos += 1;
            }
            Fetch::S24 => {
                if pos + 3 > code.len() {
                    return Err(AbcError::Eof { pos });
                }
                let mut r = crate::read::AbcReader::new(&code[pos..]);
                values.push(r.s24()? as i64);
                pos += 3;
            }
            Fetch::U30 => {
                if pos >= code.len() {
                    return Err(AbcError::Eof { pos });
                }
                let mut r = crate::read::AbcReader::new(&code[pos..]);
                values.push(r.u30()? as i64);
                pos += r.pos();
            }
        }
    }
    Ok((values, pos - start))
}

const U: Operand = Operand::U30;
const MN: Operand = Operand::Multiname;
const STR: Operand = Operand::String;
const OFF: Operand = Operand::Offset;

/// Returns the definition for an opcode byte, or `None` when unknown.
#[rustfmt::skip]
pub fn opcode_def(code: u8) -> Option<OpDef> {
    let d = |name: &'static str, operands: &'static [Operand]| Some(OpDef { name, operands });
    match code {
        0x01 => d("bkpt", &[]),
        0x02 => d("nop", &[]),
        0x03 => d("throw", &[]),
        0x04 => d("getsuper", &[MN]),
        0x05 => d("setsuper", &[MN]),
        0x06 => d("dxns", &[STR]),
        0x07 => d("dxnslate", &[]),
        0x08 => d("kill", &[U]),
        0x09 => d("label", &[]),
        0x0A => d("lf32x4", &[]),
        0x0B => d("sf32x4", &[]),
        0x0C => d("ifnlt", &[OFF]),
        0x0D => d("ifnle", &[OFF]),
        0x0E => d("ifngt", &[OFF]),
        0x0F => d("ifnge", &[OFF]),
        0x10 => d("jump", &[OFF]),
        0x11 => d("iftrue", &[OFF]),
        0x12 => d("iffalse", &[OFF]),
        0x13 => d("ifeq", &[OFF]),
        0x14 => d("ifne", &[OFF]),
        0x15 => d("iflt", &[OFF]),
        0x16 => d("ifle", &[OFF]),
        0x17 => d("ifgt", &[OFF]),
        0x18 => d("ifge", &[OFF]),
        0x19 => d("ifstricteq", &[OFF]),
        0x1A => d("ifstrictne", &[OFF]),
        0x1B => d("lookupswitch", &[]), // handled specially
        0x1C => d("pushwith", &[]),
        0x1D => d("popscope", &[]),
        0x1E => d("nextname", &[]),
        0x1F => d("hasnext", &[]),
        0x20 => d("pushnull", &[]),
        0x21 => d("pushundefined", &[]),
        0x22 => d("pushfloat", &[Operand::Float]),
        0x23 => d("nextvalue", &[]),
        0x24 => d("pushbyte", &[Operand::S8]),
        0x25 => d("pushshort", &[Operand::S16]),
        0x26 => d("pushtrue", &[]),
        0x27 => d("pushfalse", &[]),
        0x28 => d("pushnan", &[]),
        0x29 => d("pop", &[]),
        0x2A => d("dup", &[]),
        0x2B => d("swap", &[]),
        0x2C => d("pushstring", &[STR]),
        0x2D => d("pushint", &[Operand::Int]),
        0x2E => d("pushuint", &[Operand::UInt]),
        0x2F => d("pushdouble", &[Operand::Double]),
        0x30 => d("pushscope", &[]),
        0x31 => d("pushnamespace", &[Operand::Namespace]),
        0x32 => d("hasnext2", &[U, U]),
        0x33 => d("pushdecimal", &[Operand::Decimal]),
        0x34 => d("pushdnan", &[]),
        0x35 => d("li8", &[]),
        0x36 => d("li16", &[]),
        0x37 => d("li32", &[]),
        0x38 => d("lf32", &[]),
        0x39 => d("lf64", &[]),
        0x3A => d("si8", &[]),
        0x3B => d("si16", &[]),
        0x3C => d("si32", &[]),
        0x3D => d("sf32", &[]),
        0x3E => d("sf64", &[]),
        0x40 => d("newfunction", &[U]),
        0x41 => d("call", &[U]),
        0x42 => d("construct", &[U]),
        0x43 => d("callmethod", &[U, U]),
        0x44 => d("callstatic", &[U, U]),
        0x45 => d("callsuper", &[MN, U]),
        0x46 => d("callproperty", &[MN, U]),
        0x47 => d("returnvoid", &[]),
        0x48 => d("returnvalue", &[]),
        0x49 => d("constructsuper", &[U]),
        0x4A => d("constructprop", &[MN, U]),
        0x4B => d("callsuperid", &[]),
        0x4C => d("callproplex", &[MN, U]),
        0x4D => d("callinterface", &[U]),
        0x4E => d("callsupervoid", &[MN, U]),
        0x4F => d("callpropvoid", &[MN, U]),
        0x50 => d("sxi1", &[]),
        0x51 => d("sxi8", &[]),
        0x52 => d("sxi16", &[]),
        0x53 => d("applytype", &[U]),
        0x54 => d("pushfloat4", &[Operand::Float4]),
        0x55 => d("newobject", &[U]),
        0x56 => d("newarray", &[U]),
        0x57 => d("newactivation", &[]),
        0x58 => d("newclass", &[U]),
        0x59 => d("getdescendants", &[MN]),
        0x5A => d("newcatch", &[U]),
        0x5B => d("deldescendants", &[MN]),
        0x5D => d("findpropstrict", &[MN]),
        0x5E => d("findproperty", &[MN]),
        0x5F => d("finddef", &[MN]),
        0x60 => d("getlex", &[MN]),
        0x61 => d("setproperty", &[MN]),
        0x62 => d("getlocal", &[U]),
        0x63 => d("setlocal", &[U]),
        0x64 => d("getglobalscope", &[]),
        0x65 => d("getscopeobject", &[U]),
        0x66 => d("getproperty", &[MN]),
        0x67 => d("getouterscope", &[U]),
        0x68 => d("initproperty", &[MN]),
        0x69 => d("setpropertylate", &[]), // FFDec: unknown operands
        0x6A => d("deleteproperty", &[MN]),
        0x6B => d("deletepropertylate", &[]), // FFDec: unknown operands
        0x6C => d("getslot", &[U]),
        0x6D => d("setslot", &[U]),
        0x6E => d("getglobalslot", &[U]),
        0x6F => d("setglobalslot", &[U]),
        0x70 => d("convert_s", &[]),
        0x71 => d("esc_xelem", &[]),
        0x72 => d("esc_xattr", &[]),
        0x73 => d("convert_i", &[]),
        0x74 => d("convert_u", &[]),
        0x75 => d("convert_d", &[]),
        0x76 => d("convert_b", &[]),
        0x77 => d("convert_o", &[]),
        0x78 => d("checkfilter", &[]),
        0x79 => d("convert_f", &[]),
        0x7A => d("unplus", &[]),
        0x7B => d("convert_f4", &[]),
        0x80 => d("coerce", &[MN]),
        0x81 => d("coerce_b", &[]),
        0x82 => d("coerce_a", &[]),
        0x83 => d("coerce_i", &[]),
        0x84 => d("coerce_d", &[]),
        0x85 => d("coerce_s", &[]),
        0x86 => d("astype", &[MN]),
        0x87 => d("astypelate", &[]),
        0x88 => d("coerce_u", &[]),
        0x89 => d("coerce_o", &[]),
        0x8F => d("negate_p", &[Operand::NumberContext]),
        0x90 => d("negate", &[]),
        0x91 => d("increment", &[]),
        0x92 => d("inclocal", &[U]),
        0x93 => d("decrement", &[]),
        0x94 => d("declocal", &[U]),
        0x95 => d("typeof", &[]),
        0x96 => d("not", &[]),
        0x97 => d("bitnot", &[]),
        0x9A => d("concat", &[]),
        0x9B => d("add_d", &[]),
        0x9C => d("increment_p", &[Operand::NumberContext]),
        0x9D => d("inclocal_p", &[Operand::NumberContext, U]),
        0x9E => d("decrement_p", &[Operand::NumberContext]),
        0x9F => d("declocal_p", &[Operand::NumberContext, U]),
        0xA0 => d("add", &[]),
        0xA1 => d("subtract", &[]),
        0xA2 => d("multiply", &[]),
        0xA3 => d("divide", &[]),
        0xA4 => d("modulo", &[]),
        0xA5 => d("lshift", &[]),
        0xA6 => d("rshift", &[]),
        0xA7 => d("urshift", &[]),
        0xA8 => d("bitand", &[]),
        0xA9 => d("bitor", &[]),
        0xAA => d("bitxor", &[]),
        0xAB => d("equals", &[]),
        0xAC => d("strictequals", &[]),
        0xAD => d("lessthan", &[]),
        0xAE => d("lessequals", &[]),
        0xAF => d("greaterthan", &[]),
        0xB0 => d("greaterequals", &[]),
        0xB1 => d("instanceof", &[]),
        0xB2 => d("istype", &[MN]),
        0xB3 => d("istypelate", &[]),
        0xB4 => d("in", &[]),
        0xB5 => d("add_p", &[Operand::NumberContext]),
        0xB6 => d("subtract_p", &[Operand::NumberContext]),
        0xB7 => d("multiply_p", &[Operand::NumberContext]),
        0xB8 => d("divide_p", &[Operand::NumberContext]),
        0xB9 => d("modulo_p", &[Operand::NumberContext]),
        0xC0 => d("increment_i", &[]),
        0xC1 => d("decrement_i", &[]),
        0xC2 => d("inclocal_i", &[U]),
        0xC3 => d("declocal_i", &[U]),
        0xC4 => d("negate_i", &[]),
        0xC5 => d("add_i", &[]),
        0xC6 => d("subtract_i", &[]),
        0xC7 => d("multiply_i", &[]),
        0xD0 => d("getlocal0", &[]),
        0xD1 => d("getlocal1", &[]),
        0xD2 => d("getlocal2", &[]),
        0xD3 => d("getlocal3", &[]),
        0xD4 => d("setlocal0", &[]),
        0xD5 => d("setlocal1", &[]),
        0xD6 => d("setlocal2", &[]),
        0xD7 => d("setlocal3", &[]),
        0xED => d("invalid", &[]),
        0xEE => d("abs_jump", &[]),
        0xEF => d("debug", &[Operand::U8, STR, Operand::U8, U]),
        0xF0 => d("debugline", &[U]),
        0xF1 => d("debugfile", &[STR]),
        0xF2 => d("bkptline", &[U]),
        0xF3 => d("timestamp", &[]),
        0xF5 => d("verifypass", &[]),
        0xF6 => d("alloc", &[]),
        0xF7 => d("mark", &[]),
        0xF8 => d("wb", &[]),
        0xF9 => d("prologue", &[]),
        0xFA => d("sendenter", &[]),
        0xFB => d("doubletoatom", &[]),
        0xFC => d("sweep", &[]),
        0xFD => d("codegenop", &[]),
        0xFE => d("verifyop", &[]),
        0xFF => d("decode", &[]),
        _ => None,
    }
}

/// How the operand value is fetched from the byte stream.
enum Fetch {
    /// Variable-length U30 value.
    U30,
    /// Single byte (value as-is; signedness handled at render time).
    U8,
    /// Signed 24-bit value.
    S24,
}

fn fetch_kind(op: Operand) -> Fetch {
    match op {
        Operand::U8 => Fetch::U8,
        Operand::S8 => Fetch::U8,
        Operand::S24 => Fetch::S24,
        Operand::Offset => Fetch::S24,
        // every other operand is U30-encoded in the file
        _ => Fetch::U30,
    }
}

/// Disassembles one method body's code into P-code lines.
///
/// Unknown opcode bytes abort with [`AbcError::BadData`] naming the offset
/// and opcode; malformed operands abort with Eof/BadData as well.
pub fn disassemble(abc: &Abc, code: &[u8]) -> Result<Vec<Line>> {
    let mut lines = Vec::new();
    let mut pos = 0usize;
    let ambiguous = ambiguous_pool_indices(abc);

    while pos < code.len() {
        let start = pos;
        let op = code[pos];
        pos += 1;

        if op == 0x1B {
            // lookupswitch: s24 default + u30 case_count + (case_count+1) s24
            let mut r = crate::read::AbcReader::new(&code[pos..]);
            let default_off = r.s24()? as i64;
            let case_count = r.u30()?;
            let mut targets = Vec::with_capacity(case_count as usize + 1);
            for _ in 0..=case_count {
                targets.push(r.s24()? as i64);
            }
            pos += r.pos();
            let mut text = String::from("lookupswitch");
            text.push_str(&format!(" ofs{}", start as i64 + default_off));
            text.push_str(" [");
            for (i, t) in targets.iter().enumerate() {
                if i > 0 {
                    text.push_str(", ");
                }
                text.push_str(&format!("ofs{}", start as i64 + t));
            }
            text.push(']');
            lines.push(Line { offset: start, text });
            continue;
        }

        let def = opcode_def(op).ok_or_else(|| {
            AbcError::BadData(format!(
                "unknown opcode 0x{op:02X} at offset {start}"
            ))
        })?;

        let (values, consumed) = decode_operand_values(code, pos, def.operands)?;
        pos += consumed;

        let len = pos - start;
        let mut text = String::from(def.name);
        for (i, kind) in def.operands.iter().enumerate() {
            if i > 0 {
                text.push(',');
            }
            text.push(' ');
            text.push_str(&render_operand(abc, kind, values[i], start, len, &ambiguous));
        }

        lines.push(Line { offset: start, text });
    }

    Ok(lines)
}

/// Pool indices whose *rendered* form collides with another entry's
/// (duplicate strings/multinames are common in real ABC files). Those render
/// with an explicit `@index` suffix so the assembler can round-trip exactly.
fn ambiguous_pool_indices(abc: &Abc) -> std::collections::HashSet<u32> {
    use std::collections::HashMap;
    let mut seen: HashMap<String, u32> = HashMap::new();
    let mut dup: std::collections::HashSet<u32> = std::collections::HashSet::new();
    for i in 1..=abc.pool.strings.len() as u32 {
        let key = format!("\"{}\"", escape_pcode_string(abc.pool.string(i).unwrap_or_default()));
        if seen.contains_key(&key) {
            dup.insert(seen[&key]);
            dup.insert(i);
        } else {
            seen.insert(key, i);
        }
    }
    let mut seen: HashMap<String, u32> = HashMap::new();
    for i in 1..=abc.pool.multinames.len() as u32 {
        let key = multiname_to_string(&abc.pool, i);
        if seen.contains_key(&key) {
            dup.insert(seen[&key]);
            dup.insert(i);
        } else {
            seen.insert(key, i);
        }
    }
    let mut seen: HashMap<String, u32> = HashMap::new();
    for i in 1..=abc.pool.namespaces.len() as u32 {
        let key = namespace_to_string(&abc.pool, i);
        if seen.contains_key(&key) {
            dup.insert(seen[&key]);
            dup.insert(i);
        } else {
            seen.insert(key, i);
        }
    }
    dup
}

fn render_operand(
    abc: &Abc,
    kind: &Operand,
    value: i64,
    ins_offset: usize,
    ins_len: usize,
    ambiguous: &std::collections::HashSet<u32>,
) -> String {
    let pool = &abc.pool;
    let idx = value as u32;
    match kind {
        Operand::U30 => value.to_string(),
        Operand::U8 => value.to_string(),
        Operand::S8 => (value as i8).to_string(),
        Operand::S16 => (value as i16).to_string(),
        Operand::S24 => value.to_string(),
        Operand::Offset => format!("ofs{}", ins_offset as i64 + value + ins_len as i64),
        Operand::Multiname => {
            let rendered = multiname_to_string(pool, idx);
            if ambiguous.contains(&idx) {
                format!("{rendered} @{idx}")
            } else {
                rendered
            }
        }
        Operand::String => match pool.string(idx) {
            Some(s) => {
                let esc = format!("\"{}\"", escape_pcode_string(s));
                if ambiguous.contains(&idx) {
                    format!("{esc} @{idx}")
                } else {
                    esc
                }
            }
            None => "null".to_string(),
        },
        Operand::Namespace => {
            let rendered = namespace_to_string(pool, idx);
            if ambiguous.contains(&idx) {
                format!("{rendered} @{idx}")
            } else {
                rendered
            }
        }
        Operand::Int => match pool.int(idx) {
            Some(v) => v.to_string(),
            None => "null".to_string(),
        },
        Operand::UInt => match pool.uint(idx) {
            Some(v) => v.to_string(),
            None => "null".to_string(),
        },
        Operand::Double => match pool.double(idx) {
            Some(v) => format!("D({idx})={}", format_number(v)),
            None => format!("D({idx})=null"),
        },
        Operand::Float => match pool.float(idx) {
            Some(v) => format!("F({idx})={}", format_number(v as f64)),
            None => format!("F({idx})=null"),
        },
        Operand::Float4 => idx.to_string(),
        Operand::Decimal => idx.to_string(),
        Operand::NumberContext => render_number_context(value as u32),
    }
}

/// Renders a `NumberContext` operand the way FFDec does.
fn render_number_context(param: u32) -> String {
    const USAGE_NAMES: [&str; 5] = ["Number", "decimal", "double", "int", "uint"];
    const ROUNDING_NAMES: [&str; 7] = [
        "CEILING", "UP", "HALF_UP", "HALF_EVEN", "HALF_DOWN", "DOWN", "FLOOR",
    ];
    let usage = (param & 7) as usize;
    let rounding = ((param >> 3) & 7) as usize;
    let mut precision = param >> 6;
    if (usage == 0 || usage == 1) && precision == 0 {
        precision = 34;
    }
    let mut s = format!("NumberContext({})", USAGE_NAMES[usage]);
    if usage == 0 || usage == 1 {
        s.push(',');
        s.push_str(ROUNDING_NAMES[rounding]);
        if precision < 34 {
            s.push(',');
            s.push_str(&precision.to_string());
        }
    }
    s.push(')');
    s
}

/// Formats a number the way ECMAScript `ToString(Number)` does.
pub fn format_number(v: f64) -> String {
    if v.is_nan() {
        return "NaN".to_string();
    }
    if v == f64::INFINITY {
        return "Infinity".to_string();
    }
    if v == f64::NEG_INFINITY {
        return "-Infinity".to_string();
    }
    if v == v.trunc() && v.abs() < 2_147_483_648.0 {
        return format!("{}", v as i64);
    }
    format!("{v}")
}

impl ConstantPool {
    /// Cpool string at 1-based `index` (0 is the implicit empty string).
    pub fn string(&self, index: u32) -> Option<&str> {
        if index == 0 {
            return Some("");
        }
        self.strings.get(index as usize - 1).map(|s| s.as_str())
    }

    /// Cpool signed integer at 1-based `index` (0 is the implicit zero).
    pub fn int(&self, index: u32) -> Option<i32> {
        if index == 0 {
            return Some(0);
        }
        self.ints.get(index as usize - 1).copied()
    }

    /// Cpool unsigned integer at 1-based `index` (0 is the implicit zero).
    pub fn uint(&self, index: u32) -> Option<u32> {
        if index == 0 {
            return Some(0);
        }
        self.uints.get(index as usize - 1).copied()
    }

    /// Cpool double at 1-based `index` (0 is the implicit NaN).
    pub fn double(&self, index: u32) -> Option<f64> {
        if index == 0 {
            return Some(f64::NAN);
        }
        self.doubles.get(index as usize - 1).copied()
    }

    /// Cpool float at 1-based `index` (0 is the implicit NaN).
    pub fn float(&self, index: u32) -> Option<f32> {
        if index == 0 {
            return Some(f32::NAN);
        }
        self.floats.get(index as usize - 1).copied()
    }

    /// Cpool namespace at 1-based `index`.
    pub fn namespace(&self, index: u32) -> Option<&crate::model::Namespace> {
        self.namespaces.get(index.checked_sub(1)? as usize)
    }

    /// Cpool namespace set at 1-based `index`.
    pub fn ns_set(&self, index: u32) -> Option<&crate::model::NsSet> {
        self.ns_sets.get(index.checked_sub(1)? as usize)
    }

    /// Cpool multiname at 1-based `index`.
    pub fn multiname(&self, index: u32) -> Option<&crate::model::Multiname> {
        self.multinames.get(index.checked_sub(1)? as usize)
    }
}

/// FFDec kind names for multiname kinds, in `multinameKinds` order.
fn multiname_kind_str(kind: u8) -> &'static str {
    match kind {
        crate::model::mn_kind::QNAME => "QName",
        crate::model::mn_kind::QNAMEA => "QNameA",
        crate::model::mn_kind::MULTINAME => "Multiname",
        crate::model::mn_kind::MULTINAMEA => "MultinameA",
        crate::model::mn_kind::RTQNAME => "RTQName",
        crate::model::mn_kind::RTQNAMEA => "RTQNameA",
        crate::model::mn_kind::MULTINAMEL => "MultinameL",
        crate::model::mn_kind::RTQNAMEL => "RTQNameL",
        crate::model::mn_kind::RTQNAMELA => "RTQNameLA",
        crate::model::mn_kind::MULTINAMELA => "MultinameLA",
        crate::model::mn_kind::TYPENAME => "TypeName",
        _ => "?",
    }
}

/// FFDec kind names for namespace kinds, in `nameSpaceKinds` order.
fn namespace_kind_str(kind: u8) -> &'static str {
    match kind {
        crate::model::ns_kind::NAMESPACE => "Namespace",
        crate::model::ns_kind::PRIVATE => "PrivateNamespace",
        crate::model::ns_kind::PACKAGE => "PackageNamespace",
        crate::model::ns_kind::PACKAGE_INTERNAL => "PackageInternalNs",
        crate::model::ns_kind::PROTECTED => "ProtectedNamespace",
        crate::model::ns_kind::EXPLICIT => "ExplicitNamespace",
        crate::model::ns_kind::STATIC_PROTECTED => "StaticProtectedNs",
        _ => "?",
    }
}

/// Renders a namespace reference: `PackageNamespace("flash.display")`.
/// Duplicate namespaces of the same kind/name get a `,"n"` suffix like
/// FFDec, and trailing API-version marks render as `\uXXXX`.
pub fn namespace_to_string(pool: &ConstantPool, index: u32) -> String {
    if index == 0 {
        return "null".to_string();
    }
    let Some(ns) = pool.namespace(index) else {
        return format!("Unknown({index})");
    };

    let mut name: Option<String> = if ns.name == 0 {
        None
    } else {
        pool.string(ns.name).map(|s| s.to_string())
    };

    let mut version_add = String::new();
    if let Some(n) = &mut name {
        if let Some(last) = n.chars().last() {
            // API version marks occupy U+E000..U+F8FF
            if ('\u{E000}'..='\u{F8FF}').contains(&last) {
                version_add = format!("\\u{:04x}", last as u32);
                n.pop();
            }
        }
    }

    // count earlier duplicates with the same kind/name
    let mut sub: i32 = -1;
    for (i, other) in pool.namespaces.iter().enumerate() {
        if other.kind == ns.kind && other.name == ns.name {
            sub += 1;
        }
        if i as u32 + 1 == index {
            break;
        }
    }

    let mut out = String::from(namespace_kind_str(ns.kind));
    out.push('(');
    match name {
        None => out.push_str("null"),
        Some(n) => {
            out.push('"');
            out.push_str(&escape_pcode_string(&n));
            out.push_str(&version_add);
            out.push('"');
        }
    }
    if sub > 0 {
        out.push_str(&format!(",\"{sub}\""));
    }
    out.push(')');
    out
}

/// Renders a namespace set reference: `[ns1,ns2,...]`.
pub fn ns_set_to_string(pool: &ConstantPool, index: u32) -> String {
    if index == 0 {
        return "null".to_string();
    }
    let Some(set) = pool.ns_set(index) else {
        return format!("Unknown({index})");
    };
    let mut out = String::from("[");
    for (i, ns) in set.ns.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&namespace_to_string(pool, *ns));
    }
    out.push(']');
    out
}

/// Renders a multiname reference the way FFDec's `Multiname.toString` does.
pub fn multiname_to_string(pool: &ConstantPool, index: u32) -> String {
    if index == 0 {
        return "null".to_string();
    }
    let Some(mn) = pool.multiname(index) else {
        return format!("Unknown({index})");
    };
    use crate::model::mn_kind as K;
    let kind = multiname_kind_str(mn.kind);
    match mn.kind {
        K::QNAME | K::QNAMEA => format!(
            "{}({},{}{})",
            kind,
            namespace_to_string(pool, mn.ns),
            if mn.name == 0 {
                "null".to_string()
            } else {
                format!("\"{}\"", escape_pcode_string(pool.string(mn.name).unwrap_or("")))
            },
            ""
        ),
        K::RTQNAME | K::RTQNAMEA => format!(
            "{}({}{}\")",
            kind,
            if mn.name == 0 {
                "null".to_string()
            } else {
                format!("\"{}", escape_pcode_string(pool.string(mn.name).unwrap_or("")))
            },
            ""
        ),
        K::RTQNAMEL | K::RTQNAMELA => format!("{kind}()"),
        K::MULTINAME | K::MULTINAMEA => format!(
            "{}({},{})",
            kind,
            if mn.name == 0 {
                "null".to_string()
            } else {
                format!("\"{}\"", escape_pcode_string(pool.string(mn.name).unwrap_or("")))
            },
            ns_set_to_string(pool, mn.ns_set)
        ),
        K::MULTINAMEL | K::MULTINAMELA => {
            format!("{kind}({})", ns_set_to_string(pool, mn.ns_set))
        }
        K::TYPENAME => {
            let mut out = format!("{kind}({}", multiname_to_string(pool, mn.qname));
            out.push('<');
            for (i, p) in mn.params.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&multiname_to_string(pool, *p));
            }
            out.push('>');
            out.push(')');
            out
        }
        _ => format!("{kind}()"),
    }
}

/// Escapes a string for P-code output like FFDec's `escapePCodeString`
/// (control characters become `\xHH`; runs of more than 20 identical
/// characters collapse to `\{count}`).
pub fn escape_pcode_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\'' => out.push_str("\\'"),
            c if (c as u32) < 32 => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => {
                let mut run = 1usize;
                while i + run < chars.len() && chars[i + run] == c {
                    run += 1;
                }
                if run > 20 {
                    out.push_str(&format!("\\{{{run}}}"));
                    i += run - 1;
                } else {
                    out.push(c);
                }
            }
        }
        i += 1;
    }
    out
}

#[test]
fn zero_pool_indices_have_no_explicit_namespace_or_multiname() {
    let abc = crate::Abc::default();
    assert!(abc.pool.namespace(0).is_none());
    assert!(abc.pool.ns_set(0).is_none());
    assert!(abc.pool.multiname(0).is_none());
}
