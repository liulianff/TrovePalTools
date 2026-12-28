//! Class skeleton generation: package / class / trait declarations with
//! decompiled method bodies (FFDec `As3ClassScriptExporter` dialect:
//! 3-space indent, imports, access modifiers, optional-param defaults,
//! timeline `frameN` methods folded out).

use swfdec_abc::model::trait_kind;
use swfdec_abc::model::TraitData;
use swfdec_abc::Abc;

use crate::error::Result;
use crate::expr::Expr;

/// AS3 class decompilation backend.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum As3Engine {
    /// Existing source generator; remains the default until FD acceptance.
    #[default]
    Legacy,
    /// FFDec-compatible graph and class exporter.
    Fd,
}

impl std::fmt::Display for As3Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Legacy => "legacy",
            Self::Fd => "fd",
        })
    }
}

/// Resolve the explicit CLI choice, then `TSD_ENGINE`, then the legacy default.
pub fn resolve_as3_engine(explicit: Option<&str>) -> std::result::Result<As3Engine, String> {
    let from_env = if explicit.is_none() {
        match std::env::var("TSD_ENGINE") {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            Err(error) => return Err(format!("reading TSD_ENGINE: {error}")),
        }
    } else {
        None
    };
    parse_as3_engine(explicit, from_env.as_deref())
}

fn parse_as3_engine(
    explicit: Option<&str>,
    environment: Option<&str>,
) -> std::result::Result<As3Engine, String> {
    let requested = explicit.or(environment).unwrap_or("legacy");
    match requested.trim().to_ascii_lowercase().as_str() {
        "legacy" => Ok(As3Engine::Legacy),
        "fd" => Ok(As3Engine::Fd),
        _ => Err(format!(
            "unknown AS3 engine {requested:?}; expected `fd` or `legacy`"
        )),
    }
}

#[cfg(test)]
mod engine_selection_tests {
    use super::{parse_as3_engine, As3Engine};

    #[test]
    fn explicit_engine_precedes_environment_and_legacy_is_default() {
        assert_eq!(
            parse_as3_engine(Some("fd"), Some("legacy")),
            Ok(As3Engine::Fd)
        );
        assert_eq!(parse_as3_engine(None, Some("fd")), Ok(As3Engine::Fd));
        assert_eq!(parse_as3_engine(None, None), Ok(As3Engine::Legacy));
        assert!(parse_as3_engine(Some("other"), Some("fd")).is_err());
    }
}

/// Class export output from either backend, with FD diagnostics when selected.
#[derive(Debug, Default)]
pub struct As3ClassExport {
    pub files: Vec<(String, String)>,
    pub diagnostics: String,
}

/// SWF-derived compile-time metadata attached to its document class by
/// FFDec's `TraitClass.appendDocumentClassSwfMetadata`.
#[derive(Debug, Clone, PartialEq)]
pub struct SwfMovieMetadata {
    pub document_class: Option<String>,
    pub width: i32,
    pub height: i32,
    pub background_color: Option<(u8, u8, u8)>,
    pub frame_rate: f32,
}

impl SwfMovieMetadata {
    fn annotation_for(&self, class_name: &str) -> Option<String> {
        if self.document_class.as_deref() != Some(class_name) {
            return None;
        }
        let mut annotation = format!("[SWF(width=\"{}\", height=\"{}\"", self.width, self.height);
        if let Some((red, green, blue)) = self.background_color {
            annotation.push_str(&format!(
                ", backgroundColor=\"#{red:02X}{green:02X}{blue:02X}\""
            ));
        }
        let rounded = self.frame_rate.round();
        let frame_rate = if (self.frame_rate - rounded).abs() < 0.001 {
            format!("{}", rounded as i32)
        } else {
            self.frame_rate.to_string()
        };
        annotation.push_str(&format!(", frameRate=\"{frame_rate}\")]"));
        Some(annotation)
    }
}

/// Static const class members visible while decompiling another ABC.
pub type StaticConstTraits = std::collections::HashSet<(String, String)>;

/// Uniquely owned static traits whose `getlex` multiname loses its namespace
/// in the source spelling. The key is the simple trait name; ambiguity is
/// discarded while building the index.
pub type StaticGetLexOwners = std::collections::HashMap<String, String>;

/// Namespace URI to source-level namespace identifier, indexed across the
/// ABC files embedded in one movie.
pub type NamespaceAliases = std::collections::HashMap<String, String>;

/// Run the selected class-export backend without falling back between engines.
pub fn render_abc_with_engine(
    abc: &Abc,
    player: &PlayerTraits,
    engine: As3Engine,
) -> As3ClassExport {
    render_abc_with_engine_and_abcs(abc, player, engine, std::slice::from_ref(abc))
}

/// Run the selected backend with the set of ABCs loaded from the same SWF.
/// This lets FD resolve static const labels and references across DoABC tags.
pub fn render_abc_with_engine_and_abcs(
    abc: &Abc,
    player: &PlayerTraits,
    engine: As3Engine,
    all_abcs: &[Abc],
) -> As3ClassExport {
    render_abc_with_engine_and_abcs_and_movie_metadata(abc, player, engine, all_abcs, None)
}

/// Run the selected backend with SWF header metadata for document-class
/// annotation, as well as the ABC set loaded from the same movie.
pub fn render_abc_with_engine_and_abcs_and_movie_metadata(
    abc: &Abc,
    player: &PlayerTraits,
    engine: As3Engine,
    all_abcs: &[Abc],
    movie_metadata: Option<&SwfMovieMetadata>,
) -> As3ClassExport {
    let all: Vec<_> = all_abcs.iter().collect();
    render_source_matching(abc, player, engine, &all, movie_metadata, None)
}

/// Shared filename rule for the directory and both renderers.
fn class_source_path(abc: &Abc, index: usize) -> String {
    let (pkg, name) = qname_parts(abc, abc.instances[index].name);
    source_path(&pkg, &name)
}

#[path = "source_layout.rs"]
mod source_layout;
use source_layout::{source_path, Layout};

// Match render_script_traits: filename from the first non-class trait,
// package from the last, and no file when nothing is emitted.
fn script_source_path(abc: &Abc, script: &swfdec_abc::model::ScriptInfo) -> Option<String> {
    let mut names = script.traits.iter().filter(|t| t.kind & 7 != trait_kind::CLASS);
    let first = names.next()?;
    if !script.traits.iter().any(|t| match &t.data {
        TraitData::Slot { .. } => t.kind & 7 != trait_kind::CLASS,
        TraitData::Method { .. } => matches!(t.kind & 7,
            trait_kind::METHOD | trait_kind::GETTER | trait_kind::SETTER)
            && !is_timeline_handler(&simple_name(abc, t.name)),
        _ => false,
    }) { return None; }
    let (_, name) = qname_parts(abc, first.name);
    let (pkg, _) = qname_parts(abc, names.last().unwrap_or(first).name);
    Some(source_path(&pkg, &name))
}

// Match the compiler's single attached file-private function initializer. It
// is not a package, a public script global, or a class member. Restrict the
// rewrite to a private QName whose slot and sole assignment belong to this
// script and whose lexical call is in its single public class constructor.
struct FilePrivateFunction {
    owner: usize,
    qname: u32,
    method: u32,
    name: String,
}

fn file_private_function(
    abc: &Abc,
    script: &swfdec_abc::model::ScriptInfo,
) -> Option<FilePrivateFunction> {
    use swfdec_abc::{disasm::{opcode_def, Operand}, model::{mn_kind, ns_kind}};
    if script.traits.len() != 2 { return None; }
    let class = script.traits.iter().find(|t| matches!(t.data, TraitData::Class { .. }))?;
    let TraitData::Class { class_info, .. } = class.data else { return None; };
    let owner = class_info as usize;
    let inst = abc.instances.get(owner)?;
    if class.name != inst.name || !public_script_class(abc, owner)
        || qname_parts(abc, inst.super_index) != (String::new(), "Object".to_owned())
        || !abc.methods.get(inst.iinit as usize)?.params.is_empty()
        || abc.bodies.get(body_ix_for(abc, inst.iinit)?)?.local_count != 1
        || !inst.traits.is_empty() || !abc.classes.get(owner)?.traits.is_empty()
    { return None; }
    let slot = script.traits.iter().find(|t| t.kind & 7 == trait_kind::SLOT)?;
    if !matches!(slot.data, TraitData::Slot { type_index: 0, value_index: 0, .. })
        || !slot.metadata.is_empty() { return None; }
    let qname = abc.pool.multiname(slot.name)?;
    let ns = abc.pool.namespace(qname.ns)?;
    let (_, owner_name) = qname_parts(abc, inst.name);
    let name = abc.pool.string(qname.name)?;
    if qname.kind != mn_kind::QNAME || ns.kind != ns_kind::PRIVATE
        || abc.pool.string(ns.name)?.strip_prefix("FilePrivateNS:") != Some(owner_name.as_str())
        || !name.as_bytes().first().is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'$')
        || matches!(name, "constructor" | "hasOwnProperty" | "isPrototypeOf" |
            "propertyIsEnumerable" | "setPropertyIsEnumerable" | "toLocaleString" | "toString" | "valueOf")
    { return None; }
    let init = abc.bodies.get(body_ix_for(abc, script.init)?)?;
    if !init.exceptions.is_empty() || !init.traits.is_empty() { return None; }
    let decode = |code: &[u8]| crate::insn::decode_insns(code).ok().map(|mut insns| {
        insns.retain(|i| !matches!(i.name, "debug" | "debugline" | "debugfile"));
        insns
    });
    let instructions = decode(&init.code)?;
    let names: Vec<_> = instructions.iter().map(|i| i.name).collect();
    if names != ["getlocal0", "pushscope", "getscopeobject", "getlex", "dup", "pushscope",
        "newclass", "popscope", "initproperty", "getglobalscope", "newfunction", "setproperty",
        "returnvoid"] || instructions[2].values != [0]
        || instructions[3].values != [i64::from(inst.super_index)]
        || instructions[6].values != [i64::from(class_info)]
        || instructions[8].values != [i64::from(class.name)]
        || instructions[11].values != [i64::from(slot.name)] { return None; }
    let method = u32::try_from(*instructions[10].values.first()?).ok()?;
    let info = abc.methods.get(method as usize)?;
    let body = abc.bodies.get(body_ix_for(abc, method)?)?;
    let helper = decode(&body.code)?;
    let [local_zero, push_scope, rest @ ..] = helper.as_slice() else { return None; };
    if info.flags != 0 || !info.params.is_empty() || type_name(abc, info.return_type) != "void"
        || local_zero.name != "getlocal0" || push_scope.name != "pushscope"
        || rest.iter().any(|i| matches!(i.name,
            "getouterscope" | "getscopeobject" | "getlocal0" | "newfunction" | "newactivation")
            || i.name == "getlocal" && i.values == [0])
        || !body.traits.is_empty() || !body.exceptions.is_empty() { return None; }
    // Reject any other private symbol with the same spelling/namespace
    // and any bytecode use besides the exact lexical zero-argument call.
    if abc.pool.multinames.iter().enumerate().any(|(i, mn)|
        i as u32 + 1 != slot.name && (mn.name == qname.name || mn.name == 0)
            && (mn.ns == qname.ns || abc.pool.ns_set(mn.ns_set)
                .is_some_and(|set| set.ns.contains(&qname.ns)))) { return None; }
    let mut calls = 0;
    for other in &abc.bodies {
        if other.method == script.init { continue; }
        let insns = decode(&other.code)?;
        if other.method == inst.iinit {
            // There are no source locals or other lexical scopes capable of
            // shadowing a file-local spelling in this exact constructor.
            let ctor: Vec<_> = insns.iter().map(|i| i.name).collect();
            let prefix = ["getlocal0", "pushscope", "getlocal0", "constructsuper",
                "getlex", "getglobalscope", "call"];
            if !matches!(ctor.strip_prefix(&prefix), Some(["returnvoid"] | ["pop", "returnvoid"]))
                || insns[3].values != [0] { return None; }
        }
        for (i, ins) in insns.iter().enumerate() {
            if ins.name == "newfunction" && ins.values == [i64::from(method)] { return None; }
            if !opcode_def(ins.op)?.operands.iter().zip(&ins.values).any(|(kind, value)|
                *kind == Operand::Multiname && *value == i64::from(slot.name)) { continue; }
            let sequence = insns.get(i..i + 4)?;
            if other.method != inst.iinit || ins.name != "getlex"
                || sequence[1].name != "getglobalscope" || sequence[2].name != "call"
                || sequence[2].values != [0] || !matches!(sequence[3].name,"pop" | "returnvoid") { return None; }
            calls += 1;
        }
    }
    (calls > 0).then(|| FilePrivateFunction { owner, qname: slot.name, method, name: name.into() })
}

enum PrivateInitializer {
    Function(u32),
    Integer(i64),
}

struct PrivateBinding {
    owner: Option<usize>,
    qname: u32,
    name: String,
    initializer: PrivateInitializer,
}

// ASC and the AIR compiler use different private namespace names and
// initialization orders. Require the actual script slot and its assignment,
// not just a package name that resembles a compiler-generated identifier.
fn script_private_binding(
    abc: &Abc,
    script: &swfdec_abc::model::ScriptInfo,
) -> Option<PrivateBinding> {
    use swfdec_abc::model::{mn_kind, ns_kind};
    if let Some(f) = file_private_function(abc, script) {
        return Some(PrivateBinding {
            owner: Some(f.owner), qname: f.qname, name: f.name,
            initializer: PrivateInitializer::Function(f.method),
        });
    }
    let classes = script_class_indices(abc, script);
    let owner = primary_script_class(abc, &classes);
    let owner_name = if let Some(index) = owner {
        if classes.len() + 1 != script.traits.len() { return None; }
        simple_name(abc, abc.instances[index].name)
    } else {
        let [public, _] = script.traits.as_slice() else { return None };
        if public.kind & 7 != trait_kind::METHOD
            || abc.pool.namespace(abc.pool.multiname(public.name)?.ns)?.kind != ns_kind::PACKAGE
        { return None; }
        simple_name(abc, public.name)
    };
    let slot = script.traits.iter().find(|t| matches!(t.data, TraitData::Slot { .. }))?;
    let TraitData::Slot { type_index, value_index: 0, .. } = slot.data else { return None };
    let mn = abc.pool.multiname(slot.name)?;
    let ns = abc.pool.namespace(mn.ns)?;
    if mn.kind != mn_kind::QNAME || ns.kind != ns_kind::PRIVATE { return None; }
    for &index in &slot.metadata {
        if abc.pool.string(abc.metadatas.get(index as usize)?.name)? != "__go_to_definition_help" {
            return None;
        }
    }
    let name = abc.pool.string(mn.name)?;
    let uri = abc.pool.string(ns.name)?;
    let air = uri.strip_prefix("FilePrivateNS:") == Some(&owner_name);
    if !air && !uri.strip_prefix(&format!("{owner_name}.as$"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    if !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$'))
        || owner_name == name { return None; }
    if let Some(index) = owner {
        if abc.instances[index].traits.iter().chain(&abc.classes.get(index)?.traits)
            .any(|t| simple_name(abc, t.name) == name) { return None; }
    }
    let body = abc.bodies.get(body_ix_for(abc, script.init)?)?;
    if !body.exceptions.is_empty() || !body.traits.is_empty() { return None; }
    let mut code = crate::insn::decode_insns(&body.code).ok()?;
    code.retain(|op| !matches!(op.name, "debugfile" | "debug" | "debugline"));
    let mut ops = code.as_slice();
    let [local, scope, tail @ ..] = ops else { return None };
    if local.name != "getlocal0" || scope.name != "pushscope" { return None; }
    ops = tail;
    let mut initializer = None;
    let mut pending = classes;
    while let [first, ..] = ops {
        if first.name == "returnvoid" && ops.len() == 1 { break; }
        let end = ops.iter().position(|i| matches!(i.name, "initproperty" | "setproperty"))?;
        let (segment, tail) = ops.split_at(end + 1);
        ops = tail;
        let (store, init) = segment.split_last()?;
        let dest = *store.values.first()? as u32;
        if dest != slot.name {
            let pos = pending.iter().position(|&ix| abc.instances[ix].name == dest)?;
            let ix = pending.remove(pos);
            if !matches!(init, [.., new, pop] if new.name == "newclass"
                && new.values == [ix as i64] && pop.name == "popscope")
                || init.iter().any(|i| !matches!(i.name, "findpropstrict" | "getscopeobject"
                    | "getlex" | "getproperty" | "pushscope" | "dup" | "newclass" | "popscope"))
            { return None; }
            continue;
        }
        if initializer.is_some() { return None; }
        let target = |i: &crate::insn::Insn| {
            let Some(m) = i.values.first().and_then(|&v| abc.pool.multiname(v as u32)) else { return false };
            m.name == mn.name && (m.ns == mn.ns ||
                abc.pool.ns_set(m.ns_set).is_some_and(|s| s.ns == [mn.ns]))
        };
        let value = match init {
            [find, val] if find.name == "findpropstrict" && target(find) => val,
            [global, val] if air && global.name == "getglobalscope" => val,
            [val, find, swap] if air && find.name == "findproperty" && target(find)
                && swap.name == "swap" => val,
            _ => return None,
        };
        let n = *value.values.first()?;
        initializer = Some(match (value.name, type_name(abc, type_index).as_str(), slot.kind & 7) {
            ("pushbyte", "int", trait_kind::SLOT) => PrivateInitializer::Integer(n),
            ("newfunction", "Function", trait_kind::CONST) | ("newfunction", "*", trait_kind::SLOT) => {
                let method = u32::try_from(n).ok()?;
                let info = abc.methods.get(method as usize)?;
                // Zero-argument untyped closures use the stricter constructor proof above.
                if type_index == 0 && info.params.is_empty() { return None; }
                body_ix_for(abc, method)?;
                PrivateInitializer::Function(method)
            }
            _ => return None,
        });
    }
    if !pending.is_empty() || ops.len() != 1 { return None; }
    Some(PrivateBinding { owner, qname: slot.name, name: name.into(), initializer: initializer? })
}

fn script_class_indices(abc: &Abc, script: &swfdec_abc::model::ScriptInfo) -> Vec<usize> {
    script.traits.iter().filter_map(|t| match t.data {
        TraitData::Class { class_info, .. } if (class_info as usize) < abc.instances.len()
            => Some(class_info as usize),
        _ => None,
    }).collect()
}

fn public_script_class(abc: &Abc, index: usize) -> bool {
    abc.pool.multiname(abc.instances[index].name)
        .and_then(|mn| abc.pool.namespace(mn.ns))
        .is_some_and(|ns| ns.kind == swfdec_abc::model::ns_kind::PACKAGE)
}

fn primary_script_class(abc: &Abc, classes: &[usize]) -> Option<usize> {
    classes.iter().copied().find(|&ix| public_script_class(abc, ix))
        .or_else(|| classes.first().copied())
}

/// Lists the exported filenames from ABC metadata without decompiling bodies.
pub fn source_paths(abc: &Abc, engine: As3Engine) -> Vec<String> {
    Layout::new(abc, engine).paths()
}

/// Renders only the requested file, preserving the normal engine's context,
/// including private helpers, script traits and the other ABCs in the movie.
pub fn render_source_file(
    abc: &Abc, player: &PlayerTraits, engine: As3Engine, all_abcs: &[&Abc],
    metadata: Option<&SwfMovieMetadata>, path: &str,
) -> As3ClassExport {
    render_source_matching(abc, player, engine, all_abcs, metadata, Some(&|name| name == path))
}

/// Resolve a selected class to the source file that contains it.
pub fn source_path_for_class(abc: &Abc, engine: As3Engine, index: usize) -> Option<String> {
    abc.instances.get(index)?;
    if engine == As3Engine::Legacy {
        return Layout::new(abc, engine).classes.remove(&index);
    }
    for script in &abc.scripts {
        let classes = script_class_indices(abc, script);
        if classes.contains(&index) {
            let owner = if public_script_class(abc, index) {
                index
            } else {
                primary_script_class(abc, &classes)?
            };
            return Layout::new(abc, engine).classes.remove(&owner);
        }
    }
    None
}

/// Select paths before decompilation, retaining normal export order and diagnostics
/// for the selected files. Movie context still includes the full ABC set.
pub fn render_source_matching(
    abc: &Abc, player: &PlayerTraits, engine: As3Engine, all_abcs: &[&Abc],
    metadata: Option<&SwfMovieMetadata>, filter: Option<&dyn Fn(&str) -> bool>,
) -> As3ClassExport {
    let mut result = render_abc_sources(abc, player, engine, all_abcs, metadata, filter);
    source_layout::resolve_movie_paths(&mut result, abc, engine, all_abcs);
    result
}

/// Render into an independent source root using the local names from
/// source_paths. Other ABCs still supply constants, owners and namespaces.
pub fn render_abc_sources(
    abc: &Abc, player: &PlayerTraits, engine: As3Engine, all_abcs: &[&Abc],
    metadata: Option<&SwfMovieMetadata>, filter: Option<&dyn Fn(&str) -> bool>,
) -> As3ClassExport {
    match engine {
        As3Engine::Legacy => render_abc_filtered(abc, player, filter),
        As3Engine::Fd => {
            let mut player = player.clone();
            // Index public return types for calls on a freshly constructed
            // instance from another DoABC. Never choose between duplicate owners.
            if all_abcs.len() > 1 {
                let mut seen = std::collections::HashSet::new();
                let referenced: std::collections::HashSet<_> = abc.pool.strings.iter().map(String::as_str).collect();
                let types = std::sync::Arc::make_mut(&mut player.movie_types);
                let methods = std::sync::Arc::make_mut(&mut player.movie_returns);
                let arity = std::sync::Arc::make_mut(&mut player.movie_arity);
                let strings = std::sync::Arc::make_mut(&mut player.static_string_params);
                for source in all_abcs {
                    for (index, inst) in source.instances.iter().enumerate() {
                        if !source.pool.multiname(inst.name)
                            .and_then(|mn| source.pool.string(mn.name))
                            .is_some_and(|n| referenced.contains(n)) { continue; }
                        let name = type_name(source, inst.name);
                        if source.pool.multiname(inst.name).and_then(|mn| source.pool.namespace(mn.ns))
                            .is_some_and(|ns| ns.kind == swfdec_abc::model::ns_kind::PACKAGE) {
                            types.insert(name.clone());
                        }
                        if !seen.insert(name.clone()) {
                            methods.remove(&name);
                            arity.remove(&name);
                            strings.remove(&name);
                            continue;
                        }
                        if std::ptr::eq(*source, abc) { continue; }
                        if let Some(class) = source.classes.get(index).filter(|_| types.contains(&name)) {
                            for t in &class.traits {
                                let TraitData::Method { method_info, .. } = t.data else { continue };
                                if t.kind & 7 != trait_kind::METHOD || !source.pool.multiname(t.name)
                                    .and_then(|mn| source.pool.namespace(mn.ns))
                                    .is_some_and(|ns| ns.kind == swfdec_abc::model::ns_kind::PACKAGE
                                        && source.pool.string(ns.name).unwrap_or_default().is_empty())
                                { continue; }
                                let key = simple_name(source, t.name);
                                if !referenced.contains(key.as_str()) { continue; }
                                let Some(method) = source.methods.get(method_info as usize) else { continue };
                                let positions: Vec<_> = method.params.iter().enumerate()
                                    .filter_map(|(i, &ty)| (type_name(source, ty) == "String").then_some(i))
                                    .collect();
                                if !positions.is_empty() {
                                    strings.entry(name.clone()).or_default().insert(key, positions);
                                }
                            }
                        }
                        for t in &inst.traits {
                            let TraitData::Method { method_info, .. } = t.data else { continue };
                            if t.kind & 7 != trait_kind::METHOD || !source.pool.multiname(t.name)
                                .and_then(|mn| source.pool.namespace(mn.ns))
                                .is_some_and(|ns| ns.kind == swfdec_abc::model::ns_kind::PACKAGE)
                            {
                                continue;
                            }
                            let Some(method) = source.methods.get(method_info as usize) else { continue };
                            if source.pool.multiname(t.name).and_then(|mn| source.pool.namespace(mn.ns))
                                .is_some_and(|ns| source.pool.string(ns.name).unwrap_or_default().is_empty())
                                && referenced.contains(simple_name(source, t.name).as_str())
                            {
                                let min = method.params.len().saturating_sub(method.options.len());
                                let max = if method.flags & 0x05 == 0 { method.params.len() } else { usize::MAX };
                                arity.entry(name.clone()).or_default().insert(simple_name(source, t.name), min..=max);
                            }
                            let ty = type_name(source, method.return_type);
                            if matches!(ty.as_str(), "int" | "uint" | "Number" | "Boolean") {
                                methods.entry(name.clone()).or_default().insert(simple_name(source, t.name), ty);
                            }
                        }
                    }
                }
            }
            if abc.pool.multinames.iter().any(|m| m.kind == swfdec_abc::model::mn_kind::RTQNAME)
                || abc.pool.namespaces.iter().any(|ns| ns.kind == swfdec_abc::model::ns_kind::NAMESPACE
                    && abc.pool.string(ns.name).is_some_and(|uri| uri.contains(':') && !uri.contains('/')))
            {
                let interfaces = std::sync::Arc::make_mut(&mut player.movie_interfaces);
                for source in all_abcs {
                    for inst in source.instances.iter().filter(|inst| inst.flags & 4 != 0) {
                        let (pkg, name) = qname_parts(source, inst.name);
                        let key = if pkg.is_empty() { name } else { format!("{pkg}.{name}") };
                        interfaces.entry(key).or_default().extend(inst.traits.iter()
                            .map(|t| simple_name(source, t.name)));
                    }
                }
            }
            player.custom_members = std::sync::Arc::new(custom_member_bindings(abc, all_abcs));
            let export = fd_class::render_abc_fd_filtered(
                abc, &player, &static_const_traits(all_abcs.iter().copied()),
                &static_getlex_owners(all_abcs.iter().copied()), metadata,
                &namespace_aliases(all_abcs.iter().copied()), filter,
            );
            As3ClassExport { files: export.files, diagnostics: export.diagnostics }
        }
    }
}

// Map colliding traits to their namespace declarations across DoABC
// boundaries. An ambiguous URI must not select an arbitrary import.
fn custom_member_bindings(abc: &Abc, all: &[&Abc]) -> std::collections::HashMap<u32, String> {
    use swfdec_abc::model::ns_kind;
    let mut collisions = std::collections::HashSet::new();
    let mut candidates = Vec::new();
    for (inst, class) in abc.instances.iter().zip(&abc.classes) {
        if inst.flags & 4 != 0 { continue; }
        for traits in [&inst.traits, &class.traits] {
            for t in traits {
                let Some(mn) = abc.pool.multiname(t.name) else { continue };
                let Some(ns) = abc.pool.namespace(mn.ns) else { continue };
                let Some(uri) = abc.pool.string(ns.name) else { continue };
                // AIR can encode a declared namespace as PackageInternalNs("pkg:alias").
                if uri.is_empty() || !(matches!(ns.kind, ns_kind::NAMESPACE | ns_kind::EXPLICIT)
                    || ns.kind == ns_kind::PACKAGE_INTERNAL && uri.contains(':')) { continue; }
                candidates.push((t.name, uri));
                if traits.iter().any(|other| abc.pool.multiname(other.name)
                    .is_some_and(|m| m.ns != mn.ns && m.name == mn.name))
                {
                    collisions.insert(uri);
                }
            }
        }
    }
    let mut bindings = std::collections::HashMap::new();
    if collisions.is_empty() { return bindings; }
    let mut aliases = std::collections::HashMap::new();
    for other in all {
        for t in other.scripts.iter().flat_map(|script| &script.traits) {
            let TraitData::Slot { value_kind, value_index, .. } = t.data else { continue };
            if !matches!(value_kind, ns_kind::NAMESPACE | ns_kind::EXPLICIT | ns_kind::PACKAGE_INTERNAL)
                || !other.pool.multiname(t.name).and_then(|mn| other.pool.namespace(mn.ns))
                    .is_some_and(|ns| ns.kind == ns_kind::PACKAGE) { continue; }
            let Some(uri) = other.pool.namespace(value_index).and_then(|ns| other.pool.string(ns.name))
                else { continue };
            let (pkg, name) = qname_parts(other, t.name);
            if matches!(name.as_str(), "flash_proxy" | "mx_internal") { continue; }
            let full = if pkg.is_empty() { name } else { format!("{pkg}.{name}") };
            aliases.entry(uri).and_modify(|alias: &mut Option<String>| {
                if alias.as_ref() != Some(&full) { *alias = None; }
            }).or_insert(Some(full));
        }
    }
    for (mn, uri) in candidates {
        if !collisions.contains(uri) { continue; }
        if let Some(Some(alias)) = aliases.get(uri) { bindings.insert(mn, alias.clone()); }
    }
    bindings
}

fn namespace_aliases<'a>(abcs: impl IntoIterator<Item = &'a Abc>) -> NamespaceAliases {
    use swfdec_abc::model::TraitData;

    let mut aliases = NamespaceAliases::new();
    for abc in abcs {
        let mut add_traits = |traits: &[swfdec_abc::model::Trait]| {
            for trait_ in traits {
                let TraitData::Slot {
                    value_index,
                    value_kind,
                    ..
                } = &trait_.data
                else {
                    continue;
                };
                if !matches!(*value_kind, 0x05 | 0x08 | 0x16 | 0x17 | 0x18 | 0x19 | 0x1A)
                    || *value_index == 0
                {
                    continue;
                }
                let Some(namespace) = abc.pool.namespace(*value_index) else {
                    continue;
                };
                let uri = abc.pool.string(namespace.name).unwrap_or("");
                let Some(multiname) = abc.pool.multiname(trait_.name) else {
                    continue;
                };
                let alias = abc.pool.string(multiname.name).unwrap_or("");
                if !uri.is_empty() && !alias.is_empty() {
                    aliases
                        .entry(uri.to_string())
                        .or_insert_with(|| alias.to_string());
                }
            }
        };
        for script in &abc.scripts {
            add_traits(&script.traits);
        }
        for instance in &abc.instances {
            add_traits(&instance.traits);
        }
        for class in &abc.classes {
            add_traits(&class.traits);
        }
    }
    aliases
}

fn static_getlex_owners<'a>(abcs: impl IntoIterator<Item = &'a Abc>) -> StaticGetLexOwners {
    use std::collections::{HashMap, HashSet};

    let mut candidates: HashMap<String, HashSet<String>> = HashMap::new();
    for abc in abcs {
        for (class_index, instance) in abc.instances.iter().enumerate() {
            let (_, class_name) = qname_parts(abc, instance.name);
            let Some(class) = abc.classes.get(class_index) else {
                continue;
            };
            for trait_ in &class.traits {
                if trait_.kind & 0x0f != trait_kind::SLOT {
                    continue;
                }
                let Some(multiname) = abc.pool.multiname(trait_.name) else {
                    continue;
                };
                let Some(member_name) = abc.pool.string(multiname.name) else {
                    continue;
                };
                // A trait namespace describes access to the member. It
                // is never the package of its declaring class (private URIs
                // can even start with a colon).
                // A private slot is never an external lexical binding.
                if abc.pool.namespace(multiname.ns)
                    .is_none_or(|ns| ns.kind == swfdec_abc::model::ns_kind::PRIVATE)
                {
                    continue;
                }
                let (package, _) = qname_parts(abc, instance.name);
                let owner = if package.is_empty() {
                    class_name.clone()
                } else {
                    format!("{package}.{class_name}")
                };
                candidates
                    .entry(member_name.to_string())
                    .or_default()
                    .insert(owner);
            }
        }
    }

    candidates
        .into_iter()
        .filter_map(|(name, owners)| {
            (owners.len() == 1).then(|| (name, owners.into_iter().next().unwrap()))
        })
        .collect()
}

fn static_const_traits<'a>(abcs: impl IntoIterator<Item = &'a Abc>) -> StaticConstTraits {
    use std::collections::{HashMap, HashSet};

    let mut classes = Vec::new();
    let mut owners_by_short_name: HashMap<String, HashSet<String>> = HashMap::new();
    for abc in abcs {
        for (index, instance) in abc.instances.iter().enumerate() {
            let (package, short_name) = qname_parts(abc, instance.name);
            let owner = if package.is_empty() {
                short_name.clone()
            } else {
                format!("{package}.{short_name}")
            };
            owners_by_short_name
                .entry(short_name.clone())
                .or_default()
                .insert(owner.clone());
            let properties = abc
                .classes
                .get(index)
                .into_iter()
                .flat_map(|class| &class.traits)
                .filter_map(|trait_| {
                    (trait_.kind & 0x0f == trait_kind::CONST
                        && matches!(
                            &trait_.data,
                            TraitData::Slot { value_index, .. } if *value_index != 0
                        ))
                    .then(|| simple_name(abc, trait_.name))
                })
                .collect::<Vec<_>>();
            classes.push((owner, short_name, properties));
        }
    }

    let mut result = StaticConstTraits::new();
    for (owner, short_name, properties) in classes {
        for property in properties {
            result.insert((owner.clone(), property.clone()));
            if owners_by_short_name
                .get(&short_name)
                .is_some_and(|owners| owners.len() == 1)
            {
                result.insert((short_name.clone(), property));
            }
        }
    }
    // The playerglobal ABC is not embedded in a SWF. Keep the event constants
    // used by compiler-generated string-switch dispatches visible to the FD
    // graph recognizer, as they are compile-time constants in FFDec's player
    // trait index.
    for (owner, short_name, properties) in [
        (
            "flash.events.MouseEvent",
            "MouseEvent",
            &["MOUSE_DOWN", "ROLL_OVER", "MOUSE_UP", "ROLL_OUT"][..],
        ),
        ("flash.events.Event", "Event", &["MOUSE_LEAVE"][..]),
    ] {
        for property in properties {
            result.insert((owner.to_string(), (*property).to_string()));
            result.insert((short_name.to_string(), (*property).to_string()));
        }
    }
    result
}

fn simple_name(abc: &Abc, mn_index: u32) -> String {
    match abc.pool.multiname(mn_index) {
        Some(mn) => abc.pool.string(mn.name).unwrap_or("").to_string(),
        None => format!("#{mn_index}"),
    }
}

pub(crate) fn type_name(abc: &Abc, mn_index: u32) -> String {
    // Malformed ABCs may contain recursive TypeNames or repeatedly reference
    // the same nested generic. Bound both the depth and total expansion.
    type_name_bounded(abc, mn_index, 0, &mut 256)
}

fn type_name_bounded(abc: &Abc, mn_index: u32, depth: usize, budget: &mut usize) -> String {
    if mn_index == 0 || depth >= 32 || *budget == 0 {
        return "*".to_string();
    }
    *budget -= 1;
    if let Some(mn) = abc.pool.multiname(mn_index) {
        // Vector.<T> generic (TypeName)
        if mn.kind == swfdec_abc::model::mn_kind::TYPENAME {
            let base = abc
                .pool
                .multiname(mn.qname)
                .and_then(|q| abc.pool.string(q.name))
                .unwrap_or("Vector")
                .to_string();
            let base = base.split('$').next().unwrap_or(&base).to_string();
            if mn.params.len() > *budget {
                return "*".to_string();
            }
            let params: Vec<String> = mn
                .params
                .iter()
                .map(|&p| type_name_bounded(abc, p, depth + 1, budget))
                .collect();
            if params.is_empty() {
                return base;
            }
            return format!("{base}.<{}>", params.join(", "));
        }
    }
    match abc.pool.multiname(mn_index) {
        Some(mn) => {
            let name = abc.pool.string(mn.name).unwrap_or("*").to_string();
            if matches!(
                mn.kind,
                swfdec_abc::model::mn_kind::QNAME | swfdec_abc::model::mn_kind::QNAMEA
            ) {
                if let Some(ns) = abc.pool.namespace(mn.ns) {
                    // The URI of a private helper identifies its defining
                    // script, not an importable package.
                    if ns.kind == swfdec_abc::model::ns_kind::PRIVATE
                        && abc.instances.iter().any(|instance| instance.name == mn_index)
                    {
                        return name;
                    }
                    let pkg = abc.pool.string(ns.name).unwrap_or("");
                    if !pkg.is_empty() {
                        return format!("{pkg}.{name}");
                    }
                }
            }
            name
        }
        None => "*".to_string(),
    }
}

/// QName parts: (package, bare name). Non-QName kinds yield ("", rendered).
fn qname_parts(abc: &Abc, mn_index: u32) -> (String, String) {
    let Some(mn) = abc.pool.multiname(mn_index) else {
        return (String::new(), format!("#{mn_index}"));
    };
    let name = abc.pool.string(mn.name).unwrap_or("").to_string();
    let pkg = if matches!(
        mn.kind,
        swfdec_abc::model::mn_kind::QNAME | swfdec_abc::model::mn_kind::QNAMEA
    ) {
        abc.pool
            .namespace(mn.ns)
            .and_then(|ns| abc.pool.string(ns.name))
            .unwrap_or("")
            .to_string()
    } else {
        String::new()
    };
    (pkg, name)
}

#[path = "flex_states.rs"]
mod flex_states;

fn render_class_metadata(abc: &Abc, instance_ix: usize) -> Vec<String> {
    let metadata = abc
        .scripts
        .iter()
        .flat_map(|script| &script.traits)
        .find_map(|trait_| match &trait_.data {
            TraitData::Class { class_info, .. } if *class_info as usize == instance_ix => {
                Some(&trait_.metadata)
            }
            _ => None,
        });
    let Some(indices) = metadata else {
        return Vec::new();
    };
    indices
        .iter()
        .filter_map(|index| {
            let entry = abc.metadatas.get(*index as usize)?;
            let name = abc.pool.string(entry.name)?;
            let args: Vec<String> = entry
                .keys
                .iter()
                .zip(&entry.values)
                .filter_map(|(key, value)| {
                    let value = abc.pool.string(*value)?;
                    let value = format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""));
                    let key = abc.pool.string(*key).unwrap_or("");
                    Some(if key.is_empty() {
                        value
                    } else {
                        format!("{key}={value}")
                    })
                })
                .collect();
            if args.is_empty() {
                Some(format!("   [{name}]\n"))
            } else {
                Some(format!("   [{name}({})]\n", args.join(", ")))
            }
        })
        .collect()
}

/// AS3 access modifier from the trait-name namespace kind (FFDec mapping:
/// PrivateNs → private, ProtectedNs → protected, PublicNs/Explicit → public,
/// package namespaces → internal, unknown → public).
fn access_modifier(abc: &Abc, mn_index: u32) -> &'static str {
    let Some(mn) = abc.pool.multiname(mn_index) else {
        return "public ";
    };
    let Some(ns) = abc.pool.namespace(mn.ns) else {
        return "public ";
    };
    // user namespaces (mx_internal): rendered as their conventional
    // modifier with a file-level `use namespace`
    if matches!(ns.kind, 0x08 | 0x19) {
        if let Some(uri) = abc.pool.string(ns.name) {
            if uri == "http://www.adobe.com/2006/actionscript/flash/proxy" {
                return "flash_proxy ";
            }
            if uri.contains("mx/internal") {
                return "mx_internal ";
            }
        }
    }
    match ns.kind {
        0x05 => "private ",                 // PrivateNs
        0x18 | 0x19 | 0x1A => "protected ", // Protected / static-protected namespace
        0x23 | 0x24 => "public ",           // PublicNs / Explicit
        0x17 | 0x22 => "internal ",         // PackageInternalNs
        _ => "public ",
    }
}

/// Constant-kind byte → AS3 literal (FFDec ValueKind table: Utf8=0x01,
/// Int=0x03, UInt=0x04, Double=0x06, namespaces 0x05/0x08/0x16–0x1A,
/// False=0x0A, True=0x0B, Null=0x0C, Undefined=0x00).
pub(crate) fn literal_from_kind(abc: &Abc, kind: u8, index: u32) -> Option<String> {
    Some(match kind {
        0x01 => {
            let s = abc.pool.string(index)?;
            format!("\"{}\"", crate::fd::render::escape_action_script_string(s))
        }
        0x03 => format!("{}", abc.pool.int(index)?),
        0x04 => format!("{}", abc.pool.uint(index)?),
        0x06 => {
            let v = abc.pool.double(index)?;
            if v.is_infinite() {
                if v.is_sign_negative() { "-Infinity" } else { "Infinity" }.to_owned()
            } else if v == v.trunc() && v.abs() < 1e15 {
                format!("{}", v as i64)
            } else {
                format!("{v}")
            }
        }
        0x0A => "false".to_string(),
        0x0B => "true".to_string(),
        0x0C => "null".to_string(),
        0x00 => "undefined".to_string(),
        0x05 | 0x08 | 0x16 | 0x17 | 0x18 | 0x19 | 0x1A => {
            let uri = abc
                .pool
                .namespace(index)
                .and_then(|ns| abc.pool.string(ns.name))
                .unwrap_or("");
            format!("\"{uri}\"")
        }
        _ => return None,
    })
}

fn fd_usable_binding_name(name: &str) -> bool {
    use crate::fd::names::{is_reserved_word2, is_valid_name};
    is_valid_name(true, name) && !is_reserved_word2(name) && !name.starts_with("_loc")
        && !matches!(
            name,
            "Boolean" | "int" | "uint" | "Number" | "String" | "Object" | "Array"
                | "Function" | "Class" | "XML" | "XMLList" | "RegExp" | "Vector"
        )
}

/// ABC parameter metadata is optional and may contain duplicate names or
/// method paths, not identifiers. Keep signature and register users in sync.
fn fd_parameter_names(abc: &Abc, method_info: u32) -> Vec<String> {
    let Some(method) = abc.methods.get(method_info as usize) else { return Vec::new() };
    let mut used = std::collections::HashSet::new();
    if let Some(ix) = body_ix_for(abc, method_info) {
        let body = &abc.bodies[ix];
        if let Ok(insns) = crate::insn::decode_insns(&body.code) {
            for instruction in insns.iter().filter(|i| matches!(i.name, "findpropstrict" | "getlex")) {
                let Some(index) = instruction.values.first().and_then(|i| u32::try_from(*i).ok()) else { continue };
                if body.traits.iter().any(|trait_| trait_.name == index) {
                    continue;
                }
                if let Some(name) = abc.pool.multiname(index).and_then(|mn| abc.pool.string(mn.name)) {
                    used.insert(name.to_owned());
                }
            }
        }
    }
    if method.flags & 1 != 0 { used.insert("arguments".to_owned()); }
    if method.flags & 4 != 0 { used.insert("rest".to_owned()); }
    let mut out: Vec<_> = (0..method.params.len()).map(|i| {
        let name = abc.pool.string(*method.param_names.get(i)?)?;
        (fd_usable_binding_name(name) && used.insert(name.to_owned())).then(|| name.to_owned())
    }).collect();
    for (i, slot) in out.iter_mut().enumerate() {
        if slot.is_some() { continue; }
        let mut generated = format!("param{}", i + 1);
        while !used.insert(generated.clone()) {
            generated.insert(0, '_');
        }
        *slot = Some(generated);
    }
    out.into_iter().flatten().collect()
}

#[test]
fn fd_parameter_names_preserve_valid_names_and_resolve_collisions() {
    let mut abc = Abc::default();
    abc.pool.strings = vec!["x.y:Method/path".into(), "param1".into(), "while".into()];
    let mi = swfdec_abc::model::MethodInfo {
        params: vec![0; 5],
        return_type: 0,
        name: 0,
        flags: 0x80,
        options: vec![],
        param_names: vec![1, 2, 2, 3, 0],
    };
    abc.methods.push(mi);
    assert_eq!(fd_parameter_names(&abc, 0), ["_param1", "param1", "param3", "param4", "param5"]);
}

fn method_signature(abc: &Abc, method_info: u32, fd_identifiers: bool) -> (String, String) {
    let mi = abc.methods.get(method_info as usize);
    let mut params = Vec::new();
    let mut ret = "*".to_string();
    if let Some(m) = mi {
        ret = type_name(abc, m.return_type);
        let options_from = m.params.len().saturating_sub(m.options.len());
        let fd_names = fd_identifiers.then(|| fd_parameter_names(abc, method_info));
        for (i, p) in m.params.iter().enumerate() {
            let pt = type_name(abc, *p);
            let pn = m
                .param_names
                .get(i)
                .and_then(|ix| abc.pool.string(*ix))
                .unwrap_or("")
                .to_string();
            let pn = if let Some(fd_names) = &fd_names {
                fd_names[i].clone()
            } else if pn.is_empty() {
                format!("param{}", i + 1)
            } else {
                pn
            };
            // Optional defaults (FFDec renders ` = <literal>`).
            let default = if i >= options_from {
                m.options
                    .get(i - options_from)
                    .and_then(|o| literal_from_kind(abc, o.kind, o.value))
            } else {
                None
            };
            params.push(match default {
                Some(d) => format!("{pn}:{pt} = {d}"),
                None => format!("{pn}:{pt}"),
            });
        }
        if m.flags & 0x04 != 0 {
            params.push("... rest".to_string());
        }
    }
    (params.join(", "), ret)
}

fn body_ix_for(abc: &Abc, method_info: u32) -> Option<usize> {
    abc.bodies.iter().position(|b| b.method == method_info)
}

/// FFDec ConvertData folding (AVM2Code.toGraphTargetItems): scanning the
/// initializer's top-level statements in order, `this.X = <creation>`
/// assignments move to X's declaration. Only creation expressions
/// (`new Array()`, object literals, `new Cls()`) fold — constant
/// assignments like `selected = 0` stay in the body. Local-register stores
/// are skipped; the first call/super/control-flow statement stops the scan
/// (FFDec: "stop once the real constructor body starts").
fn extract_creations(
    abc: &Abc,
    stmts: &mut Vec<crate::expr::Stmt>,
    traits: &[swfdec_abc::model::Trait],
    is_static: bool,
    folded: &mut std::collections::HashMap<String, String>,
) {
    use crate::expr::{Expr, Stmt};
    let mut removed: Vec<usize> = Vec::new();
    if std::env::var("TSD_DEBUG_FOLD").is_ok() {
        eprintln!("[extract] n_stmts={}", stmts.len());
        for (i, st) in stmts.iter().enumerate() {
            eprintln!(
                "  [{i}] {}",
                match st {
                    Stmt::Expr(e) => format!("Expr {}", e.to_source()),
                    other => format!("{:?}", other).chars().take(60).collect::<String>(),
                }
            );
        }
    }
    for (i, stmt) in stmts.iter().enumerate() {
        match stmt {
            // local-register stores don't stop the scan
            Stmt::Expr(Expr::BinOp("=", lhs, _)) if matches!(**lhs, Expr::Local(_)) => {}
            // field init: maybe fold
            Stmt::Expr(Expr::BinOp("=", target, value)) => {
                // instance: this.X = … (this folds to Local(0)); static:
                // Class.X = …
                let Expr::Prop(obj_base, name) = &**target else {
                    break;
                };
                let owner_ok = if is_static {
                    matches!(
                        &**obj_base,
                        Expr::Prop(inner, _)
                            if matches!(**inner, Expr::This | Expr::Local(0) | Expr::Name(_))
                    )
                } else {
                    matches!(**obj_base, Expr::This | Expr::Local(0))
                };
                if !owner_ok {
                    break;
                }
                if !matches!(
                    &**value,
                    Expr::NewArray(_)
                        | Expr::NewObject(_)
                        | Expr::Construct(..)
                        | Expr::NewExpr(..)
                ) {
                    continue;
                }
                // only slots of this class without a pool default
                let is_plain_slot = traits.iter().any(|t| {
                    simple_name(abc, t.name) == *name
                        && matches!(t.kind & 0x07, trait_kind::SLOT | trait_kind::CONST)
                        && match &t.data {
                            TraitData::Slot { value_index, .. } => *value_index == 0,
                            _ => false,
                        }
                });
                if is_plain_slot && !folded.contains_key(name) {
                    folded.insert(name.clone(), value.to_source());
                    removed.push(i);
                }
            }
            Stmt::VarDecl(_) => {}
            // super(), calls, control flow: real constructor body begins
            _ => break,
        }
    }
    for i in removed.into_iter().rev() {
        stmts.remove(i);
    }
}

/// FFDec ConvertData for class initializers: every top-level
/// `Class.X = <value>` assignment folds into X's declaration — the value
/// may be any expression (calls, constructions, literals). Values
/// referencing method locals (registers) do NOT fold.
fn extract_static_inits(
    abc: &Abc,
    stmts: &mut Vec<crate::expr::Stmt>,
    traits: &[swfdec_abc::model::Trait],
    folded: &mut std::collections::HashMap<String, String>,
) {
    use crate::expr::{Expr, Stmt};
    let mut removed: Vec<usize> = Vec::new();
    for (i, stmt) in stmts.iter().enumerate() {
        let Stmt::Expr(Expr::BinOp("=", target, value)) = stmt else {
            break;
        };
        // cinit shape: `findproperty QName` unwraps to Name(n), so the
        // target is Prop(Name(n), name) with n == name — normalize to name
        let name = match &**target {
            Expr::Prop(obj_base, name) => {
                let owner_ok = match &**obj_base {
                    Expr::This | Expr::Local(0) => true,
                    Expr::Name(n) => n.rsplit('.').next() == Some(name.as_str()),
                    Expr::Prop(inner, _) => {
                        matches!(**inner, Expr::This | Expr::Local(0) | Expr::Name(_))
                    }
                    _ => false,
                };
                if !owner_ok {
                    break;
                }
                name.clone()
            }
            _ => break,
        };
        if references_local(value) {
            continue;
        }
        let is_plain_slot = traits.iter().any(|t| {
            simple_name(abc, t.name) == *name
                && matches!(t.kind & 0x07, trait_kind::SLOT | trait_kind::CONST)
        });
        if is_plain_slot && !folded.contains_key(&name) {
            // static context: `this.X` references resolve to the class
            // object — strip the prefix (FFDec renders bare names)
            let src = value.to_source().replace("this.", "");
            folded.insert(name.clone(), src);
            removed.push(i);
        }
    }
    for i in removed.into_iter().rev() {
        stmts.remove(i);
    }
}

/// Does this expression read a local register? (Closure-free static init
/// values must not depend on method locals.)
fn references_local(e: &crate::expr::Expr) -> bool {
    match e {
        Expr::Local(_) => true,
        Expr::BinOp(_, a, b) | Expr::Index(a, b) | Expr::In(a, b) => {
            references_local(a) || references_local(b)
        }
        Expr::Prop(base, _)
        | Expr::UnOp(_, base)
        | Expr::PostOp(_, base)
        | Expr::TypeOf(base)
        | Expr::As(base, _)
        | Expr::Is(base, _) => references_local(base),
        Expr::Call(f, args) | Expr::NewExpr(f, args) => {
            references_local(f) || args.iter().any(references_local)
        }
        Expr::Construct(_, args) | Expr::NewArray(args) => args.iter().any(references_local),
        Expr::CallSuper(_, args) => args.iter().any(references_local),
        Expr::Ternary(c, a, b) => references_local(c) || references_local(a) || references_local(b),
        _ => false,
    }
}

/// Scaleform timeline handlers: `frameN` methods are exported via the
/// timeline Script Layer, not as class members (FFDec hides them too).
fn is_timeline_handler(name: &str) -> bool {
    match name.strip_prefix("frame") {
        Some(rest) => !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()),
        None => false,
    }
}

fn render_trait(
    abc: &Abc,
    t: &swfdec_abc::model::Trait,
    is_interface: bool,
    is_static: bool,
    instance_ix: usize,
    out: &mut String,
    folded: &std::collections::HashMap<String, String>,
    player: &PlayerTraits,
    fd_identifiers: bool,
    method_body: &mut impl FnMut(Option<usize>, usize, bool, usize) -> String,
) {
    let base = t.kind & 0x07;
    let tname = simple_name(abc, t.name);
    // A custom QName and an ordinary method may share the same spelling.
    // Preserve the URI's exported namespace instead of collapsing both to public.
    let custom = player.custom_members.get(&t.name)
        .filter(|_| fd_identifiers && !is_interface)
        .map(|q| format!("{} ", q.rsplit('.').next().unwrap_or(q)));
    // ASC shares the script private namespace between a file-local class
    // and its internal members. Class-private members have a distinct NS.
    let script_internal = fd_identifiers && abc.instances.get(instance_ix)
        .and_then(|i| abc.pool.multiname(i.name))
        .is_some_and(|owner| abc.pool.namespace(owner.ns).is_some_and(|n| n.kind == 0x05)
            && abc.pool.multiname(t.name).is_some_and(|m| m.ns == owner.ns));
    let modifier = if script_internal { "internal " } else {
        custom.as_deref().unwrap_or_else(|| access_modifier(abc, t.name))
    };
    let static_kw = if is_static { "static " } else { "" };
    match &t.data {
        TraitData::Slot {
            type_index,
            value_index,
            value_kind,
            ..
        } => {
            let mut ty = type_name(abc, *type_index);
            if fd_identifiers && abc.pool.multiname(*type_index).is_some_and(|m|
                m.kind == swfdec_abc::model::mn_kind::MULTINAME
                    && abc.pool.ns_set(m.ns_set).is_some_and(|ns| ns.ns.len() == 1)) {
                let qualified = crate::fd::names::Names::new(abc).get_name_with_ns(*type_index, false).to_raw();
                if player.movie_types.contains(&qualified) { ty = qualified; }
            }
            let keyword = if base == trait_kind::CONST {
                "const"
            } else {
                "var"
            };
            // Namespace declarations: `public namespace x = "uri";` (any
            // namespace value kind — FFDec isNamespace()).
            if matches!(*value_kind, 0x05 | 0x08 | 0x16 | 0x17 | 0x18 | 0x19 | 0x1A)
                && *value_index != 0
            {
                let uri = abc
                    .pool
                    .namespace(*value_index)
                    .and_then(|ns| abc.pool.string(ns.name))
                    .unwrap_or("");
                out.push_str(&format!(
                    "      {m}namespace {tname} = \"{uri}\";\n",
                    m = modifier
                ));
                return;
            }
            // Creation expressions folded from iinit/cinit take precedence
            // over the (absent) slot default.
            let default = if let Some(src) = folded.get(&tname) {
                format!(" = {src}")
            } else if *value_index != 0 {
                literal_from_kind(abc, *value_kind, *value_index)
                    .map(|v| format!(" = {v}"))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            out.push_str(&format!(
                "      {m}{sk}{keyword} {tname}:{ty}{default};\n",
                m = modifier,
                sk = static_kw
            ));
        }
        TraitData::Method { method_info, .. }
            if base == trait_kind::METHOD
                || base == trait_kind::GETTER
                || base == trait_kind::SETTER =>
        {
            let prefix = match base {
                t if t == trait_kind::GETTER => "get ",
                t if t == trait_kind::SETTER => "set ",
                _ => "",
            };
            if !is_interface && is_timeline_handler(&tname) {
                // The timeline owns constructor registrations. A normal
                // method that registers frames still needs its targets.
                let referenced = fd_identifiers && abc.instances[instance_ix].traits.iter().any(|other| {
                    let TraitData::Method { method_info, .. } = other.data else { return false };
                    if is_timeline_handler(&simple_name(abc, other.name)) { return false; }
                    let Some(i) = body_ix_for(abc, method_info) else { return false };
                    crate::insn::decode_insns(&abc.bodies[i].code).is_ok_and(|code| {
                        code.iter().any(|op| op.name == "getproperty" && op.values == [t.name as i64])
                            && code.iter().any(|op| op.name == "callpropvoid"
                                && simple_name(abc, op.values[0] as u32) == "addFrameScript")
                    })
                });
                if !referenced { return; }
            }
            let (params, mut ret) = method_signature(abc, *method_info, fd_identifiers);
            // Patched ABCs sometimes keep a void getter signature while
            // returning a value. Recover its type from the paired setter.
            if fd_identifiers && base == trait_kind::GETTER && ret == "void" && !is_static
                && body_ix_for(abc, *method_info).and_then(|i| crate::insn::decode_insns(&abc.bodies[i].code).ok())
                    .is_some_and(|ops| ops.iter().any(|op| op.name == "returnvalue"))
            {
                if let Some(ty) = abc.instances[instance_ix].traits.iter().find_map(|other| {
                    if other.name != t.name || other.kind & 7 != trait_kind::SETTER { return None; }
                    let TraitData::Method { method_info, .. } = other.data else { return None };
                    let [ty] = abc.methods.get(method_info as usize)?.params.as_slice() else { return None };
                    Some(*ty)
                }) { ret = type_name(abc, ty); }
            }
            let ret_kw = if ret == "*" {
                "*".to_string()
            } else {
                ret.clone()
            };
            let param_count = abc
                .methods
                .get(*method_info as usize)
                .map(|m| m.params.len())
                .unwrap_or(0);
            let override_kw = if !is_static
                && !is_interface
                && !abc.pool.multiname(t.name)
                    .and_then(|mn| abc.pool.namespace(mn.ns))
                    .is_some_and(|ns| ns.kind == swfdec_abc::model::ns_kind::PRIVATE)
                // Trait.getModifiers honors ATTR_Override even when the
                // superclass lives in a different DoABC block.
                && ((fd_identifiers && t.kind & 0x20 != 0)
                    // A method in a custom namespace does not override a
                    // public/protected method just because their names match.
                    || !(fd_identifiers && abc.pool.multiname(t.name)
                        .and_then(|mn| abc.pool.namespace(mn.ns))
                        .is_some_and(|ns| matches!(ns.kind, 0x08 | 0x19)))
                        && is_override(abc, instance_ix, &tname, base, player, fd_identifiers))
            {
                "override "
            } else {
                ""
            };
            let final_kw = if !is_interface && !is_static && t.kind & 0x10 != 0 {
                "final "
            } else {
                ""
            };
            let mi = abc.methods.get(*method_info as usize);
            let is_native = mi.is_some_and(|m| m.flags & 0x20 != 0);

            if is_interface {
                out.push_str(&format!(
                    "      function {prefix}{tname}({params}) : {ret_kw};\n"
                ));
            } else if is_native {
                out.push_str(&format!(
                    "      {final_kw}{ov}{m}{sk}native function {prefix}{tname}({params}) : {ret_kw};\n",
                    final_kw = final_kw,
                    ov = override_kw,
                    m = modifier,
                    sk = static_kw
                ));
            } else {
                let body_ix = body_ix_for(abc, *method_info);
                out.push_str(&format!(
                    "      {final_kw}{ov}{m}{sk}function {prefix}{tname}({params}) : {ret_kw}\n      {{\n",
                    final_kw = final_kw,
                    ov = override_kw,
                    m = modifier,
                    sk = static_kw
                ));
                out.push_str(&method_body(body_ix, instance_ix, is_static, param_count));
                out.push_str("      }\n");
            }
        }
        TraitData::Class { .. } | TraitData::Function { .. } => {}
        _ => {}
    }
}

/// FFDec override detection: a same-name method/getter/setter trait exists
/// in some ancestor's instance traits.
/// Player-global trait index ("pkg.Class::traitName") — classes outside the
/// analyzed ABC (flash.events.Event, …) count for override detection when
/// their name appears here.
/// FFDec DependencyParser rule: a Multiname reference (ns_set form) whose
/// namespace set holds MORE than one namespace produces `pkg.*` wildcard
/// imports for every package namespace in the set; a single-namespace set
/// (or a plain QName) is an explicit dependency. This mirrors how the AS3
/// compiler encodes `import pkg.*` (multi-ns runtime names) versus
/// `import pkg.Class` (QName).
pub enum ImportKind {
    /// pkg ("" = root) + bare name
    Explicit(String, String),
    /// wildcard packages (multi-namespace set — FFDec DependencyParser)
    Wildcards(Vec<String>),
}

pub fn multiname_import_kind(abc: &Abc, mn_index: u32) -> ImportKind {
    use swfdec_abc::model::mn_kind;
    let Some(mn) = abc.pool.multiname(mn_index) else {
        return ImportKind::Explicit(String::new(), String::new());
    };
    match mn.kind {
        // Multiname AND MultinameL both carry a namespace set — the late
        // form's set holds the compiler's opened namespaces, which is
        // exactly what encodes `import pkg.*` in the original source
        mn_kind::MULTINAME | mn_kind::MULTINAMEA | mn_kind::MULTINAMEL | mn_kind::MULTINAMELA => {
            let Some(set) = abc.pool.ns_set(mn.ns_set) else {
                return ImportKind::Explicit(String::new(), String::new());
            };
            if set.ns.len() > 1 {
                let pkgs: Vec<String> = set
                    .ns
                    .iter()
                    .filter_map(|n| abc.pool.namespace(*n))
                    .filter(|ns| ns.kind == 0x16)
                    .filter_map(|ns| abc.pool.string(ns.name))
                    .filter(|n| !n.is_empty())
                    .map(|n| n.to_string())
                    .collect();
                if pkgs.is_empty() {
                    ImportKind::Explicit(String::new(), String::new())
                } else {
                    ImportKind::Wildcards(pkgs)
                }
            } else if set.ns.len() == 1 {
                let ns = abc.pool.namespace(set.ns[0]);
                let pkg = ns
                    .filter(|n| n.kind == 0x16)
                    .and_then(|n| abc.pool.string(n.name))
                    .unwrap_or("")
                    .to_string();
                let name = abc.pool.string(mn.name).unwrap_or("").to_string();
                ImportKind::Explicit(pkg, name)
            } else {
                ImportKind::Explicit(String::new(), String::new())
            }
        }
        mn_kind::QNAME | mn_kind::QNAMEA => {
            let pkg = abc
                .pool
                .namespace(mn.ns)
                .filter(|n| n.kind == 0x16)
                .and_then(|n| abc.pool.string(n.name))
                .unwrap_or("")
                .to_string();
            let name = abc.pool.string(mn.name).unwrap_or("").to_string();
            ImportKind::Explicit(pkg, name)
        }
        _ => ImportKind::Explicit(String::new(), String::new()),
    }
}

/// Scans the given bodies for Multiname references: multi-namespace sets
/// yield wildcard packages, plain QNames yield explicit dependency names
/// (FFDec DependencyParser — global functions like getDefinitionByName
/// import regardless of capitalization).
fn collect_imports(
    abc: &Abc,
    body_ixs: &[usize],
    trait_mns: &[u32],
) -> (
    std::collections::HashSet<String>,
    std::collections::HashSet<String>,
) {
    let mut wild = std::collections::HashSet::new();
    let mut explicit = std::collections::HashSet::new();
    for mn in trait_mns {
        match multiname_import_kind(abc, *mn) {
            ImportKind::Wildcards(pkgs) => wild.extend(pkgs),
            ImportKind::Explicit(pkg, name) => {
                if !pkg.is_empty() && !name.is_empty() {
                    explicit.insert(format!("{pkg}.{name}"));
                }
            }
        }
    }
    // Closure bodies share their enclosing compilation unit's imports.
    // Walk newfunction edges once, including recursive method references.
    let mut pending = body_ixs.to_vec();
    let mut seen = std::collections::HashSet::new();
    while let Some(bix) = pending.pop() {
        if !seen.insert(bix) { continue; }
        let Some(body) = abc.bodies.get(bix) else {
            continue;
        };
        // DependencyParser.parseDependenciesFromMethodInfo also visits
        // exception types. A catch may be their only use in the class.
        for exception in &body.exceptions {
            add_type_import(abc, exception.type_index, &mut wild, &mut explicit, 0);
        }
        let Ok(insns) = crate::insn::decode_insns(&body.code) else {
            continue;
        };
        for ins in &insns {
            if ins.name == "newfunction" {
                if let Some(child) = body_ix_for(abc, ins.values[0] as u32) {
                    pending.push(child);
                }
            }
            // only Multiname-kind operands count (wrong slots would turn
            // pushbyte counts into bogus pool lookups)
            let Some(def) = swfdec_abc::disasm::opcode_def(ins.op) else {
                continue;
            };
            for (oi, kind) in def.operands.iter().enumerate() {
                if matches!(kind, swfdec_abc::disasm::Operand::Multiname) && oi < ins.values.len() {
                    match multiname_import_kind(abc, ins.values[oi] as u32) {
                        ImportKind::Wildcards(pkgs) => {
                            wild.extend(pkgs.into_iter().filter(|p| !p.starts_with("__AS3__")));
                        }
                        ImportKind::Explicit(pkg, name) => {
                            if !pkg.is_empty() && !name.is_empty() {
                                explicit.insert(format!("{pkg}.{name}"));
                            }
                        }
                    }
                }
            }
        }
    }
    (wild, explicit)
}

/// Add imports that occur only in the class declaration or signature tables.
/// Those multinames do not have to appear in bytecode operands, so the body
/// scan alone misses them (notably implemented interfaces and field types).
fn add_type_import(
    abc: &Abc,
    mn_index: u32,
    wild: &mut std::collections::HashSet<String>,
    explicit: &mut std::collections::HashSet<String>,
    depth: usize,
) {
    if mn_index == 0 || depth > 16 {
        return;
    }
    let Some(mn) = abc.pool.multiname(mn_index) else {
        return;
    };
    if mn.kind == swfdec_abc::model::mn_kind::TYPENAME {
        // Vector is an AVM2 builtin emitted without an import. Its element
        // types can still need explicit imports.
        if abc
            .pool
            .multiname(mn.qname)
            .and_then(|base| abc.pool.string(base.name))
            != Some("Vector")
        {
            add_type_import(abc, mn.qname, wild, explicit, depth + 1);
        }
        for param in &mn.params {
            add_type_import(abc, *param, wild, explicit, depth + 1);
        }
        return;
    }
    match multiname_import_kind(abc, mn_index) {
        ImportKind::Wildcards(packages) => {
            wild.extend(packages.into_iter().filter(|p| !p.starts_with("__AS3__")));
        }
        ImportKind::Explicit(pkg, name) if !pkg.is_empty() && !name.is_empty() => {
            explicit.insert(format!("{pkg}.{name}"));
        }
        ImportKind::Explicit(_, _) => {}
    }
}

fn collect_class_type_imports(
    abc: &Abc,
    instance_ix: usize,
    include_constructor: bool,
) -> (
    std::collections::HashSet<String>,
    std::collections::HashSet<String>,
) {
    let mut wild = std::collections::HashSet::new();
    let mut explicit = std::collections::HashSet::new();
    let Some(inst) = abc.instances.get(instance_ix) else {
        return (wild, explicit);
    };
    add_type_import(abc, inst.super_index, &mut wild, &mut explicit, 0);
    for interface in &inst.interfaces {
        add_type_import(abc, *interface, &mut wild, &mut explicit, 0);
    }
    if let Some(constructor) = abc.methods.get(inst.iinit as usize).filter(|_| include_constructor) {
        for ty in &constructor.params {
            add_type_import(abc, *ty, &mut wild, &mut explicit, 0);
        }
    }
    let mut add_trait_types = |traits: &[swfdec_abc::model::Trait]| {
        for trait_ in traits {
            match &trait_.data {
                TraitData::Slot { type_index, .. } => {
                    add_type_import(abc, *type_index, &mut wild, &mut explicit, 0);
                }
                TraitData::Method { method_info, .. } => {
                    if let Some(method) = abc.methods.get(*method_info as usize) {
                        add_type_import(abc, method.return_type, &mut wild, &mut explicit, 0);
                        for param in &method.params {
                            add_type_import(abc, *param, &mut wild, &mut explicit, 0);
                        }
                    }
                }
                _ => {}
            }
        }
    };
    add_trait_types(&inst.traits);
    if let Some(class) = abc.classes.get(instance_ix) {
        add_trait_types(&class.traits);
    }
    (wild, explicit)
}

fn is_mx_internal_namespace(abc: &Abc, namespace: u32) -> bool {
    abc.pool
        .namespace(namespace)
        .filter(|ns| matches!(ns.kind, 0x08 | 0x19))
        .and_then(|ns| abc.pool.string(ns.name))
        .is_some_and(|name| name.contains("mx/internal"))
}

fn multiname_uses_mx_internal(abc: &Abc, mn_index: u32, depth: usize) -> bool {
    if mn_index == 0 || depth > 16 {
        return false;
    }
    let Some(mn) = abc.pool.multiname(mn_index) else {
        return false;
    };
    match mn.kind {
        swfdec_abc::model::mn_kind::QNAME
        | swfdec_abc::model::mn_kind::QNAMEA
        | swfdec_abc::model::mn_kind::RTQNAME
        | swfdec_abc::model::mn_kind::RTQNAMEA => is_mx_internal_namespace(abc, mn.ns),
        swfdec_abc::model::mn_kind::MULTINAME
        | swfdec_abc::model::mn_kind::MULTINAMEA
        | swfdec_abc::model::mn_kind::MULTINAMEL
        | swfdec_abc::model::mn_kind::MULTINAMELA => abc
            .pool
            .ns_set(mn.ns_set)
            .is_some_and(|set| set.ns.iter().any(|ns| is_mx_internal_namespace(abc, *ns))),
        swfdec_abc::model::mn_kind::TYPENAME => {
            multiname_uses_mx_internal(abc, mn.qname, depth + 1)
                || mn
                    .params
                    .iter()
                    .any(|param| multiname_uses_mx_internal(abc, *param, depth + 1))
        }
        _ => false,
    }
}

fn class_uses_mx_internal_namespace(abc: &Abc, body_ixs: &[usize], trait_mns: &[u32]) -> bool {
    class_uses_name(abc, body_ixs, trait_mns, |mn| multiname_uses_mx_internal(abc, mn, 0))
}

const FLV_INTERNAL: &str = "http://www.adobe.com/2007/flash/flvplayback/internal";

fn class_uses_name(abc: &Abc, body_ixs: &[usize], trait_mns: &[u32], uses: impl Fn(u32) -> bool) -> bool {
    if trait_mns
        .iter()
        .any(|mn| uses(*mn))
    {
        return true;
    }
    body_ixs.iter().any(|body_ix| {
        let Some(body) = abc.bodies.get(*body_ix) else {
            return false;
        };
        let Ok(insns) = crate::insn::decode_insns(&body.code) else {
            return false;
        };
        insns.iter().any(|ins| {
            let Some(def) = swfdec_abc::disasm::opcode_def(ins.op) else {
                return false;
            };
            def.operands.iter().enumerate().any(|(oi, operand)| {
                matches!(operand, swfdec_abc::disasm::Operand::Multiname)
                    && ins.values.get(oi).is_some_and(|mn| {
                        u32::try_from(*mn)
                            .ok()
                            .is_some_and(&uses)
                    })
            })
        })
    })
}

type StringParams = std::collections::HashMap<String, std::collections::HashMap<String, Vec<usize>>>;
type MovieArity = std::collections::HashMap<String, std::collections::HashMap<String, std::ops::RangeInclusive<usize>>>;
type MovieReturns = std::collections::HashMap<String, std::collections::HashMap<String, String>>;

#[derive(Debug, Clone, Default)]
pub struct PlayerTraits {
    movie_types: std::sync::Arc<std::collections::HashSet<String>>,
    pub(crate) custom_members: std::sync::Arc<std::collections::HashMap<u32, String>>,
    pub(crate) static_string_params: std::sync::Arc<StringParams>,
    pub(crate) movie_arity: std::sync::Arc<MovieArity>,
    pub(crate) movie_returns: std::sync::Arc<MovieReturns>,
    // Interface definitions frequently live in a different DoABC from
    // their callers. Keep movie traits separate from playerglobal.
    pub(crate) movie_interfaces: std::sync::Arc<std::collections::HashMap<String, std::collections::HashSet<String>>>,
    classes: std::sync::Arc<std::collections::HashMap<String, PlayerClassTypes>>,
}

#[derive(Debug, Clone, Default)]
struct PlayerClassTypes {
    constructor: Vec<String>,
    super_name: Option<String>,
    overridable: std::collections::HashMap<String, u8>,
    instance: std::collections::HashMap<String, PlayerMemberTypes>,
    static_: std::collections::HashMap<String, PlayerMemberTypes>,
}

#[derive(Debug, Clone)]
struct PlayerMemberTypes {
    value_type: String,
    call_type: String,
}

impl PlayerTraits {
    pub(crate) fn known_class(&self, name: &str) -> bool {
        self.movie_types.contains(name) || self.classes.contains_key(name)
    }

    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn constructor_params(&self, class: &str) -> Option<&[String]> {
        self.classes.get(class).map(|info| info.constructor.as_slice())
    }

    fn has_instance_method(&self, class: &str, name: &str, kind: u8) -> bool {
        let mut current = class;
        let mut visited = std::collections::HashSet::new();
        while visited.insert(current) {
            let Some(class) = self.classes.get(current) else {
                return false;
            };
            if class
                .overridable
                .get(name)
                .is_some_and(|kinds| kinds & (1 << kind) != 0)
            {
                return true;
            }
            let Some(parent) = class.super_name.as_deref() else {
                return false;
            };
            current = parent;
        }
        false
    }

    pub(crate) fn member_types(
        &self,
        class_name: &str,
        member_name: &str,
        is_static: bool,
    ) -> Option<(String, String)> {
        let mut current = class_name.to_string();
        let mut visited = std::collections::HashSet::new();
        while visited.insert(current.clone()) {
            let class = self.classes.get(&current)?;
            let members = if is_static {
                &class.static_
            } else {
                &class.instance
            };
            if let Some(member) = members.get(member_name) {
                // FFDec intentionally leaves the dynamically typed Array
                // helpers and DisplayObject.parent unbounded at call sites.
                // The playerglobal declarations are more specific than the
                // type information FFDec carries into those expressions.
                if !is_static && current == "flash.display.DisplayObject" && member_name == "parent"
                {
                    return Some(("*".into(), "*".into()));
                }
                if !is_static && current == "Array" && member_name == "shift" {
                    return Some((member.value_type.clone(), "*".into()));
                }
                return Some((member.value_type.clone(), member.call_type.clone()));
            }
            current = class.super_name.as_ref()?.clone();
        }
        None
    }
}

/// Build the inherited player-global trait index used for `override`
/// detection from all ABC files embedded in a player library.
pub fn player_traits_from_abcs(abcs: &[Abc]) -> PlayerTraits {
    let mut player_traits = PlayerTraits::new();
    for abc in abcs {
        for (instance_ix, instance) in abc.instances.iter().enumerate() {
            let (package, name) = qname_parts(abc, instance.name);
            let qname = if package.is_empty() {
                name.clone()
            } else {
                format!("{package}.{name}")
            };
            let super_name = if instance.super_index == 0 {
                None
            } else {
                let (package, name) = qname_parts(abc, instance.super_index);
                Some(if package.is_empty() {
                    name
                } else {
                    format!("{package}.{name}")
                })
            };
            let mut class_types = PlayerClassTypes {
                constructor: abc.methods.get(instance.iinit as usize)
                    .map(|m| m.params.iter().map(|&t| type_name(abc, t)).collect())
                    .unwrap_or_default(),
                super_name,
                ..PlayerClassTypes::default()
            };
            for trait_ in &instance.traits {
                let kind = trait_.kind & 0x07;
                if !matches!(
                    kind,
                    trait_kind::METHOD | trait_kind::GETTER | trait_kind::SETTER
                ) {
                    continue;
                }
                let Some(multiname) = abc.pool.multiname(trait_.name) else {
                    continue;
                };
                if abc
                    .pool
                    .namespace(multiname.ns)
                    .is_some_and(|ns| ns.kind == swfdec_abc::model::ns_kind::PRIVATE)
                {
                    continue;
                }
                if let Some(name) = abc.pool.string(multiname.name) {
                    *class_types.overridable.entry(name.to_string()).or_default() |= 1 << kind;
                }
            }
            collect_player_member_types(
                abc,
                instance.traits.iter(),
                false,
                &mut class_types.instance,
            );
            if let Some(class) = abc.classes.get(instance_ix) {
                collect_player_member_types(
                    abc,
                    class.traits.iter(),
                    true,
                    &mut class_types.static_,
                );
            }
            std::sync::Arc::make_mut(&mut player_traits.classes).entry(qname).or_insert(class_types);
        }
    }
    player_traits
}

fn collect_player_member_types<'a>(
    abc: &Abc,
    traits: impl Iterator<Item = &'a swfdec_abc::model::Trait>,
    is_static: bool,
    out: &mut std::collections::HashMap<String, PlayerMemberTypes>,
) {
    use swfdec_abc::model::{trait_kind, TraitData};

    for trait_ in traits {
        let Some(multiname) = abc.pool.multiname(trait_.name) else {
            continue;
        };
        let Some(name) = abc.pool.string(multiname.name) else {
            continue;
        };
        let member = match &trait_.data {
            TraitData::Slot { type_index, .. } => {
                let ty = type_name(abc, *type_index);
                PlayerMemberTypes {
                    value_type: ty.clone(),
                    call_type: ty,
                }
            }
            TraitData::Method { method_info, .. } => {
                let Some(method) = abc.methods.get(*method_info as usize) else {
                    continue;
                };
                let call_type = type_name(abc, method.return_type);
                if trait_.kind & 0x07 == trait_kind::GETTER {
                    PlayerMemberTypes {
                        value_type: call_type.clone(),
                        call_type,
                    }
                } else if trait_.kind & 0x07 == trait_kind::SETTER {
                    continue;
                } else {
                    PlayerMemberTypes {
                        value_type: "Function".into(),
                        call_type,
                    }
                }
            }
            TraitData::Function { method_info, .. } => {
                let Some(method) = abc.methods.get(*method_info as usize) else {
                    continue;
                };
                PlayerMemberTypes {
                    value_type: "Function".into(),
                    call_type: type_name(abc, method.return_type),
                }
            }
            TraitData::Class { .. } => PlayerMemberTypes {
                value_type: "Class".into(),
                call_type: "*".into(),
            },
        };
        let _ = is_static;
        out.entry(name.to_string()).or_insert(member);
    }
}

fn player_has_trait(player: &PlayerTraits, qname: &str, name: &str, base: u8) -> bool {
    if player.has_instance_method(qname, name, base) {
        return true;
    }

    // These built-in player traits participate in FFDec's override lookup,
    // although they are not declared in the SWF's ABC or a supplied index.
    if base == trait_kind::METHOD
        && matches!(
            (qname, name),
            ("flash.events.Event", "clone" | "toString")
                | ("flash.events.MouseEvent", "clone")
                | ("flash.events.ProgressEvent", "clone")
                | (
                    "flash.display.DisplayObjectContainer"
                        | "flash.display.Sprite"
                        | "flash.display.MovieClip",
                    "addChild" | "removeChild"
                )
                | ("flash.display.MovieClip", "gotoAndPlay" | "gotoAndStop")
        )
    {
        return true;
    }

    let display_object = matches!(
        qname,
        "flash.display.DisplayObject"
            | "flash.display.InteractiveObject"
            | "flash.display.DisplayObjectContainer"
            | "flash.display.Sprite"
            | "flash.display.MovieClip"
    );
    let interactive_object = matches!(
        qname,
        "flash.display.InteractiveObject"
            | "flash.display.DisplayObjectContainer"
            | "flash.display.Sprite"
            | "flash.display.MovieClip"
    );
    let movie_clip = qname == "flash.display.MovieClip";
    if matches!(base, trait_kind::GETTER | trait_kind::SETTER) {
        if display_object
            && matches!(
                name,
                "alpha"
                    | "height"
                    | "parent"
                    | "rotation"
                    | "rotationX"
                    | "rotationY"
                    | "rotationZ"
                    | "scaleX"
                    | "scaleY"
                    | "scaleZ"
                    | "transform"
                    | "visible"
                    | "width"
                    | "x"
                    | "y"
                    | "z"
            )
        {
            return true;
        }
        if interactive_object && name == "tabEnabled" {
            return true;
        }
        if movie_clip && name == "enabled" {
            return true;
        }
        if matches!(
            (qname, name, base),
            (
                "flash.geom.Transform",
                "colorTransform"
                    | "concatenatedColorTransform"
                    | "concatenatedMatrix"
                    | "matrix"
                    | "matrix3D"
                    | "perspectiveProjection"
                    | "pixelBounds",
                trait_kind::GETTER | trait_kind::SETTER
            )
        ) {
            return true;
        }
    }
    base == trait_kind::METHOD && qname == "flash.geom.Transform" && name == "getRelativeMatrix3D"
}

#[cfg(test)]
mod builtin_player_trait_tests {
    use super::{player_has_trait, PlayerTraits};
    use swfdec_abc::model::trait_kind;

    #[test]
    fn built_in_event_clone_counts_as_an_overridden_method() {
        let player = PlayerTraits::new();
        assert!(player_has_trait(
            &player,
            "flash.events.Event",
            "clone",
            trait_kind::METHOD
        ));
        assert!(player_has_trait(
            &player,
            "flash.events.Event",
            "toString",
            trait_kind::METHOD
        ));
        assert!(player_has_trait(
            &player,
            "flash.events.MouseEvent",
            "clone",
            trait_kind::METHOD
        ));
        assert!(player_has_trait(
            &player,
            "flash.events.ProgressEvent",
            "clone",
            trait_kind::METHOD
        ));
        assert!(player_has_trait(
            &player,
            "flash.display.MovieClip",
            "visible",
            trait_kind::GETTER
        ));
        assert!(player_has_trait(
            &player,
            "flash.display.MovieClip",
            "gotoAndStop",
            trait_kind::METHOD
        ));
        assert!(player_has_trait(
            &player,
            "flash.display.Sprite",
            "addChild",
            trait_kind::METHOD
        ));
        assert!(!player_has_trait(
            &player,
            "flash.events.Event",
            "clone",
            trait_kind::GETTER
        ));
        assert!(!player_has_trait(
            &player,
            "flash.events.OtherEvent",
            "clone",
            trait_kind::METHOD
        ));
    }
}

fn is_override(
    abc: &Abc, instance_ix: usize, name: &str, base: u8, player: &PlayerTraits, fd_scope: bool,
) -> bool {
    let Some(inst) = abc.instances.get(instance_ix) else {
        return false;
    };
    let mut cur = inst.super_index;
    let mut hops = 0;
    while cur != 0 && hops < 64 {
        hops += 1;
        let Some(ancestor) = abc.instances.iter().find(|i| i.name == cur) else {
            // the chain leaves the ABC: fall back to the player-global index
            let (pkg, sname) = qname_parts(abc, cur);
            let qname = if pkg.is_empty() {
                sname
            } else {
                format!("{pkg}.{sname}")
            };
            return player_has_trait(player, &qname, name, base);
        };
        for t in &ancestor.traits {
            let tb = t.kind & 0x07;
            // private base members are not overridable
            let ns_kind = abc
                .pool
                .multiname(t.name)
                .and_then(|mn| abc.pool.namespace(mn.ns))
                .map(|ns| ns.kind);
            if ns_kind == Some(0x05)
                || (fd_scope && ns_kind == Some(swfdec_abc::model::ns_kind::PACKAGE_INTERNAL)
                    && qname_parts(abc, inst.name).0 != qname_parts(abc, ancestor.name).0)
            {
                continue;
            }
            if tb == base && simple_name(abc, t.name) == name {
                return true;
            }
        }
        cur = ancestor.super_index;
    }
    false
}

/// Renders one method body with FFDec indentation (statements at the
/// 3rd indent level = 9 spaces).
fn method_body_source(
    abc: &Abc,
    body_ix: Option<usize>,
    instance_ix: usize,
    param_count: usize,
    is_static: bool,
) -> String {
    let Some(ix) = body_ix else {
        return "      // no method body (interface/native/stripped)\n".to_string();
    };
    let Some(body) = abc.bodies.get(ix) else {
        return "      // body missing\n".to_string();
    };
    let members = crate::class_member_names(abc, instance_ix);
    let static_receiver = is_static
        .then(|| abc.instances.get(instance_ix))
        .flatten()
        .map(|inst| qname_parts(abc, inst.name).1)
        .filter(|name| !name.is_empty());
    match crate::decompile_stmts_with_static_receiver(
        abc, body, &members, param_count, false, static_receiver.as_deref(),
    ) {
        Ok(stmts) => {
            let mut out = String::new();
            crate::expr::render_stmts(&mut out, &stmts, 3);
            out
        }
        Err(e) => format!("      // decompilation failed: {e}\n"),
    }
}

/// Collects dotted type references and replaces them with bare names,
/// emitting a sorted `import` block after `package …{` (FFDec layout).
/// Renders one class (statics → instance traits → constructor, FFDec
/// ScriptPackager order), with the import block inside `package {}`.
pub fn render_class(
    abc: &Abc,
    instance_ix: usize,
    player: &PlayerTraits,
    all_classes: &std::collections::HashSet<String>,
) -> Result<String> {
    render_class_with(
        abc,
        instance_ix,
        player,
        all_classes,
        true,
        true,
        &[],
        &std::collections::HashMap::new(),
        "",
        None,
        None,
        &mut |ix, owner, is_static, count| method_body_source(abc, ix, owner, count, is_static),
    )
}

/// Shared class/file shell. The diagnostic fd path never asks legacy for
/// an initializer or a method body; it captures unplaced initializers separately.
fn render_class_with(
    abc: &Abc,
    instance_ix: usize,
    player: &PlayerTraits,
    all_classes: &std::collections::HashSet<String>,
    legacy_initializers: bool,
    package_scoped: bool,
    fd_folded: &[(String, String)],
    fd_instance_folded: &std::collections::HashMap<String, String>,
    fd_static_init_source: &str,
    fd_instance_init_source: Option<&str>,
    movie_metadata: Option<&SwfMovieMetadata>,
    method_body: &mut impl FnMut(Option<usize>, usize, bool, usize) -> String,
) -> Result<String> {
    let Some(inst) = abc.instances.get(instance_ix) else {
        return Err(crate::As3Error::BadCode(format!(
            "no instance {instance_ix}"
        )));
    };
    let (pkg, name) = qname_parts(abc, inst.name);

    let mut body = String::new();

    // InstanceInfo flags: bit 2 (0x04) marks an interface; bit 0 is
    // CLASS_SEALED, so dynamic is the absence of that bit (FFDec isDynamic()).
    // bit 1 (0x02) = CLASS_FINAL.
    let is_interface = inst.flags & 0x04 != 0;
    let is_dynamic = inst.flags & 0x01 == 0;
    let is_final = inst.flags & 0x02 != 0;
    let kind_word = if is_interface { "interface" } else { "class" };
    let dynamic_kw = if is_dynamic && !is_interface {
        "dynamic "
    } else {
        ""
    };
    let final_kw = if is_final && !is_interface {
        "final "
    } else {
        ""
    };

    let extends = if inst.super_index != 0 {
        let t = type_name(abc, inst.super_index);
        if t == "Object" {
            String::new()
        } else {
            format!(" extends {t}")
        }
    } else {
        String::new()
    };
    let interfaces: Vec<String> = inst
        .interfaces
        .iter()
        .map(|ix| {
            let ty = type_name(abc, *ix);
            if !legacy_initializers && (ty == name || abc.pool.multiname(*ix).is_some_and(|m|
                m.kind == swfdec_abc::model::mn_kind::MULTINAME
                    && abc.pool.ns_set(m.ns_set).is_some_and(|ns| ns.ns.len() == 1
                        && abc.pool.namespace(ns.ns[0]).is_some_and(|n|
                            n.kind == swfdec_abc::model::ns_kind::PACKAGE)))) {
                // Preserve the actual interface even when an explicit import
                // exposes a different type with the same short name.
                return crate::fd::names::Names::new(abc).get_name_with_ns(*ix, false).to_raw();
            }
            ty
        })
        .collect();
    let impls = if interfaces.is_empty() {
        String::new()
    } else if is_interface {
        format!(" extends {}", interfaces.join(", "))
    } else {
        format!(" implements {}", interfaces.join(", "))
    };
    let visibility = if package_scoped { "public " } else { "" };
    let (package_name, class_name) = qname_parts(abc, inst.name);
    let full_class_name = if package_name.is_empty() {
        class_name
    } else {
        format!("{package_name}.{class_name}")
    };
    if let Some(annotation) =
        movie_metadata.and_then(|metadata| metadata.annotation_for(&full_class_name))
    {
        body.push_str("   ");
        body.push_str(&annotation);
        body.push('\n');
    }
    let metadata = render_class_metadata(abc, instance_ix);
    if metadata.iter().any(|m| m.starts_with("   [HostComponent("))
        && !metadata.iter().any(|m| m.starts_with("   [States(") || m == "   [States]\n")
    {
        if let Some(states) = flex_states::annotation(abc, inst.iinit) {
            body.push_str(&states);
        }
    }
    body.push_str(&metadata.concat());
    body.push_str(&format!(
        "   {visibility}{final_kw}{dynamic_kw}{kind_word} {name}{extends}{impls}\n   {{\n      \n"
    ));

    let members_start = body.len();
    // FFDec ScriptPackager order: statics, instance fields, constructor,
    // instance methods. Creation expressions assigned in iinit/cinit
    // (`new Array()`, object literals, …) fold into the declarations
    // (FFDec ConvertData), so the constructor decompiles first.
    let is_field = |t: &swfdec_abc::model::Trait| {
        let base = t.kind & 0x07;
        matches!(base, trait_kind::SLOT | trait_kind::CONST)
    };

    let members = crate::class_member_names(abc, instance_ix);

    // Initializer folding: `this.X = <creation>` (iinit) and
    // `Class.X = <creation>` (cinit) move to X's declaration (FFDec
    // ConvertData). Legacy regeneration relies on Flash for static init;
    // the fd probe passes its preserved cinit commands separately below.
    let mut folded: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    folded.extend(
        fd_folded
            .iter()
            .map(|(name, value)| (name.clone(), value.clone())),
    );
    let mut ctor_stmts: Option<Vec<crate::expr::Stmt>> = None;
    if legacy_initializers && !is_interface {
        if let Some(ix) = body_ix_for(abc, inst.iinit) {
            let param_count = abc
                .methods
                .get(inst.iinit as usize)
                .map(|m| m.params.len())
                .unwrap_or(0);
            if let Some(b) = abc.bodies.get(ix) {
                if let Ok(mut stmts) = crate::decompile_stmts(abc, b, &members, param_count, true) {
                    extract_creations(abc, &mut stmts, &inst.traits, false, &mut folded);
                    ctor_stmts = Some(stmts);
                }
            }
        }
    }
    if let Some(ci) = abc.classes.get(instance_ix).filter(|_| legacy_initializers) {
        if let Some(ix) = body_ix_for(abc, ci.cinit) {
            if let Some(b) = abc.bodies.get(ix) {
                if let Ok(mut stmts) = crate::decompile_stmts(abc, b, &members, 0, true) {
                    extract_static_inits(abc, &mut stmts, &ci.traits, &mut folded);
                }
            }
        }
    }

    let static_field_order = |t: &swfdec_abc::model::Trait| {
        let base = t.kind & 0x07;
        let name = simple_name(abc, t.name);
        let has_default = folded.contains_key(&name)
            || matches!(
                &t.data,
                TraitData::Slot { value_index, .. } if *value_index != 0
            );
        // FFDec emits fields without an initializer before fields initialized
        // from cinit or the constant pool. Use namespace visibility and slot
        // order to keep the order stable within each group.
        let visibility = if base == trait_kind::SLOT {
            let namespace_kind = abc
                .pool
                .multiname(t.name)
                .and_then(|multiname| abc.pool.namespace(multiname.ns))
                .map(|namespace| namespace.kind)
                .unwrap_or(0);
            u8::from(namespace_kind == 0x05)
        } else {
            0
        };
        let slot_id = match &t.data {
            TraitData::Slot { slot_id, .. } if *slot_id != 0 => *slot_id,
            _ => u32::MAX,
        };
        (u8::from(has_default), visibility, slot_id)
    };

    // Static fields (class_info) first.
    if let Some(ci) = abc.classes.get(instance_ix) {
        let mut fields: Vec<_> = ci.traits.iter().filter(|t| is_field(t)).collect();
        if legacy_initializers {
            fields.sort_by_key(|t| static_field_order(t));
        } else {
            // Traits.toString emits untouched traits in ABC order. FFDec then
            // emits declarations promoted from cinit in command order.
            let cinit_order: std::collections::HashMap<_, _> = fd_folded
                .iter()
                .enumerate()
                .map(|(index, (name, _))| (name.as_str(), index + 1))
                .collect();
            fields.sort_by_key(|t| {
                cinit_order.get(simple_name(abc, t.name).as_str()).copied().unwrap_or(0)
            });
        }
        for t in fields {
            render_trait(
                abc,
                t,
                is_interface,
                true,
                instance_ix,
                &mut body,
                &folded,
                player,
                !legacy_initializers,
                method_body,
            );
            body.push_str("      \n");
        }
    }
    if !fd_static_init_source.is_empty() {
        body.push_str(fd_static_init_source);
        body.push_str("      \n");
    }
    let instance_folded = if legacy_initializers {
        &folded
    } else {
        fd_instance_folded
    };
    for t in inst.traits.iter().filter(|t| is_field(t)) {
        render_trait(
            abc,
            t,
            is_interface,
            false,
            instance_ix,
            &mut body,
            instance_folded,
            player,
            !legacy_initializers,
            method_body,
        );
        body.push_str("      \n");
    }

    // Constructor (iinit) — rendered like any other method (6-space member
    // indent, FFDec layout).
    if let Some(stmts) = ctor_stmts {
        let (params, _ret) = method_signature(abc, inst.iinit, false);
        body.push_str(&format!(
            "      public function {name}({params})\n      {{\n"
        ));
        let mut out = String::new();
        crate::expr::render_stmts(&mut out, &stmts, 3);
        body.push_str(&strip_timeline_bindings(&out));
        body.push_str("      }\n      \n");
    } else if !legacy_initializers && !is_interface {
        if let Some(ix) = body_ix_for(abc, inst.iinit) {
            let (params, _) = method_signature(abc, inst.iinit, true);
            body.push_str(&format!(
                "      public function {name}({params})\n      {{\n"
            ));
            let out = fd_instance_init_source
                .map(str::to_owned)
                .unwrap_or_else(|| method_body(Some(ix), instance_ix, false, 0));
            body.push_str(&strip_timeline_bindings(&out));
            body.push_str("      }\n      \n");
        }
    }

    // Methods after the constructor: static methods first, then instance
    // methods (FFDec ScriptPackager layout).
    if let Some(ci) = abc.classes.get(instance_ix) {
        for t in ci.traits.iter().filter(|t| !is_field(t)) {
            render_trait(
                abc,
                t,
                is_interface,
                true,
                instance_ix,
                &mut body,
                &folded,
                player,
                !legacy_initializers,
                method_body,
            );
            body.push_str("      \n");
        }
    }
    for t in inst.traits.iter().filter(|t| !is_field(t)) {
        render_trait(
            abc,
            t,
            is_interface,
            false,
            instance_ix,
            &mut body,
            &folded,
            player,
            !legacy_initializers,
            method_body,
        );
        body.push_str("      \n");
    }

    // FFDec ends the file right after the class: no trailing separators.
    let mut lines: Vec<&str> = body.split_inclusive('\n').collect();
    while let Some(last) = lines.last() {
        if last.trim().is_empty() {
            lines.pop();
        } else {
            break;
        }
    }
    body = lines.concat();
    body.push_str("   }\n");

    // Imports: shorten qualified references and emit the import block
    // inside package{} (FFDec layout). mx_internal members add the
    // import + a file-level `use namespace`.
    // FFDec DependencyParser: Multiname references with multi-namespace
    // sets encode `import pkg.*` in the original source — collect the
    // wildcard packages from every body of this class.
    let mut body_ixs: Vec<usize> = inst
        .traits
        .iter()
        .filter_map(|t| match &t.data {
            TraitData::Method { method_info, .. } => body_ix_for(abc, *method_info),
            _ => None,
        })
        .collect();
    if let Some(ix) = body_ix_for(abc, inst.iinit) {
        body_ixs.push(ix);
    }
    if let Some(ci) = abc.classes.get(instance_ix) {
        if let Some(ix) = body_ix_for(abc, ci.cinit) {
            body_ixs.push(ix);
        }
        for t in &ci.traits {
            if let TraitData::Method { method_info, .. } = &t.data {
                if let Some(ix) = body_ix_for(abc, *method_info) {
                    body_ixs.push(ix);
                }
            }
        }
    }
    let mut trait_mns: Vec<u32> = inst.traits.iter().map(|t| t.name).collect();
    if let Some(ci) = abc.classes.get(instance_ix) {
        trait_mns.extend(ci.traits.iter().map(|t| t.name));
    }
    let (mut wildcards, mut explicit_deps) = collect_imports(abc, &body_ixs, &trait_mns);
    let (type_wildcards, type_deps) = collect_class_type_imports(abc, instance_ix, !legacy_initializers);
    wildcards.extend(type_wildcards);
    explicit_deps.extend(type_deps);
    let has_mx = body.contains("mx_internal ")
        || class_uses_mx_internal_namespace(abc, &body_ixs, &trait_mns);
    // the namespace lives in this package (mx.core) — no import there
    let needs_mx_import = (has_mx || body.contains("mx_internal::")) && pkg != "mx.core";
    if !legacy_initializers && explicit_deps.iter().any(|q| q.starts_with("flash.filesystem.")) {
        for name in ["File", "FileStream"] {
            let q = format!("flash.filesystem.{name}");
            if explicit_deps.contains(&q) && !all_classes.contains(&q) {
                resolve_air_local(&mut body, &q);
            }
        }
    }
    // A host class used only as a dynamic call receiver no longer needs a
    // static import. Keep the import if a signature or another use needs it.
    if !legacy_initializers && body.contains("flash.utils.getDefinitionByName(") {
        explicit_deps.insert("flash.utils.getDefinitionByName".into());
        let spans = code_spans(&body);
        explicit_deps.retain(|q| {
            let Some((pkg, name)) = q.rsplit_once('.') else { return true };
            !body.contains(&format!("flash.utils.getDefinitionByName(\"{pkg}::{name}\")"))
                || spans.iter().any(|&(a, b)| body[a..b]
                    .split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '$'))
                    .any(|word| word == name))
        });
    }
    let mut import_deps = explicit_deps;
    if !legacy_initializers {
        import_deps.extend(trait_mns.iter().filter_map(|mn| player.custom_members.get(mn))
            .filter(|q| q.contains('.')).cloned());
    }
    if !legacy_initializers {
        // Inferred local types may come from playerglobal rather than an
        // explicit ABC operand in this class. Use the index, not spelling.
        for chain in qualified_names(&body) {
            let mut prefix = chain.as_str();
            loop {
                if player.classes.contains_key(prefix) {
                    import_deps.insert(prefix.to_owned());
                    break;
                }
                let Some((shorter, _)) = prefix.rsplit_once('.') else { break };
                prefix = shorter;
            }
        }
    }
    if !legacy_initializers {
        add_wildcard_import_collisions(
            &body, all_classes, &wildcards, &mut import_deps, player,
        );
    }
    let has_proxy = trait_mns.iter().any(|&mn| access_modifier(abc,mn)=="flash_proxy ");
    if has_proxy {
        import_deps.insert("flash.utils.flash_proxy".into());
    }
    if needs_mx_import {
        import_deps.insert("mx.core.mx_internal".into());
    }
    // A standalone skin only imports the FLVPlayback SWC. Its internal
    // namespace is referenced via QName operands, not an explicit getlex.
    if !legacy_initializers && !is_interface && pkg != "fl.video"
        && abc.pool.namespaces.iter().any(|ns| abc.pool.string(ns.name) == Some(FLV_INTERNAL))
        && class_uses_name(abc, &body_ixs, &trait_mns, |index| {
            abc.pool.multiname(index).filter(|m| m.kind == swfdec_abc::model::mn_kind::QNAME)
                .and_then(|m| abc.pool.namespace(m.ns))
                .is_some_and(|ns| matches!(ns.kind, 0x08 | 0x19)
                    && abc.pool.string(ns.name) == Some(FLV_INTERNAL))
        })
    {
        // Bind the original URI locally even when no namespace declaration
        // is exported by the dependency. Do not widen access to other files.
        let mut alias = String::from("flvplayback_internal");
        while body.contains(&alias) { alias.push('$'); }
        body.insert_str(members_start, &format!(
            "      private namespace {alias} = \"{FLV_INTERNAL}\";\n      use namespace {alias};\n      \n"
        ));
    }
    prepend_class_namespaces(&mut body, has_proxy, has_mx);
    let source = fold_imports(
        &body, &pkg, &name, all_classes, &wildcards, &import_deps, !legacy_initializers,
    );
    let source = if has_mx {
        replace_namespace_qualifier(&source, "mx_internal")
    } else {
        source
    };
    if !package_scoped {
        return Ok(source
            .strip_prefix("   ")
            .unwrap_or(&source)
            .replace("\n   ", "\n"));
    }
    let mut out = String::new();
    let pkg_kw = if pkg.is_empty() {
        "package".to_string()
    } else {
        format!("package {pkg}")
    };
    out.push_str(&format!("{pkg_kw}\n{{\n"));
    out.push_str(&source);
    out.push_str("}\n\n");
    Ok(out)
}

// FFDec Trait emits namespace directives before TraitClass writes SWF
// and trait metadata. Keep the entire annotation block next to its owner,
// regardless of visibility or the presence of metadata on later members.
fn prepend_class_namespaces(body: &mut String, proxy: bool, mx: bool) {
    let directives = match (proxy, mx) {
        (false, false) => return,
        (true, false) => "   use namespace flash_proxy;\n   \n",
        (false, true) => "   use namespace mx_internal;\n   \n",
        (true, true) => "   use namespace flash_proxy;\n   use namespace mx_internal;\n   \n",
    };
    body.insert_str(0, directives);
}

#[test]
fn namespaces_precede_all_class_metadata_and_leave_member_metadata_in_place() {
    let class = "   [SWF(width=\"100\")]\n   [Style(name=\"color\")]\n   internal class C\n   {\n      [Bindable]\n      public var x:int;\n   }";
    for (proxy, mx) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut body = class.to_owned();
        prepend_class_namespaces(&mut body, proxy, mx);
        let prefix = body.strip_suffix(class).unwrap();
        assert_eq!(prefix.matches("use namespace mx_internal;").count(), mx as usize);
        assert_eq!(prefix.matches("use namespace flash_proxy;").count(), proxy as usize);
    }
}

/// Once `use namespace mx_internal` is emitted, references whose qualifier
/// is that open namespace are rendered as bare member names by FFDec.
fn replace_namespace_qualifier(text: &str, namespace: &str) -> String {
    let from = format!("{namespace}.");
    let mut out = String::new();
    let mut copied_until = 0;
    for (start, end) in code_spans(text) {
        let mut rest = &text[start..end];
        let mut code_out = String::new();
        while let Some(pos) = rest.find(&from) {
            let before = rest[..pos].chars().last();
            let boundary_before = before
                .map(|c| !(c.is_alphanumeric() || c == '_' || c == '.'))
                .unwrap_or(true);
            if boundary_before {
                code_out.push_str(&rest[..pos]);
                rest = &rest[pos + from.len()..];
            } else {
                code_out.push_str(&rest[..pos + from.len()]);
                rest = &rest[pos + from.len()..];
            }
        }
        code_out.push_str(rest);
        out.push_str(&text[copied_until..start]);
        out.push_str(&code_out);
        copied_until = end;
    }
    out.push_str(&text[copied_until..]);
    out
}

/// FFDec import handling: every dotted chain in the source whose longest
/// prefix ending in a class-like segment has ≥ 2 segments gets that prefix
/// shortened to the class name and imported (`flash.external.ExternalInterface.
/// addCallback` → `ExternalInterface`; `flash.events.Event.ENTER_FRAME` →
/// `Event.ENTER_FRAME`). ALL-CAPS segments (`ENTER_FRAME`) are constants,
/// not classes; chains rooted in `this` are left alone. The `import` block
/// is emitted inside `package {}`, sorted, before the class body.
// Multiname namespace sets also bring classes into scope via wildcard
// imports. Keep an originally qualified reference when one of those
// packages advertises a competing class with the same unqualified name.
fn add_wildcard_import_collisions(
    body: &str,
    all_classes: &std::collections::HashSet<String>,
    wildcards: &std::collections::HashSet<String>,
    explicit_deps: &mut std::collections::HashSet<String>,
    player: &PlayerTraits,
) {
    if wildcards.is_empty() {
        return;
    }
    let mut qualified_classes = explicit_deps.clone();
    for chain in qualified_names(body) {
        let mut prefix = chain.as_str();
        while let Some((pkg, bare)) = prefix.rsplit_once('.') {
            if class_like(bare)
                && (all_classes.contains(prefix) || player.classes.contains_key(prefix))
            {
                qualified_classes.insert(prefix.to_owned());
                break;
            }
            prefix = pkg;
        }
    }
    for qualified in qualified_classes {
        let Some((package, bare)) = qualified.rsplit_once('.') else { continue };
        if !class_like(bare) {
            continue;
        }
        for wildcard in wildcards.iter().filter(|w| w.as_str() != package) {
            let competing = format!("{wildcard}.{bare}");
            if player.classes.contains_key(&competing) || all_classes.contains(&competing)
                || player.movie_types.contains(&competing) {
                explicit_deps.insert(competing);
                explicit_deps.insert(qualified.clone());
            }
        }
    }
}

fn fold_imports(
    body: &str,
    own_pkg: &str,
    own_class: &str,
    all_classes: &std::collections::HashSet<String>,
    wildcards: &std::collections::HashSet<String>,
    explicit_deps: &std::collections::HashSet<String>,
    preserve_conflicts: bool,
) -> String {
    // (qualified, bare, member-tail that stays after the class name)
    let mut names: Vec<(String, String)> = Vec::new();
    let mut replacements: Vec<(String, String)> = Vec::new(); // (from, to)
    for chain in qualified_names(body) {
        if chain.starts_with("this.") {
            continue;
        }
        let segs: Vec<&str> = chain.split('.').collect();
        // longest prefix that names a known class (or the enclosing class)
        let mut class_prefix: Option<(String, String, usize)> = None; // (q, bare, k)
        for k in (1..=segs.len()).rev() {
            let prefix = segs[..k].join(".");
            if prefix == own_class || all_classes.contains(&prefix) {
                if k == 1 && prefix == own_class {
                    // own class bare reference — nothing to import; the
                    // chain is done (no class-like fallback for member tails)
                    class_prefix = Some((prefix, segs[k - 1].to_string(), 0));
                } else {
                    class_prefix = Some((prefix, segs[k - 1].to_string(), k));
                }
                break;
            }
        }
        if let Some((q, bare0, k)) = class_prefix {
            if k == 0 {
                // own-class member tail (e.g. ) —
                // keep the body text, never import
                continue;
            }
            let bare = bare0.clone();
            // skip own-class references (same file) and root-package
            // classes (FFDec: imp.size() > 1 only)
            let bare_is_own = bare == own_class;
            let is_root = !q.contains('.');
            // A superclass in another package can have the same short
            // name as this class. Removing its qualifier would introduce
            // self-inheritance, even with an explicit import.
            if preserve_conflicts && bare_is_own
                && q.rsplit_once('.').is_some_and(|(pkg, _)| pkg != own_pkg)
            {
                continue;
            }
            if !bare_is_own && !is_root {
                if let Some(entry) = names.iter_mut().find(|(_, b)| *b == bare) {
                    if q.len() < entry.0.len() {
                        *entry = (q.clone(), bare);
                    }
                } else {
                    names.push((q, bare));
                }
            }
            // body keeps `Class.member…` — shorten only the package part
            if k > 1 {
                replacements.push((segs[..k].join("."), bare0));
            }
            continue;
        }
        // fallback: longest class-like prefix (player classes etc.)
        let mut best: Option<usize> = None;
        for k in (2..=segs.len()).rev() {
            if class_like(segs[k - 1]) {
                best = Some(k);
                break;
            }
        }
        let Some(k) = best else { continue };
        let q = segs[..k].join(".");
        let bare = segs[k - 1].to_string();
        let is_local_register = segs[..k].iter().any(|part| {
            part.strip_prefix("_loc")
                .and_then(|digits| digits.strip_suffix('_'))
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        });
        if is_package_or_class_member(&q, all_classes) || is_local_register {
            continue;
        }
        // own-class references and root-package classes: no import
        if bare == own_class || !q.contains('.') {
            continue;
        }
        // dependency-scan names (global functions like getDefinitionByName)
        // import regardless of capitalization
        // Rendered member chains can end in a capitalized member. For FD,
        // a spelling alone is not evidence that the receiver is a package.
        if !explicit_deps.contains(&q)
            && (preserve_conflicts || !class_like(segs[k - 1]))
        {
            continue;
        }
        if let Some(entry) = names.iter_mut().find(|(_, b)| *b == bare) {
            if q.len() > entry.0.len() {
                entry.0 = q;
            }
            continue;
        }
        names.push((q, bare));
    }
    // A bare name shared by two explicit classes is ambiguous even when
    // both are imported. Preserve qualified uses through import folding.
    let mut first_by_bare = std::collections::HashMap::new();
    let mut ambiguous = std::collections::HashSet::new();
    for q in explicit_deps.iter().filter(|_| preserve_conflicts) {
        if q.rsplit_once('.').is_some_and(|(pkg, bare)| pkg == own_pkg
            && body.contains(&format!("var {bare}:"))) {
            ambiguous.insert(q.rsplit('.').next().unwrap());
        }
        if q.rsplit_once('.').is_some_and(|(pkg, bare)| pkg != own_pkg && bare == own_class) {
            ambiguous.insert(own_class);
        }
        let Some((_, bare)) = q.rsplit_once('.') else { continue };
        if (class_like(bare) || bare.chars().all(|c| c.is_ascii_uppercase()))
            && !is_package_or_class_member(q, all_classes) {
            if first_by_bare.insert(bare, q).is_some_and(|first| first != q) {
                ambiguous.insert(bare);
            }
        }
    }
    replacements.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
    if preserve_conflicts {
        for (q, bare) in &replacements {
            if q.rsplit_once('.').is_some_and(|(pkg, _)| pkg == own_pkg)
                && body.contains(&format!("var {bare}:")) {
                ambiguous.insert(bare.as_str());
            }
        }
    }
    let mut out = body.to_string();
    if preserve_conflicts {
        // A namespace selected on a receiver is a namespace identifier,
        // not a chain of properties on that receiver. Resolve the imported
        // QName before shortening ordinary class chains.
        for q in explicit_deps {
            let Some((_, bare)) = q.rsplit_once('.') else { continue };
            if bare.is_empty() || !out.contains(&format!("{q}::"))
                || explicit_deps.iter().any(|other| {
                    other != q && other.rsplit('.').next() == Some(bare)
                })
            {
                continue;
            }
            let from = format!("{q}::");
            for (start, end) in code_spans(&out).into_iter().rev() {
                let positions: Vec<_> = out[start..end].match_indices(&from)
                    .map(|(pos, _)| start + pos)
                    .collect();
                for pos in positions.into_iter().rev() {
                    if !out[..pos].ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$')) {
                        out.replace_range(pos..pos + q.len(), bare);
                    }
                }
            }
        }
    }
    // replacements first: package prefix → class name (longest first)
    let mut seen_rep: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (from, to) in &replacements {
        if ambiguous.contains(to.as_str()) || !seen_rep.insert(from.clone()) {
            continue;
        }
        out = replace_word_bounded(&out, from, to);
    }
    // then full qualified names → bare (longest first)
    let mut qnames: Vec<(String, String)> = names.clone();
    qnames.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.0.cmp(&b.0)));
    for (q, bare) in &qnames {
        if !ambiguous.contains(bare.as_str()) {
            out = replace_word_bounded(&out, q, bare);
        }
    }

    if preserve_conflicts && wildcards.iter().all(|pkg| pkg == own_pkg) {
        // DependencyParser uses QName namespaces, not capitalization. The
        // fallback above intentionally ignores all-caps member names, but an
        // explicitly imported QName may itself be an acronym (e.g. IME).
        // Keep the qualification if the short name might bind differently.
        for q in explicit_deps {
            let Some((pkg, bare)) = q.rsplit_once('.') else { continue };
            let acronym = bare.len() > 1 && bare.bytes().all(|c| c.is_ascii_uppercase());
            let competing = explicit_deps.iter().chain(all_classes).any(|other| {
                other != q && other.rsplit('.').next() == Some(bare)
            });
            if !acronym
                || bare == own_class
                || pkg == own_pkg
                || competing
                || is_package_or_class_member(q, all_classes)
                || contains_bare_code_identifier(&out, bare)
            {
                continue;
            }
            out = replace_word_bounded(&out, q, bare);
        }
    }

    // import list: wildcard for 3+ classes of one package, sorted
    // wildcards come from the ABC's multi-namespace Multiname references
    // (exact FFDec rule); explicit imports covered by a wildcard are
    // dropped, same-package ones skipped
    let mut explicit: std::collections::HashSet<String> = std::collections::HashSet::new();
    for q in explicit_deps {
        let Some((pkg, _bare)) = q.rsplit_once('.') else {
            continue;
        };
        let is_local_register = pkg.split('.').any(|part| {
            part.strip_prefix("_loc")
                .and_then(|digits| digits.strip_suffix('_'))
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        });
        if pkg != own_pkg
            && !wildcards.contains(pkg)
            && !is_package_or_class_member(q, all_classes)
            && !is_local_register
        {
            explicit.insert(q.clone());
        }
    }
    for (q, _) in &names {
        let pkg_part = q.rsplit_once('.').map(|(p, _)| p).unwrap_or("");
        if pkg_part == own_pkg {
            continue;
        }
        if wildcards.contains(pkg_part) {
            continue;
        }
        explicit.insert(q.clone());
    }
    let wildcarded: Vec<String> = wildcards
        .iter()
        .filter(|w| w.as_str() != own_pkg)
        .map(|w| format!("{w}.*"))
        .collect();
    explicit.extend(wildcarded);
    let mut explicit: Vec<String> = explicit.into_iter().collect();
    explicit.sort();
    let mut block = String::new();
    for q in &explicit {
        block.push_str(&format!("   import {q};\n"));
    }
    if !explicit.is_empty() {
        block.push_str("   \n");
    }
    out.insert_str(0, &block);
    out
}

/// Reject dependency chains that actually name a known class's package
/// prefix or one of its members (`_kiwi.Core` / `Core.UIComponent.foo`).
fn is_package_or_class_member(q: &str, all_classes: &std::collections::HashSet<String>) -> bool {
    if all_classes
        .iter()
        .any(|class| class.starts_with(&format!("{q}.")))
    {
        return true;
    }
    let segments: Vec<&str> = q.split('.').collect();
    (2..segments.len()).any(|end| {
        let prefix = segments[..end].join(".");
        all_classes.contains(&prefix)
            || all_classes
                .iter()
                .any(|class| class.ends_with(&format!(".{prefix}")))
    })
}

/// Conservatively detect an existing unqualified use or declaration. A
/// member selected through a dot cannot introduce a local lexical binding.
fn contains_bare_code_identifier(text: &str, name: &str) -> bool {
    let is_ident = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
    code_spans(text).iter().any(|&(start, end)| {
        let code = &text[start..end];
        code.match_indices(name).any(|(pos, _)| {
            let before = code[..pos].trim_end().chars().last();
            let after = code[pos + name.len()..].chars().next();
            !before.is_some_and(|c| c == '.')
                && !code[..pos].chars().last().is_some_and(is_ident)
                && !after.is_some_and(is_ident)
        })
    })
}

#[test]
fn string_defaults_escape_control_characters_once() {
    let mut abc = Abc::default();
    abc.pool.strings.push("\n\r\t\\n\"\0".into());
    assert_eq!(literal_from_kind(&abc, 1, 1).unwrap(), r#""\n\r\t\\n\"\u0000""#);
}

#[test]
fn fd_qualifies_colliding_acronyms_and_same_package_field_types() {
    let empty = std::collections::HashSet::new();
    let deps = ["a.JSON".into(), "b.JSON".into(), "p.Widget".into()].into_iter().collect();
    let input = "var Widget:p.Widget; a.JSON.parse(s); b.JSON.parse(s);";
    let source = fold_imports(input, "p", "Clip", &deps, &empty, &deps, true);
    assert!(source.contains(input), "{source}");
}

#[test]
fn fd_checks_sibling_abc_types_before_shortening_imports() {
    let mut player = PlayerTraits::default();
    player.movie_types = std::sync::Arc::new(["other.Widget".into()].into_iter().collect());
    let mut deps = ["pkg.Widget".into(), "pkg.Label".into()].into_iter().collect();
    add_wildcard_import_collisions("", &Default::default(), &["other".into()].into_iter().collect(),
        &mut deps, &player);
    assert!(deps.contains("other.Widget"));
    assert!(!deps.contains("other.Label"));
}

#[test]
fn fd_preserves_both_imports_for_qualified_casts() {
    let empty = std::collections::HashSet::new();
    let deps = ["flash.geom.Transform".into(), "mx.geom.Transform".into()].into_iter().collect();
    let input = "var t:flash.geom.Transform = v as mx.geom.Transform; trace(\"Transform\");";
    let source = fold_imports(input, "", "Clip", &deps, &empty, &deps, true);
    assert!(source.contains(input));
    assert!(source.contains("import flash.geom.Transform;"));
    assert!(source.contains("import mx.geom.Transform;"));
}

#[test]
fn fd_preserves_shadowed_base_and_shortens_namespace_qualifiers() {
    let empty = std::collections::HashSet::new();
    let deps = ["pkg.Widget".into(), "ns.custom".into()].into_iter().collect();
    let input = "class Widget extends pkg.Widget { ns.custom::y = 1; this.ns.custom::x = \"this.ns.custom::x\"; }";
    let source = fold_imports(input, "", "Widget", &deps, &empty, &deps, true);
    assert!(source.contains("class Widget extends pkg.Widget { custom::y = 1;"));
    assert!(source.contains("this.custom::x = \"this.ns.custom::x\";"));
}

#[test]
fn fd_keeps_qualified_class_when_wildcard_exposes_same_short_name() {
    let player = PlayerTraits {
        movie_types: Default::default(),
        custom_members: Default::default(),
        static_string_params: Default::default(),
        movie_arity: Default::default(),
        movie_returns: Default::default(),
        movie_interfaces: Default::default(),
        classes: std::sync::Arc::new(
            [("flash.events.VideoEvent".into(), PlayerClassTypes::default())]
                .into_iter().collect(),
        ),
    };
    let known = ["fl.video.VideoEvent".into(), "fl.video.OtherEvent".into()]
        .into_iter().collect();
    let wildcard = ["flash.events".into()].into_iter().collect();
    let input = "var x:fl.video.VideoEvent; var y:fl.video.OtherEvent; trace(\"fl.video.VideoEvent\");";
    let mut imports = std::collections::HashSet::new();
    add_wildcard_import_collisions(input, &known, &wildcard, &mut imports, &player);
    let source = fold_imports(input, "fl.video", "VideoPlayer", &known, &wildcard, &imports, true);
    assert!(source.contains("var x:fl.video.VideoEvent;"));
    assert!(source.contains("var y:OtherEvent;"));
    assert!(source.contains("import flash.events.*;"));
    assert!(!source.contains("import flash.events.VideoEvent;"));
    let source = fold_imports(input, "fl.video", "VideoPlayer", &known, &wildcard,
                              &std::collections::HashSet::new(), true);
    assert!(source.contains("var x:VideoEvent;"));
}

#[test]
fn fd_explicit_acronym_import_uses_short_name_only_if_unambiguous() {
    let empty = std::collections::HashSet::new();
    let deps = ["flash.system.IME".into()].into_iter().collect();
    let input = "flash.system.IME.enabled = true; trace(\"flash.system.IME\");";
    let export = |body, imports, fd| fold_imports(body, "sample", "Example", &empty, &empty, imports, fd);
    let shortened = export(input, &deps, true);
    assert!(shortened.contains("import flash.system.IME;"));
    assert!(shortened.contains("IME.enabled = true; trace(\"flash.system.IME\");"));
    assert!(!shortened.contains("flash.system.IME.enabled"));
    assert!(export(input, &deps, false).contains("flash.system.IME.enabled"));
    assert!(export(input, &empty, true).contains("flash.system.IME.enabled"));
    assert!(export("var IME:Object; flash.system.IME.enabled;", &deps, true)
        .contains("flash.system.IME.enabled"));
    let conflict = ["flash.system.IME".into(), "another.IME".into()].into_iter().collect();
    assert!(export(input, &conflict, true).contains("flash.system.IME.enabled"));
}

/// Word-bounded literal replacement (no dotted-boundary leaks).
// Only inferred temporaries initialized directly by an AIR constructor
// can use runtime lookup. Leave signatures, fields and coercions intact.
fn resolve_air_local(body: &mut String, q: &str) {
    let Some((pkg, name)) = q.rsplit_once('.') else { return };
    let lookup = format!("flash.utils.getDefinitionByName(\"{pkg}::{name}\")");
    let init = format!(":{q} = new {q}();");
    let mut edits = Vec::new();
    for (lo, hi) in code_spans(body) {
        let code = &body[lo..hi];
        for (offset, _) in code.match_indices(&init) {
            let line = code[..offset].rsplit('\n').next().unwrap().trim_start();
            let Some(reg) = line.strip_prefix("var _loc").and_then(|s| s.strip_suffix('_')) else { continue };
            if reg.is_empty() || !reg.bytes().all(|b| b.is_ascii_digit()) { continue; }
            let pos = lo + offset;
            edits.push(pos..pos + init.len());
        }
    }
    if edits.is_empty() { return; }
    for range in edits.into_iter().rev() {
        body.replace_range(range, &format!(":* = new ({lookup} as Class)();"));
    }
    if name == "File" {
        *body = replace_word_bounded(body, &format!("{q}.applicationDirectory"),
            &format!("{lookup}.applicationDirectory"));
    }
}

#[test]
fn air_lookup_keeps_public_types_and_non_code_intact() {
    let q = "flash.filesystem.File";
    let mut body = concat!(
        "public var file:flash.filesystem.File;\n",
        "// var _loc2_:flash.filesystem.File = new flash.filesystem.File();\n",
        "var _loc3_:flash.filesystem.File = new flash.filesystem.File();\n",
        "trace(flash.filesystem.File.applicationDirectory, \"flash.filesystem.File.applicationDirectory\");",
    ).to_string();
    resolve_air_local(&mut body, q);
    assert!(body.contains("public var file:flash.filesystem.File;"));
    assert!(body.contains("// var _loc2_:flash.filesystem.File = new flash.filesystem.File();"));
    assert!(body.contains("var _loc3_:* = new (flash.utils.getDefinitionByName("));
    assert!(body.contains("\"flash.filesystem.File.applicationDirectory\""));
    assert_eq!(body.matches("flash.filesystem::File").count(), 2);
}

fn replace_word_bounded(text: &str, from: &str, to: &str) -> String {
    let mut replaced = String::new();
    let mut copied_until = 0;
    for (start, end) in code_spans(text) {
        let code = &text[start..end];
        let mut rest = code;
        let mut code_out = String::new();
        while let Some(pos) = rest.find(from) {
            let before = rest[..pos].chars().last();
            let after = rest[pos + from.len()..].chars().next();
            let boundary_before = before
                .map(|c| !(c.is_alphanumeric() || c == '_' || c == '.'))
                .unwrap_or(true);
            let boundary_after = after
                .map(|c| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(true);
            if boundary_before && boundary_after {
                code_out.push_str(&rest[..pos]);
                code_out.push_str(to);
            } else {
                code_out.push_str(&rest[..pos + from.len()]);
            }
            rest = &rest[pos + from.len()..];
        }
        code_out.push_str(rest);
        replaced.push_str(&text[copied_until..start]);
        replaced.push_str(&code_out);
        copied_until = end;
    }
    replaced.push_str(&text[copied_until..]);
    replaced
}

/// Byte ranges containing ActionScript code, excluding strings and comments.
/// Import folding must never rewrite qualified names inside `getDefinition`
/// strings or explanatory comments.
fn code_spans(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut code_start = 0;
    let mut i = 0;
    while i < bytes.len() {
        let comment_len = if bytes[i] == b'/' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'/' => Some(2),
                b'*' => Some(3),
                _ => None,
            }
        } else {
            None
        };
        if let Some(kind) = comment_len {
            if code_start < i {
                spans.push((code_start, i));
            }
            if kind == 2 {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += text[i..].chars().next().map_or(1, char::len_utf8);
                }
            } else {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += text[i..].chars().next().map_or(1, char::len_utf8);
                }
                i = (i + 2).min(bytes.len());
            }
            code_start = i;
            continue;
        }
        if bytes[i] == b'\'' || bytes[i] == b'"' {
            if code_start < i {
                spans.push((code_start, i));
            }
            let quote = bytes[i];
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 1;
                    if i < bytes.len() {
                        i += text[i..].chars().next().map_or(1, char::len_utf8);
                    }
                } else if bytes[i] == quote {
                    i += 1;
                    break;
                } else {
                    i += text[i..].chars().next().map_or(1, char::len_utf8);
                }
            }
            code_start = i;
            continue;
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    if code_start < bytes.len() {
        spans.push((code_start, bytes.len()));
    }
    spans
}

/// A segment that can name a class: capitalized, not an ALL-CAPS constant
/// like `ENTER_FRAME`.
fn class_like(seg: &str) -> bool {
    let mut chars = seg.chars();
    match chars.next() {
        Some(c) if c.is_uppercase() => {}
        _ => return false,
    }
    !(seg.len() > 1
        && seg
            .chars()
            .all(|c| c.is_uppercase() || c == '_' || c.is_ascii_digit()))
}

/// Collects every dotted identifier chain with ≥ 2 segments from the
/// source (import candidates are derived from these in `fold_imports`).
fn qualified_names(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let is_id_start = |c: char| c.is_alphabetic() || c == '_';
    let is_id = |c: char| c.is_alphanumeric() || c == '_';
    for (start, end) in code_spans(body) {
        let chars: Vec<char> = body[start..end].chars().collect();
        let mut i = 0usize;
        while i < chars.len() {
            if !is_id_start(chars[i]) {
                i += 1;
                continue;
            }
            let start = i;
            while i < chars.len() && is_id(chars[i]) {
                i += 1;
            }
            let mut chain_end = i;
            let mut qualified = false;
            while chain_end + 1 < chars.len()
                && chars[chain_end] == '.'
                && is_id_start(chars[chain_end + 1])
            {
                let mut j = chain_end + 1;
                while j < chars.len() && is_id(chars[j]) {
                    j += 1;
                }
                chain_end = j;
                qualified = true;
            }
            if qualified {
                let q: String = chars[start..chain_end].iter().collect();
                if out.iter().all(|x| *x != q) {
                    out.push(q);
                }
                i = chain_end;
            }
        }
    }
    out
}

fn qualified_class_names(abc: &Abc) -> std::collections::HashSet<String> {
    // every class's full name in this ABC — qualified references shorten to
    // the longest known class prefix (FFDec uses the same resolution)
    abc.instances
        .iter()
        .map(|inst| {
            let (pkg, name) = qname_parts(abc, inst.name);
            if pkg.is_empty() {
                name
            } else {
                format!("{pkg}.{name}")
            }
        })
        .collect()
}

/// Renders every class of an ABC: (relative .as path, source).
pub fn render_abc(abc: &Abc, player: &PlayerTraits) -> Vec<(String, String)> {
    render_abc_filtered(abc, player, None).files
}

fn render_abc_filtered(abc: &Abc, player: &PlayerTraits, filter: Option<&dyn Fn(&str) -> bool>) -> As3ClassExport {
    let all_classes = qualified_class_names(abc);
    let mut files = Vec::new();
    let layout = Layout::new(abc, As3Engine::Legacy);
    for ix in 0..abc.instances.len() {
        let path = layout.classes[&ix].clone();
        if filter.is_some_and(|keep| !keep(&path)) { continue; }
        let source = render_class(abc, ix, player, &all_classes)
            .unwrap_or_else(|e| format!("// render failed: {e}\n"));
        files.push((path, source));
    }
    // Script-level traits that are not class traits (e.g. `public namespace
    // mx_internal = "…";`) get their own files (FFDec script export).
    for (i, script) in abc.scripts.iter().enumerate() {
        let Some(path) = layout.scripts.get(&i) else { continue };
        if filter.is_some_and(|keep| !keep(path)) { continue; }
        let Some((_, src)) = render_script_traits(
            abc,
            script,
            player,
            &all_classes,
            &std::collections::HashMap::new(),
            false,
            &mut |ix, owner, _, count| method_body_source(abc, ix, owner, count, false),
        ) else {
            continue;
        };
        files.push((path.clone(), src));
    }
    As3ClassExport { files, diagnostics: layout.diagnostics }
}

fn render_script_traits(
    abc: &Abc,
    script: &swfdec_abc::model::ScriptInfo,
    player: &PlayerTraits,
    all_classes: &std::collections::HashSet<String>,
    fd_folded: &std::collections::HashMap<String, String>,
    fd_identifiers: bool,
    method_body: &mut impl FnMut(Option<usize>, usize, bool, usize) -> String,
) -> Option<(String, String)> {
    let mut out = String::new();
    let mut pkg = String::new();
    for t in &script.traits {
        let base = t.kind & 0x07;
        if base == trait_kind::CLASS {
            continue;
        }
        let (tpkg, _tname) = qname_parts(abc, t.name);
        pkg = tpkg.clone();
        // Script traits are never class members: no instance context.
        render_trait(
            abc,
            t,
            false,
            false,
            usize::MAX,
            &mut out,
            fd_folded,
            player,
            fd_identifiers,
            method_body,
        );
    }
    if out.trim().is_empty() {
        return None;
    }
    let mut body = fold_imports(
        &out,
        &pkg,
        "",
        all_classes,
        &std::collections::HashSet::new(),
        &std::collections::HashSet::new(),
        false,
    );
    // script-level traits are package members: 3-space indent, not the
    // 6-space class-member indent (FFDec script files)
    if body.starts_with("      ") {
        body = format!("   {}", &body[6..]);
    }
    body = body.replace("\n      ", "\n   ");
    let src = format!("package {pkg}\n{{\n{}}}\n\n", body);
    let pkg_dirs = pkg.replace('.', "/");
    let path = script
        .traits
        .iter()
        .find(|t| t.kind & 0x07 != trait_kind::CLASS)
        .map(|t| {
            let (_, n) = qname_parts(abc, t.name);
            if pkg_dirs.is_empty() {
                format!("{n}.as")
            } else {
                format!("{pkg_dirs}/{n}.as")
            }
        })
        .unwrap_or_default();
    Some((path, src))
}

/// Removes Flash timeline-binding statements from a constructor body
/// (`addFrameScript(...)` calls) and the implicit trailing `return;`.
fn strip_timeline_bindings(source: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut open = 0i64;
    for line in source.lines() {
        if open == 0 && line.trim_start().starts_with("addFrameScript(") {
            open = line.matches('(').count() as i64 - line.matches(')').count() as i64;
            if open < 0 {
                open = 0;
            }
            continue;
        }
        if open > 0 {
            open += line.matches('(').count() as i64 - line.matches(')').count() as i64;
            if open < 0 {
                open = 0;
            }
            continue;
        }
        out.push(line);
    }
    while let Some(last) = out.last() {
        let t = last.trim();
        if t == "return;" || t.is_empty() {
            out.pop();
        } else {
            break;
        }
    }
    if out.is_empty() {
        String::new()
    } else {
        out.join("\n") + "\n"
    }
}

#[path = "fd/class_probe.rs"]
pub mod fd_class;
