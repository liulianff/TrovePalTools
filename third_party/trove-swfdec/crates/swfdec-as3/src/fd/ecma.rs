//! Port of `flash.ecma` (`EcmaScript`, `EcmaType`, `ObjectType`,
//! `ArrayType`) plus the number→string formatting of `EcmaNumberToString`
//! (OpenJDK shortest round-trip digits with ECMAScript layout).

use super::value::{Val, ValObject};
use std::collections::HashMap;
use std::rc::Rc;

/// `EcmaType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EcmaType {
    Null,
    String,
    Number,
    Undefined,
    Object,
    Boolean,
    Float,
    Float4,
}

impl EcmaType {
    /// `getClassName()`.
    pub fn class_name(self) -> Option<&'static str> {
        match self {
            EcmaType::Null | EcmaType::Undefined => None,
            EcmaType::String => Some("String"),
            EcmaType::Number => Some("Number"),
            EcmaType::Object => Some("Object"),
            EcmaType::Boolean => Some("Boolean"),
            EcmaType::Float => Some("float"),
            EcmaType::Float4 => Some("float4"),
        }
    }

    /// `EcmaType.getProperty`: only `String.length` is modeled.
    pub fn get_property(self, val: &Val, prop_name: &str) -> Option<Val> {
        if self.class_name() == Some("String") && prop_name == "length" {
            return Some(Val::Int(to_string(val).encode_utf16().count() as i32));
        }
        None
    }
}

/// `EcmaScript.type`.
pub fn ecma_type(o: &Val) -> EcmaType {
    match o {
        Val::Null => EcmaType::Null,
        Val::Str(_) => EcmaType::String,
        Val::Int(_) | Val::Long(_) | Val::Double(_) => EcmaType::Number,
        Val::Bool(_) => EcmaType::Boolean,
        Val::Undefined => EcmaType::Undefined,
        Val::Float(_) => EcmaType::Float,
        Val::Float4(_) => EcmaType::Float4,
        Val::Object(_) | Val::Decimal(_) => EcmaType::Object,
    }
}

/// `EcmaScript.typeString`.
pub fn type_string(o: &Val) -> String {
    match ecma_type(o) {
        EcmaType::String => "string".to_string(),
        EcmaType::Boolean => "boolean".to_string(),
        EcmaType::Number => "number".to_string(),
        EcmaType::Float => "float".to_string(),
        EcmaType::Float4 => "float4".to_string(),
        EcmaType::Object => "object".to_string(),
        EcmaType::Undefined => "undefined".to_string(),
        EcmaType::Null => "object".to_string(),
    }
}

/// `EcmaScript.toPrimitive`.
pub fn to_primitive(o: &Val, preferred_type: &str) -> Val {
    match o {
        Val::Undefined | Val::Null | Val::Bool(_) | Val::Int(_) | Val::Long(_) | Val::Double(_) | Val::Float(_) | Val::Str(_) => o.clone(),
        Val::Object(obj) => object_default_value(obj, preferred_type),
        _ => Val::Undefined,
    }
}

/// `EcmaScript.object_defaultValue`.
pub fn object_default_value(o: &ValObject, hint: &str) -> Val {
    match hint {
        "String" => Val::Str(o.to_display_string()),
        "Number" => {
            // o.call("valueOf") → EcmaScript.toNumber(toString())
            Val::Double(to_number(&Val::Str(o.to_display_string())))
        }
        _ => Val::Str(o.to_display_string()),
    }
}

/// `EcmaScript.toNumber`.
pub fn to_number(o: &Val) -> f64 {
    match o {
        Val::Null => 0.0,
        Val::Undefined => f64::NAN,
        Val::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Val::Float(f) => *f as f64,
        Val::Float4(_) => f64::NAN,
        Val::Double(d) => *d,
        Val::Long(l) => *l as f64,
        Val::Int(i) => *i as f64,
        Val::Str(s) => {
            if s.is_empty() {
                return 0.0;
            }
            java_parse_double(s).unwrap_or(f64::NAN)
        }
        _ => to_number(&to_primitive(o, "Number")),
    }
}

/// `Double.valueOf(str)` (Java accepts trailing `d`/`f`/`l` suffixes and hex
/// floats; SWF constants only ever hit the plain decimal path, but keep the
/// trimming semantics).
fn java_parse_double(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let mut core = t;
    for suffix in ["f", "F", "d", "D", "l", "L"] {
        if core.len() > 1 && core.to_ascii_lowercase().ends_with(&suffix.to_ascii_lowercase()) && core[..core.len() - 1].bytes().any(|b| b.is_ascii_digit()) {
            core = &core[..core.len() - 1];
            break;
        }
    }
    // Java also accepts a trailing/leading sign and "Infinity"
    if core == "Infinity" {
        return Some(f64::INFINITY);
    }
    if core == "-Infinity" {
        return Some(f64::NEG_INFINITY);
    }
    core.parse::<f64>().ok()
}

/// `EcmaScript.toNumberAs2`.
pub fn to_number_as2(o: &Val) -> f64 {
    if matches!(o, Val::Null) {
        return f64::NAN;
    }
    if let Val::Str(s) = o {
        if s.is_empty() {
            return f64::NAN;
        }
    }
    to_number(o)
}

/// `EcmaScript.compare` (returns `Int(-1|0|1)` or `Undefined`).
pub fn compare(x: &Val, y: &Val) -> Val {
    compare_as2(x, y, false)
}

pub fn compare_as2(x: &Val, y: &Val, as2: bool) -> Val {
    let px = to_primitive(x, "");
    let py = to_primitive(y, "");
    if ecma_type(&px) != EcmaType::String || ecma_type(&py) != EcmaType::String {
        let nx = if as2 { to_number_as2(&px) } else { to_number(&px) };
        let ny = if as2 { to_number_as2(&py) } else { to_number(&py) };
        if nx.is_nan() || ny.is_nan() {
            return Val::Undefined;
        }
        if nx == ny {
            return Val::Int(0);
        }
        if nx == 0.0 && ny == 0.0 {
            // covers ±0.0 against each other (bit comparison via == is fine:
            // +0.0 == -0.0 in Rust too)
            return Val::Int(0);
        }
        if nx.is_infinite() && nx > 0.0 {
            return Val::Int(1);
        }
        if ny.is_infinite() && ny > 0.0 {
            return Val::Int(-1);
        }
        if nx.is_infinite() && nx < 0.0 {
            return Val::Int(1);
        }
        if ny.is_infinite() && ny < 0.0 {
            return Val::Int(-1);
        }
        if nx < ny {
            return Val::Int(-1);
        }
        return Val::Int(1);
    }
    let (Val::Str(sx), Val::Str(sy)) = (&px, &py) else { unreachable!() };
    if sx == sy {
        return Val::Int(0);
    }
    if as2 {
        if sx.is_empty() {
            return Val::Int(1);
        }
        if sy.is_empty() {
            return Val::Int(-1);
        }
    }
    if sx.starts_with(sy.as_str()) {
        return Val::Int(1);
    }
    if sy.starts_with(sx.as_str()) {
        return Val::Int(-1);
    }
    let xb: Vec<u16> = sx.encode_utf16().collect();
    let yb: Vec<u16> = sy.encode_utf16().collect();
    let len = xb.len().max(yb.len());
    for k in 0..len {
        let m = xb.get(k).copied().unwrap_or(0);
        let n = yb.get(k).copied().unwrap_or(0);
        if m != n {
            return Val::Int(if m < n { -1 } else { 1 });
        }
    }
    Val::Int(0)
}

/// `EcmaScript.equals`.
pub fn equals(x: &Val, y: &Val) -> bool {
    equals_as2(x, y, false)
}

pub fn equals_as2(x: &Val, y: &Val, as2: bool) -> bool {
    let type_x = ecma_type(x);
    let type_y = ecma_type(y);
    if type_x == type_y {
        if type_x == EcmaType::Null || type_x == EcmaType::Undefined {
            return true;
        }
        if type_x == EcmaType::Number {
            let nx = match x {
                Val::Int(i) => *i as f64,
                Val::Long(l) => *l as f64,
                Val::Double(d) => *d,
                _ => unreachable!(),
            };
            let ny = match y {
                Val::Int(i) => *i as f64,
                Val::Long(l) => *l as f64,
                Val::Double(d) => *d,
                _ => unreachable!(),
            };
            if nx.is_nan() || ny.is_nan() {
                return false;
            }
            return nx == ny;
        }
        if type_x == EcmaType::String {
            return matches!((x, y), (Val::Str(a), Val::Str(b)) if a == b);
        }
        if type_x == EcmaType::Boolean {
            return matches!((x, y), (Val::Bool(a), Val::Bool(b)) if a == b);
        }
        return x.java_equals(y);
    }
    if (type_x == EcmaType::Null && type_y == EcmaType::Undefined) || (type_x == EcmaType::Undefined && type_y == EcmaType::Null) {
        return true;
    }
    if type_x == EcmaType::Number && type_y == EcmaType::String {
        let ny = if as2 { to_number_as2(y) } else { to_number(y) };
        return equals_as2(x, &Val::Double(ny), as2);
    }
    if type_x == EcmaType::String && type_y == EcmaType::Number {
        let nx = if as2 { to_number_as2(x) } else { to_number(x) };
        return equals_as2(&Val::Double(nx), y, as2);
    }
    if type_x == EcmaType::Boolean {
        let nx = if as2 { to_number_as2(x) } else { to_number(x) };
        return equals_as2(&Val::Double(nx), y, as2);
    }
    if type_y == EcmaType::Boolean {
        let ny = if as2 { to_number_as2(y) } else { to_number(y) };
        return equals_as2(x, &Val::Double(ny), as2);
    }
    false
}

/// `EcmaScript.strictEquals`.
pub fn strict_equals(x: &Val, y: &Val) -> bool {
    ecma_type(x) == ecma_type(y) && equals(x, y)
}

/// `EcmaScript.toBoolean`.
pub fn to_boolean(o: &Val) -> bool {
    match o {
        Val::Null | Val::Undefined => false,
        Val::Bool(b) => *b,
        Val::Long(l) => *l != 0,
        Val::Int(i) => *i != 0,
        Val::Float(f) => {
            let d = *f as f64;
            !d.is_nan() && d != 0.0
        }
        Val::Double(d) => !d.is_nan() && *d != 0.0,
        Val::Str(s) => !s.is_empty(),
        _ => true,
    }
}

/// `EcmaScript.toInt32`.
pub fn to_int32(o: &Val) -> i32 {
    to_uint32(o) as i32
}

/// `EcmaScript.toUint32`.
pub fn to_uint32(o: &Val) -> u32 {
    let n = to_number(o);
    if n.is_nan() || n == 0.0 || n.is_infinite() {
        return 0;
    }
    let pos_int = (n.signum() * n.abs().floor()) as i64;
    (pos_int & 0xffff_ffff) as u32
}

/// `EcmaScript.toString`.
pub fn to_string(o: &Val) -> String {
    match o {
        Val::Null => "null".to_string(),
        Val::Undefined => "undefined".to_string(),
        Val::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Val::Int(i) => i.to_string(),
        Val::Long(l) => l.to_string(),
        Val::Float(f) => number_to_string(*f as f64),
        Val::Double(d) => number_to_string(*d),
        Val::Str(s) => s.clone(),
        Val::Float4(v) => format!("{:?}", v),
        Val::Decimal(_) => "[decimal]".to_string(),
        Val::Object(obj) => obj.to_display_string(),
    }
}

/// `EcmaNumberToString.stringFor`: shortest round-trip digits laid out with
/// the ECMAScript rules (fixed for `1e-6 <= |x| < 1e21`, `NeE[+-]M` outside).
pub fn number_to_string(d: f64) -> String {
    if d == 0.0 {
        return if d.is_sign_negative() { "-0".to_string() } else { "0".to_string() };
    }
    if d.is_nan() {
        return "NaN".to_string();
    }
    if d.is_infinite() {
        return if d > 0.0 { "Infinity".to_string() } else { "-Infinity".to_string() };
    }
    // Rust's LowerExp yields the shortest round-trip digits: `d.ddde<exp>`.
    let s = format!("{:e}", d);
    let (mantissa, exp) = s.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let negative = mantissa.starts_with('-');
    let mantissa = mantissa.trim_start_matches('-');
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    // strip trailing zeros of the digit string (shortest form never has
    // them except for the "d0e0"-style zero case handled above)
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let n_digits = digits.len() as i32;
    // value = 0.<digits> * 10^dec_exponent
    let dec_exponent = exp + 1;

    let mut sb = String::new();
    if negative {
        sb.push('-');
    }
    if dec_exponent > 0 && dec_exponent <= 21 {
        let char_length = n_digits.min(dec_exponent);
        sb.push_str(&digits[..char_length as usize]);
        if char_length < dec_exponent {
            for _ in 0..(dec_exponent - char_length) {
                sb.push('0');
            }
        } else if char_length < n_digits {
            sb.push('.');
            sb.push_str(&digits[char_length as usize..]);
        }
    } else if dec_exponent <= 0 && dec_exponent > -6 {
        sb.push('0');
        sb.push('.');
        for _ in 0..(-dec_exponent) {
            sb.push('0');
        }
        sb.push_str(digits);
    } else {
        sb.push_str(&digits[..1]);
        if n_digits > 1 {
            sb.push('.');
            sb.push_str(&digits[1..]);
        }
        sb.push('e');
        let exponent = if dec_exponent <= 0 {
            sb.push('-');
            -dec_exponent + 1
        } else {
            sb.push('+');
            dec_exponent - 1
        };
        sb.push_str(&exponent.to_string());
    }
    sb
}

/// `EcmaScript.parseFloat`.
pub fn parse_float(string: &Val) -> Val {
    let input = to_string(string);
    let mut trimmed = "";
    for (start_pos, c) in input.char_indices() {
        if !c.is_whitespace() {
            trimmed = &input[start_pos..];
            break;
        }
    }
    match java_parse_double(trimmed) {
        Some(d) => Val::Double(d),
        None => Val::Double(f64::NAN),
    }
}

/// `EcmaScript.isNaN`.
pub fn is_nan(number: &Val) -> Val {
    Val::Bool(to_number(number).is_nan())
}

/// `EcmaScript.isFinite`.
pub fn is_finite(number: &Val) -> Val {
    Val::Bool(to_number(number).is_finite())
}

/// `EcmaScript.parseInt`.
pub fn parse_int(string: &Val, radix: &Val) -> Val {
    let input = to_string(string);
    let mut s = "";
    for (start_pos, c) in input.char_indices() {
        if !c.is_whitespace() {
            s = &input[start_pos..];
            break;
        }
    }
    let mut sign = 1i64;
    if s.starts_with('-') {
        sign = -1;
    }
    if s.starts_with('+') || s.starts_with('-') {
        s = &s[1..];
    }
    let mut r = to_int32(radix);
    let mut strip_prefix = true;
    if r != 0 {
        if !(2..=36).contains(&r) {
            return Val::Double(f64::NAN);
        }
        if r != 16 {
            strip_prefix = false;
        }
    } else {
        r = 10;
    }
    if strip_prefix && s.len() >= 2 && s[..2].eq_ignore_ascii_case("0x") {
        s = &s[2..];
        r = 16;
    }
    let all_digits = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let allowed = &all_digits[..r as usize];
    let mut z = s;
    for (i, c) in s.bytes().enumerate() {
        let upper = c.to_ascii_uppercase();
        if !allowed.contains(&upper) {
            if i == 0 {
                z = "";
            } else {
                z = &s[..i];
            }
            break;
        }
    }
    if z.is_empty() {
        return Val::Double(f64::NAN);
    }
    let mut number: i64 = 0;
    for c in z.bytes() {
        let digit = allowed.iter().position(|&d| d == c.to_ascii_uppercase()).unwrap_or(0) as i64;
        number = number.wrapping_mul(r as i64).wrapping_add(digit);
    }
    Val::Long(sign * number)
}

fn to_hex(ch: i32) -> char {
    if ch < 10 {
        (b'0' + ch as u8) as char
    } else {
        (b'A' + (ch - 10) as u8) as char
    }
}

fn custom_encode(input: &str, additional_valid: &str) -> String {
    const ALPHANUM: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let valid: Vec<char> = format!("{ALPHANUM}{additional_valid}").chars().collect();
    let mut out = String::new();
    for ch in input.chars() {
        if !valid.contains(&ch) && (ch as u32) < 256 {
            let c = ch as i32;
            out.push('%');
            out.push(to_hex(c / 16));
            out.push(to_hex(c % 16));
        } else if !valid.contains(&ch) {
            // chars outside a byte keep their literal form in FFDec's
            // char-based encoding (c/16, c%16 of a full char)
            let c = ch as i32;
            out.push('%');
            out.push(to_hex((c / 16) % 256));
            out.push(to_hex(c % 16));
        } else {
            out.push(ch);
        }
    }
    out
}

fn custom_decode(input: &str, reserved_set: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '%' && i + 2 < chars.len() {
            let hex: String = chars[i + 1..i + 3].iter().collect();
            if let Ok(b) = u8::from_str_radix(&hex, 16) {
                let c = b as char;
                if !reserved_set.contains(c) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        }
        let mut buf = [0u8; 4];
        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `EcmaScript.encodeUriComponent`.
pub fn encode_uri_component(s: &Val) -> String {
    custom_encode(&to_string(s), "-_.!~*'()")
}
/// `EcmaScript.encodeUri`.
pub fn encode_uri(s: &Val) -> String {
    custom_encode(&to_string(s), ";/?:@&=+$,#-_.!~*'()")
}
/// `EcmaScript.escape`.
pub fn escape(s: &Val) -> String {
    custom_encode(&to_string(s), "@-_.*+/")
}
/// `EcmaScript.decodeUriComponent`.
pub fn decode_uri_component(s: &Val) -> String {
    custom_decode(&to_string(s), "-_.!~*'()")
}
/// `EcmaScript.decodeUri`.
pub fn decode_uri(s: &Val) -> String {
    custom_decode(&to_string(s), ";/?:@&=+$,#-_.!~*'()")
}
/// `EcmaScript.unescape`.
pub fn unescape(s: &Val) -> String {
    custom_decode(&to_string(s), "@-_.*+/")
}

/// Bundled compile-time functions of `CallAVM2Item` (`bundledFunctions`).
pub fn is_bundled(name: &str) -> bool {
    matches!(name, "parseInt" | "parseFloat" | "Number" | "isNaN" | "int" | "uint" | "encodeURI" | "decodeURI" | "encodeURIComponent" | "decodeURIComponent" | "escape" | "unescape")
}

/// Bundled compile-time functions of `CallAVM2Item`.
pub fn bundled_call(name: &str, args: &[Val]) -> Option<Val> {
    let arg0 = args.first().cloned().unwrap_or(Val::Undefined);
    match name {
        "parseInt" => {
            // FFDec CallAVM2Item quirk kept verbatim: the radix reads
            // args.get(0) again instead of args.get(1)
            let radix = if args.len() > 1 { arg0.clone() } else { Val::Long(0) };
            Some(parse_int(&arg0, &radix))
        }
        "parseFloat" => Some(parse_float(&arg0)),
        "Number" => Some(Val::Double(to_number(&arg0))),
        "isNaN" => Some(is_nan(&arg0)),
        "int" => Some(Val::Int(to_int32(&arg0))),
        "uint" => Some(Val::Long(to_uint32(&arg0) as i64)),
        "encodeURI" => Some(Val::Str(encode_uri(&arg0))),
        "decodeURI" => Some(Val::Str(decode_uri(&arg0))),
        "encodeURIComponent" => Some(Val::Str(encode_uri_component(&arg0))),
        "decodeURIComponent" => Some(Val::Str(decode_uri_component(&arg0))),
        "escape" => Some(Val::Str(escape(&arg0))),
        "unescape" => Some(Val::Str(unescape(&arg0))),
        _ => None,
    }
}

/// `ObjectType` constructor helper used by `NewObjectAVM2Item.getResult`.
pub fn object_of(props: Vec<(Val, Val)>) -> Val {
    let mut attributes = HashMap::new();
    for (k, v) in props {
        attributes.insert(to_string(&k), v);
    }
    Val::Object(Rc::new(ValObject { values: None, attributes, type_name: "Object".to_string(), raw_to_string: None }))
}
