//! FFDec-style class export over fd method bodies. The existing class shell
//! owns declarations and imports; there is no legacy method-body fallback.

use super::*;
use crate::fd::behav;
use crate::fd::writer::{Formatting, Writer};
use crate::fd::{graph, item::K, names, render};
use crate::insn::{decode_insns, Insn};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
#[cfg(test)]
use std::path::{Path, PathBuf};
use swfdec_abc::model::MethodBody;
#[cfg(test)]
use swfdec_core::{tags::code, Swf, Timeline};

#[cfg(test)]
const SCROLLBAR: &str = "fl/controls/UIScrollBar.as";

#[cfg(test)]
fn embedded_player_traits() -> PlayerTraits {
    let Ok(swf) = Swf::parse(include_bytes!("../../../playerglobal.swf")) else {
        return PlayerTraits::new();
    };
    let mut abcs = Vec::new();
    collect_abcs(&swf.timeline, &mut abcs);
    crate::classgen::player_traits_from_abcs(&abcs)
}

/// A stripped method can keep its newactivation and numbered slot
/// instructions without any name traits. Preserve each slot as a separate
/// function-scoped binding. Never infer a slot from a different receiver.
fn bind_unnamed_activation(
    tree: &[crate::fd::item::It],
    ctx: &mut render::RenderCtx,
    insns: &[Insn],
    diagnostics: &mut String,
    path: &str,
    body: usize,
) -> String {
    if insns.iter().filter(|i| i.name == "newactivation").count() != 1 {
        return String::new();
    }
    let mut pending = tree.to_vec();
    let mut visited = HashSet::new();
    let mut slots = std::collections::BTreeMap::new();
    while let Some(it) = pending.pop() {
        if !visited.insert(std::rc::Rc::as_ptr(&it)) { continue; }
        if matches!(it.borrow().k, K::NewFunction { .. }) { continue; }
        pending.extend(behav::sub_items(&it));
        let mut node = it.borrow_mut();
        let (name, scope, index) = match &mut node.k {
            K::SetSlot { slot_name, scope: Some(scope), slot_index, .. }
            | K::GetSlot { slot_name, scope: Some(scope), slot_index, .. }
                if slot_name.is_none() && *slot_index > 0 => (slot_name, scope, *slot_index),
            _ => continue,
        };
        if !matches!(scope.borrow().k, K::NewActivation { .. }) { continue; }
        let key = -index;
        *name = Some(key);
        slots.entry(index).or_insert_with(|| {
            let mut name = format!("_activation{index}_");
            while ctx.slot_names.values().chain(ctx.local_reg_names.values()).any(|n| n == &name) {
                name.push('_');
            }
            std::sync::Arc::make_mut(&mut ctx.slot_names).insert(key, name.clone());
            name
        });
    }
    let mut declarations = String::new();
    for (index, name) in slots {
        writeln!(diagnostics, "ACTIVATION {path} body={body} slot={index} missing trait -> {name}").unwrap();
        writeln!(declarations, "         var {name}:*;").unwrap();
    }
    declarations
}

fn written_slot(item: &crate::fd::item::It) -> Option<i32> {
    match &item.borrow().k {
        K::SetSlot { slot_name, .. } => *slot_name,
        _ => None,
    }
}
fn visit_writes(
    item: &crate::fd::item::It,
    visited: &mut HashSet<usize>,
    written: &mut HashSet<i32>,
) {
    if !visited.insert(std::rc::Rc::as_ptr(item) as usize) {
        return;
    }
    if let Some(slot) = written_slot(item) {
        written.insert(slot);
    }
    for child in behav::sub_items(item) {
        visit_writes(&child, visited, written);
    }
}

/// Mirror FFDec's first-slot-write declaration for straight-line assignments.
/// Retain the existing uninitialized declaration for conditional/compound
/// writes or assignments that the renderer did not print as a statement.
fn declare_activation_slots_at_first_write<'a>(
    text: &str,
    tree: &[crate::fd::item::It],
    context: &render::RenderCtx,
    types: &HashMap<&'a str, &str>,
) -> (String, HashSet<&'a str>) {
    if types.is_empty() {
        return (text.to_owned(), HashSet::new());
    }
    let mut pending = HashMap::new();
    let mut written = HashSet::new();
    let mut visited = HashSet::new();
    for command in tree {
        // After a standalone call or control flow leave method-scope
        // declarations intact. Such commands may observe activation state
        // through callbacks or introduce first writes in nested blocks.
        if matches!(
            &command.borrow().k,
            K::CallProperty { .. }
                | K::CallSuper { .. }
                | K::Call { .. }
                | K::If { .. }
                | K::Try { .. }
                | K::Switch { .. }
                | K::While { .. }
                | K::DoWhile { .. }
                | K::For { .. }
                | K::ForIn { .. }
                | K::ForEachIn { .. }
                | K::With { .. }
        ) {
            break;
        }
        if let Some(slot) = written_slot(command) {
            if !written.contains(&slot)
                && matches!(&command.borrow().k, K::SetSlot { compound_operator: None, .. })
                && command.borrow().value.is_some()
            {
                if let Some(name) = context.slot_names.get(&slot) {
                    if !context.local_reg_names.values().any(|local| local == name) {
                        if let Some((&name, &ty)) = types.get_key_value(name.as_str()) {
                            pending.insert(name, ty);
                        }
                    }
                }
            }
        }
        visit_writes(command, &mut visited, &mut written);
    }
    let mut source = String::new();
    let mut declared = HashSet::new();
    for line in text.split_inclusive('\n') {
        // RenderCtx's root statement indent is three spaces. Never rewrite a
        // nested assignment or an occurrence within the rendered RHS.
        if let Some((name, value)) = line.strip_prefix("   ").and_then(|line| line.split_once(" = ")) {
            if let Some((name, ty)) = pending.remove_entry(name) {
                declared.insert(name);
                write!(source, "   var {name}:{ty} = {value}").unwrap();
                continue;
            }
        }
        source.push_str(line);
    }
    (source, declared)
}

fn initializer_value_has_no_locals(item: &crate::fd::item::It) -> bool {
    let borrowed = item.borrow();
    if matches!(
        &borrowed.k,
        K::LocalReg { .. }
            | K::SetTemporary { .. }
            | K::Temporary { .. }
            | K::Duplicate { .. }
            | K::DuplicateSource { .. }
            | K::Unparsed { .. }
    ) {
        return false;
    }
    drop(borrowed);
    crate::fd::behav::sub_items(item)
        .iter()
        .all(initializer_value_has_no_locals)
}

/// A field declaration initializer does not run in the constructor's
/// receiver/scope. Preserve expressions dependent on that receiver there.
fn requires_instance_scope(item: &crate::fd::item::It) -> bool {
    let is_this = |child: &crate::fd::item::It| {
        matches!(&crate::fd::item::through_register(child).borrow().k, K::This { .. })
    };
    let needs_scope = match &item.borrow().k {
        K::GetProperty { object: Some(object), .. } => is_this(object),
        K::CallProperty { receiver, .. } => is_this(receiver),
        K::GetSlot { scope: Some(scope), .. } => is_this(scope),
        K::This { .. } | K::GetSuper { .. } | K::CallSuper { .. } | K::NewFunction { .. } => true,
        _ => false,
    };
    // In a field initializer Compc can bind `this` to the class object,
    // even when it is only passed as a constructor argument.
    needs_scope || behav::sub_items(item).iter().any(requires_instance_scope)
}

fn assigned_slot_name(
    abc: &Abc,
    traits: &[swfdec_abc::model::Trait],
    slot_id: i32,
) -> Option<String> {
    traits.iter().find_map(|trait_| {
        if trait_.kind & 0x07 != trait_kind::SLOT && trait_.kind & 0x07 != trait_kind::CONST {
            return None;
        }
        match trait_.data {
            TraitData::Slot { slot_id: found, .. } if found as i32 == slot_id => {
                Some(simple_name(abc, trait_.name))
            }
            _ => None,
        }
    })
}

fn resolved_property_name(item: &crate::fd::item::It) -> Option<String> {
    match &item.borrow().k {
        K::FullMultiname {
            name: None,
            ns: None,
            resolved: Some(name),
            ..
        } => Some(name.clone()),
        _ => None,
    }
}

// ASC can build a literal vector by duplicating the constructor result
// and writing every element in order. At class scope the scratch local
// cannot be declared as an instance field. Require a complete, straight-
// line initializer with no other statements before replacing it.
fn static_vector_literal(abc: &Abc, class: usize, code: &[Insn]) -> Option<(String, String)> {
    let [this, scope, target, find, get, element, apply, size, ctor, writes @ .., store, end] = code else {
        return None;
    };
    if this.name != "getlocal0" || scope.name != "pushscope" || target.name != "findproperty"
        || find.name != "findpropstrict" || get.name != "getproperty" || element.name != "getlex"
        || apply.name != "applytype" || apply.values != [1] || size.name != "pushbyte"
        || ctor.name != "construct" || ctor.values != [1] || store.name != "setproperty"
        || store.values != target.values || end.name != "returnvoid"
        || writes.is_empty() || writes.len() % 4 != 0 || size.values != [(writes.len() / 4) as i64]
    {
        return None;
    }
    let vector = abc.pool.multiname(find.values[0] as u32)?;
    let [ns] = abc.pool.ns_set(vector.ns_set)?.ns.as_slice() else { return None };
    if abc.pool.string(abc.pool.namespace(*ns)?.name)? != "__AS3__.vec"
        || abc.pool.string(vector.name)? != "Vector"
        || simple_name(abc, get.values[0] as u32) != "Vector"
    {
        return None;
    }
    let subtype = type_name(abc, element.values[0] as u32);
    if !matches!(subtype.as_str(), "Number" | "int" | "uint") { return None; }
    let field = abc.classes.get(class)?.traits.iter().find(|t| t.name == target.values[0] as u32)?;
    let TraitData::Slot { type_index, value_index: 0, .. } = field.data else { return None };
    if type_name(abc, type_index) != format!("Vector.<{subtype}>") { return None; }
    let mut values = Vec::new();
    for (index, group) in writes.chunks_exact(4).enumerate() {
        let [dup, key, value, set] = group else { return None };
        if dup.name != "dup" || key.name != "pushbyte" || key.values != [index as i64]
            || set.name != "setproperty"
            || abc.pool.multiname(set.values[0] as u32)?.kind != swfdec_abc::model::mn_kind::MULTINAMEL
        {
            return None;
        }
        let write = abc.pool.multiname(set.values[0] as u32)?;
        let [public] = abc.pool.ns_set(write.ns_set)?.ns.as_slice() else { return None };
        let public = abc.pool.namespace(*public)?;
        if public.kind != swfdec_abc::model::ns_kind::PACKAGE
            || !abc.pool.string(public.name).unwrap_or_default().is_empty()
        {
            return None;
        }
        let n = match value.name {
            "dup" => index as i64,
            "pushbyte" => value.values[0],
            _ => return None,
        };
        values.push(n.to_string());
    }
    Some((simple_name(abc, field.name), format!("new <{subtype}>[{}]", values.join(","))))
}

#[test]
fn static_vector_requires_complete_ordered_public_writes() {
    use swfdec_abc::model::{mn_kind, ns_kind, trait_kind, ClassInfo, Multiname, Namespace, NsSet, Trait};
    let mut abc = Abc::default();
    abc.pool.strings.extend(["field", "Vector", "__AS3__.vec", "Number"].map(String::from));
    for name in [0, 3] {
        abc.pool.namespaces.push(Namespace { kind: ns_kind::PACKAGE, name });
    }
    abc.pool.ns_sets.extend([NsSet { ns: vec![2] }, NsSet { ns: vec![1] }]);
    for (kind, name, ns, ns_set) in [
        (mn_kind::QNAME, 1, 1, 0),
        (mn_kind::MULTINAME, 2, 0, 1),
        (mn_kind::QNAME, 4, 1, 0),
        (mn_kind::MULTINAMEL, 0, 0, 2),
    ] {
        abc.pool.multinames.push(Multiname { kind, name, ns, ns_set, qname: 0, params: vec![] });
    }
    abc.pool.multinames.push(Multiname {
        kind: mn_kind::TYPENAME, name: 0, ns: 0, ns_set: 0, qname: 2, params: vec![3],
    });
    abc.classes.push(ClassInfo {
        cinit: 0,
        traits: vec![Trait {
            kind: trait_kind::SLOT, name: 1, metadata: vec![],
            data: TraitData::Slot { slot_id: 1, type_index: 5, value_index: 0, value_kind: 0 },
        }],
    });
    let mut code = decode_insns(&[
        0xd0, 0x30, 0x5e, 1, 0x5d, 2, 0x66, 2, 0x60, 3, 0x53, 1, 0x24, 2, 0x42, 1,
        0x2a, 0x24, 0, 0x2a, 0x61, 4, 0x2a, 0x24, 1, 0x24, 7, 0x61, 4, 0x61, 1, 0x47,
    ]).unwrap();
    assert_eq!(static_vector_literal(&abc, 0, &code),
        Some(("field".into(), "new <Number>[0,7]".into())));
    code[14].values[0] = 0;
    assert_eq!(static_vector_literal(&abc, 0, &code), None);
    code[14].values[0] = 1;
    abc.pool.ns_sets[1].ns = vec![2];
    assert_eq!(static_vector_literal(&abc, 0, &code), None);
}

fn class_initializer_target_name(
    abc: &Abc,
    traits: &[swfdec_abc::model::Trait],
    item: &crate::fd::item::It,
) -> Option<String> {
    let borrowed = item.borrow();
    match &borrowed.k {
        K::SetSlot {
            slot_index,
            compound_operator: None,
            ..
        } => assigned_slot_name(abc, traits, *slot_index),
        K::SetProperty {
            object: Some(object),
            prop,
            compound_operator: None,
            ..
        }
        | K::InitProperty {
            object: Some(object),
            prop,
            compound_operator: None,
            ..
        } => {
            let name = resolved_property_name(prop)?;
            let owner_matches = match &object.borrow().k {
                K::FindProperty { prop: found_prop } => {
                    resolved_property_name(found_prop).as_deref() == Some(name.as_str())
                }
                K::GetLex { property_name, .. } => u32::try_from(*property_name)
                    .ok()
                    .is_some_and(|mn| simple_name(abc, mn) == name),
                _ => false,
            };
            owner_matches.then_some(name)
        }
        _ => None,
    }
}

fn instance_initializer_target_name(
    abc: &Abc,
    traits: &[swfdec_abc::model::Trait],
    item: &crate::fd::item::It,
) -> Option<String> {
    let borrowed = item.borrow();
    match &borrowed.k {
        K::SetSlot {
            slot_index,
            slot_object: Some(object),
            compound_operator: None,
            ..
        } if matches!(&object.borrow().k, K::This { .. }) => {
            assigned_slot_name(abc, traits, *slot_index)
        }
        K::SetProperty {
            object: Some(object),
            prop,
            compound_operator: None,
            ..
        }
        | K::InitProperty {
            object: Some(object),
            prop,
            compound_operator: None,
            ..
        } => {
            let name = resolved_property_name(prop)?;
            matches!(&object.borrow().k, K::This { .. }).then_some(name)
        }
        _ => None,
    }
}

fn trivial_local_value(item: &crate::fd::item::It) -> bool {
    let node = item.borrow();
    match &node.k {
        K::Null | K::Undefined | K::True | K::False | K::Bool(_) | K::Nan
        | K::Int(_) | K::Double(_) | K::Str { .. } => true,
        K::Coerce { .. } | K::Convert { .. } => {
            node.value.as_ref().is_some_and(trivial_local_value)
        }
        _ => false,
    }
}

/// ASC may instantiate a literal XML value by root QName, then use a
/// lexical findproperty and initproperty to bind this class's private const.
fn builtin_xml_const_initializer(
    abc: &Abc,
    traits: &[swfdec_abc::model::Trait],
    command: &crate::fd::item::It,
    insns: &[Insn],
) -> Option<(usize, u32, crate::fd::item::It)> {
    use swfdec_abc::model::{mn_kind, ns_kind};
    let is_builtin_xml = |mn: u32| {
        abc.pool.multiname(mn).is_some_and(|m| {
            m.kind == mn_kind::QNAME && abc.pool.string(m.name) == Some("XML")
                && abc.pool.namespace(m.ns).is_some_and(|ns| {
                    ns.kind == ns_kind::PACKAGE && abc.pool.string(ns.name) == Some("")
                })
        })
    };
    let exact_name = |property: &crate::fd::item::It| match &property.borrow().k {
        K::FullMultiname { mn, name: None, ns: None, .. } => u32::try_from(*mn).ok(),
        _ => None,
    };
    let node = command.borrow();
    let K::InitProperty { object: Some(receiver), prop, compound_operator: None, .. } = &node.k
    else { return None };
    let name = exact_name(prop)?;
    let K::FindProperty { prop: owner } = &receiver.borrow().k else { return None };
    if exact_name(owner) != Some(name)
        || !abc.pool.multiname(name).is_some_and(|m| {
            m.kind == mn_kind::QNAME
                && abc.pool.namespace(m.ns).is_some_and(|ns| ns.kind == ns_kind::PRIVATE)
        })
    {
        return None;
    }
    let field = traits.iter().position(|trait_| {
        trait_.name == name && trait_.kind & 0x07 == trait_kind::CONST
            && matches!(trait_.data, TraitData::Slot { type_index, value_index: 0, .. }
                if is_builtin_xml(type_index))
    })?;
    if traits.iter().any(|trait_| is_builtin_xml(trait_.name))
        || abc.instances.iter().any(|instance| is_builtin_xml(instance.name))
        || abc.scripts.iter().any(|script| {
            script.traits.iter().any(|trait_| is_builtin_xml(trait_.name))
        })
    {
        return None;
    }
    let value = node.value.as_ref()?;
    let constructor = value.borrow();
    let K::Construct { object, args } = &constructor.k else { return None };
    let [literal] = args.as_slice() else { return None };
    if !matches!(literal.borrow().k, K::Str { .. }) {
        return None;
    }
    let lexical_class = object.borrow();
    let K::GetLex { property_name, .. } = lexical_class.k else { return None };
    let class_name = u32::try_from(property_name).ok()?;
    if !is_builtin_xml(class_name) {
        return None;
    }
    let first = lexical_class.src?;
    // A class declaration cannot reproduce a changed default XML
    // namespace or a dynamic lexical scope established by the constructor.
    // Require an ordinary this scope followed only by literal local setup.
    let prefix = insns.get(..first)?.iter().filter(|insn| {
        !matches!(insn.name, "debug" | "debugfile" | "debugline" | "nop")
    }).collect::<Vec<_>>();
    let [get_this, push_scope, locals @ ..] = prefix.as_slice() else { return None };
    if get_this.name != "getlocal0" || push_scope.name != "pushscope"
        || locals.len() % 2 != 0
        || locals.chunks_exact(2).any(|pair| {
            let [literal, local] = pair else { return true };
            !matches!(literal.name, "pushbyte" | "pushshort" | "pushint" | "pushuint"
                | "pushdouble" | "pushstring" | "pushnull" | "pushundefined" | "pushtrue"
                | "pushfalse" | "pushnan")
                || !(matches!(local.name, "setlocal1" | "setlocal2" | "setlocal3")
                    || (local.name == "setlocal" && local.values.first().is_some_and(|&r| r > 0)))
        })
    {
        return None;
    }
    let [get_class, get_str, construct, find_receiver, swap, initialize] =
        insns.get(first..first.checked_add(6)?)? else { return None };
    if get_class.name != "getlex" || get_class.values != [i64::from(class_name)]
        || get_str.name != "pushstring" || literal.borrow().src != Some(first + 1)
        || construct.name != "construct" || construct.values != [1]
        || constructor.src != Some(first + 2)
        || find_receiver.name != "findproperty" || find_receiver.values != [i64::from(name)]
        || receiver.borrow().src != Some(first + 3) || swap.name != "swap"
        || initialize.name != "initproperty" || initialize.values != [i64::from(name)]
        || node.src != Some(first + 5)
        || insns.iter().any(|insn| insn.targets.iter().any(|target| {
            get_class.offset <= *target && *target <= initialize.offset
        }))
    {
        return None;
    }
    Some((field, name, value.clone()))
}

/// Some constructors encode initproperty for an immutable own field
/// after setting up literal locals, but before calling super. AS3 source
/// must initialize the const at its declaration, not by assignment.
fn leading_constructor_const_initializers(
    abc: &Abc,
    body: &MethodBody,
    traits: &[swfdec_abc::model::Trait],
    commands: &[&crate::fd::item::It],
    insns: &[Insn],
) -> Option<Vec<(usize, u32, crate::fd::item::It)>> {
    let harmless_local = |command: &crate::fd::item::It| {
        let node = command.borrow();
        let harmless = match &node.k {
            K::Empty | K::Comment | K::DocComment => true,
            K::Declaration { assignment, show_value, .. } => {
                let assignment = assignment.borrow();
                matches!(assignment.k, K::SetLocal { .. })
                    && (!show_value || assignment.value.as_ref().is_some_and(trivial_local_value))
            }
            K::SetLocal { .. } => node.value.as_ref().is_some_and(trivial_local_value),
            K::SetSlot {
                scope: Some(scope), compound_operator: None, ..
            } => {
                matches!(
                    &crate::fd::item::through_register(scope).borrow().k,
                    K::NewActivation { .. }
                ) && node.value.as_ref().is_some_and(trivial_local_value)
            }
            _ => false,
        };
        harmless
    };
    let index = commands.iter().position(|cmd| !harmless_local(cmd))?;
    fn own_field_init(
        traits: &[swfdec_abc::model::Trait],
        command: &crate::fd::item::It,
    ) -> Option<(usize, u32, crate::fd::item::It)> {
        let instruction = command.borrow();
        let K::InitProperty {
            object: Some(object), prop, compound_operator: None, ..
        } = &instruction.k else { return None };
        if !matches!(&object.borrow().k, K::This { .. }) {
            return None;
        }
        let K::FullMultiname { mn, name: None, ns: None, .. } = &prop.borrow().k
        else { return None };
        let name = u32::try_from(*mn).ok()?;
        let field = traits.iter().position(|t| {
            t.name == name && matches!(t.data, TraitData::Slot { value_index: 0, .. })
        })?;
        Some((field, name, instruction.value.clone()?))
    }

    fn literal_argument(item: &crate::fd::item::It) -> bool {
        if let K::NewArray { values } = &item.borrow().k {
            return values.iter().all(literal_argument);
        }
        trivial_local_value(item)
    }

    fn lower_own_field_reads(
        value: &crate::fd::item::It,
        traits: &[swfdec_abc::model::Trait],
        field: usize,
    ) -> Option<crate::fd::item::It> {
        use crate::fd::item::{mk, prec};
        let node = value.borrow();
        let K::ConstructProp { object, prop, args, ty, is_static } = &node.k
        else { return None };
        if !initializer_value_has_no_locals(value) {
            return None;
        }
        let mut stripped = false;
        let args = args.iter().map(|arg| {
            if literal_argument(arg) {
                return Some(arg.clone());
            }
            let arg = arg.borrow();
            let K::GetProperty { object: Some(receiver), prop, ty, call_ty, is_static: false, null_condition: false } = &arg.k
            else { return None };
            if !matches!(&receiver.borrow().k, K::This { .. }) {
                return None;
            }
            let K::FullMultiname { mn, name: None, ns: None, resolved: Some(text), .. } = &prop.borrow().k
            else { return None };
            if !fd_usable_binding_name(text) || !traits[..field].iter().any(|t| {
                t.name == *mn as u32 && matches!(t.data, TraitData::Slot { value_index, .. } if value_index != 0)
            }) {
                return None;
            }
            stripped = true;
            // Only this exact, earlier const-pool-initialized own field is
            // lowered. The compiler resolves its bare name to the same iinit receiver.
            Some(mk(K::GetProperty {
                object: None, prop: prop.clone(), ty: ty.clone(), call_ty: call_ty.clone(),
                is_static: false, null_condition: false,
            }, arg.src, arg.ls, prec::PRIMARY, None))
        }).collect::<Option<Vec<_>>>()?;
        stripped.then(|| mk(K::ConstructProp {
            object: object.clone(), prop: prop.clone(), args, ty: ty.clone(), is_static: *is_static,
        }, node.src, node.ls, node.precedence, None))
    }

    let xml = body.exceptions.is_empty()
        .then(|| builtin_xml_const_initializer(abc, traits, commands[index], insns))
        .flatten();
    let builtin_xml = xml.is_some();
    let (field, name, value) = own_field_init(traits, commands[index]).or(xml)?;
    let mut lowered = Vec::new();
    let (const_index, const_field, const_name, const_value) =
        if traits[field].kind & 0x07 == trait_kind::CONST {
            (index, field, name, value)
        } else {
            let value = lower_own_field_reads(&value, traits, field)?;
            let (next_field, next_name, next_value) = own_field_init(traits, commands.get(index + 1)?)?;
            if next_field <= field || traits[next_field].kind & 0x07 != trait_kind::CONST {
                return None;
            }
            lowered.push((index, name, value));
            (index + 1, next_field, next_name, next_value)
        };
    if traits[const_field].kind & 0x07 != trait_kind::CONST || !commands[const_index + 1..].iter()
        // Subsequent activation writes stay after the field initializer
        // and before super(), including conversions of captured arguments.
        .find(|cmd| {
            !harmless_local(cmd) && !matches!(&cmd.borrow().k,
                K::SetSlot { scope: Some(scope), compound_operator: None, .. }
                    if matches!(crate::fd::item::through_register(scope).borrow().k,
                        K::NewActivation { .. }))
        })
        .is_some_and(|next| matches!(&next.borrow().k, K::ConstructSuper { .. })) {
        return None;
    }
    let constructed = builtin_xml || match &const_value.borrow().k {
        K::ConstructProp { args, .. } => args.iter().all(literal_argument),
        _ => false,
    };
    if !constructed || !initializer_value_has_no_locals(&const_value) {
        return None;
    }
    lowered.push((const_index, const_name, const_value));
    Some(lowered)
}

#[test]
fn leading_xml_const_keeps_literal_before_super_and_rejects_non_builtin_class() {
    use swfdec_abc::model::{
        mn_kind, ns_kind, ClassInfo, ConstantPool, InstanceInfo, MethodInfo, Multiname, Namespace, Trait,
    };
    let qname = |name, ns| Multiname {
        kind: mn_kind::QNAME, name, ns, ns_set: 0, qname: 0, params: vec![],
    };
    let mut abc = Abc {
        pool: ConstantPool {
            strings: ["scriptXml", "XML", "Example", "<data/>", "other"]
                .map(str::to_owned).into(),
            namespaces: vec![
                Namespace { kind: ns_kind::PRIVATE, name: 0 },
                Namespace { kind: ns_kind::PACKAGE, name: 0 },
            ],
            multinames: vec![qname(1, 1), qname(2, 2), qname(3, 2)],
            ..ConstantPool::default()
        },
        instances: vec![InstanceInfo {
            name: 3, super_index: 0, flags: 0, protected_ns: 0,
            interfaces: vec![], iinit: 0,
            traits: vec![Trait {
                name: 1, kind: trait_kind::CONST, metadata: vec![],
                data: TraitData::Slot { slot_id: 1, type_index: 2, value_index: 0, value_kind: 0 },
            }],
        }],
        classes: vec![ClassInfo { cinit: 0, traits: vec![] }],
        methods: vec![MethodInfo {
            params: vec![], return_type: 0, name: 0, flags: 0,
            options: vec![], param_names: vec![],
        }],
        bodies: vec![MethodBody {
            method: 0, max_stack: 2, local_count: 2, init_scope_depth: 0, max_scope_depth: 1,
            // The result of constructing XML is assigned to the private field
            // through the lexical receiver; the literal local may be optimized out.
            code: vec![0xd0, 0x30, 0x24, 0, 0xd5, 0x60, 2, 0x2c, 4, 0x42, 1,
                       0x5e, 1, 0x2b, 0x68, 1, 0xd0, 0x49, 0, 0x47],
            exceptions: vec![], traits: vec![],
        }],
        ..Abc::default()
    };
    let render = |abc: &Abc| {
        Probe::new(abc, Default::default(), Default::default())
            .fold_instance_initializers(0, -1, 0, "synthetic").unwrap()
    };
    let (fields, body) = render(&abc);
    assert_eq!(fields.get("scriptXml").map(String::as_str), Some(r#"new XML("<data/>")"#));
    assert!(!body.contains("scriptXml") && body.contains("super();"), "{body}");
    // Same spelling in a different namespace is not the built-in constructor.
    abc.pool.namespaces.push(Namespace { kind: ns_kind::PACKAGE, name: 5 });
    abc.pool.multinames[1].ns = 3;
    assert!(!render(&abc).0.contains_key("scriptXml"));
    abc.pool.multinames[1].ns = 2;
    // Do not hoist an initializer originally run after super().
    abc.bodies[0].code = vec![0xd0, 0x30, 0xd0, 0x49, 0, 0x60, 2, 0x2c, 4,
                               0x42, 1, 0x5e, 1, 0x2b, 0x68, 1, 0x47];
    assert!(!render(&abc).0.contains_key("scriptXml"));
}

fn assigned_script_trait_name(
    abc: &Abc,
    traits: &[swfdec_abc::model::Trait],
    slot_id: i32,
) -> Option<String> {
    traits.iter().find_map(|trait_| {
        let found = match trait_.data {
            TraitData::Slot { slot_id, .. }
            | TraitData::Class { slot_id, .. }
            | TraitData::Function { slot_id, .. } => slot_id,
            _ => return None,
        };
        (found as i32 == slot_id).then(|| simple_name(abc, trait_.name))
    })
}

// Some reassembled movies have real lexical Multinames which happen to
// look like register names. Declaring locals for them silently loses the
// original scope lookup. Only act on actual operands, never text matches.
fn late_lexicals(abc: &Abc, body: &MethodBody, code: &[Insn], locals: &HashMap<i32, String>)
    -> HashMap<i32, String>
{
    use swfdec_abc::model::{mn_kind, ns_kind};
    let mut result = HashMap::new();
    let pool = &abc.pool;
    for op in code {
        if !matches!(op.name, "getlex" | "findpropstrict") { continue; }
        let Some(&index) = op.values.first() else { continue };
        let Some(mn) = pool.multiname(index as u32) else { continue };
        if mn.kind != mn_kind::MULTINAME { continue; }
        let Some(key) = pool.string(mn.name) else { continue };
        let Some(rest) = key.strip_prefix("_loc") else { continue };
        let Some(digits) = rest.strip_prefix('_').or_else(|| rest.strip_suffix('_')) else { continue };
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit())
            || !pool.ns_set(mn.ns_set).is_some_and(|set| set.ns.iter().any(|&i|
                pool.namespace(i).is_some_and(|ns| ns.kind == ns_kind::PACKAGE
                    && (ns.name == 0 || pool.string(ns.name) == Some("")))))
        { continue; }
        if locals.values().any(|s| s == key) || body.traits.iter()
            .chain(abc.instances.iter().flat_map(|x| &x.traits))
            .chain(abc.classes.iter().flat_map(|x| &x.traits))
            .chain(abc.scripts.iter().flat_map(|x| &x.traits))
            .any(|t| pool.multiname(t.name).and_then(|m| pool.string(m.name)) == Some(key))
        { continue; }
        // A non-strict write with the same operand must not acquire
        // a strict reference check just because a later read uses getlex.
        if !code.iter().any(|i| i.name == "findproperty" && i.values.first() == Some(&index)) {
            result.insert(index as i32, key.to_owned());
        }
    }
    result
}

fn local_names(abc: &Abc, body: &MethodBody, insns: &[Insn]) -> HashMap<i32, String> {
    let mut names = HashMap::new();
    if let Some(method) = abc.methods.get(body.method as usize) {
        for (index, name) in fd_parameter_names(abc, body.method).into_iter().enumerate() {
            names.insert(index as i32 + 1, name);
        }
        if method.flags & 1 != 0 {
            names.insert(method.params.len() as i32 + 1, "arguments".into());
        }
        if method.flags & 4 != 0 {
            names.insert(method.params.len() as i32 + 1, "rest".into());
        }
    }
    // FFDec DebugIns maps its zero-based register operand to AVM2 reg+1.
    // Don't override formal parameter names already emitted by the shell.
    let mut debug_names = HashMap::new();
    let mut debug_regs = HashMap::new();
    for ins in insns.iter().filter(|ins| ins.name == "debug") {
        let [1, name_id, index, ..] = ins.values.as_slice() else {
            continue;
        };
        let reg = *index as i32 + 1;
        let Some(raw) = abc.pool.string(*name_id as u32) else {
            continue;
        };
        if !fd_usable_binding_name(raw) || (reg as u32) >= body.local_count {
            continue;
        }
        let name = names::print_identifier(true, raw);
        if names.iter().any(|(r, n)| *r != reg && *n == name) {
            continue;
        }
        if debug_regs
            .insert(name.clone(), reg)
            .is_some_and(|r| r != reg)
        {
            return names; // conflicting debug names: use the normal fallbacks
        }
        debug_names.insert(reg, name);
    }
    for (reg, name) in debug_names {
        names.entry(reg).or_insert(name);
    }
    names
}

fn visible_static_owners(abc: &Abc, class: usize) -> HashSet<String> {
    let name_table = names::Names::new(abc);
    let mut visible = HashSet::new();
    let mut visited = HashSet::new();
    let mut current = Some(class);
    while let Some(index) = current {
        if !visited.insert(index) {
            break;
        }
        let Some(instance) = abc.instances.get(index) else {
            break;
        };
        visible.insert(name_table.get_name_with_ns(instance.name, false).to_raw());
        if instance.super_index == 0 {
            break;
        }
        let super_name = name_table
            .get_name_with_ns(instance.super_index, false)
            .to_raw();
        if super_name.is_empty() {
            break;
        }
        visible.insert(super_name.clone());
        current = abc.instances.iter().position(|candidate| {
            name_table.get_name_with_ns(candidate.name, false).to_raw() == super_name
        });
    }
    visible
}

struct Probe<'a> {
    abc: &'a Abc,
    player_traits: std::sync::Arc<PlayerTraits>,
    slot_names: std::sync::Arc<HashMap<i32, String>>,
    private_qnames: std::sync::Arc<HashSet<i32>>,
    mx_internal_qnames: std::sync::Arc<HashSet<i32>>,
    namespace_aliases: crate::classgen::NamespaceAliases,
    file_private_getlex: Option<(i32, String)>,
    external_static_const_traits: std::sync::Arc<crate::classgen::StaticConstTraits>,
    static_getlex_owners: std::sync::Arc<crate::classgen::StaticGetLexOwners>,
    movie_metadata: Option<crate::classgen::SwfMovieMetadata>,
    diagnostics: String,
}

impl<'a> Probe<'a> {
    fn new(
        abc: &'a Abc,
        external_static_const_traits: crate::classgen::StaticConstTraits,
        static_getlex_owners: crate::classgen::StaticGetLexOwners,
    ) -> Self {
        Self::new_with_movie_metadata(
            abc,
            external_static_const_traits,
            static_getlex_owners,
            None,
            PlayerTraits::new(),
            Default::default(),
        )
    }

    fn new_with_movie_metadata(
        abc: &'a Abc,
        external_static_const_traits: crate::classgen::StaticConstTraits,
        static_getlex_owners: crate::classgen::StaticGetLexOwners,
        movie_metadata: Option<crate::classgen::SwfMovieMetadata>,
        player_traits: PlayerTraits,
        namespace_aliases: crate::classgen::NamespaceAliases,
    ) -> Self {
        let slot_names = (1..=abc.pool.multinames.len() as u32)
            .filter_map(|i| {
                let mn = abc.pool.multiname(i)?;
                let raw = abc.pool.string(mn.name)?;
                (!raw.is_empty()).then(|| (i as i32, names::print_identifier(true, raw)))
            })
            .collect();
        let private_qnames = (1..=abc.pool.multinames.len() as u32)
            .filter(|&i| abc.pool.multiname(i)
                .and_then(|mn| abc.pool.namespace(mn.ns))
                .is_some_and(|ns| ns.kind == swfdec_abc::model::ns_kind::PRIVATE))
            .map(|i| i as i32)
            .collect();
        let mx_internal_qnames = (1..=abc.pool.multinames.len() as u32)
            .filter(|&i| {
                abc.pool.multiname(i).is_some_and(|mn| {
                    mn.kind == swfdec_abc::model::mn_kind::QNAME
                        && abc.pool.namespace(mn.ns).is_some_and(|ns| {
                            matches!(ns.kind, 0x08 | 0x19)
                                && abc.pool.string(ns.name)
                                    == Some("http://www.adobe.com/2006/flex/mx/internal")
                        })
                })
            })
            .map(|i| i as i32)
            .collect();
        Self {
            abc,
            player_traits: std::sync::Arc::new(player_traits),
            slot_names: std::sync::Arc::new(slot_names),
            private_qnames: std::sync::Arc::new(private_qnames),
            mx_internal_qnames: std::sync::Arc::new(mx_internal_qnames),
            namespace_aliases,
            file_private_getlex: None,
            external_static_const_traits: std::sync::Arc::new(external_static_const_traits),
            static_getlex_owners: std::sync::Arc::new(static_getlex_owners),
            movie_metadata,
            diagnostics: String::new(),
        }
    }

    fn private_declaration(
        &mut self, binding: &PrivateBinding, script: usize, path: &str, classes: &HashSet<String>,
    ) -> String {
        let helper = match binding.initializer {
            PrivateInitializer::Integer(n) => format!("var {}:int = {n};", binding.name),
            PrivateInitializer::Function(method) => {
                let body = self.body(body_ix_for(self.abc, method).unwrap(), None,
                    script as i32, true, path);
                let (params, returns) = method_signature(self.abc, method, true);
                let mut helper = format!("function {}({params}):{returns}\n{{\n", binding.name);
                for line in body.lines() {
                    writeln!(helper, "{}", line.strip_prefix("      ").unwrap_or(line)).unwrap();
                }
                helper.push_str("}\n");
                helper
            }
        };
        fold_imports(&helper, "", "", classes, &HashSet::new(), &HashSet::new(), false)
    }

    fn owner_script(&self, class: usize) -> i32 {
        self.abc
            .scripts
            .iter()
            .position(|script| {
                script.traits.iter().any(|t| {
                    matches!(
                        t.data, TraitData::Class { class_info, .. } if class_info as usize == class
                    )
                })
            })
            .map_or(-1, |i| i as i32)
    }

    fn body(
        &mut self,
        ix: usize,
        class: Option<usize>,
        script: i32,
        is_static: bool,
        path: &str,
    ) -> String {
        let body = &self.abc.bodies[ix];
        let result = (|| {
            let insns = decode_insns(&body.code).map_err(|e| format!("decode: {e}"))?;
            let context = graph::MethodContext {
                class_index: class.map_or(-1, |i| i as i32),
                script_index: script,
                is_static,
                local_reg_names: local_names(self.abc, body, &insns),
                scope_stack: Vec::new(),
                local_scope_stack: Vec::new(),
                call_stack: vec![ix],
                external_static_const_traits: self.external_static_const_traits.clone(),
                player_traits: self.player_traits.clone(),
            };
            let mut spill_peak = None;
            let mut tree =
                graph::decompile_with_stack_report(self.abc, body, ix, &insns, path, &context, &mut spill_peak)
                    .map_err(|e| format!("graph: {e}"))?;
            if class.is_some_and(|ix| self.abc.instances[ix].iinit == body.method) {
                guard_constructor_tail(&mut tree);
            }
            if let Some(peak) = spill_peak {
                writeln!(self.diagnostics, "STACK {path} body={ix} declared={} computed={peak} lowered to locals", body.max_stack).unwrap();
            }
            if std::env::var_os("FD_TRACE_DECLARATIONS").is_some() {
                let declarations: Vec<_> = tree
                    .iter()
                    .filter_map(|item| {
                        let borrowed = item.borrow();
                        let reg = if let K::Declaration { assignment, .. } = &borrowed.k {
                            let assignment = assignment.borrow();
                            if let K::SetLocal { reg, .. } = &assignment.k {
                                Some(*reg)
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        reg
                    })
                    .collect();
                eprintln!("FD_ROOT_DECL {path} method={} body={} declarations={declarations:?}", body.method, ix);
            }
            let mut functions = HashMap::new();
            self.collect_functions(&tree, path, &context, &mut functions);
            let mut render_ctx = render::RenderCtx {
                late_lexicals: late_lexicals(self.abc, body, &insns, &context.local_reg_names),
                local_reg_names: context.local_reg_names,
                slot_names: self.slot_names.clone(),
                this_class: class.map(|i| {
                    names::Names::new(self.abc).get_name_with_ns(self.abc.instances[i].name, false)
                }),
                getlex_static_owners: self.static_getlex_owners.clone(),
                getlex_visible_static_owners: class
                    .map(|index| visible_static_owners(self.abc, index))
                    .unwrap_or_default(),
                namespace_aliases: self.namespace_aliases.clone(),
                file_private_getlex: self.file_private_getlex.clone(),
                private_qnames: self.private_qnames.clone(),
                mx_internal_qnames: class
                    .map(|_| self.mx_internal_qnames.clone())
                    .unwrap_or_default(),
                functions,
                ..render::RenderCtx::default()
            };
            let mut out = bind_unnamed_activation(
                &tree, &mut render_ctx, &insns, &mut self.diagnostics, path, ix,
            );
            let activation_initializers =
                self.fold_activation_initializers(body, &mut tree, &render_ctx);
            // Captured constants can have a synthetic default write followed by
            // conditional initialization. Preserve both writes as FFDec does.
            let mut remaining_writes = HashSet::new();
            if body.traits.iter().any(|t| t.kind & 7 == trait_kind::CONST) {
                let mut visited = HashSet::new();
                for command in &tree {
                    visit_writes(command, &mut visited, &mut remaining_writes);
                }
            }
            // Activation traits are method-local declarations rather than
            // class fields. Preserve assignments where they occur in the tree.
            let activation_declarations: Vec<_> = body
                .traits
                .iter()
                .filter_map(|trait_| {
                    let TraitData::Slot { type_index, .. } = trait_.data else {
                        return None;
                    };
                    let name = render_ctx.slot_names.get(&(trait_.name as i32))?.clone();
                    let ty = type_name(self.abc, type_index);
                    let split_initializer = remaining_writes.contains(&(trait_.name as i32))
                        && activation_initializers.iter().any(|(n, value)| n == &name
                            && matches!(value.as_str(), "null" | "0" | "NaN" | "false" | "undefined"));
                    let keyword = if trait_.kind & 0x07 == trait_kind::CONST && !split_initializer {
                        "const"
                    } else {
                        "var"
                    };
                    Some((name, ty, keyword))
                })
                .collect();
            let mut declared = HashSet::new();
            let initializer_names: HashSet<_> = activation_initializers
                .iter()
                .map(|(name, _)| name.as_str())
                .collect();
            let text = render::body_to_source(&tree, &render_ctx).map_err(|e| e.to_string())?;
            let is_initializer = class.is_some_and(|class| {
                self.abc.instances[class].iinit == body.method
                    || self.abc.classes.get(class).is_some_and(|class| class.cinit == body.method)
            });
            let activation_type_by_name = activation_declarations
                .iter()
                .filter(|(name, _, keyword)| {
                    !is_initializer && *keyword == "var" && !initializer_names.contains(name.as_str())
                })
                .map(|(name, ty, _)| (name.as_str(), ty.as_str()))
                .collect();
            let (text, declared_in_place) =
                declare_activation_slots_at_first_write(&text, &tree, &render_ctx, &activation_type_by_name);
            for (name, ty, _) in &activation_declarations {
                if !initializer_names.contains(name.as_str())
                    && !declared_in_place.contains(name.as_str())
                    && declared.insert(name.clone())
                {
                    writeln!(out, "         var {name}:{ty};").unwrap();
                }
            }
            for (name, _) in &activation_initializers {
                if let Some((_, ty, keyword)) = activation_declarations
                    .iter()
                    .find(|(declared_name, _, _)| declared_name == name)
                {
                    if declared.insert(name.clone()) {
                        let source = activation_initializers
                            .iter()
                            .find_map(|(candidate, source)| (candidate == name).then_some(source))
                            .expect("initializer declaration has a source");
                        // The rest array is already declared by the method signature.
                        // Its capture into a same-named slot needs no AS3 declaration.
                        let captured_rest = name == "rest" && source == name
                            && self.abc.methods.get(body.method as usize).is_some_and(|m| m.flags & 4 != 0);
                        if !captured_rest {
                            writeln!(out, "         {keyword} {name}:{ty} = {source};").unwrap();
                        }
                    }
                }
            }
            for line in text.lines() {
                if line.is_empty() {
                    out.push('\n');
                } else {
                    writeln!(out, "      {line}").unwrap();
                }
            }
            Ok::<_, String>(out)
        })();
        match result {
            Ok(source) => {
                let markers = source.matches("\u{a7}\u{a7}").count();
                if markers > 0 {
                    writeln!(
                        self.diagnostics,
                        "MARKERS {path} script={script} class={class:?} body={ix} method={} count={markers}",
                        body.method
                    ).unwrap();
                }
                source
            }
            Err(error) => {
                writeln!(
                    self.diagnostics,
                    "ERROR {path} script={script} class={class:?} body={ix} method={}: {error}",
                    body.method
                )
                .unwrap();
                format!(
                    "         // fd decompilation failed: body={ix} method={}\n",
                    body.method
                )
            }
        }
    }

    fn fold_activation_initializers(
        &self,
        body: &MethodBody,
        tree: &mut Vec<crate::fd::item::It>,
        context: &render::RenderCtx,
    ) -> Vec<(String, String)> {
        let mut activation_traits = HashMap::new();
        let mut activation_types = HashMap::new();
        for trait_ in &body.traits {
            let TraitData::Slot { type_index, .. } = trait_.data else {
                continue;
            };
            let Some(name) = context.slot_names.get(&(trait_.name as i32)).cloned() else {
                continue;
            };
            let target_type = (type_index != 0).then(|| {
                let chain = names::Names::new(self.abc).get_name_with_ns(type_index, false);
                behav::type_of_chain(chain)
            });
            if let Some(target_type) = &target_type {
                activation_types.insert(trait_.name as i32, target_type.clone());
            }
            activation_traits.insert(name, target_type);
        }
        if activation_traits.is_empty() {
            return Vec::new();
        }
        let mut visited = HashSet::new();
        for item in tree.iter() {
            Self::apply_activation_slot_types(item, &activation_types, &mut visited);
        }

        let mut initializers = Vec::new();
        let mut initialized_names = HashSet::new();
        let mut folded_items = HashSet::new();
        for (index, item) in tree.iter().enumerate() {
            let (slot_name, value) = {
                let borrowed = item.borrow();
                match &borrowed.k {
                    K::SetSlot {
                        slot_name: Some(slot_name),
                        compound_operator: None,
                        ..
                    } => (Some(*slot_name), borrowed.value.clone()),
                    K::Empty | K::Comment | K::DocComment | K::ScriptEnd => (None, None),
                    _ => break,
                }
            };
            let Some(slot_name) = slot_name else {
                continue;
            };
            let Some(name) = context.slot_names.get(&slot_name) else {
                break;
            };
            let Some(target_type) = activation_traits.get(name) else {
                break;
            };
            // ASC may write the default to a captured const before copying
            // parameters into other slots. Only collapse the dead default
            // when the intervening writes cannot read the activation.
            let repeated = initialized_names.contains(name);
            if repeated {
                let is_const = body.traits.iter().any(|t| {
                    t.name as i32 == slot_name && t.kind & 7 == trait_kind::CONST
                });
                let previous = tree[..index].iter().rposition(|cmd| matches!(
                    cmd.borrow().k, K::SetSlot { slot_name: Some(n), .. } if n == slot_name
                ));
                if !is_const || !previous.is_some_and(|pos| {
                    tree[pos].borrow().value.as_ref().is_some_and(|v| matches!(
                        v.borrow().k, K::Null | K::Undefined | K::Int(0) | K::Nan | K::False | K::Bool(false)
                    )) && tree[pos + 1..index].iter().all(|cmd| {
                        cmd.borrow().value.as_ref().is_some_and(|v| {
                            trivial_local_value(v) || matches!(v.borrow().k, K::LocalReg { .. })
                        })
                    })
                }) {
                    break;
                }
            }
            let Some(value) = value else {
                break;
            };
            let value = target_type.as_ref().map_or(value.clone(), |target| {
                render::set_type_coerce_value(&value, target)
            });
            let Some(source) = self.render_initializer_value(&value, context) else {
                break;
            };
            if source.contains('\n') || source.contains("§§") {
                break;
            }
            if repeated {
                initializers.retain(|(n, _)| n != name);
            }
            initialized_names.insert(name.clone());
            initializers.push((name.clone(), source));
            folded_items.insert(index);
        }
        if !folded_items.is_empty() {
            *tree = tree
                .iter()
                .enumerate()
                .filter_map(|(index, item)| (!folded_items.contains(&index)).then(|| item.clone()))
                .collect();
        }
        initializers
    }

    fn apply_activation_slot_types(
        item: &crate::fd::item::It,
        slot_types: &HashMap<i32, crate::fd::item::It>,
        visited: &mut HashSet<usize>,
    ) {
        let pointer = std::rc::Rc::as_ptr(item) as usize;
        if !visited.insert(pointer) {
            return;
        }
        let children = behav::sub_items(item);
        {
            let mut borrowed = item.borrow_mut();
            match &mut borrowed.k {
                K::SetSlot {
                    slot_name: Some(slot),
                    ty,
                    ..
                } => {
                    if let Some(target) = slot_types.get(slot) {
                        *ty = Some(target.clone());
                    }
                }
                K::GetSlot {
                    slot_name: Some(slot),
                    slot_ty,
                    ..
                } => {
                    if let Some(target) = slot_types.get(slot) {
                        *slot_ty = Some(target.clone());
                    }
                }
                _ => {}
            }
        }
        for child in children {
            Self::apply_activation_slot_types(&child, slot_types, visited);
        }
    }

    fn collect_functions(
        &mut self,
        items: &[crate::fd::item::It],
        path: &str,
        parent: &graph::MethodContext,
        functions: &mut HashMap<i32, render::FunctionRender>,
    ) {
        for item in items {
            let closure = {
                let borrowed = item.borrow();
                match &borrowed.k {
                    K::NewFunction {
                        method_index,
                        class_index,
                        script_index,
                        is_static,
                        scope_stack,
                        local_scope_stack,
                        ..
                    } => Some((
                        *method_index,
                        *class_index,
                        *script_index,
                        *is_static,
                        scope_stack.clone(),
                        local_scope_stack.clone(),
                    )),
                    _ => None,
                }
            };
            if let Some((
                method_index,
                class_index,
                script_index,
                is_static,
                scope_stack,
                local_scope_stack,
            )) = closure
            {
                if !functions.contains_key(&method_index) {
                    let body_index = self
                        .abc
                        .bodies
                        .iter()
                        .position(|body| body.method == method_index as u32);
                    if let Some(body_index) = body_index {
                        if !parent.call_stack.contains(&body_index) {
                            let body = &self.abc.bodies[body_index];
                            let nested = (|| {
                                let insns =
                                    decode_insns(&body.code).map_err(|e| format!("decode: {e}"))?;
                                let local_reg_names = local_names(self.abc, body, &insns);
                                let mut call_stack = parent.call_stack.clone();
                                call_stack.push(body_index);
                                let context = graph::MethodContext {
                                    class_index,
                                    script_index,
                                    is_static,
                                    local_reg_names: local_reg_names.clone(),
                                    // Captured scopes precede this function's own
                                    // getscopeobject indices (AVM2 getouterscope).
                                    scope_stack: scope_stack.into_iter().chain(local_scope_stack).collect(),
                                    local_scope_stack: Vec::new(),
                                    call_stack,
                                    external_static_const_traits: self
                                        .external_static_const_traits
                                        .clone(),
                                    player_traits: parent.player_traits.clone(),
                                };
                                let tree = graph::decompile_body_with_context(
                                    self.abc, body, body_index, &insns, path, &context,
                                )
                                .map_err(|e| format!("graph: {e}"))?;
                                self.collect_functions(&tree, path, &context, functions);
                                let (params, return_type) =
                                    super::method_signature(self.abc, method_index as u32, true);
                                Ok::<_, String>(render::FunctionRender {
                                    params,
                                    return_type,
                                    activation: body.traits.iter().filter_map(|t| {
                                        let TraitData::Slot { type_index, .. } = t.data else { return None };
                                        let name = self.slot_names.get(&(t.name as i32))?;
                                        Some((name.clone(), type_name(self.abc, type_index)))
                                    }).collect(),
                                    body: tree,
                                    local_reg_names,
                                    this_class: usize::try_from(class_index)
                                        .ok()
                                        .and_then(|index| self.abc.instances.get(index))
                                        .map(|instance| {
                                            names::Names::new(self.abc)
                                                .get_name_with_ns(instance.name, false)
                                        }),
                                })
                            })();
                            match nested {
                                Ok(function) => {
                                    functions.insert(method_index, function);
                                }
                                Err(error) => {
                                    writeln!(
                                        self.diagnostics,
                                        "ERROR {path} nested-function method={method_index}: {error}"
                                    )
                                    .unwrap();
                                }
                            }
                        }
                    }
                }
            }
            let mut children = behav::sub_items(item);
            if let Some(value) = item.borrow().value.clone() {
                if children
                    .iter()
                    .all(|child| !std::rc::Rc::ptr_eq(child, &value))
                {
                    children.push(value);
                }
            }
            for child in children {
                self.collect_functions(std::slice::from_ref(&child), path, parent, functions);
            }
        }
    }

    fn render_initializer_remainder(
        &mut self,
        body_index: usize,
        class: usize,
        script: i32,
        is_static: bool,
        path: &str,
        tree: &[crate::fd::item::It],
    ) -> Option<String> {
        let abc = self.abc;
        let body = abc.bodies.get(body_index)?;
        let insns = decode_insns(&body.code).ok()?;
        let context = graph::MethodContext {
            class_index: class as i32,
            script_index: script,
            is_static,
            local_reg_names: local_names(self.abc, body, &insns),
            scope_stack: Vec::new(),
            local_scope_stack: Vec::new(),
            call_stack: vec![body_index],
            external_static_const_traits: self.external_static_const_traits.clone(),
            player_traits: self.player_traits.clone(),
        };
        let mut functions = HashMap::new();
        self.collect_functions(tree, path, &context, &mut functions);
        let mut render_ctx = render::RenderCtx {
            local_reg_names: context.local_reg_names,
            slot_names: self.slot_names.clone(),
            this_class: Some(
                names::Names::new(self.abc).get_name_with_ns(self.abc.instances[class].name, false),
            ),
            getlex_static_owners: self.static_getlex_owners.clone(),
            getlex_visible_static_owners: visible_static_owners(self.abc, class),
            namespace_aliases: self.namespace_aliases.clone(),
            private_qnames: self.private_qnames.clone(),
            mx_internal_qnames: self.mx_internal_qnames.clone(),
            functions,
            ..render::RenderCtx::default()
        };
        let mut out = bind_unnamed_activation(
            tree, &mut render_ctx, &insns, &mut self.diagnostics, path, body_index,
        );
        if is_static {
            // Debug register names in a class initializer can duplicate
            // actual static fields. Keep synthetic locals distinct.
            render_ctx.local_reg_names.retain(|_, name| !abc.classes[class].traits.iter()
                .any(|t| simple_name(abc, t.name) == *name));
        }
        let text = render::body_to_source(tree, &render_ctx).ok()?;
        if !is_static {
            let mut declared = HashSet::new();
            for trait_ in &body.traits {
                if let TraitData::Slot { type_index, .. } = trait_.data {
                    if let Some(name) = self.slot_names.get(&(trait_.name as i32)) {
                        if declared.insert(name) {
                            let ty = type_name(self.abc, type_index);
                            let keyword = if trait_.kind & 0x07 == trait_kind::CONST {
                                "const"
                            } else {
                                "var"
                            };
                            writeln!(out, "         {keyword} {name}:{ty};").ok()?;
                        }
                    }
                }
            }
        }
        let indent = if is_static { "   " } else { "      " };
        for line in text.lines() {
            if line.is_empty() {
                out.push('\n');
            } else {
                writeln!(out, "{indent}{line}").ok()?;
            }
        }
        Some(out)
    }

    // Both ASC and AIR can emit a sequence of dependent field writes
    // ending in initproperty for a const. Recover it as a unit: moving just
    // the last write would read the defaults of the preceding variables.
    fn ordered_field_initializers(
        &self, class: usize, commands: &[&crate::fd::item::It], ctx: &render::RenderCtx,
    ) -> Option<Vec<(usize, String, String)>> {
        let abc = self.abc;
        let traits = &abc.instances[class].traits;
        let end = commands.iter().position(|it| matches!(it.borrow().k, K::ConstructSuper { .. }))?;
        if end < 2 || !matches!(commands[end - 1].borrow().k, K::InitProperty { .. }) {
            return None;
        }
        let mut previous = None;
        let mut assigned = HashSet::new();
        let mut values = Vec::new();
        for (index, cmd) in commands[..end].iter().enumerate() {
            let node = cmd.borrow();
            let (object, prop) = match &node.k {
                K::InitProperty { object: Some(obj), prop, compound_operator: None, .. }
                | K::SetProperty { object: Some(obj), prop, compound_operator: None, .. } => (obj, prop),
                _ => return None,
            };
            let K::FullMultiname { mn, name: None, ns: None, .. } = prop.borrow().k else { return None };
            if !matches!(object.borrow().k, K::This { .. } | K::FindProperty { .. }) { return None; }
            let pos = traits.iter().position(|t| t.name == mn as u32)?;
            let field = &traits[pos];
            let name = simple_name(abc, field.name);
            if previous.is_some_and(|prev| prev >= pos)
                || !matches!(field.data, TraitData::Slot { value_index: 0, .. })
                || (field.kind & 7 == trait_kind::CONST) != (index + 1 == end)
                || traits.iter().filter(|t| simple_name(abc, t.name) == name).count() != 1
            { return None; }
            let value = node.value.as_ref()?;
            if !initializer_value_has_no_locals(value) { return None; }
            let mut pending = vec![value.clone()];
            let mut reads = HashSet::new();
            while let Some(child) = pending.pop() {
                let item = child.borrow();
                let read = match &item.k {
                    K::GetProperty { object: Some(obj), prop, .. }
                        if matches!(obj.borrow().k, K::This { .. }) => {
                        let K::FullMultiname { mn, name: None, ns: None, .. } = prop.borrow().k
                            else { return None };
                        Some(mn as u32)
                    }
                    K::GetLex { property_name, .. } if traits.iter().any(|t| t.name == *property_name as u32)
                        => Some(*property_name as u32),
                    K::This { .. } | K::NewFunction { .. } | K::CallSuper { .. } => return None,
                    _ => None,
                };
                if let Some(read) = read {
                    if !traits[..pos].iter().any(|t| t.name == read
                        && matches!(t.data, TraitData::Slot { value_index, .. }
                            if value_index != 0 || assigned.contains(&read))) { return None; }
                    reads.insert(simple_name(abc, read));
                } else {
                    pending.extend(behav::sub_items(&child));
                }
            }
            let mut source = self.render_initializer_value(value, ctx)?;
            for read in reads {
                source = replace_word_bounded(&source, &format!("this.{read}"), &read);
            }
            if source.contains("§§") { return None; }
            assigned.insert(field.name);
            previous = Some(pos);
            values.push((index, name, source));
        }
        Some(values)
    }

    fn render_initializer_value(
        &self,
        value: &crate::fd::item::It,
        context: &render::RenderCtx,
    ) -> Option<String> {
        // TraitSlotConst.toString renders its AssignedValue through the same
        // GraphTextWriter as the trait. Preserve that indentation for nested
        // literals instead of interpolating independently rendered fields.
        let mut formatting = Formatting::default();
        formatting.new_line_chars = "\n";
        let mut writer = Writer::new(formatting, 2);
        render::append_to(&mut writer, value, context).ok()?;
        let source = writer.as_str();
        let first_indent = formatting.indent_string.repeat(2);
        Some(source.strip_prefix(&first_indent).unwrap_or(source).to_owned())
    }

    fn class(
        &mut self,
        ix: usize,
        path: &str,
        all_classes: &HashSet<String>,
        player: &PlayerTraits,
        package_scoped: bool,
    ) -> String {
        let abc = self.abc;
        let script = self.owner_script(ix);
        let mut folded = Vec::new();
        let mut static_init_source = String::new();
        let mut instance_folded = HashMap::new();
        let mut instance_init_source = None;
        if abc.instances[ix].flags & 0x04 == 0 {
            if let Some(init) = body_ix_for(abc, abc.instances[ix].iinit) {
                if let Some((values, remainder)) =
                    self.fold_instance_initializers(ix, script, init, path)
                {
                    if !values.is_empty() {
                        instance_folded = values;
                        instance_init_source = Some(remainder);
                    }
                }
            }
        }
        if let Some(init) = abc.classes.get(ix).and_then(|c| body_ix_for(abc, c.cinit)) {
            match self.fold_static_initializers(ix, script, init, path) {
                Some((values, remainder)) => {
                    folded = values;
                    static_init_source = remainder;
                }
                None => self.unplaced_init(init, Some(ix), script, path, "class"),
            }
        }
        let movie_metadata = self.movie_metadata.clone();
        render_class_with(
            abc,
            ix,
            player,
            all_classes,
            false,
            package_scoped,
            &folded,
            &instance_folded,
            &static_init_source,
            instance_init_source.as_deref(),
            movie_metadata.as_ref(),
            &mut |body, _, is_static, _| {
                body.map_or_else(
                    || "         // no method body (interface/native/stripped)\n".into(),
                    |bid| self.body(bid, Some(ix), script, is_static, path),
                )
            },
        )
        .expect("ABC class index should exist")
    }

    /// FFDec's assignedValues path moves static field initialization values
    /// to their traits. Values that read initializer-local registers stay in
    /// the static initializer body, as do side-effecting commands which
    /// FFDec leaves after its assignedValues pass.
    fn fold_static_initializers(
        &mut self,
        class: usize,
        script: i32,
        body_index: usize,
        path: &str,
    ) -> Option<(Vec<(String, String)>, String)> {
        let abc = self.abc;
        let body = &abc.bodies[body_index];
        let Ok(insns) = decode_insns(&body.code) else {
            return None;
        };
        if body.exceptions.is_empty() {
            if let Some(literal) = static_vector_literal(abc, class, &insns) {
                return Some((vec![literal], String::new()));
            }
        }
        let context = graph::MethodContext {
            class_index: class as i32,
            script_index: script,
            is_static: true,
            local_reg_names: local_names(abc, body, &insns),
            scope_stack: Vec::new(),
            local_scope_stack: Vec::new(),
            call_stack: vec![body_index],
            external_static_const_traits: self.external_static_const_traits.clone(),
            player_traits: self.player_traits.clone(),
        };
        let Ok(tree) =
            graph::decompile_body_with_context(abc, body, body_index, &insns, path, &context)
        else {
            return None;
        };
        let commands: Vec<_> = tree
            .iter()
            .filter(|item| !matches!(item.borrow().k, K::ScriptEnd))
            .collect();
        // Empty initializers are fully represented by the class declaration.
        let mut folded = Vec::new();
        let mut remainder = Vec::new();
        let mut seen = HashSet::new();
        let value_ctx = render::RenderCtx {
            local_reg_names: context.local_reg_names.clone(),
            slot_names: self.slot_names.clone(),
            this_class: Some(
                names::Names::new(abc).get_name_with_ns(abc.instances[class].name, false),
            ),
            namespace_aliases: self.namespace_aliases.clone(),
            ..render::RenderCtx::default()
        };
        for command in commands {
            let borrowed = command.borrow();
            let Some(name) =
                class_initializer_target_name(abc, &abc.classes[class].traits, command)
            else {
                remainder.push((*command).clone());
                continue;
            };
            if !abc.classes[class].traits.iter().any(|trait_| {
                matches!(trait_.data, TraitData::Slot { .. })
                    && simple_name(abc, trait_.name) == name
            }) || seen.contains(&name)
            {
                remainder.push((*command).clone());
                continue;
            }
            let Some(value) = borrowed.value.as_ref() else {
                remainder.push((*command).clone());
                continue;
            };
            if !initializer_value_has_no_locals(value) {
                remainder.push((*command).clone());
                continue;
            }
            let Some(source) = self.render_initializer_value(value, &value_ctx) else {
                remainder.push((*command).clone());
                continue;
            };
            if source.contains("§§") {
                remainder.push((*command).clone());
                continue;
            }
            seen.insert(name.clone());
            folded.push((name, source));
        }
        let source =
            self.render_initializer_remainder(body_index, class, script, true, path, &remainder)?;
        Some((folded, source))
    }

    /// Fold safe `this.field = new ...` assignments from iinit into instance
    /// field declarations and render all remaining constructor statements.
    fn fold_instance_initializers(
        &mut self,
        class: usize,
        script: i32,
        body_index: usize,
        path: &str,
    ) -> Option<(HashMap<String, String>, String)> {
        let abc = self.abc;
        let body = abc.bodies.get(body_index)?;
        let insns = decode_insns(&body.code).ok()?;
        let context = graph::MethodContext {
            class_index: class as i32,
            script_index: script,
            is_static: false,
            local_reg_names: local_names(abc, body, &insns),
            scope_stack: Vec::new(),
            local_scope_stack: Vec::new(),
            call_stack: vec![body_index],
            external_static_const_traits: self.external_static_const_traits.clone(),
            player_traits: self.player_traits.clone(),
        };
        let tree =
            graph::decompile_body_with_context(abc, body, body_index, &insns, path, &context)
                .ok()?;
        let traits = &abc.instances[class].traits;
        let commands: Vec<_> = tree
            .iter()
            .filter(|item| !matches!(item.borrow().k, K::ScriptEnd))
            .collect();
        let mut folded = HashMap::new();
        let mut remainder = Vec::new();
        let value_ctx = render::RenderCtx {
            local_reg_names: context.local_reg_names.clone(),
            slot_names: self.slot_names.clone(),
            this_class: Some(
                names::Names::new(abc).get_name_with_ns(abc.instances[class].name, false),
            ),
            namespace_aliases: self.namespace_aliases.clone(),
            ..render::RenderCtx::default()
        };
        let ordered = body.exceptions.is_empty().then(||
            self.ordered_field_initializers(class, &commands, &value_ctx)).flatten();
        let folded_consts = ordered.or_else(|| leading_constructor_const_initializers(abc, body, traits, &commands, &insns)
            .and_then(|entries| {
                entries.into_iter().map(|(index, name, value)| {
                    let source = self.render_initializer_value(&value, &value_ctx)?;
                    (!source.contains('\u{a7}')).then(|| (index, simple_name(abc, name), source))
                }).collect::<Option<Vec<_>>>()
            })).unwrap_or_default();
        let mut consumed = HashSet::new();
        for (index, name, source) in folded_consts {
            folded.insert(name, source);
            consumed.insert(index);
        }
        let mut initializer_prefix = true;
        for (index, command) in commands.into_iter().enumerate() {
            if consumed.contains(&index) {
                continue;
            }
            let borrowed = command.borrow();
            if !initializer_prefix {
                remainder.push((*command).clone());
                continue;
            }
            // Local declarations inserted by the graph pass can precede
            // pre-super field initializers without contributing side effects.
            if matches!(&borrowed.k, K::Declaration { assignment, show_value, .. }
                if !*show_value || assignment.borrow().value.as_ref().is_some_and(trivial_local_value))
                || matches!(&borrowed.k, K::SetLocal { .. } | K::Empty | K::Comment | K::DocComment
                    | K::StoreNewActivation { .. })
            {
                remainder.push((*command).clone());
                continue;
            }
            let Some(name) = instance_initializer_target_name(abc, traits, command) else {
                initializer_prefix = false;
                remainder.push((*command).clone());
                continue;
            };
            // Some encoders put the same literal in both the trait and
            // iinit. A const cannot be assigned a second time in AS3.
            if let Some(value) = borrowed.value.as_ref() {
                if let Some(t) = traits.iter().find(|t| t.kind & 7 == trait_kind::CONST
                    && simple_name(abc, t.name) == name) {
                    if let TraitData::Slot { value_index, value_kind, .. } = t.data {
                        if matches!(value.borrow().k, K::Int(_) | K::Double(_) | K::Str { .. }
                            | K::Bool(_) | K::Null | K::Undefined | K::Nan) {
                            if let Some(source) = self.render_initializer_value(value, &value_ctx) {
                                if value_index == 0 || literal_from_kind(abc, value_kind, value_index).as_ref() == Some(&source) {
                                    folded.insert(name, source);
                                    continue;
                                }
                            }
                        }
                    }
                }
            }
            if !traits.iter().any(|trait_| {
                matches!(trait_.kind & 0x07, trait_kind::SLOT | trait_kind::CONST)
                    && simple_name(abc, trait_.name) == name
                    && matches!(&trait_.data, TraitData::Slot { value_index: 0, .. })
            }) || folded.contains_key(&name)
            {
                remainder.push((*command).clone());
                continue;
            }
            let Some(value) = borrowed.value.as_ref() else {
                remainder.push((*command).clone());
                continue;
            };
            let is_creation = matches!(
                &value.borrow().k,
                K::NewArray { .. }
                    | K::NewObject { .. }
                    | K::Construct { .. }
                    | K::ConstructProp { .. }
            );
            if requires_instance_scope(value) {
                initializer_prefix = false;
                remainder.push((*command).clone());
                continue;
            }
            if !is_creation || !initializer_value_has_no_locals(value) {
                remainder.push((*command).clone());
                continue;
            }
            let Some(source) = self.render_initializer_value(value, &value_ctx) else {
                remainder.push((*command).clone());
                continue;
            };
            if source.contains("���") {
                remainder.push((*command).clone());
                continue;
            }
            folded.insert(name, source);
        }
        guard_constructor_tail(&mut remainder);
        let source =
            self.render_initializer_remainder(body_index, class, script, false, path, &remainder)?;
        Some((folded, source))
    }

    /// Script initializer assignments use the same FFDec assignedValues
    /// rule. The `newclass` bindings are structural: their corresponding
    /// declarations are emitted as class files, so they are accounted for
    /// by the class export rather than printed as source statements.
    fn fold_script_initializers(
        &self,
        script_index: usize,
        body_index: usize,
        path: &str,
    ) -> Option<HashMap<String, String>> {
        let abc = self.abc;
        let body = abc.bodies.get(body_index)?;
        let insns = decode_insns(&body.code).ok()?;
        let context = graph::MethodContext {
            class_index: -1,
            script_index: script_index as i32,
            is_static: true,
            local_reg_names: local_names(abc, body, &insns),
            scope_stack: Vec::new(),
            local_scope_stack: Vec::new(),
            call_stack: vec![body_index],
            external_static_const_traits: self.external_static_const_traits.clone(),
            player_traits: self.player_traits.clone(),
        };
        let tree =
            graph::decompile_body_with_context(abc, body, body_index, &insns, path, &context)
                .ok()?;
        let script = abc.scripts.get(script_index)?;
        let script_classes: HashSet<String> = script
            .traits
            .iter()
            .filter(|trait_| matches!(trait_.data, TraitData::Class { .. }))
            .map(|trait_| simple_name(abc, trait_.name))
            .collect();
        let mut folded = HashMap::new();
        for item in tree
            .iter()
            .filter(|item| !matches!(item.borrow().k, K::ScriptEnd))
        {
            let borrowed = item.borrow();
            let is_new_class = borrowed.value.as_ref().is_some_and(
                |value| matches!(&value.borrow().k, K::Unparsed { value } if value == "§§newclass"),
            );
            let name = match &borrowed.k {
                K::SetProperty {
                    object: Some(object),
                    prop,
                    compound_operator: None,
                    ..
                }
                | K::InitProperty {
                    object: Some(object),
                    prop,
                    compound_operator: None,
                    ..
                } => {
                    let Some(name) = resolved_property_name(prop) else {
                        return None;
                    };
                    if is_new_class
                        && script_classes.contains(&name)
                        && matches!(&object.borrow().k, K::This { .. } | K::Global)
                    {
                        name
                    } else {
                        let owner_matches = match &object.borrow().k {
                            K::FindProperty { prop: found_prop } => {
                                resolved_property_name(found_prop).as_deref() == Some(name.as_str())
                            }
                            K::GetLex {
                                property_name: mn, ..
                            } => u32::try_from(*mn)
                                .ok()
                                .is_some_and(|mn| simple_name(abc, mn) == name),
                            _ => false,
                        };
                        if !owner_matches {
                            return None;
                        }
                        name
                    }
                }
                K::SetSlot {
                    slot_index,
                    compound_operator: None,
                    ..
                } => assigned_script_trait_name(abc, &script.traits, *slot_index)?,
                _ => return None,
            };
            if script_classes.contains(&name) && is_new_class {
                continue;
            }
            if !script.traits.iter().any(|trait_| {
                matches!(trait_.kind & 0x07, trait_kind::SLOT | trait_kind::CONST)
                    && simple_name(abc, trait_.name) == name
            }) || folded.contains_key(&name)
            {
                return None;
            }
            let value = borrowed.value.as_ref()?;
            if !initializer_value_has_no_locals(value) {
                return None;
            }
            let mut writer = Writer::new(Formatting::default(), 0);
            render::append_to(&mut writer, value, &render::RenderCtx::default()).ok()?;
            let source = writer.to_string();
            if source.contains("§§") {
                return None;
            }
            folded.insert(name, source);
        }
        Some(folded)
    }

    fn unplaced_init(
        &mut self,
        ix: usize,
        class: Option<usize>,
        script: i32,
        path: &str,
        phase: &str,
    ) {
        let source = self.body(ix, class, script, true, path);
        writeln!(
            self.diagnostics,
            "UNPLACED {phase} initializer {path} script={script} class={class:?} body={ix} method={}\n{source}",
            self.abc.bodies[ix].method
        ).unwrap();
    }
}

/// A complete per-ABC fd class export and its non-fatal diagnostics. Callers
/// must inspect diagnostics before accepting output; unresolved markers and
/// initializer failures are never replaced with legacy decompilation.
pub struct FdClassExport {
    pub files: Vec<(String, String)>,
    pub diagnostics: String,
}

/// Render all class and script traits in one ABC using the fd method engine.
/// The exporter returns diagnostics alongside source so callers can report
/// the exact class, script, body, and method that still needs support.
pub fn render_abc_fd(abc: &Abc, player: &PlayerTraits) -> FdClassExport {
    render_abc_fd_with_static_context(abc, player, &Default::default(), &Default::default())
}

pub fn render_abc_fd_with_static_const_traits(
    abc: &Abc,
    player: &PlayerTraits,
    external_static_const_traits: &crate::classgen::StaticConstTraits,
) -> FdClassExport {
    render_abc_fd_with_static_context(
        abc,
        player,
        external_static_const_traits,
        &Default::default(),
    )
}

pub fn render_abc_fd_with_static_context(
    abc: &Abc,
    player: &PlayerTraits,
    external_static_const_traits: &crate::classgen::StaticConstTraits,
    static_getlex_owners: &crate::classgen::StaticGetLexOwners,
) -> FdClassExport {
    render_abc_fd_with_static_context_and_movie_metadata(
        abc,
        player,
        external_static_const_traits,
        static_getlex_owners,
        None,
    )
}

pub fn render_abc_fd_with_static_context_and_movie_metadata(
    abc: &Abc,
    player: &PlayerTraits,
    external_static_const_traits: &crate::classgen::StaticConstTraits,
    static_getlex_owners: &crate::classgen::StaticGetLexOwners,
    movie_metadata: Option<&crate::classgen::SwfMovieMetadata>,
) -> FdClassExport {
    render_abc_fd_with_static_context_and_movie_metadata_and_namespace_aliases(
        abc,
        player,
        external_static_const_traits,
        static_getlex_owners,
        movie_metadata,
        &Default::default(),
    )
}

// ASC rejects an explicit super after a return. Keep the skip path
// free of constructor calls, as in the original AVM2.
fn guard_constructor_tail(tree: &mut Vec<crate::fd::item::It>) {
    let [guard, next, ..] = tree.as_slice() else { return };
    if !matches!(next.borrow().k, K::ConstructSuper { .. }) { return; }
    let guard = guard.clone();
    let mut node = guard.borrow_mut();
    let K::If { expression, on_true, on_false, .. } = &mut node.k else { return };
    if !on_false.is_empty() || on_true.len() != 1
        || !matches!(on_true[0].borrow().k, K::ReturnVoid) { return; }
    *expression = graph::invert_item(expression);
    let end = tree.len() - usize::from(matches!(tree.last().unwrap().borrow().k, K::ScriptEnd));
    *on_true = tree.drain(1..end).collect();
}

#[test]
fn constructor_guard_keeps_super_and_the_tail_together() {
    use crate::fd::item;
    let node = |kind| item::mk(kind, None, None, item::prec::PRIMARY, None);
    for exit in [K::Throw, K::ReturnVoid] {
        let transform = matches!(exit, K::ReturnVoid);
        let guard = node(K::If {
            expression: node(K::False), on_true: vec![node(exit)], on_false: vec![],
            decision_part: 0, on_true_part: 0, on_false_part: 0,
        });
        let call = node(K::ConstructSuper { object: node(K::Null), args: vec![] });
        let mut tree = vec![guard, call.clone(), node(K::ReturnVoid), node(K::ScriptEnd)];
        guard_constructor_tail(&mut tree);
        assert_eq!(tree.len(), if transform { 2 } else { 4 });
        if transform {
            let first = tree[0].borrow();
            let K::If { on_true, .. } = &first.k else { panic!() };
            assert_eq!(on_true.len(), 2);
            assert!(std::rc::Rc::ptr_eq(&on_true[0], &call));
        }
    }
}

// Private script variables and executable statements share file scope.
// Keep assignments in bytecode order, especially const writes after branches.
pub(super) fn private_script_block(abc: &Abc, index: usize) -> Option<String> {
    let script = abc.scripts.get(index)?;
    if script.traits.len() < 3 { return None; }
    let classes = script_class_indices(abc, script);
    let [owner] = classes.as_slice() else { return None };
    let owner = *owner;
    if !public_script_class(abc, owner) { return None; }
    let class = &abc.instances[owner];
    let class_name = simple_name(abc, class.name);
    let mut declarations = String::new();
    let mut constants = HashMap::new();
    let mut seen = HashSet::new();
    for t in &script.traits {
        if matches!(t.data, TraitData::Class { .. }) { continue; }
        let TraitData::Slot { type_index, value_index: 0, .. } = t.data else { return None };
        let mn = abc.pool.multiname(t.name)?;
        let ns = abc.pool.namespace(mn.ns)?;
        let uri = abc.pool.string(ns.name)?;
        let name = abc.pool.string(mn.name)?;
        if t.metadata.iter().any(|&m| abc.metadatas.get(m as usize)
            .and_then(|entry| abc.pool.string(entry.name)) != Some("__go_to_definition_help"))
            || ns.kind != swfdec_abc::model::ns_kind::PRIVATE || !fd_usable_binding_name(name)
            || !seen.insert(name) || (uri != format!("FilePrivateNS:{class_name}")
                && !uri.strip_prefix(&format!("{class_name}.as$"))
                    .is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|c| c.is_ascii_digit())))
        { return None; }
        let ty = type_name(abc, type_index);
        if !matches!(ty.as_str(), "int" | "uint" | "Number" | "String" | "Boolean" | "*") {
            return None;
        }
        if t.kind & 7 == trait_kind::CONST {
            constants.insert(t.name as i32, (name, ty));
        } else {
            writeln!(declarations, "var {name}:{ty};").ok()?;
        }
    }
    let ix = body_ix_for(abc, script.init)?;
    let body = abc.bodies.get(ix)?;
    if !body.exceptions.is_empty() || !body.traits.is_empty() { return None; }
    let code = decode_insns(&body.code).ok()?;
    if code.iter().any(|i| i.name == "pushwith") { return None; }
    let context = graph::MethodContext {
        script_index: index as i32, is_static: true, call_stack: vec![ix], ..Default::default()
    };
    let tree = graph::decompile_body_with_context(abc, body, ix, &code, "<script>", &context).ok()?;
    let mut ctx = render::RenderCtx::default();
    if code.iter().any(|i| i.name == "newfunction") {
        let mut probe = Probe::new(abc, Default::default(), Default::default());
        ctx.slot_names = probe.slot_names.clone();
        probe.collect_functions(&tree, "<script>", &context, &mut ctx.functions);
        if !probe.diagnostics.is_empty() { return None; }
    }
    let mut class_bound = false;
    let mut pending = Vec::new();
    for command in &tree {
        let node = command.borrow();
        if matches!(node.k, K::ScriptEnd | K::ReturnVoid) { continue; }
        let prop = match &node.k {
            K::InitProperty { prop, .. } | K::SetProperty { prop, .. } => {
                match prop.borrow().k { K::FullMultiname { mn, .. } => Some(mn), _ => None }
            }
            _ => None,
        };
        if prop == Some(class.name as i32) && node.value.as_ref().is_some_and(|v|
            matches!(&v.borrow().k, K::Unparsed { value } if value == "§§newclass")) {
            class_bound = true;
            continue;
        }
        if let Some(index) = prop.filter(|&index| script.traits.iter().any(|t| t.name == index as u32
            && matches!(t.data, TraitData::Slot { .. }))) {
            if node.value.as_ref().is_some_and(|v| matches!(v.borrow().k, K::NewFunction { .. })) {
                declarations.push_str(&render::body_to_source(&pending, &ctx).ok()?);
                pending.clear();
                let name = simple_name(abc, index as u32);
                let value = render::body_to_source(std::slice::from_ref(node.value.as_ref()?), &ctx).ok()?;
                writeln!(declarations, "{name} = {};", value.trim().trim_end_matches(';')).ok()?;
                continue;
            }
        }
        if let Some((name, ty)) = prop.and_then(|p| constants.remove(&p)) {
            declarations.push_str(&render::body_to_source(&pending, &ctx).ok()?);
            pending.clear();
            let value = render::body_to_source(std::slice::from_ref(node.value.as_ref()?), &ctx).ok()?;
            writeln!(declarations, "const {name}:{ty} = {};", value.trim().trim_end_matches(';')).ok()?;
        } else {
            let stmt = if matches!(node.k, K::ReturnValue) { node.value.as_ref()? } else { command };
            pending.push(stmt.clone());
        }
    }
    declarations.push_str(&render::body_to_source(&pending, &ctx).ok()?);
    if !class_bound || !constants.is_empty() || declarations.contains("§§") { return None; }
    let (wildcards, mut deps) = collect_imports(abc, &[ix], &[]);
    deps.remove(&type_name(abc, class.name));
    let block = fold_imports(&declarations, "", "", &qualified_class_names(abc), &wildcards, &deps, true);
    Some(block.lines().map(|line| line.strip_prefix("   ").unwrap_or(line))
        .collect::<Vec<_>>().join("\n") + "\n")
}

/// FFDec's ScriptPack writes one sorted import block for the traits after
/// the package. Keep imports inside the primary package independent.
fn append_private_class_sources(source: &mut String, helpers: &[String]) {
    let mut imports = std::collections::BTreeSet::new();
    let mut names = HashMap::new();
    let mut bodies = Vec::new();
    let mut ambiguous = false;
    for helper in helpers {
        let mut rest = helper.as_str();
        while let Some((line, tail)) = rest.split_once('\n') {
            let Some(name) = line.strip_prefix("import ").and_then(|line| line.strip_suffix(';')) else {
                break;
            };
            imports.insert(name);
            if let Some((_, bare)) = name.rsplit_once('.') {
                // Distinct explicit short names may have been shortened
                // in isolation. Do not add a cross-helper collision.
                if (bare == "*" && helpers.len() > 1)
                    || (bare != "*"
                        && names.insert(bare, name).is_some_and(|previous| previous != name))
                {
                    ambiguous = true;
                }
            }
            rest = tail;
        }
        bodies.push(rest.trim_start_matches(|c: char| c.is_whitespace()));
    }
    if ambiguous {
        for (index, helper) in helpers.iter().enumerate() {
            if index > 0 {
                source.push('\n');
            }
            source.push_str(helper);
        }
        return;
    }
    let has_imports = !imports.is_empty();
    for import in imports {
        writeln!(source, "import {import};").unwrap();
    }
    if has_imports {
        source.push('\n');
    }
    // ScriptPack separates successive traits, not the final trait from EOF.
    for (index, body) in bodies.into_iter().enumerate() {
        if index > 0 {
            source.push('\n');
        }
        source.push_str(body);
    }
}

#[test]
fn private_helpers_share_one_import_header() {
    let mut output = "package foo {}\n\n".to_string();
    append_private_class_sources(
        &mut output,
        &[
            "import foo.Z;\n \nclass First {}\n".into(),
            "import foo.A;\nimport foo.Z;\n \nclass Second {}\n".into(),
        ],
    );
    assert_eq!(
        output,
        "package foo {}\n\nimport foo.A;\nimport foo.Z;\n\nclass First {}\n\nclass Second {}\n"
    );
}

pub fn render_abc_fd_with_static_context_and_movie_metadata_and_namespace_aliases(
    abc: &Abc,
    player: &PlayerTraits,
    external_static_const_traits: &crate::classgen::StaticConstTraits,
    static_getlex_owners: &crate::classgen::StaticGetLexOwners,
    movie_metadata: Option<&crate::classgen::SwfMovieMetadata>,
    namespace_aliases: &crate::classgen::NamespaceAliases,
) -> FdClassExport {
    render_abc_fd_filtered(abc, player, external_static_const_traits, static_getlex_owners,
        movie_metadata, namespace_aliases, None)
}

// Private AVM2 QNames are distinct from inherited methods of the same
// spelling. Compc rejects such declarations as incompatible overrides.
// Rename only exact private namespace bindings in the source view. Neither
// the shared string constants nor the movie's serialized ABC are changed.
fn disambiguate_private_methods(abc: &Abc, player: &PlayerTraits) -> Option<(Abc, String)> {
    let mut aliases = std::collections::BTreeMap::new();
    let mut used = HashSet::new();
    let mut diagnostics = String::new();
    for inst in &abc.instances {
        for t in &inst.traits {
            let Some(mn) = abc.pool.multiname(t.name) else { continue };
            let Some(raw) = abc.pool.string(mn.name) else { continue };
            if raw.contains(' ') && raw.chars().all(|c| c.is_alphanumeric() || c == ' ')
                && abc.pool.namespace(mn.ns).is_some_and(|ns|
                    ns.kind == swfdec_abc::model::ns_kind::PACKAGE_INTERNAL)
            {
                let mut alias = format!("_{}", raw.replace(' ', "_u0020_"));
                while abc.pool.strings.contains(&alias) || used.contains(&alias) { alias.push('_'); }
                used.insert(alias.clone());
                aliases.insert((mn.ns, mn.name), alias.clone());
                writeln!(diagnostics, "MEMBER {raw:?} -> {alias}").unwrap();
            }
        }
    }
    // Distinct private namespaces can legally contain the same identifier.
    // AS3 has only one private modifier. Use a stable identifier per QName
    // (FFDec displays a namespace suffix) and rewrite the cloned pool only.
    for (ix, inst) in abc.instances.iter().enumerate() {
        let Some(class) = abc.classes.get(ix) else { continue };
        for traits in [&inst.traits, &class.traits] {
            let mut by_name = std::collections::BTreeMap::new();
            for t in traits {
                if !matches!(t.data, TraitData::Method { .. } | TraitData::Slot { .. }) { continue; }
                let Some(mn) = abc.pool.multiname(t.name) else { continue };
                if mn.kind != swfdec_abc::model::mn_kind::QNAME || !abc.pool.namespace(mn.ns)
                    .is_some_and(|ns| ns.kind == swfdec_abc::model::ns_kind::PRIVATE) { continue; }
                let Some(name) = abc.pool.string(mn.name) else { continue };
                by_name.entry(name).or_insert_with(std::collections::BTreeSet::new).insert(mn.ns);
            }
            for (name, namespaces) in by_name {
                if namespaces.len() < 2 || !fd_usable_binding_name(name) { continue; }
                // Never decide which binding a namespace-set lookup should use.
                if abc.pool.multinames.iter().any(|m| abc.pool.string(m.name) == Some(name)
                    && abc.pool.ns_set(m.ns_set).is_some_and(|set|
                        set.ns.iter().any(|ns| namespaces.contains(ns)))) { continue; }
                if used.is_empty() { used.extend(abc.pool.strings.iter().cloned()); }
                for ns in namespaces {
                    let mut alias = format!("{name}_private_{ns}");
                    while !used.insert(alias.clone()) { alias.push('_'); }
                    for mn in &abc.pool.multinames {
                        if mn.ns == ns && abc.pool.string(mn.name) == Some(name) {
                            aliases.insert((ns, mn.name), alias.clone());
                        }
                    }
                    writeln!(diagnostics, "PRIVATE class={ix} ns={ns} {name} -> {alias}").unwrap();
                }
            }
        }
    }
    for (ix, inst) in abc.instances.iter().enumerate() {
        for t in &inst.traits {
            let base = t.kind & 7;
            if !matches!(base, trait_kind::METHOD | trait_kind::GETTER | trait_kind::SETTER) {
                continue;
            }
            let Some(mn) = abc.pool.multiname(t.name) else { continue };
            if !abc.pool.namespace(mn.ns).is_some_and(|ns|
                ns.kind == swfdec_abc::model::ns_kind::PRIVATE) { continue; }
            let Some(name) = abc.pool.string(mn.name) else { continue };
            if !is_override(abc, ix, name, base, player, true) { continue; }
            if used.is_empty() { used.extend(abc.pool.strings.iter().cloned()); }
            aliases.entry((mn.ns, mn.name)).or_insert_with(|| {
                let mut alias = format!("_private_{name}");
                while !used.insert(alias.clone()) { alias.push('_'); }
                writeln!(diagnostics, "PRIVATE class={ix} {name} -> {alias}").unwrap();
                alias
            });
        }
    }
    // PackageNamespace traits on an instance need distinct source
    // identifiers when multiple packages export the same bare field.
    let mut package_fields = HashSet::new();
    for inst in &abc.instances {
        let mut slots: HashMap<&str, HashSet<u32>> = HashMap::new();
        for t in &inst.traits {
            if !matches!(t.data, TraitData::Slot { .. }) { continue; }
            let Some(m) = abc.pool.multiname(t.name) else { continue };
            if abc.pool.namespace(m.ns).is_some_and(|ns| ns.kind == swfdec_abc::model::ns_kind::PACKAGE) {
                if let Some(raw) = abc.pool.string(m.name) { slots.entry(raw).or_default().insert(m.ns); }
            }
        }
        for (raw, namespaces) in slots {
            if namespaces.len() < 2 || !fd_usable_binding_name(raw) { continue; }
            for ns in namespaces {
                let mut name = format!("{raw}$package{ns}");
                while abc.pool.strings.contains(&name) { name.push('$'); }
                for mn in &abc.pool.multinames {
                    if mn.ns == ns && abc.pool.string(mn.name) == Some(raw) {
                        package_fields.insert((ns, mn.name));
                        aliases.insert((ns, mn.name), name.clone());
                    }
                }
                writeln!(diagnostics, "FIELD {raw} ns={ns} -> {name}").unwrap();
            }
        }
    }
    if aliases.is_empty() { return None; }
    let mut view = abc.clone();
    for ((ns, name), alias) in aliases {
        view.pool.strings.push(alias);
        let index = view.pool.strings.len() as u32;
        for mn in &mut view.pool.multinames {
            if mn.ns == ns && mn.name == name {
                mn.name = index;
                if package_fields.contains(&(ns, name)) {
                    if let Some(empty) = abc.pool.namespaces.iter().position(|n|
                        n.kind == swfdec_abc::model::ns_kind::PACKAGE && abc.pool.string(n.name) == Some("")) {
                        mn.ns = empty as u32 + 1;
                    }
                }
            }
        }
    }
    Some((view, diagnostics))
}

pub(super) fn render_abc_fd_filtered(
    abc: &Abc,
    player: &PlayerTraits,
    external_static_const_traits: &crate::classgen::StaticConstTraits,
    static_getlex_owners: &crate::classgen::StaticGetLexOwners,
    movie_metadata: Option<&crate::classgen::SwfMovieMetadata>,
    namespace_aliases: &crate::classgen::NamespaceAliases,
    filter: Option<&dyn Fn(&str) -> bool>,
) -> FdClassExport {
    let embedded = super::source_layout::embed_view(abc);
    let abc = embedded.as_ref().map_or(abc, |(view, _)| view);
    let private_view = disambiguate_private_methods(abc, player);
    let abc = private_view.as_ref().map_or(abc, |(view, _)| view);
    let mut probe = Probe::new_with_movie_metadata(
        abc,
        external_static_const_traits.clone(),
        static_getlex_owners.clone(),
        movie_metadata.cloned(),
        player.clone(),
        namespace_aliases.clone(),
    );
    if let Some((_, diagnostics)) = &private_view {
        probe.diagnostics.push_str(diagnostics);
    }
    let all_classes = qualified_class_names(abc);
    let layout = Layout::new(abc, As3Engine::Fd);
    probe.diagnostics.push_str(&layout.diagnostics);
    let mut files = std::collections::BTreeMap::new();
    for (script_index, script) in abc.scripts.iter().enumerate() {
        let file_function = script_private_binding(abc, script);
        let private_block = private_script_block(abc, script_index);
        let classes = script_class_indices(abc, script);
        let is_public = |ix| public_script_class(abc, ix);
        let first = primary_script_class(abc, &classes);
        for primary in classes.iter().copied().filter(|&ix| Some(ix) == first || is_public(ix)) {
            let relative = layout.classes[&primary].clone();
            if filter.is_some_and(|keep| !keep(&relative)) { continue; }
            let local_function = file_function.as_ref().filter(|f| f.owner == Some(primary));
            probe.file_private_getlex = local_function.map(|f| (f.qname as i32, f.name.clone()));
            let mut source = probe.class(primary, &relative, &all_classes, player, true);
            probe.file_private_getlex = None;
            // Private helper classes belong after their script's package
            // block, not in stand-alone export files.
            // SWFTools can put many compilation units in a single script.
            // For private classes, the script URI still identifies the unit.
            let owner = |helper: usize| {
                let uri = abc.pool.multiname(abc.instances[helper].name)
                    .and_then(|m| abc.pool.namespace(m.ns))
                    .and_then(|ns| abc.pool.string(ns.name))?;
                let file = uri.strip_suffix(".as")?;
                let mut matches = classes.iter().copied().filter(|&i| is_public(i)
                    && simple_name(abc, abc.instances[i].name) == file);
                let index = matches.next()?;
                matches.next().is_none().then_some(index)
            };
            if Some(primary) == first || classes.iter().any(|&i| !is_public(i) && owner(i) == Some(primary)) {
                let mut helpers: Vec<_> = classes
                    .iter()
                    .copied()
                    .filter(|&ix| ix != primary && !is_public(ix) && owner(ix).or(first) == Some(primary))
                    .map(|helper| probe.class(helper, &relative, &all_classes, player, false))
                    .collect();
                if let Some(block) = private_block.as_ref().filter(|_| Some(primary) == first) {
                    helpers.push(block.clone());
                }
                if let Some(f) = local_function {
                    helpers.push(probe.private_declaration(f, script_index, &relative, &all_classes));
                }
                append_private_class_sources(&mut source, &helpers);
            }
            if let Some(original) = embedded.as_ref().and_then(|(_, map)| map.get(&primary)) {
                source.insert_str(0, &format!("// Original AVM2 QName: {original}\n"));
                writeln!(probe.diagnostics, "QNAME {original} -> {relative}").unwrap();
            }
            if files.insert(relative.clone(), source).is_some() {
                writeln!(
                    probe.diagnostics,
                    "ERROR duplicate class export path: {relative}"
                )
                .unwrap();
            }
        }

        if private_block.is_some() || file_function.as_ref().is_some_and(|f| f.owner.is_some()) { continue; }
        if filter.is_some_and(|keep| !layout.scripts.get(&script_index).is_some_and(|p| keep(p))) {
            continue;
        }
        // A package-level function can own a file-local function too.
        // Render just the package trait inside its original namespace.
        let package_only;
        let script_folded = if file_function.is_some() {
            Some(HashMap::new())
        } else {
            body_ix_for(abc, script.init)
                .and_then(|ix| probe.fold_script_initializers(script_index, ix, "<script>"))
        };
        let script = if file_function.is_some() {
            package_only = swfdec_abc::model::ScriptInfo {
                init: script.init, traits: vec![script.traits[0].clone()],
            };
            &package_only
        } else { script };
        if let Some(ix) = body_ix_for(abc, script.init) {
            if script_folded.is_none() {
                probe.unplaced_init(ix, None, script_index as i32, "<script>", "script");
            }
        }
        if let Some((relative, mut source)) = render_script_traits(
            abc,
            script,
            player,
            &all_classes,
            script_folded.as_ref().unwrap_or(&HashMap::new()),
            true,
            &mut |ix, _, _, _| {
                ix.map_or_else(String::new, |ix| {
                    probe.body(ix, None, script_index as i32, true, "<script>")
                })
            },
        ) {
            let relative = layout.scripts.get(&script_index).cloned().unwrap_or(relative);
            if let Some(f) = &file_function {
                let helper = probe.private_declaration(f, script_index, &relative, &all_classes);
                append_private_class_sources(&mut source, &[helper]);
            }
            if files.insert(relative.clone(), source).is_some() {
                writeln!(
                    probe.diagnostics,
                    "ERROR duplicate script export path: {relative}"
                )
                .unwrap();
            }
        }
    }
    FdClassExport {
        files: files.into_iter().collect(),
        diagnostics: probe.diagnostics,
    }
}

#[cfg(test)]
fn collect_abcs(timeline: &Timeline, out: &mut Vec<Abc>) {
    for tag in &timeline.tags {
        let data = match tag.code {
            code::DO_ABC => Some(tag.body.as_slice()),
            code::DO_ABC2 => {
                let data = tag.body.get(4..).expect("DoABC flags");
                let end = data
                    .iter()
                    .position(|&b| b == 0)
                    .expect("DoABC name terminator");
                Some(&data[end + 1..])
            }
            _ => None,
        };
        if let Some(data) = data {
            out.push(Abc::parse(data).expect("parse ABC for fd class export"));
        }
        if let Some(sprite) = &tag.sprite {
            collect_abcs(sprite, out);
        }
    }
}

#[cfg(test)]
fn write_file(root: &Path, relative: &str, data: &str) {
    assert!(
        relative.split('/').all(|segment| {
            !segment.is_empty() && !matches!(segment, "." | "..") && !segment.contains(['\\', ':'])
        }),
        "unexpected export path: {relative}"
    );
    let file = root.join(relative);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    // Exercise precisely the same file serialization as the CLI/XFL.
    std::fs::write(file, crate::fd::writer::export_crlf(data).as_bytes()).unwrap();
}

#[test]
fn fd_initializer_uses_the_same_writer_for_nested_objects() {
    use crate::fd::item;
    let make = |kind| item::mk(kind, None, None, item::prec::PRIMARY, None);
    let object = |pairs| make(K::NewObject { pairs });
    let abc = Abc::default();
    let probe = Probe::new(&abc, Default::default(), Default::default());
    let context = render::RenderCtx::default();
    let nested = object(vec![
        (
            make(K::Int(1)),
            object(vec![
                (make(K::Int(2)), make(K::Int(3))),
                (make(K::Int(4)), make(K::Int(5))),
            ]),
        ),
        (make(K::Int(6)), object(vec![(make(K::Int(7)), make(K::Int(8)))])),
    ]);
    assert_eq!(
        probe.render_initializer_value(&nested, &context).as_deref(),
        Some("{\n         1:{\n            2:3,\n            4:5\n         },\n         6:{7:8}\n      }"),
    );
}

#[test]
#[ignore = "requires the pinned local chat.swf; see docs/fd-engine-class-probe.md"]
fn chat_class_export() {
    let input = PathBuf::from(std::env::var_os("FD_CHAT_SWF").expect("set FD_CHAT_SWF"));
    let reference = std::env::var_os("FD_CLASS_ORACLE").map(PathBuf::from);
    let output = std::env::var_os("FD_CLASS_OUT").map(PathBuf::from);
    let all = std::env::var_os("FD_CLASS_ALL").is_some();
    let bytes = std::fs::read(input).expect("read chat.swf");
    let swf = Swf::parse(&bytes).unwrap();
    let mut abcs = Vec::new();
    collect_abcs(&swf.timeline, &mut abcs);
    let movie_metadata = crate::classgen::SwfMovieMetadata {
        document_class: swf.document_class(),
        width: swf.frame_rect.width_px().round() as i32,
        height: swf.frame_rect.height_px().round() as i32,
        background_color: swf
            .background_color()
            .map(|color| (color.r, color.g, color.b)),
        frame_rate: swf.frame_rate,
    };
    let mut files = std::collections::BTreeMap::new();
    let mut diagnostics = String::new();
    let player = embedded_player_traits();
    for (abc_index, abc) in abcs.iter().enumerate() {
        let export = crate::classgen::render_abc_with_engine_and_abcs_and_movie_metadata(
            abc,
            &player,
            crate::classgen::As3Engine::Fd,
            &abcs,
            Some(&movie_metadata),
        );
        for (relative, source) in export.files {
            assert!(
                files.insert(relative.clone(), source).is_none(),
                "duplicate ABC export path: {relative}"
            );
        }
        writeln!(diagnostics, "ABC {abc_index}\n{}", export.diagnostics).unwrap();
    }
    if let Some(root) = output {
        std::fs::create_dir(&root).expect("FD_CLASS_OUT must be a new directory");
        for (relative, text) in &files {
            write_file(&root.join("as"), relative, text);
        }
        std::fs::write(root.join("diagnostics.txt"), &diagnostics).unwrap();
    }
    assert!(
        !diagnostics.lines().any(|line| line.starts_with("ERROR ")),
        "fd failures:\n{diagnostics}"
    );
    let candidate = files.get(SCROLLBAR).expect("fd must export UIScrollBar");
    assert!(
        candidate.contains("private static var defaultStyles:Object = {};"),
        "empty cinit object must be folded into the static trait"
    );
    let layout_features = &files["mx/core/AdvancedLayoutFeatures.as"];
    let static_order = [
        "const COMPUTED_MATRIX3D_VALID",
        "var reVT",
        "var reV:",
        "const RADIANS_PER_DEGREES",
        "const ZERO_REPLACEMENT_IN_3D",
        "var transformVector",
    ];
    let positions: Vec<_> = static_order
        .iter()
        .map(|name| layout_features.find(name).expect(name))
        .collect();
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
    let context_popout = files
        .get("ContextPopOut.as")
        .expect("chat class export must include ContextPopOut");
    let configure_start = context_popout
        .find("function configurePopout()")
        .expect("ContextPopOut.configurePopout must exist");
    let configure_popout = context_popout[configure_start..]
        .split("\n      }")
        .next()
        .unwrap();
    let loop_end = configure_popout
        .find("while(_loc6_ < _loc4_.length)")
        .expect("configurePopout must retain the item loop");
    let update_size = configure_popout
        .find("this.updateSize(_loc5_);")
        .expect("loop exit must retain updateSize");
    assert!(
        update_size > loop_end,
        "configurePopout must emit updateSize after the item loop:\n{configure_popout}"
    );
    let string_util = files
        .get("mx/utils/StringUtil.as")
        .expect("chat class export must include StringUtil");
    assert!(
        string_util.contains("_loc3_--;"),
        "decrement_i must translate to arithmetic instead of an unresolved marker"
    );
    let component = files
        .get("fl/core/UIComponent.as")
        .expect("chat class export must include UIComponent");
    for axis in ["width", "height"] {
        assert!(
            component.contains(&format!("this.uiFocusRect.{axis} = this.{axis} + _loc2_ * 2;")),
            "a write to uiFocusRect must read the original component {axis}"
        );
    }
    for class in ["_kiwi/Managers/FocusManager.as", "fl/managers/FocusManager.as"] {
        assert!(
            files[class].contains("return _loc3_ > _loc4_ ? 1 : (_loc3_ < _loc4_ ? -1 : 0);"),
            "{class} must retain nested conditional parentheses"
        );
    }
    let component = &files["fl/core/UIComponent.as"];
    assert!(component.contains("IME.enabled = true;"));
    assert!(!component.contains("flash.system.IME.enabled"));
    let base_button = &files["_kiwi/Controls/BaseButton.as"];
    assert!(
        base_button.contains("const GhostedFilter:ColorMatrixFilter = new ColorMatrixFilter(")
            && !base_button.contains("this.GhostedFilter =")
            && !base_button.contains("\u{a7}\u{a7}function"),
        "pre-super const initializer must remain a const and be emitted at its declaration"
    );
    let descriptor = files
        .get("mx/core/UIComponentDescriptor.as")
        .expect("chat class export must include UIComponentDescriptor");
    assert!(
        descriptor.contains("use namespace mx_internal;"),
        "mx_internal namespace use must precede the same-package class"
    );
    let ui_movie_clip = &files["mx/flash/UIMovieClip.as"];
    for qualified in [
        "function get transform() : flash.geom.Transform",
        "new mx.geom.Transform(this)",
        "param1 as mx.geom.Transform",
    ] {
        assert!(ui_movie_clip.contains(qualified), "ambiguous type use: {qualified}");
    }
    let locale_sorter = files
        .get("mx/resources/LocaleSorter.as")
        .expect("chat class export must include LocaleSorter");
    assert!(
        locale_sorter.contains("var promote:Function = function(param1:String):void")
            && locale_sorter.contains("var locales:Array = trimAndNormalize(appLocales);")
            && locale_sorter.contains("var preferenceLocales:Array = trimAndNormalize(systemPreferences);")
            && locale_sorter.contains("delete hasLocale[param1];")
            && !locale_sorter.contains("§§function"),
        "anonymous function bodies must render with captured activation locals"
    );
    let manager = &files["mx/resources/ResourceManagerImpl.as"];
    assert!(manager.contains("var readyHandler:Function = function(param1:ModuleEvent):void"));
    assert!(manager.contains("         var errorHandler:Function;"));
    if all {
        let constants = files
            .get("fl/core/InvalidationType.as")
            .expect("constants class");
        assert!(
            constants.contains("public static const ALL:String = \"all\";"),
            "literal cinit assignments must be folded into static traits"
        );
        let advanced = files
            .get("mx/core/AdvancedLayoutFeatures.as")
            .expect("static initializer class");
        for expected in [
            "private static var reV:Vector.<Vector3D> = new Vector.<Vector3D>();",
            "reV.push(reVT);",
            "reV.push(reVR);",
            "reV.push(reVS);",
        ] {
            assert!(
                advanced.contains(expected),
                "class cinit assignment or residual command was lost: {expected}"
            );
        }
        let compound = files
            .get("mx/geom/CompoundTransform.as")
            .expect("static initializer class with residual calls");
        assert_eq!(compound.matches("decomposition.push(0);").count(), 5);
    }
    let method = |source: &str| {
        source
            .find("function updateScrollTargetProperties(")
            .expect("updateScrollTargetProperties must exist")
    };
    let candidate = &candidate[method(candidate)..];
    let candidate = candidate.split("\n      }").next().unwrap();
    assert!(!candidate.contains("\u{a7}\u{a7}pop()"), "{candidate}");
    assert!(!candidate.contains("return undefined;"), "{candidate}");
    for expected in [
        "var blockProg:String = null;",
        "var hasPixelVS:Boolean = false;",
        "var pageSize:Number = NaN;",
        "blockProg,hasPixelVS);",
        "catch(",
    ] {
        assert!(
            candidate.contains(expected),
            "missing fd regression fragment: {expected}\n{candidate}"
        );
    }
    if let Some(root) = reference {
        let oracle = std::fs::read_to_string(root.join(SCROLLBAR)).expect("read FFDec UIScrollBar");
        let expected = &oracle[method(&oracle)..];
        for needle in [
            "var blockProg:String",
            "var hasPixelVS:Boolean",
            "hasPixelVS = false;",
            "catch(",
        ] {
            assert!(
                expected.contains(needle),
                "unexpected oracle: missing {needle}"
            );
        }
    }
    eprintln!("fd class probe: {} candidates", files.len());
}

#[test]
fn fd_activation_dup_preserves_slot_receiver() {
    use swfdec_abc::model::{mn_kind, ns_kind, Multiname, Namespace, Trait};
    let mut abc = Abc::default();
    abc.pool.strings.push("captured".into());
    abc.pool.namespaces.push(Namespace {
        kind: ns_kind::PACKAGE,
        name: 0,
    });
    abc.pool.multinames.push(Multiname {
        kind: mn_kind::QNAME,
        name: 1,
        ns: 1,
        ns_set: 0,
        qname: 0,
        params: vec![],
    });
    abc.bodies.push(MethodBody {
        method: 0,
        max_stack: 2,
        local_count: 2,
        init_scope_depth: 0,
        max_scope_depth: 2,
        // getlocal0; pushscope; newactivation; dup; setlocal1; pushscope;
        // getscopeobject 1; pushbyte 7; setslot 1;
        // getscopeobject 1; getslot 1; returnvalue
        code: vec![
            0xd0, 0x30, 0x57, 0x2a, 0xd5, 0x30, 0x65, 1, 0x24, 7, 0x6d, 1, 0x65, 1, 0x6c, 1, 0x48,
        ],
        exceptions: vec![],
        traits: vec![Trait {
            kind: trait_kind::SLOT,
            name: 1,
            data: TraitData::Slot {
                slot_id: 1,
                type_index: 0,
                value_index: 0,
                value_kind: 0,
            },
            metadata: vec![],
        }],
    });
    let source = Probe::new(&abc, Default::default(), Default::default()).body(
        0,
        None,
        -1,
        false,
        "synthetic",
    );
    assert!(source.contains("var captured:* = 7;"), "{source}");
    assert!(source.contains("return captured;"), "{source}");
    assert!(!source.contains("\u{a7}\u{a7}pop()"), "{source}");

    // The same bytecode with the slot name stripped still carries its
    // numeric identity. Report the missing metadata as well as the binding.
    abc.bodies[0].traits.clear();
    let mut probe = Probe::new(&abc, Default::default(), Default::default());
    let source = probe.body(0, None, -1, false, "stripped");
    assert!(source.contains("var _activation1_:*;"), "{source}");
    assert!(source.contains("_activation1_ = 7;"), "{source}");
    assert!(source.contains("return _activation1_;"), "{source}");
    assert!(probe.diagnostics.contains("slot=1 missing trait"));
}
