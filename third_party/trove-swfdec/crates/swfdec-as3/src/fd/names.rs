//! Port of FFDec 26.5.0's name layer: `graph.DottedChain`, `abc.types.Multiname`
//! (`getName`, `getNameWithNamespace`, `getNameAndCustomNamespace`,
//! `getNameWithCustomNamespace`), `Namespace` / `NamespaceSet` helpers and
//! `IdentifiersDeobfuscation` (`isReservedWord`, `isValidName`,
//! `printIdentifier`, `escapeOIdentifier`).
//!
//! Configuration defaults are baked in: no identifier deobfuscation, no
//! parameter names from debug info (`paramNamesEnable=false`).

use std::collections::{HashMap, HashSet};

use swfdec_abc::model::{mn_kind, ns_kind, Abc, Multiname};

/// Java's `String.split("\\.")`: splits on `.` and drops trailing empty parts.
pub fn java_split_dot(s: &str) -> Vec<&str> {
    let mut v: Vec<&str> = s.split('.').collect();
    while v.last() == Some(&"") {
        v.pop();
    }
    v
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct PathPart {
    pub name: String,
    pub attribute: bool,
    pub namespace_suffix: String,
}

/// A dotted name chain (`com.example.Class`). Equality and ordering follow the
/// Java class: equality by parts, `compareTo` by raw string.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct DottedChain {
    pub parts: Vec<PathPart>,
}

/// `.*#[0-9]+$`
fn has_ns_suffix(part: &str) -> bool {
    match part.rfind('#') {
        Some(p) => !part[p + 1..].is_empty() && part[p + 1..].bytes().all(|b| b.is_ascii_digit()),
        None => false,
    }
}

impl DottedChain {
    pub const fn from_parts(parts: Vec<PathPart>) -> DottedChain {
        DottedChain { parts }
    }

    pub fn new(names: &[&str]) -> DottedChain {
        DottedChain { parts: names.iter().map(|n| PathPart { name: (*n).to_string(), attribute: false, namespace_suffix: String::new() }).collect() }
    }

    pub fn one(name: &str) -> DottedChain {
        DottedChain::new(&[name])
    }

    /// `DottedChain.TOPLEVEL` / `EMPTY`: no parts.
    pub fn empty() -> DottedChain {
        DottedChain::default()
    }

    pub fn unbounded() -> DottedChain {
        DottedChain::one("*")
    }

    pub fn parse_no_suffix(name: &str) -> DottedChain {
        if name.is_empty() {
            return DottedChain::empty();
        }
        DottedChain { parts: java_split_dot(name).iter().map(|p| PathPart { name: (*p).to_string(), attribute: false, namespace_suffix: String::new() }).collect() }
    }

    pub fn parse_with_suffix(name: &str) -> DottedChain {
        if name.is_empty() {
            return DottedChain::empty();
        }
        DottedChain {
            parts: java_split_dot(name)
                .into_iter()
                .map(|part| {
                    if has_ns_suffix(part) {
                        let p = part.rfind('#').unwrap();
                        PathPart { name: part[..p].to_string(), attribute: false, namespace_suffix: part[p..].to_string() }
                    } else {
                        PathPart { name: part.to_string(), attribute: false, namespace_suffix: String::new() }
                    }
                })
                .collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    pub fn len(&self) -> usize {
        self.parts.len()
    }

    pub fn get(&self, index: usize) -> &str {
        &self.parts[index].name
    }

    pub fn is_attribute(&self, index: usize) -> bool {
        self.parts[index].attribute
    }

    pub fn sub_chain(&self, count: usize) -> DottedChain {
        DottedChain { parts: self.parts[..count].to_vec() }
    }

    pub fn last(&self) -> &str {
        self.parts.last().map_or("", |p| p.name.as_str())
    }

    pub fn is_last_attribute(&self) -> bool {
        self.parts.last().is_some_and(|p| p.attribute)
    }

    pub fn without_last(&self) -> DottedChain {
        if self.parts.len() < 2 {
            return DottedChain::empty();
        }
        self.sub_chain(self.parts.len() - 1)
    }

    pub fn last_ns_suffix(&self) -> &str {
        self.parts.last().map_or("", |p| p.namespace_suffix.as_str())
    }

    pub fn add_with_suffix(&self, name: &str) -> DottedChain {
        if has_ns_suffix(name) {
            let p = name.rfind('#').unwrap();
            self.add(&name[..p], &name[p..])
        } else {
            self.add(name, "")
        }
    }

    pub fn add(&self, name: &str, namespace_suffix: &str) -> DottedChain {
        let mut parts = self.parts.clone();
        parts.push(PathPart { name: name.to_string(), attribute: false, namespace_suffix: namespace_suffix.to_string() });
        DottedChain { parts }
    }

    fn to_string_inner(&self, raw: bool, with_suffix: bool) -> String {
        if self.parts.is_empty() {
            return String::new();
        }
        let mut ret = String::new();
        for (i, p) in self.parts.iter().enumerate() {
            if i > 0 {
                ret.push('.');
            }
            if p.attribute {
                ret.push('@');
            }
            let last_star = i == self.parts.len() - 1 && p.name == "*";
            if raw || last_star {
                ret.push_str(&p.name);
            } else {
                ret.push_str(&print_identifier(true, &p.name));
            }
            if with_suffix {
                ret.push_str(&p.namespace_suffix);
            }
        }
        ret
    }

    /// `toPrintableString(used, swf, as3=true)`.
    pub fn to_printable(&self) -> String {
        self.to_string_inner(false, true)
    }

    /// `toRawString()`.
    pub fn to_raw(&self) -> String {
        self.to_string_inner(true, true)
    }

    pub fn to_list(&self) -> Vec<String> {
        self.parts.iter().map(|p| p.name.clone()).collect()
    }
}

impl PartialOrd for DottedChain {
    fn partial_cmp(&self, other: &DottedChain) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for DottedChain {
    fn cmp(&self, other: &DottedChain) -> std::cmp::Ordering {
        self.to_raw().cmp(&other.to_raw())
    }
}

pub mod dotted {
    use super::DottedChain;
    pub fn boolean() -> DottedChain {
        DottedChain::one("Boolean")
    }
    pub fn string() -> DottedChain {
        DottedChain::one("String")
    }
    pub fn number() -> DottedChain {
        DottedChain::one("Number")
    }
    pub fn int() -> DottedChain {
        DottedChain::one("int")
    }
    pub fn uint() -> DottedChain {
        DottedChain::one("uint")
    }
    pub fn undefined() -> DottedChain {
        DottedChain::one("Undefined")
    }
    pub fn array() -> DottedChain {
        DottedChain::one("Array")
    }
    pub fn object() -> DottedChain {
        DottedChain::one("Object")
    }
    pub fn null() -> DottedChain {
        DottedChain::one("null")
    }
    pub fn function() -> DottedChain {
        DottedChain::one("Function")
    }
    pub fn void() -> DottedChain {
        DottedChain::one("void")
    }
    pub fn namespace() -> DottedChain {
        DottedChain::one("Namespace")
    }
    pub fn all() -> DottedChain {
        DottedChain::one("*")
    }
}

// ---------------------------------------------------------------------------
// IdentifiersDeobfuscation
// ---------------------------------------------------------------------------

const RESERVED_WORDS_AS3: &[&str] = &[
    "as", "break", "case", "catch", "class", "const", "continue", "default", "delete", "do", "else", "extends", "false", "finally", "for", "function", "if",
    "implements", "import", "in", "instanceof", "interface", "internal", "is", "new", "null", "package", "private", "protected", "public", "return", "super",
    "switch", "this", "throw", "true", "try", "typeof", "use", "var", "void", "while", "with",
];

const RESERVED_WORDS_AS3_2: &[&str] = &[
    "as", "break", "case", "catch", "class", "const", "continue", "default", "delete", "do", "each", "else", "extends", "false", "finally", "for", "function", "get",
    "if", "implements", "import", "in", "instanceof", "interface", "internal", "is", "native", "new", "null", "override", "package", "private", "protected",
    "public", "return", "set", "super", "switch", "this", "throw", "true", "try", "typeof", "use", "var", "while", "with", "dynamic", "final", "static",
];

/// `IdentifiersDeobfuscation.isReservedWord2`.
pub fn is_reserved_word2(s: &str) -> bool {
    let t = s.trim();
    RESERVED_WORDS_AS3_2.iter().any(|rw| *rw == t)
}

/// `Configuration.limitSameChars` default.
const LIMIT_SAME_CHARS: usize = 20;

pub fn is_reserved_word(s: &str, as3: bool) -> bool {
    if !as3 {
        // AS1/2 reserved words are a subset concern of the AVM1 side; AS3
        // identifiers are what this port renders.
        return false;
    }
    let t = s.trim();
    RESERVED_WORDS_AS3.iter().any(|rw| *rw == t)
}

/// Letter categories `Lu Ll Lt Lm Lo` of `\p{L}` minus the letter-number (`Nl`)
/// block starts; std exposes `is_alphabetic` (L* + Nl + Other_Alphabetic), so
/// the well-known `Nl` ranges are subtracted explicitly.
fn is_letter_not_nl(c: char) -> bool {
    if !c.is_alphabetic() {
        return false;
    }
    let u = c as u32;
    !(matches!(u, 0x16EE..=0x16F0 | 0x2160..=0x2182 | 0x2185..=0x2188 | 0x3007 | 0x3021..=0x3029 | 0x3038..=0x303A | 0xA960..=0xA97C | 0x12400..=0x1246E | 0x10140..=0x10174 | 0x10175..=0x10178 | 0x1D360..=0x1D377 | 0x1F100..=0x1F10C) || (0x1E944..=0x1E94A).contains(&u))
}

fn is_nl(c: char) -> bool {
    let u = c as u32;
    matches!(u, 0x16EE..=0x16F0 | 0x2160..=0x2182 | 0x2185..=0x2188 | 0x3007 | 0x3021..=0x3029 | 0x3038..=0x303A | 0xA960..=0xA97C | 0x12400..=0x1246E | 0x10140..=0x10174 | 0x1D360..=0x1D377 | 0x1F100..=0x1F10C) || (0x1E944..=0x1E94A).contains(&u)
}

/// Combining marks `Mn`/`Mc` (no std API): the combining diacritical and
/// common script-specific mark blocks.
fn is_combining_mark(c: char) -> bool {
    let u = c as u32;
    matches!(u,
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x05BF | 0x05C1..=0x05C2 | 0x05C4..=0x05C5 | 0x05C7
        | 0x0610..=0x061A | 0x064B..=0x065F | 0x0670 | 0x06D6..=0x06DC | 0x06DF..=0x06E4 | 0x06E7..=0x06E8 | 0x06EA..=0x06ED
        | 0x0711 | 0x0730..=0x074A | 0x07A6..=0x07B0 | 0x07EB..=0x07F3 | 0x0816..=0x0819 | 0x081B..=0x0823 | 0x0825..=0x0827
        | 0x0829..=0x082D | 0x0859..=0x085B | 0x08D3..=0x08E1 | 0x08E3..=0x0903 | 0x093A..=0x093C | 0x093E..=0x094F
        | 0x0951..=0x0957 | 0x0962..=0x0963 | 0x0981..=0x0983 | 0x09BC..=0x09BC | 0x09BE..=0x09C4 | 0x09C7..=0x09C8
        | 0x09CB..=0x09CD | 0x09D7 | 0x09E2..=0x09E3 | 0x0A01..=0x0A03 | 0x0A3C | 0x0A3E..=0x0A42 | 0x0A47..=0x0A48 | 0x0A4B..=0x0A4D
        | 0x0A51 | 0x0A70..=0x0A71 | 0x0A75 | 0x0A81..=0x0A83 | 0x0ABC | 0x0ABE..=0x0AC5 | 0x0AC7..=0x0AC9 | 0x0ACB..=0x0ACD
        | 0x0AE2..=0x0AE3 | 0x0B01..=0x0B03 | 0x0B3C | 0x0B3E..=0x0B44 | 0x0B47..=0x0B48 | 0x0B4B..=0x0B4D | 0x0B56 | 0x0B57
        | 0x0B62..=0x0B63 | 0x0B82 | 0x0BBE..=0x0BC2 | 0x0BC6..=0x0BC8 | 0x0BCA..=0x0BCD | 0x0BD7 | 0x0C00..=0x0C04
        | 0x0C3E..=0x0C44 | 0x0C46..=0x0C48 | 0x0C4A..=0x0C4D | 0x0C55..=0x0C56 | 0x0C62..=0x0C63 | 0x0C81..=0x0C83
        | 0x0CBC | 0x0CBE..=0x0CC4 | 0x0CC6..=0x0CC8 | 0x0CCA..=0x0CCD | 0x0CD5..=0x0CD6 | 0x0CE2..=0x0CE3
        | 0x0D00..=0x0D03 | 0x0D3B..=0x0D3C | 0x0D3E..=0x0D44 | 0x0D46..=0x0D48 | 0x0D4A..=0x0D4D | 0x0D57 | 0x0D62..=0x0D63
        | 0x0D81..=0x0D83 | 0x0DCA | 0x0DCF..=0x0DD4 | 0x0DD6 | 0x0DD8..=0x0DDF | 0x0DF2..=0x0DF3 | 0x0E31 | 0x0E34..=0x0E3A
        | 0x0E47..=0x0E4E | 0x0EB1 | 0x0EB4..=0x0EBC | 0x0EC8..=0x0ECD | 0x0F18..=0x0F19 | 0x0F35 | 0x0F37 | 0x0F39
        | 0x0F3E..=0x0F3F | 0x0F71..=0x0F84 | 0x0F86..=0x0F87 | 0x0F8D..=0x0F97 | 0x0F99..=0x0FBC | 0x0FC6
        | 0x102B..=0x102C | 0x1031 | 0x1038 | 0x103B..=0x103C | 0x103F | 0x1056..=0x1057 | 0x1062..=0x1064 | 0x1067..=0x106D
        | 0x1083..=0x1084 | 0x1087..=0x108C | 0x108F | 0x109A..=0x109C | 0x1712..=0x1714 | 0x1732..=0x1734
        | 0x1752..=0x1753 | 0x1772..=0x1773 | 0x17B4..=0x17B5 | 0x17B7..=0x17BD | 0x17C6 | 0x17C9..=0x17D3 | 0x17DD
        | 0x180B..=0x180E | 0x1885..=0x1886 | 0x18A9 | 0x1920..=0x1922 | 0x1927..=0x1928 | 0x1932 | 0x1939..=0x193B
        | 0x1A17..=0x1A18 | 0x1A1B | 0x1A56 | 0x1A58..=0x1A5E | 0x1A60 | 0x1A62 | 0x1A65..=0x1A6C | 0x1A73..=0x1A7C | 0x1A7F
        | 0x1AB0..=0x1AFF | 0x1B00..=0x1B03 | 0x1B34 | 0x1B36..=0x1B3A | 0x1B3C | 0x1B42 | 0x1B6B..=0x1B73 | 0x1B80..=0x1B81
        | 0x1BA2..=0x1BA5 | 0x1BA8..=0x1BA9 | 0x1BAB..=0x1BAD | 0x1BE6 | 0x1BE8..=0x1BE9 | 0x1BED | 0x1BEF..=0x1BF1
        | 0x1C2C..=0x1C33 | 0x1C36..=0x1C37 | 0x1CD0..=0x1CD2 | 0x1CD4..=0x1CE0 | 0x1CE2..=0x1CE8 | 0x1CED | 0x1CF4
        | 0x1CF8..=0x1CF9 | 0x1DC0..=0x1DFF | 0x20D0..=0x20F0 | 0x2CEF..=0x2CF1 | 0x2D7F | 0x2DE0..=0x2DFF | 0x302A..=0x302D
        | 0x3099..=0x309A | 0xA66F..=0xA672 | 0xA674..=0xA67D | 0xA69E..=0xA69F | 0xA6F0..=0xA6F1 | 0xA802 | 0xA806
        | 0xA80B | 0xA825..=0xA826 | 0xA8C4..=0xA8C5 | 0xA8E0..=0xA8F1 | 0xA8FF | 0xA926..=0xA92D | 0xA947..=0xA951
        | 0xA980..=0xA982 | 0xA9B3 | 0xA9B6..=0xA9B9 | 0xA9BC..=0xA9BD | 0xA9E5 | 0xAA29..=0xAA2E | 0xAA31..=0xAA32
        | 0xAA35..=0xAA36 | 0xAA43 | 0xAA4C | 0xAA7C | 0xAAB0 | 0xAAB2..=0xAAB4 | 0xAAB7..=0xAAB8 | 0xAABE..=0xAABF
        | 0xAAC1 | 0xAAEC..=0xAAED | 0xAAF6 | 0xABE5 | 0xABE8 | 0xABED | 0xFB1E | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F)
        || (0x1D165..=0x1D169).contains(&u)
        || (0x1D16D..=0x1D172).contains(&u)
        || (0x1D17B..=0x1D182).contains(&u)
        || (0x1D185..=0x1D18B).contains(&u)
        || (0x1D1AA..=0x1D1AD).contains(&u)
        || (0x1D242..=0x1D244).contains(&u)
        || (0xE0100..=0xE01EF).contains(&u)
}

fn is_pc(c: char) -> bool {
    matches!(c as u32, 0x005F | 0x203F..=0x2040 | 0x2054 | 0xFE33..=0xFE34 | 0xFE4D..=0xFE4F | 0xFF3F)
}

/// First-character class `\p{Lu}\p{Ll}\p{Lt}\p{Lm}\p{Lo}_$`.
fn valid_first_char(c: char) -> bool {
    c == '_' || c == '$' || is_letter_not_nl(c)
}

/// Next-character class: first + `\p{Nl}\p{Mn}\p{Mc}\p{Nd}\p{Pc}`.
fn valid_next_char(c: char) -> bool {
    valid_first_char(c) || is_nl(c) || is_combining_mark(c) || c.is_ascii_digit() || (c.to_digit(10).is_some() && !c.is_ascii()) || is_pc(c)
}

/// `IdentifiersDeobfuscation.isValidName(as3, s)`.
pub fn is_valid_name(as3: bool, s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    if is_reserved_word(s, as3) {
        return false;
    }
    // simple fast test
    let simple = s.as_bytes()[0].is_ascii_alphabetic() || s.as_bytes()[0] == b'_' || s.as_bytes()[0] == b'$';
    if simple && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$') {
        return true;
    }
    // unicode test
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if valid_first_char(c) => {}
        _ => return false,
    }
    chars.all(valid_next_char)
}

/// One `.`-free segment of `isValidNameWithDot`: `[first][next]*`.
fn valid_name_segment(seg: &str) -> bool {
    let mut chars = seg.chars();
    match chars.next() {
        Some(c) if valid_first_char(c) => {}
        _ => return false,
    }
    chars.all(valid_next_char)
}

fn valid_name_segment_ascii_fast(seg: &str) -> bool {
    let b = seg.as_bytes();
    b.first().is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_' || *c == b'$') && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'$')
}

/// `IdentifiersDeobfuscation.isValidNameWithDot(as3, s)`:
/// `^[A-Za-z_$][A-Za-z0-9_$]*(\.[A-Za-z_$][A-Za-z0-9_$]*)*$`, then the
/// unicode variant of the same shape.
pub fn is_valid_name_with_dot(as3: bool, s: &str) -> bool {
    if is_reserved_word(s, as3) {
        return false;
    }
    let segs: Vec<&str> = s.split('.').collect();
    if segs.iter().all(|p| valid_name_segment_ascii_fast(p)) {
        return true;
    }
    segs.iter().all(|p| valid_name_segment(p))
}

/// `suggestEmbedDollarHyphenReplacement`: `^([A-Za-z_][A-Za-z0-9_]*)\$[0-9a-fA-F]+-[0-9]+(ByteArray)?$`.
fn suggest_embed_dollar_hyphen_replacement(s: &str) -> Option<String> {
    let d = s.find('$')?;
    let stem = &s[..d];
    let simple = |p: &str| !p.is_empty() && (p.as_bytes()[0].is_ascii_alphabetic() || p.as_bytes()[0] == b'_') && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if !simple(stem) {
        return None;
    }
    let rest = &s[d + 1..];
    let (hex, tail) = match rest.find('-') {
        Some(h) => (&rest[..h], &rest[h + 1..]),
        None => return None,
    };
    if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let (num, byte_array) = match tail.strip_suffix("ByteArray") {
        Some(n) => (n, true),
        None => (tail, false),
    };
    if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(if byte_array { format!("{stem}_ByteArray") } else { stem.to_string() })
}

/// `IdentifiersDeobfuscation.escapeOIdentifier(String, GraphTextWriter)`.
pub fn escape_o_identifier(s: &str) -> String {
    let cs: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\u{c}' => out.push_str("\\f"),
            '\\' => out.push_str("\\\\"),
            '\u{a7}' => out.push_str("\\\u{a7}"),
            _ if (c as u32) < 32 => out.push_str(&format!("\\x{:02x}", c as u32)),
            _ => {
                let mut num = 1;
                while i + num < cs.len() && cs[i + num] == c {
                    num += 1;
                }
                if num > LIMIT_SAME_CHARS {
                    out.push_str(&format!("\\{{{num}}}"));
                    i += num - 1;
                }
                out.push(c);
            }
        }
        i += 1;
    }
    out
}

/// `IdentifiersDeobfuscation.printIdentifier(swf, used, as3, s)` with
/// `autoDeobfuscateIdentifiers=false` and an empty obfuscation map.
pub fn print_identifier(as3: bool, s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    if s.starts_with('\u{a7}') && s.ends_with('\u{a7}') {
        // Assuming already printed
        return s.to_string();
    }
    if is_valid_name(as3, s) {
        return s.to_string();
    }
    // ASC/Flex embed stem$md5-int: illegal hyphen, not obfuscation — always use stem
    if as3 && suggest_embed_dollar_hyphen_replacement(s).is_some() {
        return assign_deobfuscated_identifier(s);
    }
    format!("\u{a7}{}\u{a7}", escape_o_identifier(s))
}

/// `assignDeobfuscatedIdentifier(s, map, prefix)` with an empty map.
fn assign_deobfuscated_identifier(s: &str) -> String {
    if let Some(suggested) = suggest_embed_dollar_hyphen_replacement(s) {
        if is_valid_name(true, &suggested) && !is_reserved_word(&suggested, true) && !is_reserved_word2(&suggested) {
            return suggested;
        }
        let mut n = 2;
        while n < 1000 {
            let candidate = format!("{suggested}_{n}");
            if is_valid_name(true, &candidate) {
                return candidate;
            }
            n += 1;
        }
    }
    "_SafeStr_0".to_string()
}

// ---------------------------------------------------------------------------
// Multiname / Namespace / NamespaceSet
// ---------------------------------------------------------------------------

pub const MIN_API_MARK: u32 = 0xE000;
pub const MAX_API_MARK: u32 = 0xF8FF;

pub const NS_KINDS: [(u8, &str, &str); 7] = [
    (ns_kind::NAMESPACE, "Namespace", ""),
    (ns_kind::PRIVATE, "PrivateNamespace", "private"),
    (ns_kind::PACKAGE, "PackageNamespace", "public"),
    (ns_kind::PACKAGE_INTERNAL, "PackageInternalNs", "internal"),
    (ns_kind::PROTECTED, "ProtectedNamespace", "protected"),
    (ns_kind::EXPLICIT, "ExplicitNamespace", "explicit"),
    (ns_kind::STATIC_PROTECTED, "StaticProtectedNs", "protected"),
];

/// `Namespace.kindToPrefix`.
pub fn ns_kind_to_prefix(kind: u8) -> Option<&'static str> {
    NS_KINDS.iter().find(|k| k.0 == kind).map(|k| k.2)
}

/// `Namespace.kindToStr`.
pub fn ns_kind_to_str(kind: u8) -> Option<&'static str> {
    NS_KINDS.iter().find(|k| k.0 == kind).map(|k| k.1)
}

/// Strip a trailing API-version mark (U+E000..U+F8FF) from a namespace name.
fn strip_api_mark(name: &str) -> &str {
    match name.chars().last() {
        Some(c) if (MIN_API_MARK..=MAX_API_MARK).contains(&(c as u32)) => &name[..name.len() - c.len_utf8()],
        _ => name,
    }
}

/// Resolves multiname/namespace names against a constant pool, mirroring
/// `AVM2ConstantPool` lookups plus the per-decompile state FFDec keeps on
/// `ABC` (`nsValueToName`) and on `Multiname` objects (`displayNamespace`,
/// `cyclic`).
pub struct Names<'a> {
    pub abc: &'a Abc,
    /// `AbcIndexing.nsValueToName`: namespace URI → declaring trait name.
    pub ns_value_to_name: HashMap<String, DottedChain>,
    /// Names whose namespace suffix is shown (`Multiname.setDisplayNamespace`).
    pub display_ns: HashSet<u32>,
    /// `Multiname.cyclic` flags.
    pub cyclic: HashSet<u32>,
    /// Fully qualified names in scope (`fullyQualifiedNames`).
    pub fqn: Vec<DottedChain>,
}

impl<'a> Names<'a> {
    pub fn new(abc: &'a Abc) -> Names<'a> {
        Names { abc, ns_value_to_name: HashMap::new(), display_ns: HashSet::new(), cyclic: HashSet::new(), fqn: Vec::new() }
    }

    pub fn string(&self, index: u32) -> &str {
        self.abc.pool.string(index).unwrap_or("")
    }

    pub fn mn(&self, index: u32) -> Option<&'a Multiname> {
        self.abc.pool.multiname(index)
    }

    fn ns_kind(&self, index: u32) -> u8 {
        self.abc.pool.namespace(index).map_or(0, |n| n.kind)
    }

    fn ns_raw_name(&self, index: u32) -> String {
        // Namespace.getRawName: index 0 / -1 → ""
        match self.abc.pool.namespace(index) {
            Some(n) if index != 0 && n.name != 0 => self.string(n.name).to_string(),
            _ => String::new(),
        }
    }

    /// `Namespace.getName`: `DottedChain.parseNoSuffix` of the namespace name.
    fn ns_name(&self, index: u32) -> DottedChain {
        match self.abc.pool.namespace(index) {
            Some(n) if index != 0 && n.name != 0 => DottedChain::parse_no_suffix(self.string(n.name)),
            _ => DottedChain::empty(),
        }
    }

    /// `Multiname.getNamespaceSuffix`.
    pub fn ns_suffix(&self, index: u32) -> String {
        if self.display_ns.contains(&index) {
            format!("#{}", self.mn(index).map_or(0, |m| m.ns))
        } else {
            String::new()
        }
    }

    fn has_own_name(&self, m: &Multiname) -> bool {
        matches!(m.kind, mn_kind::QNAME | mn_kind::QNAMEA | mn_kind::RTQNAME | mn_kind::RTQNAMEA | mn_kind::MULTINAME | mn_kind::MULTINAMEA)
    }

    fn has_own_ns(&self, m: &Multiname) -> bool {
        matches!(m.kind, mn_kind::QNAME | mn_kind::QNAMEA)
    }

    fn has_own_ns_set(&self, m: &Multiname) -> bool {
        matches!(m.kind, mn_kind::MULTINAME | mn_kind::MULTINAMEA | mn_kind::MULTINAMEL | mn_kind::MULTINAMELA)
    }

    pub fn is_attribute(&self, m: &Multiname) -> bool {
        matches!(m.kind, mn_kind::QNAMEA | mn_kind::MULTINAMEA | mn_kind::RTQNAMEA | mn_kind::RTQNAMELA | mn_kind::MULTINAMELA)
    }

    pub fn is_runtime(&self, m: &Multiname) -> bool {
        matches!(m.kind, mn_kind::RTQNAME | mn_kind::RTQNAMEA | mn_kind::MULTINAMEL | mn_kind::MULTINAMELA)
    }

    pub fn needs_name(&self, m: &Multiname) -> bool {
        matches!(m.kind, mn_kind::RTQNAMEL | mn_kind::RTQNAMELA | mn_kind::MULTINAMEL | mn_kind::MULTINAMELA)
    }

    pub fn needs_ns(&self, m: &Multiname) -> bool {
        matches!(m.kind, mn_kind::RTQNAME | mn_kind::RTQNAMEA | mn_kind::RTQNAMEL | mn_kind::RTQNAMELA)
    }

    /// `Multiname.isMULTINAMEwithOneNs`.
    pub fn is_multiname_with_one_ns(&self, m: &Multiname) -> bool {
        (m.kind == mn_kind::MULTINAME || m.kind == mn_kind::MULTINAMEL || m.kind == mn_kind::MULTINAMELA)
            && self.abc.pool.ns_set(m.ns_set).is_some_and(|s| s.ns.len() == 1)
    }

    /// `Multiname.getSingleNamespace`.
    pub fn single_ns(&self, index: u32) -> Option<u32> {
        let m = self.mn(index)?;
        let i = if self.is_multiname_with_one_ns(m) { self.abc.pool.ns_set(m.ns_set).map_or(0, |s| s.ns[0]) } else { m.ns };
        if i == 0 {
            None
        } else {
            Some(i)
        }
    }

    /// `Multiname.getSimpleNamespaceKind`.
    pub fn simple_ns_kind(&self, m: &Multiname) -> u8 {
        if self.has_own_ns(m) {
            if m.ns == 0 {
                return 0;
            }
            return self.ns_kind(m.ns);
        }
        if self.has_own_ns_set(m) {
            return self.ns_set_nonversioned_kind(m.ns_set);
        }
        0
    }

    /// `NamespaceSet.getNonversionedKind`.
    fn ns_set_nonversioned_kind(&self, set: u32) -> u8 {
        let Some(s) = self.abc.pool.ns_set(set) else { return 0 };
        let mut names: HashSet<String> = HashSet::new();
        let mut kinds: HashSet<u8> = HashSet::new();
        for &n in &s.ns {
            let ns_name = self.ns_raw_name(n);
            kinds.insert(self.ns_kind(n));
            names.insert(if ns_name.is_empty() { ns_name } else { strip_api_mark(&ns_name).to_string() });
        }
        if names.len() != 1 || kinds.len() != 1 {
            return 0;
        }
        *kinds.iter().next().unwrap()
    }

    /// `NamespaceSet.getNonversionedName`.
    fn ns_set_nonversioned_name(&self, set: u32) -> Option<DottedChain> {
        let s = self.abc.pool.ns_set(set)?;
        let mut names: HashSet<String> = HashSet::new();
        for &n in &s.ns {
            let ns_name = self.ns_raw_name(n);
            names.insert(if ns_name.is_empty() { ns_name } else { strip_api_mark(&ns_name).to_string() });
        }
        if names.len() != 1 {
            return None;
        }
        let only = names.into_iter().next().unwrap();
        Some(DottedChain::parse_no_suffix(&only))
    }

    /// `Multiname.getSimpleNamespaceName`.
    pub fn simple_ns_name(&self, m: &Multiname) -> Option<DottedChain> {
        if self.has_own_ns(m) {
            if m.ns == 0 {
                return Some(DottedChain::empty());
            }
            return Some(self.ns_name(m.ns));
        }
        if self.has_own_ns_set(m) {
            return self.ns_set_nonversioned_name(m.ns_set);
        }
        None
    }

    /// `ABC.findCustomNsOfMultiname(m)`.
    pub fn find_custom_ns(&self, index: u32) -> Option<DottedChain> {
        let m = self.mn(index)?;
        let kind = self.simple_ns_kind(m);
        if kind != ns_kind::NAMESPACE && kind != ns_kind::PACKAGE_INTERNAL {
            return None;
        }
        let name = self.simple_ns_name(m).unwrap_or_default().to_raw();
        if name == "http://adobe.com/AS3/2006/builtin" {
            return Some(DottedChain::parse_no_suffix("AS3"));
        }
        self.ns_value_to_name.get(&name).cloned()
    }

    /// `ABC.findCustomNsOfMultiname(m, classIndex)`: also resolves namespaces
    /// declared on the current class.
    pub fn find_custom_ns_in_class(&self, index: u32, class_index: i32) -> Option<DottedChain> {
        let global = self.find_custom_ns(index);
        let m = self.mn(index)?;
        if global.as_ref().is_some_and(|g| !g.is_empty())
            || class_index < 0
            || class_index as usize >= self.abc.instances.len()
            || self.simple_ns_kind(m) != ns_kind::NAMESPACE
        {
            return global;
        }
        let uri = self.simple_ns_name(m).unwrap_or_default().to_raw();
        let ci = class_index as usize;
        let mut traits: Vec<&swfdec_abc::model::Trait> = self.abc.classes[ci].traits.iter().collect();
        traits.extend(self.abc.instances[ci].traits.iter());
        for t in traits {
            // TraitSlotConst.isNamespace() → ValueKind.isNamespace(): Namespace,
            // PackageInternalNs, ProtectedNs, ExplicitNs, StaticProtectedNs,
            // PrivateNs (not PackageNamespace)
            if let swfdec_abc::model::TraitData::Slot { value_index, value_kind, .. } = &t.data {
                if *value_kind != 0 && matches!(*value_kind, 0x08 | 0x17 | 0x18 | 0x19 | 0x1A | 0x05) && uri == self.ns_name(*value_index).to_raw() {
                    return Some(DottedChain::parse_with_suffix(&self.get_name(t.name, None, true, true)));
                }
            }
        }
        global
    }

    fn type_name_to_str(&self, m: &Multiname, fqn: Option<&[DottedChain]>, dont_deobfuscate: bool, with_suffix: bool) -> String {
        if self.cyclic.contains(&self.mn_index_of(m)) {
            return "§§cyclic_typename()".to_string();
        }
        let mut out = self.get_name(m.qname, fqn, dont_deobfuscate, with_suffix);
        if !m.params.is_empty() {
            out.push_str(".<");
            for (i, &p) in m.params.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if p == 0 {
                    out.push('*');
                } else {
                    out.push_str(&self.get_name(p, fqn, dont_deobfuscate, with_suffix));
                }
            }
            out.push('>');
        }
        out
    }

    fn mn_index_of(&self, m: &Multiname) -> u32 {
        self.abc.pool.multinames.iter().position(|x| std::ptr::eq(x, m)).map_or(u32::MAX, |p| p as u32 + 1)
    }

    /// `Multiname.getName(used, abc, constants, fullyQualifiedNames, dontDeobfuscate, withSuffix)`.
    pub fn get_name(&self, index: u32, fqn: Option<&[DottedChain]>, dont_deobfuscate: bool, with_suffix: bool) -> String {
        let Some(m) = self.mn(index) else { return "*".to_string() };
        if m.kind == mn_kind::TYPENAME {
            return self.type_name_to_str(m, fqn, dont_deobfuscate, with_suffix);
        }
        if m.name == 0 {
            return if self.is_attribute(m) { "@*".to_string() } else { "*".to_string() };
        }
        let name = self.string(m.name);
        // Namespace ns = getNamespace(constants)  (null for index 0)
        // if (ns == null && getNamespaceSet(constants) has exactly one
        //     namespace) ns = that namespace
        let mut ns: Option<u32> = if m.ns == 0 { None } else { self.abc.pool.namespace(m.ns).map(|_| m.ns) };
        if ns.is_none() && m.ns_set != 0 {
            if let Some(s) = self.abc.pool.ns_set(m.ns_set) {
                if s.ns.len() == 1 {
                    ns = self.abc.pool.namespace(s.ns[0]).map(|_| s.ns[0]);
                }
            }
        }
        let is_public = ns.is_some_and(|n| matches!(self.ns_kind(n), ns_kind::PACKAGE | ns_kind::PACKAGE_INTERNAL));
        if is_public && fqn.is_some_and(|f| !f.is_empty() && f.contains(&DottedChain::parse_with_suffix(name))) {
            let dc = self.get_name_with_ns(index, with_suffix);
            return if dont_deobfuscate { dc.to_raw() } else { dc.to_printable() };
        }
        let printed = if dont_deobfuscate { name.to_string() } else { print_identifier(true, name) };
        let mut out = String::new();
        if self.is_attribute(m) {
            out.push('@');
        }
        out.push_str(&printed);
        if with_suffix {
            out.push_str(&self.ns_suffix(index));
        }
        out
    }

    /// `Multiname.getNameAndCustomNamespace(...)` → `(name, customNamespace)`.
    pub fn get_name_and_custom_ns(&self, index: u32, fqn: Option<&[DottedChain]>, dont_deobfuscate: bool, with_suffix: bool) -> (String, Option<DottedChain>) {
        let Some(m) = self.mn(index) else { return ("*".to_string(), None) };
        if m.kind == mn_kind::TYPENAME {
            return (self.type_name_to_str(m, fqn, dont_deobfuscate, with_suffix), None);
        }
        if m.name == 0 {
            return (if self.is_attribute(m) { "@*" } else { "*" }.to_string(), None);
        }
        let name = self.string(m.name);
        let kind = self.simple_ns_kind(m);
        let mut custom = None;
        if kind == ns_kind::NAMESPACE || kind == ns_kind::PACKAGE_INTERNAL {
            if let Some(dc) = self.find_custom_ns(index) {
                let nsname = dc.last().to_string();
                if nsname != "AS3" {
                    let identifier = if dont_deobfuscate { nsname } else { print_identifier(true, &nsname) };
                    if !identifier.is_empty() {
                        custom = Some(dc);
                    }
                }
            }
        }
        if kind == ns_kind::PACKAGE && fqn.is_some_and(|f| !f.is_empty() && f.contains(&DottedChain::parse_with_suffix(name))) {
            let dc = self.get_name_with_ns(index, with_suffix);
            return (if dont_deobfuscate { dc.to_raw() } else { dc.to_printable() }, custom);
        }
        let mut out = String::new();
        if self.is_attribute(m) {
            out.push('@');
        }
        if dont_deobfuscate {
            out.push_str(name);
        } else {
            out.push_str(&print_identifier(true, name));
        }
        if with_suffix {
            out.push_str(&self.ns_suffix(index));
        }
        (out, custom)
    }

    /// `Multiname.getNameWithCustomNamespace(...)`: `ns::name` when the
    /// multiname sits in a custom namespace, the plain name otherwise.
    pub fn get_name_with_custom_ns(&self, index: u32, fqn: Option<&[DottedChain]>, dont_deobfuscate: bool, with_suffix: bool) -> String {
        let Some(m) = self.mn(index) else { return "*".to_string() };
        if m.kind == mn_kind::TYPENAME {
            return self.type_name_to_str(m, fqn, dont_deobfuscate, with_suffix);
        }
        if m.name == 0 {
            return if self.is_attribute(m) { "@*" } else { "*" }.to_string();
        }
        let name = self.string(m.name);
        let kind = self.simple_ns_kind(m);
        if kind == ns_kind::NAMESPACE || kind == ns_kind::PACKAGE_INTERNAL {
            if let Some(dc) = self.find_custom_ns(index) {
                let nsname = dc.last().to_string();
                if nsname != "AS3" {
                    let identifier = if dont_deobfuscate { nsname } else { print_identifier(true, &nsname) };
                    if !identifier.is_empty() {
                        return format!("{identifier}::{name}");
                    }
                }
            }
        }
        if kind == ns_kind::PACKAGE && fqn.is_some_and(|f| !f.is_empty() && f.contains(&DottedChain::parse_with_suffix(name))) {
            let dc = self.get_name_with_ns(index, with_suffix);
            return if dont_deobfuscate { dc.to_raw() } else { dc.to_printable() };
        }
        let printed = if dont_deobfuscate { name.to_string() } else { print_identifier(true, name) };
        let mut out = String::new();
        if self.is_attribute(m) {
            out.push('@');
        }
        out.push_str(&printed);
        if with_suffix {
            out.push_str(&self.ns_suffix(index));
        }
        out
    }

    /// `Multiname.getNameWithNamespace(used, abc, constants, withSuffix)`.
    pub fn get_name_with_ns(&self, index: u32, with_suffix: bool) -> DottedChain {
        let Some(m) = self.mn(index) else { return DottedChain::empty() };
        let mut ns_name = self.simple_ns_name(m);
        if ns_name.is_none() {
            let mut ns: Option<u32> = if m.ns == 0 { None } else { self.abc.pool.namespace(m.ns).map(|_| m.ns) };
            if ns.is_none() && m.ns_set != 0 {
                if let Some(s) = self.abc.pool.ns_set(m.ns_set) {
                    if s.ns.len() == 1 {
                        ns = self.abc.pool.namespace(s.ns[0]).map(|_| s.ns[0]);
                    }
                }
            }
            if let Some(n) = ns {
                ns_name = Some(self.ns_name(n));
            }
        }
        let name = self.get_name(index, None, true, false);
        let sfx = if with_suffix { self.ns_suffix(index) } else { String::new() };
        match ns_name {
            Some(n) => n.add(&name, &sfx),
            None => DottedChain { parts: vec![PathPart { name, attribute: false, namespace_suffix: sfx }] },
        }
    }
}
