//! AS3 frame scripts: detect `addFrameScript(frame, method)` calls in
//! class constructors (the Flash CS authoring convention) and decompile
//! the bound methods, giving the per-frame ActionScript shown in Flash's
//! Script Layer. Mirrors FFDec `getFrameScriptsFromPack`; the scan runs
//! over swfdec-abc's full disassembly so every opcode decodes.

use std::collections::{BTreeMap, HashMap};

use swfdec_abc::disasm::{disassemble, multiname_to_string};
use swfdec_abc::model::{Abc, MethodBody, TraitData};

/// One stack-argument value collected before the call.
#[derive(Debug, Clone)]
enum Arg {
    Num(i64),
    Name(String),
}

/// Splits a rendered disassembly line into mnemonic and the raw operand
/// text (which may contain spaces/commas).
fn split_line(text: &str) -> (String, String) {
    let mut parts = text.splitn(2, ' ');
    let mn = parts.next().unwrap_or("").to_string();
    let rest = parts.next().unwrap_or("").to_string();
    (mn, rest)
}

/// Strips the ` @index` suffix that ambiguous pool entries render with.
fn clean_multiname(s: &str) -> String {
    match s.rfind(" @") {
        Some(p) if s[p + 2..].bytes().all(|b| b.is_ascii_digit()) => s[..p].to_string(),
        _ => s.to_string(),
    }
}

/// Bare trait/call name from a rendered multiname:
/// `QName(PackageNamespace("pkg"),"Name")` → `Name`; plain names pass
/// through unchanged.
pub fn simple_name(rendered: &str) -> String {
    let s = clean_multiname(rendered);
    if let Some(p) = s.rfind(",\"") {
        let inner = &s[p + 2..];
        if let Some(q) = inner.rfind('"') {
            return inner[..q].to_string();
        }
    }
    s
}

/// Dotted full name from a rendered multiname:
/// Drops a trailing bare `return;` statement (the implicit end of an
/// ActionScript method).
fn trim_trailing_return(source: &str) -> String {
    let t = source.trim_end();
    if let Some(head) = t.strip_suffix("return;") {
        let head = head.trim_end();
        if !head.is_empty() {
            return format!("{head}\n");
        }
    }
    source.to_string()
}

/// `QName(PackageNamespace("pkg"),"Name")` → `pkg.Name` (bare `Name`
/// when the package is empty). Matches SymbolClass naming.
pub fn dotted_name(rendered: &str) -> String {
    let s = clean_multiname(rendered);
    // Collect the quoted segments: the first is the package, the last is
    // the name (QName/PackageNamespace renderings always quote both).
    let mut segments: Vec<String> = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            if let Some(end) = s[i + 1..].find('"') {
                segments.push(s[i + 1..i + 1 + end].to_string());
                i += end + 2;
                continue;
            }
        }
        i += 1;
    }
    if segments.len() >= 2 {
        let pkg = &segments[0];
        let name = segments[segments.len() - 1].clone();
        return if pkg.is_empty() {
            name
        } else {
            format!("{pkg}.{name}")
        };
    }
    s
}

/// Strips one level of surrounding quotes from a rendered string constant.
fn unquote(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        s[1..s.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    } else {
        s.to_string()
    }
}

/// Interprets a push/load disassembly line as a stack constant. The
/// operand is everything after the mnemonic (renderings may contain
/// spaces and commas, e.g. `QName(PackageNamespace(""),"x")`).
fn arg_from_line(mn: &str, rest: &str) -> Option<Arg> {
    let rest = rest.trim();
    Some(match mn {
        "pushbyte" => Arg::Num(i8::from_str_radix(rest, 10).ok()? as i64),
        "pushshort" | "pushint" | "pushuint" => Arg::Num(rest.parse::<i64>().ok()?),
        "pushstring" => Arg::Name(unquote(rest)),
        "getlex" | "getproperty" => Arg::Name(clean_multiname(rest)),
        _ => return None,
    })
}

/// Splits a call-family line (`callpropvoid <multiname>, <argc>`) — the
/// multiname rendering itself contains commas, so split at the LAST comma.
fn split_call_line(text: &str) -> Option<(String, String, usize)> {
    let (mn, rest) = text.split_once(' ')?;
    let last_comma = rest.rfind(',')?;
    let argc = rest[last_comma + 1..].trim().parse::<usize>().ok()?;
    Some((mn.to_string(), rest[..last_comma].trim().to_string(), argc))
}

/// Finds `addFrameScript(frame, handler)` calls in a constructor body and
/// returns (frame → trait method name).
fn constructor_frame_traits(abc: &Abc, ctor: &MethodBody) -> BTreeMap<u32, String> {
    let mut out = BTreeMap::new();
    let Ok(lines) = disassemble(abc, &ctor.code) else {
        return out;
    };

    for (ix, line) in lines.iter().enumerate() {
        let Some((mn, called_raw, argc)) = split_call_line(&line.text) else {
            continue;
        };
        if !matches!(mn.as_str(), "callpropvoid" | "callproperty" | "callproplex") {
            continue;
        }
        let called = simple_name(&called_raw);
        if called != "addFrameScript" {
            continue;
        }
        let n_args = argc & !1usize; // (frame, handler) pairs only
        if n_args == 0 || ix < n_args {
            continue;
        }
        // Walk backwards through the disassembly collecting constants.
        let mut args: Vec<Arg> = Vec::new();
        let mut j = ix;
        while j > 0 && args.len() < n_args {
            j -= 1;
            let (m, o) = split_line(&lines[j].text);
            match arg_from_line(&m, &o) {
                Some(arg) => args.push(arg),
                // Calls and branches break the compiler's canonical push
                // pattern; stop rather than guess.
                None if matches!(
                    m.as_str(),
                    "callpropvoid"
                        | "callproperty"
                        | "callproplex"
                        | "callstatic"
                        | "callmethod"
                        | "jump"
                        | "iftrue"
                        | "iffalse"
                ) =>
                {
                    break
                }
                None => {}
            }
        }
        args.reverse();
        if args.len() != n_args {
            continue;
        }
        for pair in args.chunks(2) {
            let (frame, handler) = match (&pair[0], &pair[1]) {
                (Arg::Num(f), Arg::Name(n)) => (*f, n.clone()),
                _ => continue,
            };
            if frame >= 0 {
                out.entry(frame as u32).or_insert(handler);
            }
        }
    }
    out
}

fn class_frame_scripts(abc: &Abc, instance_ix: usize) -> BTreeMap<u32, String> {
    let mut out = BTreeMap::new();
    let Some(inst) = abc.instances.get(instance_ix) else {
        return out;
    };

    let mut body_of: HashMap<u32, &MethodBody> = HashMap::new();
    for b in &abc.bodies {
        body_of.entry(b.method).or_insert(b);
    }

    let Some(ctor) = body_of.get(&inst.iinit) else {
        return out;
    };

    // trait name → method-info index
    let mut trait_methods: HashMap<String, u32> = HashMap::new();
    for t in &inst.traits {
        if let TraitData::Method { method_info, .. } = &t.data {
            let name = multiname_to_string(&abc.pool, t.name);
            trait_methods.entry(name).or_insert(*method_info);
        }
    }

    for (frame, method_name) in constructor_frame_traits(abc, ctor) {
        let Some(&method_ix) = trait_methods.get(&method_name) else {
            continue;
        };
        let Some(body) = body_of.get(&method_ix) else {
            continue;
        };
        if let Ok(source) = swfdec_as3::decompile_method(abc, body) {
            // The implicit trailing return is decompiler noise; FFDec's
            // output stops at the last real statement.
            let trimmed = trim_trailing_return(&source);
            out.entry(frame).or_insert(trimmed);
        }
    }
    out
}

pub fn scan_abc(abc: &Abc) -> BTreeMap<String, BTreeMap<u32, String>> {
    let mut out: BTreeMap<String, BTreeMap<u32, String>> = BTreeMap::new();
    for (ix, inst) in abc.instances.iter().enumerate() {
        let rendered = multiname_to_string(&abc.pool, inst.name);
        let scripts = class_frame_scripts(abc, ix);
        if !scripts.is_empty() {
            // Key by the dotted full name (SymbolClass style, e.g.
            // `Chat_fla.ChatRadial_14`).
            let key = dotted_name(&rendered);
            out.entry(key).or_default().extend(scripts);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// AVM1 frame scripts (DoAction) — FFDec renders these into the same Script
// Layer. Full AS2 decompilation is out of scope; the common frame-script
// actions (stop/play/goto family) render as source, anything else becomes
// an commented opcode line so Flash still opens the file.
// ---------------------------------------------------------------------------

use swfdec_avm1::model::{Action, ActionData, PushValue};
use swfdec_avm1::parse_actions;

fn push_value_text(v: &PushValue, constants: &[String]) -> String {
    match v {
        PushValue::Str(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
        PushValue::Float(f) => fmt_num(*f as f64),
        PushValue::Null => "null".into(),
        PushValue::Undefined => "undefined".into(),
        PushValue::Register(r) => format!("r:{r}"),
        PushValue::Bool(b) => if *b { "true" } else { "false" }.into(),
        PushValue::Double(d) => fmt_num(*d),
        PushValue::Int(i) => i.to_string(),
        PushValue::Constant8(i) => constant_text(constants, *i as usize),
        PushValue::Constant16(i) => constant_text(constants, *i as usize),
    }
}

fn constant_text(constants: &[String], i: usize) -> String {
    constants
        .get(i)
        .map(|s| format!("\"{}\"", s.replace('"', "\\\"")))
        .unwrap_or_else(|| "\"\"".into())
}

fn fmt_num(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// Renders an AVM1 action stream as AS source lines (stream order kept).
pub fn avm1_actions_to_source(actions: &[Action]) -> String {
    use swfdec_avm1::parse::decode;

    let mut out: Vec<String> = Vec::new();
    let mut constants: Vec<String> = Vec::new();
    let mut last_push: Option<String> = None;
    for a in actions {
        if a.code == 0x00 {
            break;
        }
        let data = match decode(a, Some(&constants)) {
            Ok(d) => d,
            Err(_) => continue,
        };
        match data {
            ActionData::End => break,
            ActionData::ConstantPool { constants: c } => {
                constants = c;
                last_push = None;
            }
            ActionData::Push { values } => {
                if let Some(last) = values.last() {
                    last_push = Some(push_value_text(last, &constants));
                }
            }
            ActionData::GotoFrame { frame } => {
                out.push(format!("gotoAndStop({frame});"));
                last_push = None;
            }
            ActionData::GoToLabel { label } => {
                out.push(format!("gotoAndStop(\"{label}\");"));
                last_push = None;
            }
            ActionData::GotoFrame2 { flags, .. } => {
                let expr = last_push.take().unwrap_or_else(|| "1".into());
                if flags & 1 != 0 {
                    out.push(format!("gotoAndPlay({expr});"));
                } else {
                    out.push(format!("gotoAndStop({expr});"));
                }
            }
            ActionData::GetURL { url, target } => {
                out.push(format!(
                    "getURL(\"{}\", \"{}\");",
                    url.replace('"', "\\\""),
                    target.replace('"', "\\\"")
                ));
                last_push = None;
            }
            ActionData::WaitForFrame { frame, .. } => {
                out.push(format!("// waitForFrame({frame})"));
                last_push = None;
            }
            ActionData::SetTarget { target } => {
                if !target.is_empty() {
                    out.push(format!("tellTarget(\"{}\");", target.replace('"', "\\\"")));
                }
                last_push = None;
            }
            ActionData::Raw => {
                let text = match a.code {
                    0x07 => Some("stop();".to_string()),          // Stop
                    0x06 => Some("play();".to_string()),          // Play
                    0x05 => Some("nextFrame();".to_string()),     // NextFrame
                    0x04 => Some("prevFrame();".to_string()),     // PrevFrame
                    0x2A => Some("stopAllSounds();".to_string()), // StopSounds
                    0x08 => Some("toggleQuality();".to_string()), // ToggleQuality
                    _ => swfdec_avm1::model::opcode_name(a.code).map(|n| format!("// {n}")),
                };
                if let Some(t) = text {
                    out.push(t);
                }
                last_push = None;
            }
            _ => {
                if let Some(name) = swfdec_avm1::model::opcode_name(a.code) {
                    out.push(format!("// {name}"));
                }
                last_push = None;
            }
        }
    }
    out.join("\n")
}

/// Frame index (0-based) → AVM1 script source, from DoAction tags.
pub fn scan_avm1_timeline(tags: &[swfdec_core::tags::Tag]) -> BTreeMap<u32, String> {
    let mut out = BTreeMap::new();
    let mut frame = 0u32;
    for t in tags {
        match t.code {
            swfdec_core::tags::code::SHOW_FRAME => frame += 1,
            swfdec_core::tags::code::DO_ACTION => {
                if let Ok(actions) = parse_actions(&t.body) {
                    let source = avm1_actions_to_source(&actions);
                    if !source.trim().is_empty() {
                        out.entry(frame).or_insert(source);
                    }
                }
            }
            _ => {}
        }
    }
    out
}
