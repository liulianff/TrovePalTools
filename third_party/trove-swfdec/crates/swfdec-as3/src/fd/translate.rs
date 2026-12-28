//! Port of `AVM2Code.toSourceOutput` and the per-instruction
//! `InstructionDefinition.translate` bodies (T1).
//!
//! Dispatch is by mnemonic (our `Insn.name`, which mirrors FFDec's table).
//! Branch instructions (`iffalse`/comparisons) push their condition as a
//! stack marker; `jump`/`lookupswitch`/`iftrue`/`label`/`nop`/`kill` translate
//! to nothing — control flow is recovered by the graph stage (T2).
//!
//! Unported idiom branches carry `TODO(T1)` markers and fall through to the
//! plain-item default path (correct items, fewer folds).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use swfdec_abc::model::{mn_kind, ns_kind, trait_kind, Abc, MethodBody, TraitData};

use super::behav;
use super::item::{self, prec, It, K};
use super::names::{DottedChain, Names};
use super::stack::{Output, Stack};

// ---------------------------------------------------------------------------
// Ctx (AVM2LocalData)
// ---------------------------------------------------------------------------

pub struct Ctx<'a> {
    pub abc: &'a Abc,
    pub names: Names<'a>,
    pub body: &'a MethodBody,
    pub body_ix: usize,
    pub method_index: u32,
    pub is_static: bool,
    pub class_index: i32,
    pub script_index: i32,
    /// `thisHasDefaultToPrimitive`.
    pub this_d2p: bool,
    /// `localRegs` (register → current computed value).
    pub local_regs: HashMap<i32, It>,
    /// `localRegTypes` (register → declared type).
    pub local_reg_types: HashMap<i32, It>,
    /// `localRegNames` (debug names; may be empty).
    pub local_reg_names: &'a HashMap<i32, String>,
    /// `ScopeStack`.
    pub scope_stack: Vec<It>,
    /// `localScopeStack`.
    pub local_scope_stack: Vec<It>,
    /// `callStack` (body indices, outermost first).
    pub call_stack: Vec<usize>,
    pub external_static_const_traits: std::sync::Arc<crate::classgen::StaticConstTraits>,
    pub player_traits: std::sync::Arc<crate::classgen::PlayerTraits>,
    /// set-local instruction index → usage count (from the graph stage;
    /// absent → no single-use folding).
    pub set_local_usages: HashMap<usize, usize>,
    /// `localRegAssignmentIps` (register → assignment count).
    pub reg_assign_count: HashMap<i32, i32>,
    /// `maxTempIndex`.
    pub max_temp: Rc<RefCell<i32>>,
}

impl<'a> Ctx<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        abc: &'a Abc,
        names: Names<'a>,
        body: &'a MethodBody,
        body_ix: usize,
        method_index: u32,
        is_static: bool,
        class_index: i32,
        script_index: i32,
        local_reg_names: &'a HashMap<i32, String>,
        max_temp: Rc<RefCell<i32>>,
    ) -> Ctx<'a> {
        let mut local_reg_types = HashMap::new();
        if let Some(method) = abc.methods.get(method_index as usize) {
            for (index, type_index) in method.params.iter().enumerate() {
                let ty = if *type_index == 0 {
                    unbounded_item()
                } else {
                    let chain = names.get_name_with_ns(*type_index, false);
                    behav::type_of_chain(chain)
                };
                local_reg_types.insert(index as i32 + 1, ty);
            }
        }
        Ctx {
            abc,
            names,
            body,
            body_ix,
            method_index,
            is_static,
            class_index,
            script_index,
            this_d2p: false,
            local_regs: HashMap::new(),
            local_reg_types,
            local_reg_names,
            scope_stack: Vec::new(),
            local_scope_stack: Vec::new(),
            call_stack: vec![body_ix],
            external_static_const_traits: Default::default(),
            player_traits: std::sync::Arc::default(),
            set_local_usages: HashMap::new(),
            reg_assign_count: HashMap::new(),
            max_temp,
        }
    }

    pub(crate) fn mn_name(&self, index: u32) -> String {
        self.names.get_name(index, None, true, true)
    }

    // A file-private class is declared after the package in the same
    // compilation unit. Its private namespace URI is not a package path.
    fn is_script_helper(&self, index: u32) -> bool {
        if self.class_index < 0 || !self.abc.pool.multiname(index)
            .and_then(|mn| self.abc.pool.namespace(mn.ns))
            .is_some_and(|ns| ns.kind == ns_kind::PRIVATE)
        {
            return false;
        }
        self.abc.scripts.iter().any(|script| {
            script.traits.iter().any(|t| {
                t.name == index && matches!(t.data, TraitData::Class { .. })
            }) && script.traits.iter().any(|t| {
                matches!(t.data, TraitData::Class { class_info, .. }
                    if class_info == self.class_index as u32)
            })
        })
    }

    // Static local 0 is the class itself. A script-private class has no
    // package qualifier even when its ABC namespace has a nonempty URI.
    fn class_receiver(&self, name: u32) -> DottedChain {
        if self.is_script_helper(name) {
            DottedChain::parse_no_suffix(&self.names.get_name(name, None, true, false))
        } else {
            self.names.get_name_with_ns(name, true)
        }
    }

    // A protected getter and an open custom-namespace setter can share
    // a local name. Retain the namespace chosen by the ABC for this read.
    fn shadowed_protected_member(&self, index: u32) -> bool {
        let Some(mn) = self.abc.pool.multiname(index) else { return false };
        if mn.kind != mn_kind::QNAME
            || !self.abc.pool.namespace(mn.ns).is_some_and(|ns| ns.kind == ns_kind::PROTECTED)
        {
            return false;
        }
        let Some(owner) = self.abc.instances.get(self.class_index as usize) else { return false };
        owner.traits.iter().any(|t| t.name == index)
            && owner.traits.iter().any(|t| self.abc.pool.multiname(t.name).is_some_and(|other| {
                other.kind == mn_kind::QNAME && other.name == mn.name
                    && self.abc.pool.namespace(other.ns).is_some_and(|ns|
                        matches!(ns.kind, ns_kind::NAMESPACE | ns_kind::EXPLICIT))
            }))
    }

    fn interface_runtime_read(&self, receiver: &It, index: u32) -> bool {
        let Some(mn) = self.abc.pool.multiname(index) else { return false };
        if mn.kind != mn_kind::RTQNAME { return false; }
        let K::LocalReg { reg, .. } = receiver.borrow().k else { return false };
        let Some(ty) = self.abc.methods.get(self.method_index as usize)
            .and_then(|m| m.params.get((reg - 1) as usize)) else { return false };
        let name = self.names.get_name_with_ns(*ty, false).to_raw();
        self.player_traits.movie_interfaces.get(&name)
            .is_some_and(|members| !members.contains(&self.mn_name(index)))
    }

    fn type_operand_name(&self, index: u32) -> String {
        if self.abc.pool.multiname(index).is_some_and(|m| m.kind == mn_kind::QNAME
            && self.abc.pool.namespace(m.ns).is_some_and(|ns| ns.kind == ns_kind::PACKAGE))
        {
            self.names.get_name_with_ns(index, false).to_raw()
        } else {
            self.mn_name(index)
        }
    }

    // A late cast may load a type with findpropstrict + getproperty.
    // Only qualify the exact lexical pair. A receiver expression is a
    // runtime value and must remain intact.
    fn late_type_operand(&self, ty: It) -> It {
        let index = match &ty.borrow().k {
            K::GetProperty { object: Some(object), prop, .. } => {
                let fixed = |it: &It| match &it.borrow().k {
                    K::FullMultiname { mn, name: None, ns: None, .. } => u32::try_from(*mn).ok(),
                    _ => None,
                };
                match &object.borrow().k {
                    K::FindProperty { prop: found } => fixed(prop).filter(|i| fixed(found) == Some(*i)),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(index) = index {
            let name = self.type_operand_name(index);
            if name.contains('.') && name != self.mn_name(index) {
                return behav::type_named(&name);
            }
        }
        ty
    }

    // Lexical constructors in private slots or the open Flex namespace
    // refer to the slot itself. The namespace URI is not a package path.
    fn is_lexical_slot_constructor(&self, object: &It, index: u32) -> bool {
        let Some(class) = self.abc.classes.get(self.class_index as usize) else {
            return false;
        };
        let Some(qname) = self.abc.pool.multiname(index) else {
            return false;
        };
        let Some(ns) = self.abc.pool.namespace(qname.ns) else { return false };
        // mx_internal can also be inherited from a different DoABC.
        // Private bindings, in contrast, must belong to this class.
        let flex = matches!(ns.kind, ns_kind::NAMESPACE | ns_kind::EXPLICIT)
            && self.abc.pool.string(ns.name) == Some("http://www.adobe.com/2006/flex/mx/internal");
        let private = ns.kind == ns_kind::PRIVATE && class.traits.iter()
            .any(|t| t.name == index && matches!(t.data, TraitData::Slot { .. }));
        if qname.kind != mn_kind::QNAME || !(flex || private) {
            return false;
        }
        matches!(&object.borrow().k, K::FindProperty { prop }
            if matches!(&prop.borrow().k, K::FullMultiname { mn, name: None, ns: None, .. }
                if *mn == index as i32))
    }

    /// `AbcIndexing.multinameToType`: the multiname as a type item.
    fn multiname_to_type(&self, index: u32) -> It {
        let is_vector_typename = self
            .abc
            .pool
            .multiname(index)
            .filter(|name| name.kind == mn_kind::TYPENAME)
            .and_then(|name| self.abc.pool.multiname(name.qname))
            .is_some_and(|base| {
                base.kind == mn_kind::QNAME
                    && self.abc.pool.string(base.name) == Some("Vector")
                    && self.abc.pool.namespace(base.ns).is_some_and(|ns| {
                        ns.kind == ns_kind::PACKAGE
                            && self.abc.pool.string(ns.name) == Some("__AS3__.vec")
                    })
            });
        if is_vector_typename {
            // Player traits use the same formatter. Keep namespaces inside
            // generic arguments so a Vector type can be compared across ABCs.
            return behav::type_named(&crate::classgen::type_name(self.abc, index));
        }
        if self.is_script_helper(index) {
            return behav::type_named(&self.names.get_name(index, None, true, false));
        }
        let q = self.names.get_name_with_ns(index, false);
        behav::type_of_chain(q)
    }
}

// items carry the exceptions they need via K::Exception indices into the body

fn undefined_item(src: usize) -> It {
    item::mk(K::Undefined, Some(src), Some(src), prec::PRIMARY, None)
}

fn unbounded_item() -> It {
    item::mk(K::UnboundedType, None, None, prec::NOPRECEDENCE, None)
}

/// `GraphTargetItem.invert`: comparisons flip; `!` unwraps per the Java
/// override; everything else wraps in `!`.
fn invert(src: usize, v: &It) -> It {
    let b = v.borrow();
    match &b.k {
        K::BinaryOp {
            op, left, right, ..
        } if matches!(
            op,
            super::item::BinOp::Eq
                | super::item::BinOp::Neq
                | super::item::BinOp::StrictEq
                | super::item::BinOp::StrictNeq
                | super::item::BinOp::Lt
                | super::item::BinOp::Le
                | super::item::BinOp::Gt
                | super::item::BinOp::Ge
        ) =>
        {
            let flipped = op.invert();
            drop(b);
            let (l, r) = match &v.borrow().k {
                K::BinaryOp { left, right, .. } => (left.clone(), right.clone()),
                _ => unreachable!(),
            };
            return binop(flipped, src, ls_of(v), l, r);
        }
        K::True => return item::mk(K::False, Some(src), b.ls, prec::PRIMARY, None),
        K::False => return item::mk(K::True, Some(src), b.ls, prec::PRIMARY, None),
        K::UnaryOp {
            op: super::item::UnOp::Not,
            ..
        } => {
            // NotItem.invert: unwrap when the operand's type is Boolean or it
            // is a Duplicate; else double-wrap
            let inner = b.value.clone().unwrap();
            let is_bool = {
                let ir = behav::return_type(&inner);
                behav::type_equals(&ir, &behav::type_boolean())
            };
            let is_dup = matches!(&inner.borrow().k, K::Duplicate { .. });
            if is_bool || is_dup {
                return inner;
            }
        }
        _ => {}
    }
    item::mk(
        K::UnaryOp {
            op: super::item::UnOp::Not,
            ty: None,
        },
        Some(src),
        b.ls,
        prec::UNARY,
        Some(v.clone()),
    )
}

fn binop(op: super::item::BinOp, src: usize, ls: Option<usize>, l: It, r: It) -> It {
    let (l,r) = if matches!(op, item::BinOp::Divide | item::BinOp::Modulo) {
        (signature_coercion(&l,"Number"),signature_coercion(&r,"Number"))
    } else { (l,r) };
    let cl = op.coerce_left().map(|s| s.to_string());
    let cr = op.coerce_right().map(|s| s.to_string());
    item::mk(
        K::BinaryOp {
            op,
            left: l,
            right: r,
            coerce_left: cl,
            coerce_right: cr,
        },
        Some(src),
        ls,
        op.precedence(),
        None,
    )
}

/// Pop `n` args preserving order (Java: `args.add(0, stack.pop())`).
fn pop_args(stack: &mut Stack, n: usize) -> Vec<It> {
    let mut args = Vec::with_capacity(n);
    for _ in 0..n {
        args.insert(0, stack.pop());
    }
    args
}

fn prec_of(it: &It) -> u8 {
    super::item::precedence(it)
}

fn src_of(it: &It) -> usize {
    it.borrow().src.unwrap_or(0)
}

fn ls_of(it: &It) -> Option<usize> {
    it.borrow().ls
}

fn value_of(it: &It) -> It {
    // not every item FFDec unwraps carries the base `value` (e.g. BinaryOp);
    // fall back to the item itself so idioms degrade instead of panicking
    it.borrow().value.clone().unwrap_or_else(|| it.clone())
}

fn mn_index_of(it: &It) -> u32 {
    match &it.borrow().k {
        K::FullMultiname { mn, .. } => *mn as u32,
        _ => 0,
    }
}

// ---------------------------------------------------------------------------
// multiname / property resolution helpers
// ---------------------------------------------------------------------------

/// `InstructionDefinition.resolveMultiname` (the AVM2LocalData overload).
fn resolve_multiname(
    ctx: &mut Ctx,
    property: bool,
    stack: &mut Stack,
    output: &Output,
    mn_index: u32,
    src: usize,
) -> It {
    stack.allow_swap(output);
    let mut name = None;
    let mut ns = None;
    if let Some(m) = ctx.abc.pool.multiname(mn_index) {
        if ctx.names.needs_name(m) {
            name = Some(stack.pop());
        }
        if ctx.names.needs_ns(m) {
            ns = Some(stack.pop());
        }
    }
    let mut resolved = ctx.mn_name(mn_index);
    if let Some(alias) = ctx.player_traits.custom_members.get(&mn_index) {
        let bare = alias.rsplit('.').next().unwrap_or(alias);
        resolved = format!("{bare}::{resolved}");
    }
    item::mk(
        K::FullMultiname {
            mn: mn_index as i32,
            name,
            ns,
            property,
            resolved: Some(resolved),
        },
        Some(src),
        Some(src),
        prec::PRIMARY,
        None,
    )
}

/// `GetLexIns.resolveLexType` — callStack traits + same-ABC class lookup;
/// the AbcIndexing branches land in the C phase. Returns (is_static, type).
fn resolve_lex_type(ctx: &mut Ctx, mn_index: u32) -> (bool, Option<It>) {
    let name = ctx.names.get_name(mn_index, None, true, true);
    for &bix in ctx.call_stack.iter().rev() {
        if let Some(body) = ctx.abc.bodies.get(bix) {
            for t in &body.traits {
                if let TraitData::Slot { type_index, .. } = &t.data {
                    let tn = ctx.names.get_name(t.name, None, true, true);
                    if tn == name {
                        let ty = if *type_index == 0 {
                            unbounded_item()
                        } else {
                            ctx.multiname_to_type(*type_index)
                        };
                        return (false, Some(ty));
                    }
                }
            }
        }
    }
    // class reference: QName whose package names a class in this ABC
    if let Some(m) = ctx.abc.pool.multiname(mn_index) {
        if m.kind == mn_kind::QNAME {
            let sname = ctx.names.get_name(mn_index, None, true, false);
            let pkg = ctx
                .abc
                .pool
                .namespace(m.ns)
                .and_then(|ns| ctx.abc.pool.string(ns.name))
                .unwrap_or("");
            if !pkg.is_empty()
                && ctx
                    .abc
                    .instances
                    .iter()
                    .any(|inst| qname_parts(ctx, inst.name) == (pkg.to_string(), sname.clone()))
            {
                return (true, Some(ctx.multiname_to_type(mn_index)));
            }
        }
    }
    // FFDec starts lexical resolution at UNKNOWN rather than *. Its class
    // index does not resolve these bare reads in file-private static methods,
    // so explicit convert_i is shown instead of assuming a typed assignment
    // makes it redundant. Scope the distinction to a proven exact trait.
    if ctx.is_static
        && ctx.class_index >= 0
        && ctx.abc.pool.multiname(mn_index).is_some_and(|multiname| {
            multiname.kind == mn_kind::QNAME
                && ctx.abc.pool.namespace(multiname.ns).is_some_and(|ns| {
                    ns.kind == ns_kind::PACKAGE
                        && ctx.abc.pool.string(ns.name).unwrap_or("").is_empty()
                })
        })
    {
        let class_index = ctx.class_index as usize;
        let file_private = ctx
            .abc
            .instances
            .get(class_index)
            .and_then(|inst| ctx.abc.pool.multiname(inst.name))
            .and_then(|name| ctx.abc.pool.namespace(name.ns))
            .is_some_and(|ns| ns.kind == ns_kind::PRIVATE);
        if file_private
            && ctx.abc.classes.get(class_index).is_some_and(|class| {
                class.traits.iter().any(|trait_| {
                    trait_.name == mn_index
                        && trait_.kind & 7 == trait_kind::CONST
                        && matches!(
                            &trait_.data,
                            TraitData::Slot { type_index, .. }
                                if *type_index != 0
                                    && behav::type_equals(
                                        &ctx.multiname_to_type(*type_index),
                                        &behav::type_int(),
                                    )
                        )
                })
            })
        {
            return (false, Some(behav::type_unknown()));
        }
    }
    // A receiver-less property lookup can still address a trait inherited by
    // the current class, such as a getter resolved by getlex.
    if !ctx.is_static && ctx.class_index >= 0 {
        let mut instance = ctx.abc.instances.get(ctx.class_index as usize);
        for _ in 0..64 {
            let Some(current) = instance else { break };
            if let Some(member) = current.traits.iter().find(|member| {
                member.kind & 0x07 != trait_kind::SETTER
                    && super::equal::multiname_eq(member.name as i32, mn_index as i32)
            }) {
                if let TraitData::Slot { type_index, .. } = member.data {
                    if type_index != 0 {
                        return (false, Some(ctx.multiname_to_type(type_index)));
                    }
                }
                if let (trait_kind::GETTER, TraitData::Method { method_info, .. }) =
                    (member.kind & 0x07, &member.data)
                {
                    if let Some(method) = ctx.abc.methods.get(*method_info as usize) {
                        if method.return_type != 0 {
                            return (false, Some(ctx.multiname_to_type(method.return_type)));
                        }
                    }
                }
                break;
            }
            instance = ctx
                .abc
                .instances
                .iter()
                .find(|parent| parent.name == current.super_index);
        }
    }
    (false, None)
}

/// An activation trait found in an enclosing method is a captured local.
/// Its QName may carry the package namespace used by the ABC, but FFDec
/// renders the source identifier without that package prefix.
fn captured_slot_name(ctx: &Ctx, mn_index: u32) -> Option<String> {
    let simple_name = ctx.names.get_name(mn_index, None, true, false);
    for &body_index in ctx.call_stack.iter().rev() {
        let Some(body) = ctx.abc.bodies.get(body_index) else {
            continue;
        };
        for trait_ in &body.traits {
            if !matches!(trait_.data, TraitData::Slot { .. }) {
                continue;
            }
            let local_name = ctx.names.get_name(trait_.name, None, true, false);
            if local_name == simple_name {
                return Some(local_name);
            }
        }
    }
    None
}

fn qname_parts(ctx: &Ctx, mn_index: u32) -> (String, String) {
    let Some(m) = ctx.abc.pool.multiname(mn_index) else {
        return (String::new(), String::new());
    };
    let name = ctx.names.get_name(mn_index, None, true, false);
    let pkg =
        m.ns.non_zero_min()
            .and_then(|_| ctx.abc.pool.namespace(m.ns))
            .filter(|ns| ns.kind == ns_kind::PACKAGE)
            .and_then(|ns| ctx.abc.pool.string(ns.name))
            .unwrap_or("")
            .to_string();
    (pkg, name)
}

trait NonZeroU32 {
    fn non_zero_min(self) -> Option<u32>;
}
impl NonZeroU32 for u32 {
    fn non_zero_min(self) -> Option<u32> {
        if self == 0 {
            None
        } else {
            Some(self)
        }
    }
}

// A public namespace-set lookup may be a dynamic field access even
// though the declared receiver is sealed. Keep the key, not a fake slot.
fn dynamic_public_access(ctx: &Ctx, obj: &It, prop: &It, index: u32, ty: Option<&It>) {
    if !ty.is_some_and(|t| behav::type_equals(t, &behav::type_unknown())) {
        return;
    }
    let pool = &ctx.abc.pool;
    let Some(mn) = pool.multiname(index) else { return };
    if mn.kind != mn_kind::MULTINAME { return; }
    let Some(set) = pool.ns_set(mn.ns_set) else { return };
    let Some(key) = pool.string(mn.name) else { return };
    if !set.ns.iter().any(|&i| pool.namespace(i).is_some_and(|n|
        n.kind == ns_kind::PACKAGE && pool.string(n.name).unwrap_or_default().is_empty()))
    {
        return;
    }
    if matches!(obj.borrow().k, K::This { .. }) {
        let Some(mut inst) = ctx.abc.instances.get(ctx.class_index as usize) else { return };
        if inst.flags & 1 == 0 { return; }
        let mut depth = 0;
        loop {
            if depth >= 64 || inst.traits.iter().any(|t| pool.multiname(t.name)
                .is_some_and(|m| pool.string(m.name) == Some(key))) { return; }
            let Some(parent) = ctx.abc.instances.iter().find(|i| i.name == inst.super_index) else {
                if ctx.names.get_name_with_ns(inst.super_index, false).to_raw() != "flash.display.MovieClip" {
                    return;
                }
                break;
            };
            inst = parent;
            depth += 1;
        }
    } else if !behav::type_equals(&behav::return_type(obj), &behav::type_named("flash.text.TextField")) {
        return;
    }
    bracket_key(prop, key);
}

fn bracket_key(prop: &It, key: &str) {
    if let K::FullMultiname { name, .. } = &mut prop.borrow_mut().k {
        *name = Some(item::mk(K::Str { value: key.to_owned(), number_value: None },
            None, None, prec::PRIMARY, None));
    }
}

/// Resolves receiver class traits and method return types across ABC ancestors.
/// Used for property and call type inference during AVM2 instruction translation.
fn receiver_class(ctx: &Ctx<'_>, obj: &It) -> Option<(usize, bool)> {
    let receiver = super::item::through_register(obj);
    let result = match &receiver.borrow().k {
        K::This { .. } if ctx.class_index >= 0 => Some((ctx.class_index as usize, false)),
        K::FindProperty { .. } if ctx.class_index >= 0 => {
            Some((ctx.class_index as usize, ctx.is_static))
        }
        K::Class { class_name, .. } if *class_name >= 0 => {
            let class_name = *class_name as u32;
            ctx.abc
                .instances
                .iter()
                .position(|instance| instance.name == class_name)
                .map(|index| (index, true))
        }
        _ => {
            let ty = behav::return_type(&receiver);
            let is_static = matches!(
                receiver.borrow().k,
                K::GetLex {
                    is_static: true,
                    ..
                }
            );
            let type_name = match &ty.borrow().k {
                K::Type { full_type_name, .. } => full_type_name.to_raw(),
                _ => return None,
            };
            ctx.abc
                .instances
                .iter()
                .position(|instance| {
                    ctx.names.get_name_with_ns(instance.name, false).to_raw() == type_name
                })
                .map(|index| (index, is_static))
        }
    };
    result
}

fn is_current_labels_receiver(obj: &It) -> bool {
    let receiver = super::item::through_register(obj);
    let property = match &receiver.borrow().k {
        K::GetProperty { prop, .. } | K::FindProperty { prop } => prop.clone(),
        K::GetLex { raw, .. } => {
            return raw
                .rsplit(['.', ':'])
                .next()
                .is_some_and(|name| name == "currentLabels");
        }
        _ => return false,
    };
    let is_current_labels = {
        let property = property.borrow();
        matches!(
            &property.k,
            K::FullMultiname {
                resolved: Some(name),
                ..
            } if name == "currentLabels"
        )
    };
    is_current_labels
}

fn resolve_property_type(ctx: &mut Ctx, obj: &It, mn_index: u32) -> (bool, Option<It>, Option<It>) {
    let name = ctx.names.get_name(mn_index, None, true, true);
    let short_name = name.rsplit(['.', ':']).next().unwrap_or(&name);
    let mut external_class_name = None;
    let mut external_static = false;
    if ctx.abc.pool.multiname(mn_index).is_some_and(|multiname| {
        matches!(
            multiname.kind,
            mn_kind::RTQNAMEL | mn_kind::RTQNAMELA | mn_kind::MULTINAMEL | mn_kind::MULTINAMELA
        )
    }) {
        if let Some(element_type) = vector_element_type(obj) {
            return (false, Some(element_type), Some(unbounded_item()));
        }
    }
    // Object's built-in query methods are not ABC traits, but FFDec resolves
    // them through the player traits. Preserve their declared result type.
    if matches!(name.as_str(), "hasOwnProperty" | "propertyIsEnumerable")
        && matches!(
            behav::return_type(&item::through_register(obj)).borrow().k,
            K::Type { ref full_type_name, .. } if full_type_name.last() != "--UNKNOWN--"
        )
    {
        let ty = behav::type_boolean();
        return (false, Some(ty.clone()), Some(ty));
    }
    // Preserve numeric result types through coerce_s across DoABC
    // boundaries without guessing the type of dynamic receivers.
    if !ctx.player_traits.movie_returns.is_empty() {
        if let K::ConstructProp { object, prop, .. } = &obj.borrow().k {
            if let (K::FindProperty { .. }, K::Type { full_type_name, .. }) =
                (&object.borrow().k, &prop.borrow().k)
            {
                if let Some(ty) = ctx.player_traits.movie_returns.get(&full_type_name.to_raw())
                    .and_then(|methods| methods.get(&name))
                {
                    return (false, Some(behav::type_function()), Some(behav::type_named(ty)));
                }
            }
        }
    }
    // MovieClip.currentLabels comes from playerglobal, which is absent from
    // many SWFs' embedded ABCs. Its Array.some/every calls still have a
    // Boolean result even when the receiver trait itself cannot be indexed.
    if matches!(short_name, "some" | "every") && is_current_labels_receiver(obj) {
        let ty = behav::type_boolean();
        return (false, Some(behav::type_function()), Some(ty));
    }
    // Global conversion and numeric helpers are playerglobal traits, but
    // their signatures are not present in the SWF's ABC.
    if matches!(obj.borrow().k, K::FindProperty { .. }) {
        if let Some(return_type) = global_builtin_call_type(&name) {
            return (false, Some(behav::type_function()), Some(return_type));
        }
    }

    // Default-package classes cannot be recognized by `resolve_lex_type`'s
    // QName lookup. Use the SWF-wide const index only when no local receiver
    // class is available; local classes keep FFDec's namespace qualification
    // and normal trait-resolution behavior.
    if receiver_class(ctx, obj).is_none() && is_external_static_const_property(ctx, obj, mn_index) {
        return (true, None, None);
    }

    if let Some((mut class_index, is_static)) = receiver_class(ctx, obj) {
        external_static = is_static;
        let mut hops = 0;
        while hops < 64 {
            hops += 1;
            let traits = if is_static {
                ctx.abc
                    .classes
                    .get(class_index)
                    .map(|class| class.traits.as_slice())
            } else {
                ctx.abc
                    .instances
                    .get(class_index)
                    .map(|class| class.traits.as_slice())
            };
            if let Some(traits) = traits {
                for trait_ in traits {
                    if ctx.names.get_name(trait_.name, None, true, true) != name {
                        continue;
                    }
                    let resolved = match &trait_.data {
                        TraitData::Slot { type_index, .. } if *type_index != 0 => {
                            let ty = ctx.multiname_to_type(*type_index);
                            Some((ty, unbounded_item()))
                        }
                        TraitData::Method { method_info, .. } => {
                            if trait_.kind & 0x07 == trait_kind::SETTER {
                                None
                            } else {
                                ctx.abc.methods.get(*method_info as usize).map(|method| {
                                    let return_type = if method.return_type == 0 {
                                        unbounded_item()
                                    } else {
                                        ctx.multiname_to_type(method.return_type)
                                    };
                                    if trait_.kind & 0x07 == trait_kind::GETTER {
                                        (return_type.clone(), return_type)
                                    } else {
                                        (behav::type_function(), return_type)
                                    }
                                })
                            }
                        }
                        TraitData::Function { method_info, .. } => {
                            ctx.abc.methods.get(*method_info as usize).map(|method| {
                                let call_type = if method.return_type == 0 {
                                    unbounded_item()
                                } else {
                                    ctx.multiname_to_type(method.return_type)
                                };
                                (behav::type_function(), call_type)
                            })
                        }
                        _ => None,
                    };
                    if let Some((ty, call_type)) = resolved {
                        return (is_static, Some(ty), Some(call_type));
                    }
                }
            }

            let Some(super_index) = ctx
                .abc
                .instances
                .get(class_index)
                .map(|class| class.super_index)
                .filter(|index| *index != 0)
            else {
                break;
            };
            let Some(parent_index) = ctx
                .abc
                .instances
                .iter()
                .position(|instance| instance.name == super_index)
            else {
                let (package, name) = ctx
                    .abc
                    .pool
                    .multiname(super_index)
                    .map(|multiname| {
                        let name = ctx
                            .abc
                            .pool
                            .string(multiname.name)
                            .unwrap_or("")
                            .to_string();
                        let package = ctx
                            .abc
                            .pool
                            .namespace(multiname.ns)
                            .and_then(|namespace| ctx.abc.pool.string(namespace.name))
                            .unwrap_or("")
                            .to_string();
                        (package, name)
                    })
                    .unwrap_or_default();
                external_class_name = Some(if package.is_empty() {
                    name
                } else {
                    format!("{package}.{name}")
                });
                break;
            };
            class_index = parent_index;
        }
    }

    if external_class_name.is_none() {
        let receiver = super::item::through_register(obj);
        let receiver_type = behav::return_type(&receiver);
        let receiver_type_name = match &receiver_type.borrow().k {
            K::Type { full_type_name, .. } => Some(full_type_name.to_raw()),
            _ => None,
        };
        if let Some(class_name) = receiver_type_name {
            external_class_name = Some(class_name);
        } else if let K::GetLex { property_name, .. } = &receiver.borrow().k {
            // External class references such as `Math` do not resolve through
            // this SWF's ABC traits; retain the class name for playerglobal
            // member lookup below.
            let class_name = ctx
                .names
                .get_name_with_ns(*property_name as u32, true)
                .to_raw();
            if matches!(
                class_name.rsplit('.').next().unwrap_or(&class_name),
                "Math" | "String" | "Array" | "Point" | "Rectangle"
            ) {
                external_class_name = Some(class_name);
            }
        }
    }
    if let Some(class_name) = external_class_name {
        if let Some((value_type, call_type)) =
            ctx.player_traits
                .member_types(&class_name, &name, external_static)
        {
            return (
                external_static,
                Some(player_trait_type(&value_type)),
                Some(player_trait_type(&call_type)),
            );
        }
        if let Some((value_type, call_type)) = ffdec_builtin_player_member_types(&class_name, &name)
        {
            return (
                external_static,
                Some(player_trait_type(value_type)),
                Some(player_trait_type(call_type)),
            );
        }
    }

    let is_find = matches!(&obj.borrow().k, K::FindProperty { .. });
    if is_find {
        for &bix in ctx.call_stack.iter().rev() {
            if let Some(body) = ctx.abc.bodies.get(bix) {
                for t in &body.traits {
                    if let TraitData::Slot { type_index, .. } = &t.data {
                        let tn = ctx.names.get_name(t.name, None, true, true);
                        if tn == name {
                            let ty = if *type_index == 0 {
                                unbounded_item()
                            } else {
                                ctx.multiname_to_type(*type_index)
                            };
                            return (false, Some(ty.clone()), Some(ty));
                        }
                    }
                }
            }
        }
    }
    // `GetPropertyIns.resolvePropertyType` starts with TypeItem.UNKNOWN and
    // leaves it unknown when the receiver is dynamic or the member is absent.
    let unknown = behav::type_unknown();
    (false, Some(unknown.clone()), Some(unknown))
}

fn player_trait_type(name: &str) -> It {
    if name == "*" {
        unbounded_item()
    } else {
        behav::type_named(name)
    }
}

fn global_builtin_call_type(name: &str) -> Option<It> {
    match name.rsplit('.').next().unwrap_or(name) {
        "Boolean" | "isNaN" | "isFinite" => Some(behav::type_boolean()),
        "Number" | "parseInt" | "parseFloat" => Some(behav::type_number()),
        "int" => Some(behav::type_int()),
        "uint" => Some(behav::type_uint()),
        "String" => Some(behav::type_string()),
        _ => None,
    }
}

/// The Flash playerglobal ABC supplies these member signatures to FFDec's
/// `AbcIndex.findPropertyTypeOrCallType`. The SWF-local trait index cannot see
/// playerglobal, so mirror the small set used by this corpus.
fn ffdec_builtin_player_member_types(
    class_name: &str,
    member_name: &str,
) -> Option<(&'static str, &'static str)> {
    let class_name = class_name.rsplit('.').next().unwrap_or(class_name);
    match (class_name, member_name) {
        (
            "Math",
            "abs" | "acos" | "asin" | "atan" | "atan2" | "ceil" | "cos" | "exp" | "floor" | "log"
            | "max" | "min" | "pow" | "random" | "round" | "sin" | "sqrt" | "tan",
        ) => Some(("Function", "Number")),
        ("Math", "E" | "LN10" | "LN2" | "LOG10E" | "LOG2E" | "PI" | "SQRT1_2" | "SQRT2") => {
            Some(("Number", "Number"))
        }
        ("String", "length") => Some(("int", "int")),
        ("Array", "length") => Some(("uint", "uint")),
        ("Array", "every" | "some") => Some(("Function", "Boolean")),
        ("MovieClip", "currentLabels") => Some(("Array", "Array")),
        ("Point", "x" | "y" | "length") => Some(("Number", "Number")),
        ("Rectangle", "x" | "y" | "width" | "height" | "top" | "right" | "bottom" | "left") => {
            Some(("Number", "Number"))
        }
        _ => None,
    }
}

fn is_external_static_const_property(ctx: &Ctx<'_>, object: &It, mn_index: u32) -> bool {
    let owner = super::item::through_register(object);
    let owner_name = match &owner.borrow().k {
        K::GetLex { property_name, .. } if *property_name > 0 => ctx
            .names
            .get_name_with_ns(*property_name as u32, true)
            .to_raw(),
        _ => return false,
    };
    let owner_short = owner_name
        .rsplit(['.', ':'])
        .next()
        .unwrap_or(&owner_name)
        .to_string();
    let property_name = ctx.names.get_name_with_ns(mn_index, true).to_raw();
    let property_short = property_name
        .rsplit(['.', ':'])
        .next()
        .unwrap_or(&property_name)
        .to_string();
    let owner_normalized = owner_name.replace(':', ".");
    ctx.external_static_const_traits
        .contains(&(owner_name, property_short.clone()))
        || ctx
            .external_static_const_traits
            .contains(&(owner_normalized, property_short.clone()))
        || ctx
            .external_static_const_traits
            .contains(&(owner_short, property_short))
}

fn vector_element_type(obj: &It) -> Option<It> {
    let receiver_type = behav::return_type(obj);
    let raw_type = match &receiver_type.borrow().k {
        K::Type { full_type_name, .. } => full_type_name.to_raw(),
        _ => return None,
    };
    let (base, params) = raw_type.split_once(".<")?;
    if base.rsplit('.').next() != Some("Vector") {
        return None;
    }
    let element = params.strip_suffix('>')?;
    if element.is_empty() || element == "*" || element.contains(',') {
        return None;
    }
    Some(behav::type_named(element))
}

// AVM2 coerces parameters and returns at the signature boundary. Strict
// AS3 requires an explicit cast between unrelated concrete primitive types.
// Keep null/undefined and dynamic expressions intact, especially coerce_s.
fn signature_coercion(value: &It, target: &str) -> It {
    // A conditional can have mixed primitive and nullable branches. Coerce
    // only the selected value, preserving null and dynamic arms unchanged.
    if matches!(target, "String" | "Number" | "int" | "uint") {
        let node = value.borrow();
        if let K::Ternary { expression, on_true, on_false } = &node.k {
            let yes = signature_coercion(on_true,target);
            let no = signature_coercion(on_false,target);
            if Rc::ptr_eq(on_true,&yes) && Rc::ptr_eq(on_false,&no) {return value.clone();}
            return item::mk(K::Ternary {expression:expression.clone(), on_true:yes, on_false:no},
                node.src,node.ls,node.precedence,node.value.clone());
        }
    }
    let ty = behav::return_type(value);
    let source = match &ty.borrow().k {
        K::Type { full_type_name, .. } => full_type_name.to_raw(),
        _ => return value.clone(),
    };
    let required = match target {
        "String" => behav::needs_string_conversion(value, &source),
        "Boolean" => source == "Array",
        "Number" | "int" | "uint" => source == "String",
        _ => false,
    };
    if !required { return value.clone(); }
    let node = value.borrow();
    item::mk(K::Convert { ty: behav::type_named(target) }, node.src, node.ls,
        prec::PRIMARY, Some(value.clone()))
}

// Only a single empty public namespace can be represented by obj["key"]
// without changing the lookup order or exposing a private member.
fn public_key<'a>(ctx: &'a Ctx, index: u32) -> Option<&'a str> {
    let pool = &ctx.abc.pool;
    let mn = pool.multiname(index)?;
    let ns = match mn.kind {
        mn_kind::QNAME => mn.ns,
        mn_kind::MULTINAME => {
            let [ns] = pool.ns_set(mn.ns_set)?.ns.as_slice() else { return None };
            *ns
        }
        _ => return None,
    };
    let ns = pool.namespace(ns)?;
    if ns.kind != ns_kind::PACKAGE || !pool.string(ns.name).unwrap_or_default().is_empty() {
        return None;
    }
    pool.string(mn.name)
}

fn this_slot_type(ctx: &Ctx, obj: &It) -> Option<u32> {
    let borrowed = obj.borrow();
    let K::GetProperty { object: Some(owner), prop, .. } = &borrowed.k else { return None };
    if !matches!(owner.borrow().k, K::This { .. }) { return None; }
    let K::FullMultiname { mn, .. } = prop.borrow().k else { return None };
    let t = ctx.abc.instances.get(ctx.class_index as usize)?.traits.iter().find(|t| t.name == mn as u32)?;
    let TraitData::Slot { type_index, .. } = t.data else { return None };
    Some(type_index)
}

// Player 11 APIs are absent from the 10.3 compiler library. Retain the
// actual runtime lookup, including errors on a player without that API.
fn player_lookup(ctx: &Ctx, obj: &It, prop: &It, index: u32, call: bool) {
    let Some(key) = public_key(ctx, index) else { return };
    match (call, key) {
        (false, "RIGHT_CLICK" | "RIGHT_MOUSE_UP" | "RIGHT_MOUSE_DOWN") => {
            let K::GetLex { property_name, .. } = obj.borrow().k else { return };
            if crate::classgen::type_name(ctx.abc, property_name as u32) != "flash.events.MouseEvent" {
                return;
            }
        }
        (true, "removeChildren") => {
            let Some(mut ty) = this_slot_type(ctx, obj) else { return };
            for _ in 0..64 {
                if matches!(crate::classgen::type_name(ctx.abc, ty).as_str(),
                    "flash.display.Sprite" | "flash.display.MovieClip" | "flash.display.DisplayObjectContainer") {
                    return bracket_key(prop, key);
                }
                let Some(inst) = ctx.abc.instances.iter().find(|i| i.name == ty) else { return };
                if inst.traits.iter().any(|t| public_key(ctx, t.name) == Some(key)) { return; }
                ty = inst.super_index;
            }
            return;
        }
        _ => return,
    }
    bracket_key(prop, key);
}

// Resolve a missing public static receiver in the current application
// domain. A partial package in the same ABC distinguishes host extensions
// from arbitrary package names. Never erase a slot or parameter type.
fn host_receiver(ctx: &Ctx, receiver: &It, method: u32) -> Option<It> {
    public_key(ctx, method)?;
    let K::GetLex { property_name, .. } = receiver.borrow().k else { return None };
    let pool = &ctx.abc.pool;
    let mn = pool.multiname(property_name as u32)?;
    let ns = pool.namespace(mn.ns)?;
    if mn.kind != mn_kind::QNAME || ns.kind != ns_kind::PACKAGE { return None; }
    let pkg = pool.string(ns.name)?;
    let name = pool.string(mn.name)?;
    if pkg.is_empty() || !name.starts_with(char::is_uppercase)
        || matches!(pkg.split('.').next()?, "flash" | "flashx" | "mx" | "spark" | "fl" | "air")
        || ctx.player_traits.known_class(&format!("{pkg}.{name}"))
    {
        return None;
    }
    let mut sibling = false;
    for instance in &ctx.abc.instances {
        let Some(other) = pool.multiname(instance.name) else { continue };
        if pool.namespace(other.ns).and_then(|n| pool.string(n.name)) != Some(pkg) { continue; }
        if pool.string(other.name) == Some(name) { return None; }
        sibling = true;
    }
    if !sibling { return None; }
    let function = item::mk(K::GetLex {
        property_name: -1, raw: "flash.utils.getDefinitionByName".into(),
        ty: Some(behav::type_function()), call_ty: None, is_static: false,
    }, None, None, prec::PRIMARY, None);
    let key = item::mk(K::Str { value: format!("{pkg}::{name}"), number_value: None },
        None, None, prec::PRIMARY, None);
    Some(item::mk(K::Call { receiver: None, function, args: vec![key] },
        None, None, prec::PRIMARY, None))
}

fn needs_bound_call(ctx: &Ctx, obj: &It, mn: u32, args: &[It]) -> bool {
    if ctx.is_static || !matches!(obj.borrow().k, K::This { .. } | K::GetProperty { .. }) { return false; }
    let field_owner = || {
        let ty = this_slot_type(ctx, obj)?;
        ctx.abc.instances.iter().position(|i| i.name == ty).map(|i| (i, false))
    };
    if let (Some(ty), Some(key)) = (this_slot_type(ctx, obj), public_key(ctx, mn)) {
        if let Some(allowed) = ctx.player_traits.movie_arity.get(&crate::classgen::type_name(ctx.abc, ty))
            .and_then(|methods| methods.get(key))
        {
            return !allowed.contains(&args.len());
        }
    }
    let Some((index, false)) = field_owner().or_else(|| receiver_class(ctx, obj)) else { return false };
    let Some(inst) = ctx.abc.instances.get(index) else { return false };
    let Some(t) = inst.traits.iter().find(|t| t.name == mn && t.kind & 7 == trait_kind::METHOD)
        else { return false };
    let TraitData::Method { method_info, .. } = t.data else { return false };
    let Some(method) = ctx.abc.methods.get(method_info as usize) else { return false };
    // NEED_REST and NEED_ARGUMENTS both allow additional actual arguments.
    args.len() < method.params.len().saturating_sub(method.options.len())
        || (args.len() > method.params.len() && method.flags & 0x05 == 0)
        || args.iter().zip(&method.params).any(|(arg, &ty)| {
            if crate::classgen::type_name(ctx.abc, ty) != "String" { return false; }
            // A reference may be null. String(x) would change null into "null".
            let source = behav::return_type(arg);
            let source = source.borrow();
            matches!(&source.k, K::Type { full_type_name, .. }
                if full_type_name.to_raw().starts_with("flash.")
                    && ctx.player_traits.constructor_params(&full_type_name.to_raw()).is_some())
        })
}

fn coerce_call_arguments(ctx: &Ctx, obj: &It, mn: u32, args: &mut [It]) {
    if args.is_empty() { return; }
    if let (K::GetLex { property_name, .. }, Some(key)) = (&obj.borrow().k, public_key(ctx, mn)) {
        let owner = *property_name as u32;
        if ctx.abc.pool.multiname(owner).is_some_and(|m| m.kind == mn_kind::QNAME
            && ctx.abc.pool.namespace(m.ns).is_some_and(|n| n.kind == ns_kind::PACKAGE))
        {
            if let Some(positions) = ctx.player_traits.static_string_params
                .get(&crate::classgen::type_name(ctx.abc, owner)).and_then(|methods| methods.get(key))
            {
                for &index in positions {
                    if let Some(arg) = args.get_mut(index) {
                        *arg = signature_coercion(arg, "String");
                    }
                }
                return;
            }
        }
    }
    let resolved = receiver_class(ctx, obj).or_else(|| {
        let receiver = obj.borrow();
        let K::GetLex { property_name, .. } = receiver.k else { return None };
        ctx.abc.instances.iter().position(|inst| inst.name == property_name as u32)
            .map(|ix| (ix, true))
    });
    let Some((ix, is_static)) = resolved else { return };
    let traits = if is_static {
        ctx.abc.classes.get(ix).map(|c| &c.traits)
    } else {
        ctx.abc.instances.get(ix).map(|c| &c.traits)
    };
    let Some(t) = traits.and_then(|ts| ts.iter().find(|t| t.name == mn)) else { return };
    if t.kind & 7 != trait_kind::METHOD { return; }
    let TraitData::Method { method_info, .. } = t.data else { return };
    let Some(method) = ctx.abc.methods.get(method_info as usize) else { return };
    for (arg, &index) in args.iter_mut().zip(&method.params) {
        *arg = signature_coercion(arg, &crate::classgen::type_name(ctx.abc, index));
    }
}

/// A coerce that only satisfies the enclosing method's declared return type
/// is implicit in ActionScript source. FFDec omits it for primitive and class
/// return types alike. Explicit `convert_*` instructions remain separate item
/// kinds and are deliberately not removed here.
fn strip_declared_return_coerce(value: &It, declared_return: &It) -> It {
    let ternary = {
        let item = value.borrow();
        match &item.k {
            K::Ternary {
                expression,
                on_true,
                on_false,
            } => Some((
                expression.clone(),
                on_true.clone(),
                on_false.clone(),
                item.src,
                item.ls,
                item.precedence,
                item.value.clone(),
            )),
            _ => None,
        }
    };
    if let Some((expression, on_true, on_false, src, ls, precedence, value_meta)) = ternary {
        let on_true = strip_declared_return_coerce(&on_true, declared_return);
        let on_false = strip_declared_return_coerce(&on_false, declared_return);
        let unchanged = {
            let item = value.borrow();
            match &item.k {
                K::Ternary {
                    on_true: old_true,
                    on_false: old_false,
                    ..
                } => Rc::ptr_eq(old_true, &on_true) && Rc::ptr_eq(old_false, &on_false),
                _ => false,
            }
        };
        if unchanged {
            return value.clone();
        }
        return item::mk(
            K::Ternary {
                expression,
                on_true,
                on_false,
            },
            src,
            ls,
            precedence,
            value_meta,
        );
    }

    let (coerce_type, inner) = {
        let item = value.borrow();
        let K::Coerce { ty } = &item.k else {
            return value.clone();
        };
        let Some(inner) = item.value.clone() else {
            return value.clone();
        };
        (ty.clone(), inner)
    };
    if !behav::type_equals(&coerce_type, declared_return) {
        return value.clone();
    }

    inner
}

/// `InstructionDefinition.searchSlotName`.
fn search_slot_name(
    ctx: &mut Ctx,
    slot_index: i32,
    obj: &It,
    multi_name_index: i32,
) -> (Option<u32>, Option<It>) {
    let mut obj = obj.clone();
    let comma_tail = {
        let b = obj.borrow();
        match &b.k {
            K::CommaExpression { commands } => commands.last().cloned(),
            _ => None,
        }
    };
    if let Some(last) = comma_tail {
        obj = last;
    }
    if let K::Exception { exception, .. } = &obj.borrow().k {
        if let Some(e) = ctx.body.exceptions.get(*exception as usize) {
            if multi_name_index == -1 || e.name_index as i32 == multi_name_index {
                return (Some(e.name_index), None);
            }
        }
    }
    // trait sources of the object (NewActivation / This / Class / Global)
    let traits: Option<Vec<swfdec_abc::model::Trait>> =
        if matches!(&obj.borrow().k, K::NewActivation { .. }) {
            Some(ctx.body.traits.clone())
        } else if matches!(&obj.borrow().k, K::This { .. }) && ctx.class_index > -1 {
            ctx.abc
                .instances
                .get(ctx.class_index as usize)
                .map(|i| i.traits.clone())
        } else if matches!(&obj.borrow().k, K::Class { .. }) && ctx.class_index > -1 {
            ctx.abc
                .classes
                .get(ctx.class_index as usize)
                .map(|c| c.traits.clone())
        } else if matches!(&obj.borrow().k, K::Global) {
            ctx.abc
                .scripts
                .get(ctx.script_index as usize)
                .map(|s| s.traits.clone())
        } else {
            None
        };
    if let Some(traits) = traits {
        for t in &traits {
            let slot = match &t.data {
                TraitData::Slot { slot_id, .. } => *slot_id as i32,
                TraitData::Class { slot_id, .. } => *slot_id as i32,
                TraitData::Function { slot_id, .. } => *slot_id as i32,
                _ => continue,
            };
            if multi_name_index == -1 || t.name as i32 == multi_name_index {
                if slot == slot_index {
                    return (Some(t.name), Some(obj));
                }
            }
        }
    }
    (None, None)
}

/// `InstructionDefinition.getNumberType`.
fn get_number_type(item: &It) -> It {
    match &item.borrow().k {
        K::Convert { ty } => ty.clone(),
        K::Coerce { ty, .. } => ty.clone(),
        _ => behav::type_number(),
    }
}

/// Per-class `getTargetType` of the coerce/convert families.
fn target_type_for(mnemonic: &str, ctx: &Ctx, mn_index: u32) -> It {
    match mnemonic {
        "coerce_b" | "convert_b" => behav::type_boolean(),
        "coerce_i" | "convert_i" => behav::type_int(),
        "coerce_u" | "convert_u" => behav::type_uint(),
        "coerce_d" | "convert_d" => behav::type_number(),
        "convert_f" => behav::type_named("float"),
        "coerce_s" | "convert_s" => behav::type_string(),
        "coerce" => ctx.multiname_to_type(mn_index),
        // coerce_a / convert_o: the Any type
        _ => unbounded_item(),
    }
}

/// `SetSlotIns.handleSetSlot`.
fn handle_set_slot(
    ctx: &mut Ctx,
    stack: &mut Stack,
    output: &Output,
    src: usize,
    slot_index: i32,
    obj: It,
    value: It,
) {
    let through = super::item::through_register(&obj);
    let (slot_name, real) = search_slot_name(ctx, slot_index, &through, -1);
    let obj = real.unwrap_or(obj);
    if let Some((object, is_increment)) = same_slot_increment(&value, &obj, slot_index) {
        stack.add_to_output(item::mk(
            if is_increment {
                K::PostIncrement {
                    object,
                    ty: Some(behav::type_int()),
                }
            } else {
                K::PostDecrement {
                    object,
                    ty: Some(behav::type_int()),
                }
            },
            Some(src),
            Some(src),
            prec::POSTFIX,
            None,
        ));
        return;
    }
    let result = item::mk(
        K::SetSlot {
            slot_name: slot_name.map(|m| m as i32),
            scope: Some(obj.clone()),
            declaration: None,
            slot_object: Some(obj),
            slot_index,
            compound_value: None,
            compound_operator: None,
            ty: None,
        },
        Some(src),
        Some(src),
        prec::ASSIGNMENT,
        Some(value),
    );
    stack.add_to_output(result);
}

fn same_slot_increment(value: &It, object: &It, slot_index: i32) -> Option<(It, bool)> {
    let value = super::item::through_duplicate(value);
    let (increment, operand) = {
        let borrowed = value.borrow();
        match &borrowed.k {
            K::Increment => (true, borrowed.value.clone()?),
            K::Decrement => (false, borrowed.value.clone()?),
            _ => return None,
        }
    };
    let operand = super::item::through_duplicate(&operand);
    let read_object = {
        let borrowed = operand.borrow();
        let K::GetSlot {
            slot_index: read_slot,
            slot_object: Some(read_object),
            ..
        } = &borrowed.k
        else {
            return None;
        };
        if *read_slot != slot_index {
            return None;
        }
        read_object.clone()
    };
    let read_object = super::item::through_register(&read_object);
    let write_object = super::item::through_register(object);
    Rc::ptr_eq(&read_object, &write_object).then_some((operand, increment))
}

fn single_use_local_source(ctx: &Ctx, output: &Output, value: &It) -> Option<(It, It)> {
    let local = item::not_coerced_no_dup(value);
    let reg = match local.borrow().k {
        K::LocalReg { reg, .. } => reg,
        _ => return None,
    };
    let assignment = output.borrow().iter().rev().find_map(|item| {
        matches!(item.borrow().k, K::SetLocal { reg: assigned, .. } if assigned == reg)
            .then(|| item.clone())
    })?;
    let src = assignment.borrow().src?;
    if ctx.set_local_usages.get(&src).copied() != Some(1) {
        return None;
    }
    let expression = ctx.local_regs.get(&reg)?.clone();
    (!Rc::ptr_eq(&expression, &assignment)).then_some((expression, assignment))
}

fn discard_single_use_local(output: &Output, local: Option<&(It, It)>) {
    let Some((_, assignment)) = local else {
        return;
    };
    output
        .borrow_mut()
        .retain(|item| !Rc::ptr_eq(item, assignment));
}

/// Recover a property increment held in a single-use local before its write:
/// `tmp = receiver.value + 1; receiver.value = tmp` becomes `++receiver.value`.
/// Equality for a read-modify-write must not accept different item kinds.
fn same_assignment_operand(left: &It, right: &It) -> bool {
    Rc::ptr_eq(left, right)
        || (std::mem::discriminant(&left.borrow().k) == std::mem::discriminant(&right.borrow().k)
            && super::equal::value_equals(right, left)
            && super::equal::value_equals(left, right))
}

fn same_property_increment(
    value: &It,
    object: &It,
    property: &It,
    property_type: Option<&It>,
) -> Option<(It, bool)> {
    let expression = super::item::not_coerced(value);
    let (operator, left, right) = match &expression.borrow().k {
        K::BinaryOp {
            op, left, right, ..
        } if matches!(op, super::item::BinOp::Add | super::item::BinOp::Subtract) => {
            (*op, left.clone(), right.clone())
        }
        _ => return None,
    };

    let is_one = |item: &It| {
        let item = super::item::not_coerced_no_dup(item);
        let result = match &item.borrow().k {
            K::Int(value) => *value == 1,
            K::Double(value) => *value == 1.0,
            _ => false,
        };
        result
    };
    let is_property = |item: &It| {
        let item = super::item::not_coerced_no_dup(item);
        let result = matches!(item.borrow().k, K::GetProperty { .. });
        result
    };
    let (read, decrement) = match operator {
        super::item::BinOp::Add if is_one(&right) && is_property(&left) => (left, false),
        super::item::BinOp::Add if is_one(&left) && is_property(&right) => (right, false),
        super::item::BinOp::Subtract if is_one(&right) && is_property(&left) => (left, true),
        _ => return None,
    };
    let read = super::item::not_coerced_no_dup(&read);
    let (read_object, read_property, read_type) = {
        let borrowed = read.borrow();
        let K::GetProperty {
            object: Some(read_object),
            prop: read_property,
            ty,
            ..
        } = &borrowed.k
        else {
            return None;
        };
        (
            read_object.clone(),
            read_property.clone(),
            ty.clone().unwrap_or_else(|| behav::return_type(&read)),
        )
    };
    let write_type = property_type.unwrap_or(&read_type);
    if !compare_same(&read_property, property)
        || ![behav::type_number(), behav::type_int(), behav::type_uint()]
            .iter()
            .any(|ty| behav::type_equals(write_type, ty))
    {
        return None;
    }
    let read_receiver = super::item::through_register(&super::item::through_duplicate(
        &super::item::not_coerced_no_dup(&read_object),
    ));
    let write_receiver = super::item::through_register(&super::item::through_duplicate(
        &super::item::not_coerced_no_dup(object),
    ));
    if behav::has_side_effect(&read_receiver)
        || behav::has_side_effect(&write_receiver)
        || (!Rc::ptr_eq(&read_receiver, &write_receiver)
            && !super::equal::value_equals(&read_receiver, &write_receiver))
    {
        return None;
    }
    set_getprop_object(&read, read_receiver);
    Some((read, decrement))
}

// ---------------------------------------------------------------------------
// handleSetProperty
// ---------------------------------------------------------------------------

/// `InstructionDefinition.handleSetProperty`.
fn handle_set_property(
    ctx: &mut Ctx,
    init: bool,
    stack: &mut Stack,
    output: &Output,
    src: usize,
    mn_index: u32,
) -> Result<(), String> {
    stack.allow_swap(output);
    let value = stack.pop();
    let local_increment = single_use_local_source(ctx, output, &value);
    let increment_value = local_increment
        .as_ref()
        .map_or_else(|| value.clone(), |(expression, _)| expression.clone());
    let multiname = resolve_multiname(ctx, true, stack, output, mn_index, src);
    let mut obj = stack.pop();
    if matches!(value.borrow().k, K::Ternary { .. }) {
        if let Some(local_obj) = local_alias_for_duplicate_source(ctx, &obj, src, stack, output) {
            obj = local_obj;
        }
    }

    let (is_static, ty, call_ty) = resolve_property_type(ctx, &obj, mn_index);

    dynamic_public_access(ctx, &obj, &multiname, mn_index, ty.as_ref());
    if !init {
        if let Some((property, decrement)) =
            same_property_increment(&increment_value, &obj, &multiname, ty.as_ref())
        {
            stack.add_to_output(item::mk(
                K::UnaryOp {
                    op: if decrement {
                        super::item::UnOp::PreDecrement
                    } else {
                        super::item::UnOp::PreIncrement
                    },
                    ty: Some(get_number_type(&increment_value)),
                },
                Some(src),
                ls_of(&value),
                prec::UNARY,
                Some(property),
            ));
            discard_single_use_local(output, local_increment.as_ref());
            return Ok(());
        }
    }

    // Block A: value is increment/decrement
    let incdec = match &increment_value.borrow().k {
        K::Increment => Some((true, value_of(&increment_value))),
        K::Decrement => Some((false, value_of(&increment_value))),
        _ => None,
    };
    if let Some((is_inc, inner)) = incdec {
        let has_convert = matches!(&inner.borrow().k, K::Convert { .. });
        let lex_or_prop = super::item::not_coerced_no_dup(&inner);

        // A-a: inner GetLex with the same multiname and findproperty obj
        let lex_hit = {
            if let K::GetLex { property_name, .. } = &lex_or_prop.borrow().k {
                *property_name as u32 == mn_index
                    && matches!(&obj.borrow().k, K::FindProperty { .. })
            } else {
                false
            }
        };
        if lex_hit {
            let item = if has_convert {
                item::mk(
                    if is_inc {
                        K::PostIncrement {
                            object: lex_or_prop.clone(),
                            ty: None,
                        }
                    } else {
                        K::PostDecrement {
                            object: lex_or_prop.clone(),
                            ty: None,
                        }
                    },
                    Some(src),
                    ls_of(&value),
                    prec::POSTFIX,
                    None,
                )
            } else {
                let op = if is_inc {
                    super::item::UnOp::PreIncrement
                } else {
                    super::item::UnOp::PreDecrement
                };
                item::mk(
                    K::UnaryOp { op, ty: None },
                    Some(src),
                    ls_of(&value),
                    prec::UNARY,
                    Some(lex_or_prop.clone()),
                )
            };
            stack.add_to_output(item);
            discard_single_use_local(output, local_increment.as_ref());
            return Ok(());
        }

        // A-b: inner GetProperty with compareSame multiname
        let prop_hit = {
            if let K::GetProperty { prop, .. } = &lex_or_prop.borrow().k {
                compare_same(prop, &multiname)
            } else {
                false
            }
        };
        if prop_hit {
            // object duplicate pairing with obj through-duplicate
            let obj_dup = {
                let gp = lex_or_prop.borrow();
                let object = gp.value.as_ref().and_then(|v| match &v.borrow().k {
                    K::GetProperty { object, .. } => object.clone(),
                    _ => None,
                });
                object
            };
            if let Some(get_obj) = obj_dup {
                let is_dupish = matches!(
                    &get_obj.borrow().k,
                    K::Duplicate { .. } | K::DuplicateSource { .. }
                );
                if is_dupish {
                    let a = super::item::through_duplicate(&get_obj);
                    let b = super::item::through_duplicate(&obj);
                    if Rc::ptr_eq(&a, &b) {
                        if let K::UnaryOp { op, .. } = &getprop_dummy().borrow().k {
                            let _ = op;
                        }
                        let item = if has_convert {
                            item::mk(
                                if is_inc {
                                    K::PostIncrement {
                                        object: get_obj.clone(),
                                        ty: None,
                                    }
                                } else {
                                    K::PostDecrement {
                                        object: get_obj.clone(),
                                        ty: None,
                                    }
                                },
                                Some(src),
                                ls_of(&value),
                                prec::POSTFIX,
                                None,
                            )
                        } else {
                            let op = if is_inc {
                                super::item::UnOp::PreIncrement
                            } else {
                                super::item::UnOp::PreDecrement
                            };
                            item::mk(
                                K::UnaryOp { op, ty: None },
                                Some(src),
                                ls_of(&value),
                                prec::UNARY,
                                Some(get_obj.clone()),
                            )
                        };
                        // Java sets getProp.object = obj.getThroughDuplicate()
                        set_getprop_object(&lex_or_prop, a);
                        stack.add_to_output(item);
                        discard_single_use_local(output, local_increment.as_ref());
                        return Ok(());
                    }
                }
            }
        }
    }

    // Block B: value is Inc/Dec wrapping Convert wrapping GetProperty with
    // duplicate-paired object and a matching SetTemporary on the output
    {
        let incdec = match &increment_value.borrow().k {
            K::Increment => Some((true, value_of(&increment_value))),
            K::Decrement => Some((false, value_of(&increment_value))),
            _ => None,
        };
        if let Some((is_inc, inner)) = incdec {
            let is_convert = matches!(&inner.borrow().k, K::Convert { .. });
            let getprop = value_of(&inner);
            let get_obj = {
                let gp = getprop.borrow();
                match &gp.k {
                    K::GetProperty {
                        object: Some(o), ..
                    } => Some(o.clone()),
                    _ => None,
                }
            };
            let Some(get_obj) = get_obj else {
                return Ok(());
            };
            let is_dup = matches!(&get_obj.borrow().k, K::Duplicate { .. });
            let obj_is_ds = matches!(&obj.borrow().k, K::DuplicateSource { .. });
            if is_dup && obj_is_ds {
                let a = super::item::through_duplicate(&get_obj);
                let b = super::item::through_duplicate(&obj);
                if Rc::ptr_eq(&a, &b) {
                    let d_temp = match &get_obj.borrow().k {
                        K::Duplicate { temp } => *temp,
                        _ => -1,
                    };
                    let hit = {
                        let outb = output.borrow();
                        outb.last().is_some_and(|last| match &last.borrow().k {
                            K::SetTemporary { temp, .. } => *temp == d_temp,
                            _ => false,
                        })
                    };
                    if hit {
                        output.borrow_mut().pop();
                        let st_value = output
                            .borrow()
                            .last()
                            .and_then(|last| last.borrow().value.clone());
                        let Some(st_value) = st_value else {
                            return Ok(());
                        };
                        let getprop2 = set_getprop_object(&getprop, st_value);
                        let item = item::mk(
                            if is_inc {
                                K::PostIncrement {
                                    object: getprop2.clone(),
                                    ty: Some(behav::type_number()),
                                }
                            } else {
                                K::PostDecrement {
                                    object: getprop2.clone(),
                                    ty: Some(behav::type_number()),
                                }
                            },
                            Some(src),
                            ls_of(&value),
                            prec::POSTFIX,
                            None,
                        );
                        stack.add_to_output(item);
                        discard_single_use_local(output, local_increment.as_ref());
                        return Ok(());
                    }
                }
            }
        }
    }

    // Fold `getproperty; arithmetic; setproperty` when the read and write
    // use the same duplicated receiver and property. This is FFDec's
    // compound-assignment path; keeping the right operand intact preserves
    // its evaluation order and side effects.
    let compound = {
        let expression = super::item::not_coerced(&value);
        let parts = {
            let expression_borrow = expression.borrow();
            match &expression_borrow.k {
                K::BinaryOp {
                    op, left, right, ..
                } if op.is_compoundable()
                    && !behav::has_side_effect(&obj)
                    && !behav::has_side_effect(&multiname) =>
                {
                    let left = super::item::not_coerced(left);
                    let left_borrow = left.borrow();
                    match &left_borrow.k {
                        K::GetProperty {
                            object: Some(get_object),
                            prop,
                            ..
                        } => {
                            // FullMultinameAVM2Item.equals compares runtime operands
                            // as well as the pool index: obj[i] and obj[j] can share it.
                            let same_property = same_assignment_operand(prop, &multiname);
                            let left_object = super::item::through_duplicate(get_object);
                            let right_object = super::item::through_duplicate(&obj);
                            // SetPropertyIns compares the write receiver first.
                            // The FFDec-style equality of This accepts unrelated
                            // variants, so it is not sufficient to identify the
                            // destination of a read-modify-write operation.
                            let same_receiver = same_assignment_operand(&left_object, &right_object);
                            (same_property && same_receiver)
                                .then(|| (right.clone(), op.operator().to_string()))
                        }
                        K::GetLex { property_name, .. }
                            if *property_name > 0
                                && *property_name as u32 == mn_index
                                && matches!(
                                    &super::item::through_duplicate(&obj).borrow().k,
                                    K::FindProperty { .. }
                                ) =>
                        {
                            Some((right.clone(), op.operator().to_string()))
                        }
                        _ => None,
                    }
                }
                _ => None,
            }
        };
        if parts.is_some() {
            obj = super::item::through_duplicate(&obj);
        }
        parts
    };

    // TemporaryItem over FindProperty: pull its SetTemporary from the output
    let temp_tag = match &obj.borrow().k {
        K::Temporary { temp, .. } => Some(*temp),
        _ => None,
    };
    if let Some(temp) = temp_tag {
        let mut found = None;
        {
            let outb = output.borrow();
            for i in (0..outb.len()).rev() {
                if let K::SetTemporary { temp: t2, .. } = &outb[i].borrow().k {
                    if *t2 == temp {
                        found = Some(i);
                        break;
                    }
                }
            }
        }
        if let Some(i) = found {
            output.borrow_mut().remove(i);
            obj = value_of(&obj);
        }
    }

    // Vector append: construct on ApplyType with the same multiname slot
    if init {
        let through = super::item::through_duplicate(&obj);
        let do_append = {
            let tb = through.borrow();
            match &tb.k {
                K::Construct { object, .. } => matches!(&object.borrow().k, K::ApplyType { .. }),
                _ => false,
            }
        };
        if do_append {
            let (subtype, is_dup) = {
                let tb = through.borrow();
                let (subtype, _) = match &tb.k {
                    K::Construct { object, .. } => match &object.borrow().k {
                        K::ApplyType { params, .. } => (params.first().cloned(), false),
                        _ => (None, false),
                    },
                    _ => (None, false),
                };
                (subtype, matches!(&obj.borrow().k, K::Duplicate { .. }))
            };
            if let Some(subtype) = subtype {
                let iv = item::mk(
                    K::InitVector {
                        subtype,
                        args: vec![value.clone()],
                    },
                    Some(src),
                    Some(src),
                    prec::PRIMARY,
                    None,
                );
                if let K::Construct { object, args, .. } = &mut through.borrow_mut().k {
                    *object = iv;
                    args.clear();
                }
                if is_dup {
                    let is_ds = matches!(&obj.borrow().k, K::DuplicateSource { .. });
                    if is_ds && !stack.is_empty() {
                        let top = stack.peek();
                        let top_is_pair = matches!(&top.borrow().k, K::DuplicateSource { .. });
                        if top_is_pair {
                            if let Some(last) = output.borrow().last().cloned() {
                                if matches!(&last.borrow().k, K::SetTemporary { .. }) {
                                    output.borrow_mut().pop();
                                }
                            }
                            let popped = stack.pop();
                            let v = popped.borrow().value.clone();
                            if let Some(v) = v {
                                stack.push(v);
                            }
                        }
                    }
                }
                return Ok(());
            }
        }
    }

    // Haxe boot code installs extra public properties on the built-in
    // Math class. Keep the write and receiver, using a dynamic key for
    // members that strict ASC cannot resolve on the sealed class API.
    if init && matches!(&obj.borrow().k, K::GetLex { raw, .. } if raw == "Math") {
        if let Some(key) = ctx.abc.pool.multiname(mn_index)
            .filter(|mn| mn.kind == mn_kind::QNAME && ctx.abc.pool.namespace(mn.ns)
                .is_some_and(|ns| ns.kind == ns_kind::PACKAGE
                    && ctx.abc.pool.string(ns.name).unwrap_or_default().is_empty()))
            .and_then(|mn| ctx.abc.pool.string(mn.name))
            .filter(|key| ctx.player_traits.member_types("Math", key, true).is_none())
        {
            if let K::FullMultiname { name, .. } = &mut multiname.borrow_mut().k {
                *name = Some(item::mk(K::Str { value: key.to_owned(), number_value: None },
                    Some(src), Some(src), prec::PRIMARY, None));
            }
        }
    }

    // An untyped + can also be string concatenation.
    let value = if !init && compound.is_none()
        && !matches!(value.borrow().k, K::BinaryOp { op: super::item::BinOp::Add, .. })
        && ctx.abc.pool.multiname(mn_index).and_then(|m| ctx.abc.pool.string(m.name)) == Some("text")
        && this_slot_type(ctx, &obj).is_some_and(|ty| crate::classgen::type_name(ctx.abc, ty) == "flash.text.TextField")
    {
        signature_coercion(&value, "String")
    } else { value };
    let compound_value = compound.as_ref().map(|(value, _)| value.clone());
    let compound_operator = compound.as_ref().map(|(_, operator)| operator.clone());
    let result = item::mk(
        if init {
            K::InitProperty {
                object: Some(obj),
                prop: multiname,
                declaration: None,
                compound_value,
                compound_operator,
                ty,
                call_ty,
                is_static,
            }
        } else {
            K::SetProperty {
                object: Some(obj),
                prop: multiname,
                declaration: None,
                compound_value,
                compound_operator,
                ty,
                call_ty,
                is_static,
            }
        },
        Some(src),
        Some(src),
        prec::ASSIGNMENT,
        Some(value),
    );
    stack.add_to_output(result);
    Ok(())
}

/// If a duplicated value is also still held by a local register, prefer that
/// source-level local when the duplicate source is used as a ternary receiver.
/// This preserves the AVM2 alias and avoids rendering an internal `dupN` name.
fn local_alias_for_duplicate_source(
    ctx: &Ctx,
    source: &It,
    src: usize,
    stack: &Stack,
    output: &Output,
) -> Option<It> {
    let temp = match source.borrow().k {
        K::DuplicateSource { temp, .. } => temp,
        _ => return None,
    };
    let mut candidates = Vec::new();
    for (&reg, value) in &ctx.local_regs {
        let candidate = item::not_coerced_no_dup(value);
        if matches!(candidate.borrow().k, K::Duplicate { temp: candidate_temp } if candidate_temp == temp)
        {
            candidates.push((reg, candidate));
        }
    }
    candidates.sort_by_key(|(reg, _)| {
        (
            std::cmp::Reverse(ctx.reg_assign_count.get(reg).copied().unwrap_or(0)),
            *reg,
        )
    });
    let (reg, value) = candidates.into_iter().next()?;
    if !stack.references_temporary(temp) {
        if let Some(source_value) = source.borrow().value.clone() {
            if !inline_duplicate_local_initialization(output, temp, reg, &source_value) {
                if let Some(preceding_output) = stack.preceding_output() {
                    inline_duplicate_local_initialization(
                        &preceding_output,
                        temp,
                        reg,
                        &source_value,
                    );
                }
            }
        }
    }
    let ty = ctx
        .local_reg_types
        .get(&reg)
        .cloned()
        .or_else(|| Some(behav::return_type(&value)));
    Some(item::mk(
        K::LocalReg {
            reg,
            computed_value: Some(value),
            ty,
            computed_result: None,
            is_ct: false,
        },
        Some(src),
        Some(src),
        prec::PRIMARY,
        None,
    ))
}

/// Recover the local that supplied a duplicate alias when its cached value is
/// still current. This handles compiler-generated call receivers such as
/// `getlocal2; dup; setlocal3; ...; getlocal3; call` without moving a stale
/// value across a write to the source register.
fn unchanged_local_for_duplicate_alias(ctx: &Ctx, alias: &It) -> Option<It> {
    let alias_reg = match alias.borrow().k {
        K::LocalReg { reg, .. } => reg,
        _ => return None,
    };
    let duplicate = item::not_coerced_no_dup(ctx.local_regs.get(&alias_reg)?);
    let source = {
        let borrowed = duplicate.borrow();
        if !matches!(borrowed.k, K::Duplicate { .. }) {
            return None;
        }
        item::not_coerced_no_dup(borrowed.value.as_ref()?)
    };
    let (source_reg, source_value) = {
        let borrowed = source.borrow();
        let K::LocalReg {
            reg,
            computed_value,
            ..
        } = &borrowed.k
        else {
            return None;
        };
        (*reg, computed_value.clone()?)
    };
    let current_value = ctx.local_regs.get(&source_reg)?;
    super::equal::value_equals(&source_value, current_value).then_some(source)
}

fn binop_with_duplicate_local_aliases(
    ctx: &Ctx,
    stack: &Stack,
    output: &Output,
    src: usize,
    ls: Option<usize>,
    op: super::item::BinOp,
    left: It,
    right: It,
) -> It {
    let right = local_alias_for_duplicate_source(ctx, &right, src, stack, output).unwrap_or(right);
    let left = local_alias_for_duplicate_source(ctx, &left, src, stack, output).unwrap_or(left);
    binop(op, src, ls, left, right)
}

/// Turn the immediately preceding `SetTemporary` plus duplicate assignment
/// into one local initializer when the duplicate has no other output use.
/// The source expression is moved, so a side-effecting constructor still runs
/// exactly once.
fn inline_duplicate_local_initialization(
    output: &Output,
    temp: i32,
    reg: i32,
    source: &It,
) -> bool {
    let mut commands = output.borrow_mut();
    let Some(local_index) = commands.iter().rposition(|command| {
        let borrow = command.borrow();
        let K::SetLocal { reg: local_reg, .. } = borrow.k else {
            return false;
        };
        if local_reg != reg {
            return false;
        }
        borrow.value.as_ref().is_some_and(|value| {
            let value = item::not_coerced_no_dup(value);
            matches!(value.borrow().k, K::Duplicate { temp: duplicate_temp } if duplicate_temp == temp)
                && value
                    .borrow()
                    .value
                    .as_ref()
                    .is_some_and(|duplicate_source| Rc::ptr_eq(duplicate_source, source))
        })
    }) else {
        return false;
    };
    let Some(set_temp_index) = local_index.checked_sub(1) else {
        return false;
    };
    let temporary = commands[set_temp_index].clone();
    let temporary_matches = {
        let borrow = temporary.borrow();
        matches!(borrow.k, K::SetTemporary { temp: set_temp, .. } if set_temp == temp)
            && borrow
                .value
                .as_ref()
                .is_some_and(|temporary_source| Rc::ptr_eq(temporary_source, source))
    };
    if !temporary_matches {
        return false;
    }

    for (index, command) in commands.iter().enumerate() {
        if index == set_temp_index || index == local_index {
            continue;
        }
        if references_temporary(command, temp, &mut HashSet::new()) {
            return false;
        }
    }

    {
        let mut borrow = commands[local_index].borrow_mut();
        if let K::SetLocal {
            directly_caused_by_dup,
            ..
        } = &mut borrow.k
        {
            *directly_caused_by_dup = false;
        }
        borrow.value = Some(source.clone());
    }
    commands.remove(set_temp_index);
    true
}

fn references_temporary(item: &It, temp: i32, seen: &mut HashSet<usize>) -> bool {
    let identity = Rc::as_ptr(item) as usize;
    if !seen.insert(identity) {
        return false;
    }
    let borrow = item.borrow();
    if !matches!(borrow.k, K::SetTemporary { .. }) && item::temp_index(item) == Some(temp) {
        return true;
    }
    let children = behav::sub_items(item);
    drop(borrow);
    children
        .iter()
        .any(|child| references_temporary(child, temp, seen))
}

fn getprop_dummy() -> It {
    unreachable!()
}

/// Rewrite the object slot of the GetProperty carried (directly or one level
/// down through Coerce/Convert) by `it`.
fn set_getprop_object(it: &It, new_object: It) -> It {
    let b = it.borrow();
    match &b.k {
        K::GetProperty { .. } => {
            drop(b);
            if let K::GetProperty { object, .. } = &mut it.borrow_mut().k {
                *object = Some(new_object);
            }
            it.clone()
        }
        K::Convert { .. } | K::Coerce { .. } => {
            let inner = b.value.clone().unwrap();
            drop(b);
            if let K::GetProperty { object, .. } = &mut inner.borrow_mut().k {
                *object = Some(new_object);
            }
            it.clone()
        }
        _ => it.clone(),
    }
}

/// `FullMultinameAVM2Item.compareSame`: same pool index (the faithful fast
/// path — FFDec also compares names structurally, same pool entry here).
fn compare_same(a: &It, b: &It) -> bool {
    match (&a.borrow().k, &b.borrow().k) {
        (
            K::FullMultiname {
                mn: m1,
                name: n1,
                ns: s1,
                property: p1,
                resolved: r1,
            },
            K::FullMultiname {
                mn: m2,
                name: n2,
                ns: s2,
                property: p2,
                resolved: r2,
            },
        ) => {
            let same_optional = |left: &Option<It>, right: &Option<It>| match (left, right) {
                (None, None) => true,
                (Some(left), Some(right)) => super::equal::value_equals(left, right),
                _ => false,
            };
            m1 == m2
                || (p1 == p2
                    && r1.is_some()
                    && r1 == r2
                    && same_optional(n1, n2)
                    && same_optional(s1, s2))
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// per-instruction dispatch
// ---------------------------------------------------------------------------

/// The per-instruction translate dispatch (Java: each `*Ins.translate`).
pub fn translate_insn(
    ctx: &mut Ctx,
    stack: &mut Stack,
    output: &Output,
    src: usize,
    name: &str,
    ops: &[i64],
) -> Result<(), String> {
    let ls = Some(src);
    match name {
        // ---- local registers ----
        "getlocal0" | "getlocal1" | "getlocal2" | "getlocal3" | "getlocal" => {
            let reg = if name == "getlocal" {
                ops[0] as i32
            } else {
                (name.as_bytes()[name.len() - 1] - b'0') as i32
            };
            translate_get_local(ctx, stack, output, src, reg);
        }
        "setlocal0" | "setlocal1" | "setlocal2" | "setlocal3" | "setlocal" => {
            let reg = if name == "setlocal" {
                ops[0] as i32
            } else {
                (name.as_bytes()[name.len() - 1] - b'0') as i32
            };
            translate_set_local(ctx, stack, output, src, reg);
        }
        "inclocal" | "inclocal_i" | "declocal" | "declocal_i" => {
            let reg = ops[0] as i32;
            let is_inc = name.starts_with("inc");
            let ty = if name.ends_with("_i") {
                behav::type_int()
            } else {
                behav::type_number()
            };
            let mut post = None;
            if !stack.is_empty() {
                let top = stack.peek();
                let hit = matches!(&top.borrow().k, K::LocalReg { reg: r, .. } if *r == reg);
                if hit {
                    stack.pop();
                    post = Some(item::mk(
                        if is_inc {
                            K::PostIncrement {
                                object: top.clone(),
                                ty: Some(ty.clone()),
                            }
                        } else {
                            K::PostDecrement {
                                object: top.clone(),
                                ty: Some(ty.clone()),
                            }
                        },
                        Some(src),
                        ls,
                        prec::POSTFIX,
                        None,
                    ));
                }
            }
            match post {
                Some(p) => stack.push(p),
                None => {
                    let it = item::mk(
                        if is_inc {
                            K::IncLocal { reg, ty: Some(ty) }
                        } else {
                            K::DecLocal { reg, ty: Some(ty) }
                        },
                        Some(src),
                        ls,
                        prec::NOPRECEDENCE,
                        None,
                    );
                    stack.add_to_output(it);
                }
            }
        }
        "kill" => {}

        // ---- this / scopes ----
        "getglobalscope" => stack.push(item::mk(K::Global, Some(src), ls, prec::PRIMARY, None)),
        "getscopeobject" => {
            let index = ops[0] as usize;
            let it = ctx
                .local_scope_stack
                .get(index)
                .cloned()
                .unwrap_or_else(|| item::mk(K::Global, Some(src), ls, prec::PRIMARY, None));
            stack.push(it);
        }
        "pushscope" => {
            let top = stack.pop();
            ctx.local_scope_stack.push(top);
        }
        "popscope" => {
            if let Some(scope) = ctx.local_scope_stack.pop() {
                if let K::WithObject { scope: inner } = &scope.borrow().k {
                    let inner = inner.clone();
                    stack.add_to_output(item::mk(
                        K::WithEnd { scope: inner },
                        Some(src),
                        ls,
                        prec::NOPRECEDENCE,
                        None,
                    ));
                }
            }
        }
        "pushwith" => {
            let w = stack.pop();
            let wot = item::mk(
                K::WithObject { scope: w.clone() },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            );
            ctx.local_scope_stack.push(wot);
            stack.add_to_output(item::mk(
                K::With {
                    scope: w,
                    items: Vec::new(),
                },
                Some(src),
                ls,
                prec::NOPRECEDENCE,
                None,
            ));
        }
        "newactivation" => stack.push(item::mk(
            K::NewActivation {
                slots: HashMap::new(),
            },
            Some(src),
            ls,
            prec::PRIMARY,
            None,
        )),
        "storenewactivation" => stack.push(item::mk(
            K::StoreNewActivation { reg: ops[0] as i32 },
            Some(src),
            ls,
            prec::PRIMARY,
            None,
        )),

        // ---- names ----
        "findpropstrict" | "findproperty" => {
            let mn = resolve_multiname(ctx, true, stack, output, ops[0] as u32, src);
            stack.push(item::mk(
                K::FindProperty { prop: mn },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
        "finddef" => stack.push(item::mk(
            K::FindDef {
                property_name: ops[0] as i32,
            },
            Some(src),
            ls,
            prec::PRIMARY,
            None,
        )),
        "getlex" => {
            let mn_index = ops[0] as u32;
            let (is_static, mut ty) = resolve_lex_type(ctx, mn_index);
            let caught = ctx.local_scope_stack.iter().rev().find_map(|it| {
                let scope = item::through_duplicate(it);
                let b = scope.borrow();
                let K::Exception {exception, name, ..} = &b.k else {return None;};
                let entry=ctx.body.exceptions.get(*exception as usize)?;
                (entry.name_index==mn_index).then(||name.clone())
            });
            let captured = caught.or_else(||captured_slot_name(ctx, mn_index));
            if let Some(name) = captured {
                // A lexical activation slot shadows static traits in other classes.
                let local = item::mk(K::FullMultiname {
                    mn: mn_index as i32, name: None, ns: None,
                    property: false, resolved: Some(name),
                }, Some(src), ls, prec::PRIMARY, None);
                stack.push(local);
                return Ok(());
            }
            // A getter on this class takes precedence over static slot
            // guesses based on another class with the same member name.
            if ctx.abc.classes.get(ctx.class_index as usize).is_some_and(|class|
                class.traits.iter().any(|t| t.name == mn_index && t.kind & 7 == trait_kind::GETTER))
            {
                let getter = resolve_multiname(ctx, false, stack, output, mn_index, src);
                stack.push(getter);
                return Ok(());
            }
            let raw = {
                // A private namespace URI is not an AS3 expression. Only
                // shorten bindings owned by the class or its script.
                let non_public = ctx.abc.pool.multiname(mn_index)
                    .and_then(|mn| ctx.abc.pool.namespace(mn.ns))
                    .is_some_and(|ns| matches!(ns.kind, ns_kind::PRIVATE | ns_kind::PACKAGE_INTERNAL | ns_kind::NAMESPACE | ns_kind::EXPLICIT));
                // Package-internal inherited getters and the TLF traits
                // emitted as public members have no package receiver.
                let lexical_member = ctx.abc.pool.multiname(mn_index)
                    .and_then(|mn| ctx.abc.pool.namespace(mn.ns))
                    .is_some_and(|ns| match ns.kind {
                        ns_kind::PRIVATE => ctx.abc.scripts.get(ctx.script_index as usize)
                            .is_some_and(|script| script.traits.iter().any(|t|
                                t.name == mn_index && matches!(t.data, TraitData::Slot { .. }))),
                        ns_kind::PACKAGE_INTERNAL => ctx.abc.instances.get(ctx.class_index as usize)
                            .is_some_and(|owner| ctx.abc.pool.string(ns.name)
                                == ctx.abc.pool.multiname(owner.name)
                                    .and_then(|mn| ctx.abc.pool.namespace(mn.ns))
                                    .and_then(|owner_ns| ctx.abc.pool.string(owner_ns.name))),
                        ns_kind::NAMESPACE | ns_kind::EXPLICIT => ctx.abc.pool.string(ns.name)
                            == Some("http://ns.adobe.com/textLayout/internal/2008"),
                        _ => false,
                    });
                if let Some(alias) = ctx.player_traits.custom_members.get(&mn_index) {
                    let bare = alias.rsplit('.').next().unwrap_or(alias);
                    format!("{bare}::{}", ctx.mn_name(mn_index))
                } else if lexical_member || ctx.is_script_helper(mn_index) || non_public && ctx.class_index >= 0 && ctx.abc.classes.get(ctx.class_index as usize)
                    .is_some_and(|class| class.traits.iter().any(|t| t.name == mn_index))
                {
                    ctx.names.get_name(mn_index, None, true, false)
                } else {
                    ctx.names.get_name_with_ns(mn_index, false).to_raw()
                }
            };
            let builtin_return_type = ty
                .is_none()
                .then(|| global_builtin_call_type(&raw))
                .flatten();
            let call_ty = if let Some(return_type) = builtin_return_type {
                ty = Some(behav::type_function());
                Some(return_type)
            } else {
                ty.clone()
            };
            stack.push(item::mk(
                K::GetLex {
                    property_name: mn_index as i32,
                    raw,
                    ty,
                    call_ty,
                    is_static,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
        "assignment_test" => {
            let value = stack.pop();
            let reg = ops[0] as i32;
            ctx.local_regs.insert(reg, value.clone());
            stack.push(item::mk(K::SetLocal {
                reg, declaration: None, compound_value: None, compound_operator: None,
                ty: Some(behav::return_type(&value)), hide_value: false,
                caused_by_dup: false, directly_caused_by_dup: false,
            }, Some(src), ls, prec::ASSIGNMENT, Some(value)));
        }
        "postfix_decrement" | "postfix_increment" => {
            let object = stack.pop();
            let ty = Some(behav::type_int());
            let update = if name == "postfix_increment" {
                K::PostIncrement { object, ty }
            } else {
                K::PostDecrement { object, ty }
            };
            stack.push(item::mk(update, Some(src), ls, prec::POSTFIX, None));
        }
        "prefix_decrement" | "prefix_increment" => {
            let op = if name=="prefix_decrement" {item::UnOp::PreDecrement} else {item::UnOp::PreIncrement};
            let value=stack.pop();
            stack.push(item::mk(K::UnaryOp {op,ty:Some(behav::type_int())},
                Some(src),ls,prec::UNARY,Some(value)));
        }
        "getdescendants" => {
            let multiname = resolve_multiname(ctx, true, stack, output, ops[0] as u32, src);
            let object = stack.pop();
            stack.push(item::mk(K::GetDescendants {
                object, multiname, opened_namespaces: Vec::new(), name_str: None,
            }, Some(src), ls, prec::PRIMARY, None));
        }
        // Internal operation emitted only for a verified XMLList filter loop.
        "case_or" => {
            let right = stack.pop();
            let left = stack.pop();
            stack.push(binop(item::BinOp::Or, src, ls, left, right));
        }
        "xml_filter_result" | "xml_filter_eq" | "xml_filter_ne" | "xml_filter_and"
        | "xml_filter_inc" | "xml_filter_inc_false" | "xml_filter_assign" => {
            let expression = if name == "xml_filter_result" {
                stack.pop()
            } else if matches!(name, "xml_filter_inc" | "xml_filter_inc_false") {
                let result = if name == "xml_filter_inc_false" {
                    item::mk(K::False, Some(src), ls, prec::PRIMARY, None)
                } else { stack.pop() };
                let inc = item::mk(K::UnaryOp { op: item::UnOp::PreIncrement, ty: None },
                    Some(src), ls, prec::UNARY, Some(stack.pop()));
                item::mk(K::CommaExpression { commands: vec![inc, result] },
                    Some(src), ls, prec::COMMA, None)
            } else if name == "xml_filter_assign" {
                let value = stack.pop();
                let receiver = stack.pop();
                let K::FindProperty { prop } = &receiver.borrow().k else {
                    return Err("missing XML assignment receiver".into());
                };
                item::mk(K::SetProperty {
                    object: None, prop: prop.clone(), declaration: None,
                    compound_value: None, compound_operator: None,
                    ty: None, call_ty: None, is_static: false,
                }, Some(src), ls, prec::ASSIGNMENT, Some(value))
            } else {
                let right = stack.pop();
                let left = stack.pop();
                let op = match name {
                    "xml_filter_eq" => item::BinOp::Eq,
                    "xml_filter_and" => item::BinOp::And,
                    _ => item::BinOp::Neq,
                };
                binop(op, src, ls, left, right)
            };
            let collection = stack.pop();
            stack.push(item::mk(K::Filter { collection, expression },
                Some(src), ls, prec::PRIMARY, None));
        }
        "getproperty" => {
            let mn_index = ops[0] as u32;
            let mn = resolve_multiname(ctx, true, stack, output, mn_index, src);
            let objinreg = stack.pop();
            let objinreg = local_alias_for_duplicate_source(ctx, &objinreg, src, stack, output)
                .unwrap_or(objinreg);
            let obj = super::item::through_register(&objinreg);
            let (is_static, ty, call_ty) = resolve_property_type(ctx, &obj, mn_index);
            dynamic_public_access(ctx, &obj, &mn, mn_index, ty.as_ref());
            player_lookup(ctx, &obj, &mn, mn_index, false);
            // Keep an explicit local as the rendered receiver. `through_register`
            // is still needed for type and trait lookup, but substituting a
            // local's computed constructor/duplicate value here can re-run
            // side effects at every property access instead of using the
            // already initialized source variable.
            let rendered_object = if matches!(objinreg.borrow().k, K::LocalReg { .. }) {
                objinreg
            } else {
                obj
            };
            // An RTQName can select a member supplied by an implementation
            // but absent from the parameter's interface. Keep the runtime
            // namespace lookup without asking ASC to bind it on the interface.
            let rendered_object = if ctx.interface_runtime_read(&rendered_object, mn_index) {
                binop(item::BinOp::AsType, src, ls, rendered_object, behav::type_named("Object"))
            } else {
                rendered_object
            };
            if matches!(rendered_object.borrow().k, K::This { .. })
                && ctx.shadowed_protected_member(mn_index)
            {
                if let K::FullMultiname { resolved, name: None, ns: None, .. } = &mut mn.borrow_mut().k {
                    *resolved = Some(format!("protected::{}", ctx.mn_name(mn_index)));
                }
            }
            stack.push(item::mk(
                K::GetProperty {
                    object: Some(rendered_object),
                    prop: mn,
                    ty,
                    call_ty,
                    is_static,
                    null_condition: false,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
        "setproperty" => handle_set_property(ctx, false, stack, output, src, ops[0] as u32)?,
        "initproperty" => handle_set_property(ctx, true, stack, output, src, ops[0] as u32)?,
        "deleteproperty" => {
            let mn_index = ops[0] as u32;
            let mn = resolve_multiname(ctx, true, stack, output, mn_index, src);
            let obj = stack.pop();
            let (is_static, _, _) = resolve_property_type(ctx, &obj, mn_index);
            stack.push(item::mk(
                K::DeleteProperty {
                    object: obj,
                    prop: mn,
                    is_static,
                },
                Some(src),
                ls,
                prec::UNARY,
                None,
            ));
        }
        "getsuper" => {
            let mn_index = ops[0] as u32;
            let mn = resolve_multiname(ctx, true, stack, output, mn_index, src);
            let obj = stack.pop();
            let (_, ty, call_ty) = resolve_property_type(ctx, &obj, mn_index);
            stack.push(item::mk(
                K::GetSuper {
                    object: obj,
                    prop: mn,
                    ty,
                    call_ty,
                    is_static: false,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
        "setsuper" => {
            stack.allow_swap(output);
            let value = stack.pop();
            let mn_index = ops[0] as u32;
            let mn = resolve_multiname(ctx, true, stack, output, mn_index, src);
            let obj = stack.pop();
            let (_, ty, call_ty) = resolve_property_type(ctx, &obj, mn_index);
            let it = item::mk(
                K::SetSuper {
                    object: obj,
                    prop: mn,
                    declaration: None,
                    compound_value: None,
                    compound_operator: None,
                    ty,
                    call_ty,
                    is_static: false,
                },
                Some(src),
                ls,
                prec::ASSIGNMENT,
                Some(value),
            );
            stack.add_to_output(it);
        }
        "getslot" => {
            let slot_index = ops[0] as i32;
            let objinreg = stack.pop();
            let obj = super::item::through_register(&objinreg);
            let (slot_name, real) = search_slot_name(ctx, slot_index, &obj, -1);
            let obj = real.unwrap_or(obj);
            let mut slot_ty = unbounded_item();
            if matches!(&obj.borrow().k, K::NewActivation { .. }) {
                for t in &ctx.body.traits {
                    if let TraitData::Slot {
                        slot_id,
                        type_index,
                        ..
                    } = &t.data
                    {
                        if *slot_id as i32 == slot_index {
                            slot_ty = if *type_index == 0 {
                                unbounded_item()
                            } else {
                                ctx.multiname_to_type(*type_index)
                            };
                            break;
                        }
                    }
                }
            }
            stack.push(item::mk(
                K::GetSlot {
                    slot_name: slot_name.map(|m| m as i32),
                    scope: Some(obj.clone()),
                    slot_object: Some(objinreg),
                    slot_index,
                    slot_ty: Some(slot_ty),
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
        "setslot" => {
            stack.allow_swap(output);
            let value = stack.pop();
            let obj = stack.pop();
            handle_set_slot(ctx, stack, output, src, ops[0] as i32, obj, value);
        }
        "getglobalslot" => {
            let obj = item::mk(K::Global, Some(src), ls, prec::PRIMARY, None);
            let (slot_name, real) = search_slot_name(ctx, ops[0] as i32, &obj, -1);
            let obj = real.unwrap_or(obj);
            stack.push(item::mk(
                K::GetSlot {
                    slot_name: slot_name.map(|m| m as i32),
                    scope: Some(obj.clone()),
                    slot_object: Some(obj),
                    slot_index: ops[0] as i32,
                    slot_ty: None,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
        "setglobalslot" => {
            stack.allow_swap(output);
            let value = stack.pop();
            let obj = item::mk(K::Global, Some(src), ls, prec::PRIMARY, None);
            handle_set_slot(ctx, stack, output, src, ops[0] as i32, obj, value);
        }

        // ---- calls ----
        "callproperty" | "callpropvoid" | "callproplex" => {
            let mn_index = ops[0] as u32;
            let args = pop_args(stack, ops[1] as usize);
            let mn = resolve_multiname(ctx, true, stack, output, mn_index, src);
            let mut obj = stack.pop();
            let temp_tag = match &obj.borrow().k {
                K::Temporary { temp, .. } => Some(*temp),
                _ => None,
            };
            if let Some(temp) = temp_tag {
                let mut found = None;
                {
                    let outb = output.borrow();
                    for i in (0..outb.len()).rev() {
                        if let K::SetTemporary { temp: t2, .. } = &outb[i].borrow().k {
                            if *t2 == temp {
                                found = Some(i);
                                break;
                            }
                        }
                    }
                }
                if let Some(i) = found {
                    output.borrow_mut().remove(i);
                    obj = value_of(&obj);
                }
            }
            // Retain the ABC's namespace for a lexical call to a known
            // class (an AS3 cast). File-level import folding may shorten it
            // later, but only after ruling out competing wildcard classes.
            if name == "callproperty" {
                let found = item::through_duplicate(&obj);
                let lexical_class = matches!(&found.borrow().k,
                    K::FindProperty { prop } if matches!(&prop.borrow().k,
                        K::FullMultiname { mn, name: None, ns: None, .. } if *mn == mn_index as i32));
                if lexical_class && ctx.abc.pool.multiname(mn_index).is_some_and(|qname|
                    qname.kind == mn_kind::QNAME &&
                        ctx.abc.pool.namespace(qname.ns).is_some_and(|ns| ns.kind == ns_kind::PACKAGE)
                ) {
                    let qualified = ctx.names.get_name_with_ns(mn_index, false).to_raw();
                    let owner = ctx.class_index as usize;
                    // A named local can hide a statically bound lexical call.
                    // Require the exact method QName on the enclosing class.
                    if ctx.local_reg_names.values().any(|local| local == &qualified)
                        && ctx.abc.classes.get(owner).is_some_and(|class| class.traits.iter().any(|t|
                            t.name == mn_index && t.kind & 7 == trait_kind::METHOD))
                    {
                        let class_name = ctx.mn_name(ctx.abc.instances[owner].name);
                        if let K::FullMultiname { resolved, .. } = &mut mn.borrow_mut().k {
                            *resolved = Some(format!("{class_name}.{qualified}"));
                        }
                    } else if qualified.contains('.') && ctx.abc.instances.iter().any(|instance|
                        instance.name == mn_index
                            || ctx.names.get_name_with_ns(instance.name, false).to_raw() == qualified
                    ) {
                        if let K::FullMultiname { resolved, .. } = &mut mn.borrow_mut().k {
                            *resolved = Some(qualified);
                        }
                    }
                }
            }
            // Player extensions can add public static methods not declared by
            // playerglobal. Keep the actual class and argument list intact.
            if name == "callproperty" {
                if let (K::GetLex { property_name, .. }, Some(key)) =
                    (&obj.borrow().k, public_key(ctx, mn_index))
                {
                    let owner = "flash.system.System";
                    if crate::classgen::type_name(ctx.abc, *property_name as u32) == owner
                        && ctx.player_traits.known_class(owner)
                        && ctx.player_traits.member_types(owner, key, true).is_none()
                    {
                        bracket_key(&mn, key);
                    }
                }
            }
            if name == "callpropvoid" {
                player_lookup(ctx, &obj, &mn, mn_index, true);
                // A call on local0 remains a receiver call even if an
                // activation slot with the same name is in scope.
                if matches!(obj.borrow().k, K::This { .. }) {
                    if ctx.abc.pool.multiname(mn_index)
                        .filter(|m| m.kind == mn_kind::MULTINAME)
                        .and_then(|m| ctx.abc.pool.string(m.name))
                        .is_some_and(|key| ctx.body.traits.iter().any(|t|
                            ctx.abc.pool.multiname(t.name).and_then(|m| ctx.abc.pool.string(m.name)) == Some(key)))
                    {
                        dynamic_public_access(ctx, &obj, &mn, mn_index, Some(&behav::type_unknown()));
                    }
                }
                if let Some(host) = host_receiver(ctx, &obj, mn_index) {
                    obj = host;
                }
            }
            // Some ABCs invoke a bound method with an argument list that
            // ASC rejects statically. Keep the original receiver and arguments
            // (including missing ones) and leave coercion to the AVM2 callee.
            if name == "callpropvoid" && needs_bound_call(ctx, &obj, mn_index, &args) {
                let method = item::mk(K::GetProperty {
                    object: Some(obj), prop: mn, ty: Some(behav::type_function()),
                    call_ty: None, is_static: false, null_condition: false,
                }, Some(src), ls, prec::PRIMARY, None);
                let function = binop(item::BinOp::AsType, src, ls, method, behav::type_function());
                stack.add_to_output(item::mk(K::Call { receiver: None, function, args },
                    Some(src), ls, prec::PRIMARY, None));
                return Ok(());
            }
            let mut args = args;
            coerce_call_arguments(ctx, &obj, mn_index, &mut args);
            let (_, ty, call_ty) = resolve_property_type(ctx, &obj, mn_index);
            let is_void = name == "callpropvoid";
            let call = item::mk(
                K::CallProperty {
                    receiver: obj,
                    prop: mn,
                    args,
                    is_void,
                    ty: call_ty,
                    is_static: false,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            );
            if is_void {
                stack.add_to_output(call);
            } else {
                stack.push(call);
            }
        }
        "callsuper" | "callsupervoid" => {
            let args = pop_args(stack, ops[1] as usize);
            let mn = resolve_multiname(ctx, true, stack, output, ops[0] as u32, src);
            let receiver = stack.pop();
            let is_void = name == "callsupervoid";
            let call = item::mk(
                K::CallSuper {
                    receiver,
                    multiname: mn,
                    args,
                    is_void,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            );
            if is_void {
                stack.add_to_output(call);
            } else {
                stack.push(call);
            }
        }
        "call" => {
            let args = pop_args(stack, ops[0] as usize);
            stack.allow_swap(output);
            let mut receiver = stack.pop();
            let function = stack.pop();
            let property_uses_receiver = {
                let borrowed = function.borrow();
                matches!(
                    &borrowed.k,
                    K::GetProperty {
                        object: Some(object),
                        ..
                    } if super::equal::value_equals(object, &receiver)
                )
            };
            if property_uses_receiver {
                if let Some(source_local) = unchanged_local_for_duplicate_alias(ctx, &receiver) {
                    receiver = source_local.clone();
                    if let K::GetProperty { object, .. } = &mut function.borrow_mut().k {
                        *object = Some(source_local);
                    }
                }
            }
            let function_is_activation_slot = matches!(
                &function.borrow().k,
                K::GetSlot {
                    scope: Some(scope),
                    ..
                } if matches!(scope.borrow().k, K::NewActivation { .. })
            );
            let receiver =
                if function_is_activation_slot && matches!(receiver.borrow().k, K::Global) {
                    None
                } else {
                    Some(receiver)
                };
            stack.push(item::mk(
                K::Call {
                    receiver,
                    function,
                    args,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
        "callmethod" | "callstatic" => {
            let args = pop_args(stack, ops[1] as usize);
            let receiver = stack.pop();
            stack.push(item::mk(
                K::CallStatic {
                    receiver,
                    method_name: format!("#{}", ops[0]),
                    args,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
        "construct" => {
            let args = pop_args(stack, ops[0] as usize);
            let obj = stack.pop();
            if is_regexp_constructor(&obj) {
                if let Some((pattern, modifier)) = regexp_literal_args(&args) {
                    stack.push(item::mk(
                        K::RegExp { pattern, modifier },
                        Some(src),
                        ls,
                        prec::PRIMARY,
                        None,
                    ));
                    return Ok(());
                }
            }
            stack.push(item::mk(
                K::Construct { object: obj, args },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
        "literal_package_constructor" => {
            let mn = ctx.abc.pool.multiname(ops[0] as u32).ok_or("missing constructor multiname")?;
            let ns = ctx.names.simple_ns_name(mn).ok_or("missing constructor package")?;
            let name = ctx.abc.pool.string(ops[1] as u32).ok_or("missing constructor name")?;
            let object = behav::type_of_chain(ns.add(name,""));
            stack.push(item::mk(K::Construct {object, args:Vec::new()},Some(src),ls,prec::PRIMARY,None));
        }
        "constructprop" => {
            let mn_index = ops[0] as u32;
            let args = pop_args(stack, ops[1] as usize);
            let obj = stack.pop();
            let ty = if matches!(obj.borrow().k, K::This { .. })
                || ctx.is_lexical_slot_constructor(&obj, mn_index)
                // Interface namespaces identify the declaring interface,
                // not a package path to append to an explicit receiver.
                || !matches!(obj.borrow().k, K::FindProperty { .. })
                    && ctx.abc.pool.multiname(mn_index).is_some_and(|mn| {
                        mn.kind == mn_kind::QNAME && ctx.abc.pool.namespace(mn.ns)
                            .is_some_and(|ns| ns.kind == ns_kind::NAMESPACE
                                && ctx.abc.pool.string(ns.name).is_some_and(|uri|
                                    ctx.player_traits.movie_interfaces.get(&uri.replace(':', "."))
                                        .is_some_and(|members| members.contains(&ctx.mn_name(mn_index)))))
                    })
            {
                resolve_multiname(ctx, true, stack, output, mn_index, src)
            } else { ctx.multiname_to_type(mn_index) };
            let mut args = args;
            let class = ctx.names.get_name_with_ns(mn_index, false).to_raw();
            if let Some(params) = ctx.player_traits.constructor_params(&class) {
                for (arg, target) in args.iter_mut().zip(params) {
                    *arg = signature_coercion(arg, target);
                }
            }
            let (_, _, call_ty) = resolve_property_type(ctx, &obj, mn_index);
            stack.push(item::mk(
                K::ConstructProp {
                    object: obj,
                    prop: ty,
                    args,
                    ty: call_ty,
                    is_static: false,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
        "constructsuper" => {
            let args = pop_args(stack, ops[0] as usize);
            let obj = stack.pop();
            stack.add_to_output(item::mk(
                K::ConstructSuper { object: obj, args },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
        "applytype" => {
            let params = pop_args(stack, ops[0] as usize);
            let obj = stack.pop();
            stack.push(item::mk(
                K::ApplyType {
                    object: obj,
                    params,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }

        // ---- objects ----
        "newobject" => {
            let n = ops[0] as usize;
            let mut pairs = Vec::with_capacity(n);
            for _ in 0..n {
                let v = stack.pop();
                let name = stack.pop();
                pairs.push((name, v));
            }
            pairs.reverse();
            stack.push(item::mk(
                K::NewObject { pairs },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
        "newarray" => {
            let n = ops[0] as usize;
            let mut values = Vec::with_capacity(n);
            for _ in 0..n {
                let it = stack.pop();
                if matches!(&it.borrow().k, K::Pop { .. }) {
                    stack.push(undefined_item(src));
                    return Ok(());
                }
                values.push(it);
            }
            values.reverse();
            stack.push(item::mk(
                K::NewArray { values },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
        "newclass" => {
            let obj = stack.pop();
            let last = output.borrow().last().cloned();
            if let Some(st) = last {
                if matches!(&st.borrow().k, K::SetTemporary { .. }) {
                    output.borrow_mut().pop();
                    super::item::set_value(&obj, Some(value_of(&st)));
                    stack.move_to_stack(output);
                }
            }
            stack.push(item::mk(
                K::Unparsed {
                    value: "§§newclass".to_string(),
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
        "newfunction" => {
            let method_index = ops[0] as i32;
            // An instance method reused as a callback can contain callsuper.
            // Its trait owns the super binding; an anonymous AS3 function cannot.
            if !ctx.is_static {
                if let Some(t) = ctx.abc.instances.get(ctx.class_index as usize)
                    .and_then(|inst| inst.traits.iter().find(|t| t.kind & 7 == trait_kind::METHOD
                        && matches!(t.data, TraitData::Method { method_info, .. } if method_info == ops[0] as u32)))
                {
                    let method = ctx.mn_name(t.name);
                    if ctx.abc.bodies.iter().find(|b| b.method == ops[0] as u32)
                        .and_then(|b| crate::insn::decode_insns(&b.code).ok())
                        .is_some_and(|ops| ops.iter().any(|op| matches!(op.name, "callsuper" | "callsupervoid")))
                        && method.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
                    {
                        stack.push(item::mk(K::Unparsed { value: format!("this.{method}") },
                            Some(src), ls, prec::PRIMARY, None));
                        return Ok(());
                    }
                }
            }
            stack.push(item::mk(
                K::NewFunction {
                    function_name: String::new(),
                    path: String::new(),
                    is_static: false,
                    script_index: ctx.script_index,
                    class_index: ctx.class_index,
                    method_index,
                    scope_stack: ctx.scope_stack.clone(),
                    local_scope_stack: ctx.local_scope_stack.clone(),
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
        "newcatch" => {
            let exception = ops[0] as i32;
            let name = ctx
                .body
                .exceptions
                .get(exception as usize)
                .map(|entry| {
                    if entry.name_index == 0 {
                        "_loc_e_".to_string()
                    } else {
                        ctx.mn_name(entry.name_index)
                    }
                })
                .unwrap_or_else(|| "_loc_e_".to_string());
            stack.push(item::mk(
                K::Exception {
                    exception,
                    catch_all: false,
                    name,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }

        // ---- iteration ----
        "hasnext" => {
            let index = stack.pop();
            let obj = stack.pop();
            stack.push(item::mk(
                K::HasNext { index, obj },
                Some(src),
                ls,
                prec::RELATIONAL,
                None,
            ));
        }
        "hasnext2" => {
            let object_reg = ops[0] as i32;
            let index_reg = ops[1] as i32;
            let index_val = ctx.local_regs.get(&index_reg).cloned();
            let object_val = ctx.local_regs.get(&object_reg).cloned();
            let index_item = item::mk(
                K::LocalReg {
                    reg: index_reg,
                    computed_value: index_val,
                    ty: Some(unbounded_item()),
                    computed_result: None,
                    is_ct: false,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            );
            let object_item = item::mk(
                K::LocalReg {
                    reg: object_reg,
                    computed_value: object_val,
                    ty: Some(unbounded_item()),
                    computed_result: None,
                    is_ct: false,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            );
            stack.push(item::mk(
                K::HasNext {
                    index: index_item,
                    obj: object_item,
                },
                Some(src),
                ls,
                prec::RELATIONAL,
                None,
            ));
        }
        "nextname" => {
            let index = stack.pop();
            let obj = stack.pop();
            stack.push(item::mk(
                K::NextName {
                    index,
                    obj,
                    local_reg: None,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
        "nextvalue" => {
            let index = stack.pop();
            let obj = stack.pop();
            stack.push(item::mk(
                K::NextValue {
                    index,
                    obj,
                    local_reg: None,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }

        // ---- conversion / logic ----
        "coerce" => {
            let v = stack.pop();
            let ty = target_type_for("coerce", ctx, ops[0] as u32);
            let p = prec_of(&v);
            stack.push(item::mk(K::Coerce { ty }, Some(src), ls, p, Some(v)));
        }
        "coerce_a" => {
            let v = stack.pop();
            let p = prec_of(&v);
            stack.push(item::mk(
                K::Coerce {
                    ty: unbounded_item(),
                },
                Some(src),
                ls,
                p,
                Some(v),
            ));
        }
        "coerce_s" | "coerce_b" | "coerce_d" | "coerce_i" | "coerce_u" | "coerce_o" => {
            let v = stack.pop();
            let ty = target_type_for(name, ctx, 0);
            let p = prec_of(&v);
            stack.push(item::mk(K::Coerce { ty }, Some(src), ls, p, Some(v)));
        }
        "convert_f" | "convert_i" | "convert_d" | "convert_b" | "convert_s" | "convert_u" | "convert_o" => {
            let v = stack.pop();
            let ty = target_type_for(name, ctx, 0);
            let p = prec_of(&v);
            stack.push(item::mk(K::Convert { ty }, Some(src), ls, p, Some(v)));
        }
        "not" => {
            let v = stack.pop();
            let inv = invert(src, &v);
            stack.push(inv);
        }
        "istype" => {
            let v = stack.pop();
            let resolved = ctx.type_operand_name(ops[0] as u32);
            let ty = item::mk(
                K::FullMultiname {
                    mn: ops[0] as i32,
                    name: None,
                    ns: None,
                    property: false,
                    resolved: Some(resolved),
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            );
            stack.push(binop(super::item::BinOp::IsType, src, ls, v, ty));
        }
        "istypelate" => {
            let ty = stack.pop();
            let v = stack.pop();
            stack.push(binop(super::item::BinOp::IsType, src, ls, v, ty));
        }
        "astype" => {
            let v = stack.pop();
            let resolved = ctx.type_operand_name(ops[0] as u32);
            let ty = item::mk(
                K::FullMultiname {
                    mn: ops[0] as i32,
                    name: None,
                    ns: None,
                    property: false,
                    resolved: Some(resolved),
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            );
            stack.push(binop(super::item::BinOp::AsType, src, ls, v, ty));
        }
        "astypelate" => {
            let ty = ctx.late_type_operand(stack.pop());
            let v = stack.pop();
            stack.push(binop(super::item::BinOp::AsType, src, ls, v, ty));
        }
        "instanceof" => {
            let ty = stack.pop();
            let v = stack.pop();
            stack.push(binop(super::item::BinOp::InstanceOf, src, ls, v, ty));
        }
        "in" => {
            let obj = stack.pop();
            let name = stack.pop();
            stack.push(binop(super::item::BinOp::In, src, ls, name, obj));
        }
        "typeof" => {
            let v = stack.pop();
            stack.push(item::mk(
                K::UnaryOp {
                    op: super::item::UnOp::TypeOf,
                    ty: None,
                },
                Some(src),
                ls,
                prec::UNARY,
                Some(v),
            ));
        }

        // ---- arithmetic ----
        // FFDec's AddIIns, SubtractIIns, MultiplyIIns and NegateIIns use
        // the same expression nodes and operand order as the generic forms.
        "add" | "add_i" => {
            let r = stack.pop();
            let l = stack.pop();
            stack.push(binop_with_duplicate_local_aliases(
                ctx,
                stack,
                output,
                src,
                ls,
                super::item::BinOp::Add,
                l,
                r,
            ));
        }
        "subtract" | "subtract_i" => {
            let r = stack.pop();
            let l = stack.pop();
            stack.push(binop_with_duplicate_local_aliases(
                ctx,
                stack,
                output,
                src,
                ls,
                super::item::BinOp::Subtract,
                l,
                r,
            ));
        }
        "multiply" | "multiply_i" => {
            let r = stack.pop();
            let l = stack.pop();
            stack.push(binop_with_duplicate_local_aliases(
                ctx,
                stack,
                output,
                src,
                ls,
                super::item::BinOp::Multiply,
                l,
                r,
            ));
        }
        "divide" => {
            let r = stack.pop();
            let l = stack.pop();
            stack.push(binop_with_duplicate_local_aliases(
                ctx,
                stack,
                output,
                src,
                ls,
                super::item::BinOp::Divide,
                l,
                r,
            ));
        }
        "modulo" => {
            let r = stack.pop();
            let l = stack.pop();
            stack.push(binop_with_duplicate_local_aliases(
                ctx,
                stack,
                output,
                src,
                ls,
                super::item::BinOp::Modulo,
                l,
                r,
            ));
        }
        "increment" | "increment_i" => {
            let v = stack.pop();
            stack.push(item::mk(
                K::Increment,
                Some(src),
                ls,
                prec::ADDITIVE,
                Some(v),
            ));
        }
        "decrement" | "decrement_i" => {
            let v = stack.pop();
            stack.push(item::mk(
                K::Decrement,
                Some(src),
                ls,
                prec::ADDITIVE,
                Some(v),
            ));
        }
        "negate" | "negate_i" => {
            let v = stack.pop();
            stack.push(item::mk(
                K::UnaryOp {
                    op: super::item::UnOp::Neg,
                    ty: None,
                },
                Some(src),
                ls,
                prec::UNARY,
                Some(v),
            ));
        }
        "unplus" => {
            let v = stack.pop();
            stack.push(item::mk(
                K::UnaryOp {
                    op: super::item::UnOp::UnPlus,
                    ty: None,
                },
                Some(src),
                ls,
                prec::UNARY,
                Some(v),
            ));
        }
        "bitand" => {
            let r = stack.pop();
            let l = stack.pop();
            stack.push(binop_with_duplicate_local_aliases(
                ctx,
                stack,
                output,
                src,
                ls,
                super::item::BinOp::BitAnd,
                l,
                r,
            ));
        }
        "bitor" => {
            let r = stack.pop();
            let l = stack.pop();
            stack.push(binop_with_duplicate_local_aliases(
                ctx,
                stack,
                output,
                src,
                ls,
                super::item::BinOp::BitOr,
                l,
                r,
            ));
        }
        "bitxor" => {
            let r = stack.pop();
            let l = stack.pop();
            stack.push(binop_with_duplicate_local_aliases(
                ctx,
                stack,
                output,
                src,
                ls,
                super::item::BinOp::BitXor,
                l,
                r,
            ));
        }
        "bitnot" => {
            let v = stack.pop();
            stack.push(item::mk(
                K::UnaryOp {
                    op: super::item::UnOp::BitNot,
                    ty: None,
                },
                Some(src),
                ls,
                prec::UNARY,
                Some(v),
            ));
        }
        "lshift" => {
            let r = stack.pop();
            let l = stack.pop();
            stack.push(binop_with_duplicate_local_aliases(
                ctx,
                stack,
                output,
                src,
                ls,
                super::item::BinOp::LShift,
                l,
                r,
            ));
        }
        "rshift" => {
            let r = stack.pop();
            let l = stack.pop();
            stack.push(binop_with_duplicate_local_aliases(
                ctx,
                stack,
                output,
                src,
                ls,
                super::item::BinOp::RShift,
                l,
                r,
            ));
        }
        "urshift" => {
            let r = stack.pop();
            let l = stack.pop();
            stack.push(binop_with_duplicate_local_aliases(
                ctx,
                stack,
                output,
                src,
                ls,
                super::item::BinOp::URShift,
                l,
                r,
            ));
        }

        // ---- comparisons ----
        "equals" => {
            let r = stack.pop();
            let l = stack.pop();
            stack.push(binop_with_duplicate_local_aliases(
                ctx,
                stack,
                output,
                src,
                ls,
                super::item::BinOp::Eq,
                l,
                r,
            ));
        }
        "strictequals" => {
            let r = stack.pop();
            let l = stack.pop();
            stack.push(binop_with_duplicate_local_aliases(
                ctx,
                stack,
                output,
                src,
                ls,
                super::item::BinOp::StrictEq,
                l,
                r,
            ));
        }
        "lessthan" => {
            let r = stack.pop();
            let l = stack.pop();
            stack.push(binop_with_duplicate_local_aliases(
                ctx,
                stack,
                output,
                src,
                ls,
                super::item::BinOp::Lt,
                l,
                r,
            ));
        }
        "lessequals" => {
            let r = stack.pop();
            let l = stack.pop();
            stack.push(binop_with_duplicate_local_aliases(
                ctx,
                stack,
                output,
                src,
                ls,
                super::item::BinOp::Le,
                l,
                r,
            ));
        }
        "greaterthan" => {
            let r = stack.pop();
            let l = stack.pop();
            stack.push(binop_with_duplicate_local_aliases(
                ctx,
                stack,
                output,
                src,
                ls,
                super::item::BinOp::Gt,
                l,
                r,
            ));
        }
        "greaterequals" => {
            let r = stack.pop();
            let l = stack.pop();
            stack.push(binop_with_duplicate_local_aliases(
                ctx,
                stack,
                output,
                src,
                ls,
                super::item::BinOp::Ge,
                l,
                r,
            ));
        }

        // ---- pushes ----
        "pushtrue" => stack.push(item::mk(K::True, Some(src), ls, prec::PRIMARY, None)),
        "pushfalse" => stack.push(item::mk(K::False, Some(src), ls, prec::PRIMARY, None)),
        "pushnull" => stack.push(item::mk(K::Null, Some(src), ls, prec::PRIMARY, None)),
        "pushundefined" => stack.push(undefined_item(src)),
        "pushnan" | "pushdnan" => stack.push(item::mk(K::Nan, Some(src), ls, prec::PRIMARY, None)),
        "pushbyte" => stack.push(item::mk(
            K::Int(ops[0] as i8 as i32),
            Some(src),
            ls,
            prec::PRIMARY,
            None,
        )),
        "pushshort" => stack.push(item::mk(
            K::Int(ops[0] as u16 as i16 as i32),
            Some(src),
            ls,
            prec::PRIMARY,
            None,
        )),
        "pushint" => {
            let v = ctx.abc.pool.int(ops[0] as u32).unwrap_or(0);
            stack.push(item::mk(K::Int(v), Some(src), ls, prec::PRIMARY, None));
        }
        "pushuint" => {
            let v = ctx.abc.pool.uint(ops[0] as u32).unwrap_or(0);
            stack.push(item::mk(
                K::Double(v as f64),
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
        "pushfloat" => {
            let v = ctx.abc.pool.float(ops[0] as u32)
                .ok_or_else(|| format!("invalid float index {}", ops[0]))?;
            stack.push(item::mk(K::Float(v), Some(src), ls, prec::PRIMARY, None));
        }
        "pushdouble" => {
            let v = ctx.abc.pool.double(ops[0] as u32).unwrap_or(f64::NAN);
            stack.push(item::mk(K::Double(v), Some(src), ls, prec::PRIMARY, None));
        }
        "pushstring" => {
            let v = ctx.abc.pool.string(ops[0] as u32).unwrap_or("").to_string();
            stack.push(item::mk(
                K::Str {
                    value: v,
                    number_value: None,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
        "pushnamespace" => stack.push(item::mk(
            K::NameSpace {
                ns_index: ops[0] as i32,
                uri: ctx.abc.pool.namespace(ops[0] as u32)
                    .and_then(|ns| ctx.abc.pool.string(ns.name)).map(str::to_owned),
            },
            Some(src),
            ls,
            prec::PRIMARY,
            None,
        )),

        // ---- stack shuffling ----
        "dup" => {
            let v = stack.pop();
            if behav::is_simple_value(&v) {
                stack.push(v.clone());
                stack.push(v);
                return Ok(());
            }
            if matches!(&v.borrow().k, K::NewActivation { .. } | K::Exception { .. }) {
                // DupIns.translate keeps the original plus a zero-temp
                // DuplicateItem. In particular, setlocal must leave the
                // original activation available for the following pushscope.
                stack.push(v.clone());
                stack.push(item::mk(
                    K::Duplicate { temp: 0 },
                    Some(src),
                    ls,
                    prec::PRIMARY,
                    Some(v),
                ));
                return Ok(());
            }
            let existing_temp = super::item::temp_index(&v);
            let temp = if let Some(temp) = existing_temp {
                temp
            } else {
                let temp = *ctx.max_temp.borrow() + 1;
                *ctx.max_temp.borrow_mut() = temp;
                temp
            };
            if existing_temp.is_some() {
                stack.push(v.clone());
            } else {
                stack.finish_block(output, false);
                let st = item::mk(
                    K::SetTemporary {
                        temp,
                        declaration: false,
                        ref_count: 2,
                        suffix: "dup".to_string(),
                    },
                    Some(src),
                    ls,
                    prec::ASSIGNMENT,
                    Some(v.clone()),
                );
                stack.add_to_output(st);
                stack.finish_block(output, false);
                stack.push(item::mk(
                    K::DuplicateSource {
                        temp,
                        declaration: false,
                    },
                    Some(src),
                    ls,
                    prec::PRIMARY,
                    Some(v.clone()),
                ));
            }
            let dup = item::mk(K::Duplicate { temp }, Some(src), ls, prec::PRIMARY, Some(v));
            stack.push(dup);
        }
        "swap" => translate_swap(ctx, stack, output, src),
        "pop" => {
            let top = stack.pop();
            let (kind_is_ignored, duplicate_source) = {
                let b = top.borrow();
                (
                    matches!(&b.k, K::FindProperty { .. } | K::Any | K::ScriptEnd),
                    matches!(&b.k, K::DuplicateSource { .. }),
                )
            };
            if duplicate_source {
                stack.add_to_output(item::mk(
                    K::Pop {
                        order: 0,
                        resolved_value: Some(top.clone()),
                    },
                    Some(src),
                    ls,
                    prec::NOPRECEDENCE,
                    Some(top),
                ));
            } else if !kind_is_ignored {
                stack.add_to_output(top);
            }
        }

        // ---- scope helpers ----
        "getouterscope" => {
            let index = ops[0] as usize;
            let it = ctx
                .scope_stack
                .get(index)
                .cloned()
                .unwrap_or_else(|| item::mk(K::Global, Some(src), ls, prec::PRIMARY, None));
            stack.push(it);
        }
        "dxns" | "dxnslate" => stack.push(undefined_item(src)),

        // ---- XML ----
        "esc_xattr" => {
            let v = stack.pop();
            stack.push(item::mk(
                K::EscapeXAttr,
                Some(src),
                ls,
                prec::PRIMARY,
                Some(v),
            ));
        }
        "esc_xelem" => {
            let v = stack.pop();
            stack.push(item::mk(
                K::EscapeXElem,
                Some(src),
                ls,
                prec::PRIMARY,
                Some(v),
            ));
        }
        "checkfilter" => {
            let obj = stack.pop();
            stack.push(item::mk(
                K::FilteredCheck { object: obj },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }

        // ---- branches (the graph stage consumes these markers) ----
        "iffalse" => {
            let v = stack.pop();
            let v = local_alias_for_duplicate_source(ctx, &v, src, stack, output).unwrap_or(v);
            let inv = invert(src, &v);
            stack.push(inv);
        }
        "iftrue" => {
            let v = stack.pop();
            let v = local_alias_for_duplicate_source(ctx, &v, src, stack, output).unwrap_or(v);
            stack.push(v);
        }
        "ifeq" | "ifne" | "iflt" | "ifnlt" | "ifle" | "ifnle" | "ifgt" | "ifngt" | "ifge"
        | "ifnge" | "ifstricteq" | "ifstrictne" => {
            let r = stack.pop();
            let l = stack.pop();
            let r = local_alias_for_duplicate_source(ctx, &r, src, stack, output).unwrap_or(r);
            let l = local_alias_for_duplicate_source(ctx, &l, src, stack, output).unwrap_or(l);
            let op = match name {
                "ifeq" => super::item::BinOp::Eq,
                "ifne" => super::item::BinOp::Neq,
                "iflt" => super::item::BinOp::Lt,
                "ifnlt" => super::item::BinOp::Ge,
                "ifle" => super::item::BinOp::Le,
                "ifnle" => super::item::BinOp::Gt,
                "ifgt" => super::item::BinOp::Gt,
                "ifngt" => super::item::BinOp::Le,
                "ifge" => super::item::BinOp::Ge,
                "ifnge" => super::item::BinOp::Lt,
                "ifstricteq" => super::item::BinOp::StrictEq,
                _ => super::item::BinOp::StrictNeq,
            };
            stack.push(binop(op, src, ls, l, r));
        }
        "jump" | "lookupswitch" | "label" | "nop" | "debugline" | "debugfile" | "debug"
        | "bkpt" | "bkptline" | "timestamp" => {}

        // ---- returns / throw (driver breaks after these) ----
        "returnvoid" => {
            let ret_type = ctx
                .abc
                .methods
                .get(ctx.method_index as usize)
                .map(|m| m.return_type)
                .unwrap_or(0);
            let returns_value = ret_type != 0
                && ctx
                    .abc
                    .pool
                    .multiname(ret_type)
                    .and_then(|name| ctx.abc.pool.string(name.name))
                    .is_some_and(|name| name != "void");
            if returns_value {
                stack.add_to_output(item::mk(
                    K::ReturnValue,
                    Some(src),
                    ls,
                    prec::NOPRECEDENCE,
                    Some(undefined_item(src)),
                ));
            } else {
                stack.add_to_output(item::mk(
                    K::ReturnVoid,
                    Some(src),
                    ls,
                    prec::NOPRECEDENCE,
                    None,
                ));
            }
        }
        "returnvalue" => {
            let value = stack.pop();
            let value = if matches!(&value.borrow().k, K::SetLocal { .. }) {
                value_of(&value)
            } else {
                value
            };
            let declared_return = ctx
                .abc
                .methods
                .get(ctx.method_index as usize)
                .map(|method| method.return_type)
                .filter(|type_index| *type_index != 0)
                .map(|type_index| ctx.multiname_to_type(type_index));
            let value = declared_return
                .as_ref()
                .map_or(value.clone(), |ty| strip_declared_return_coerce(&value, ty));
            let value = if let Some(method) = ctx.abc.methods.get(ctx.method_index as usize) {
                signature_coercion(&value, &crate::classgen::type_name(ctx.abc, method.return_type))
            } else { value };
            stack.add_to_output(item::mk(
                K::ReturnValue,
                Some(src),
                ls,
                prec::NOPRECEDENCE,
                Some(value),
            ));
        }
        "throw" => {
            let value = stack.pop();
            stack.add_to_output(item::mk(
                K::Throw,
                Some(src),
                ls,
                prec::NOPRECEDENCE,
                Some(value),
            ));
        }

        _ => {
            // alchemy/decimal/float and other rare opcodes degrade to markers
            stack.push(item::mk(
                K::Unparsed {
                    value: format!("§§{name}"),
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
    }
    Ok(())
}

fn is_regexp_constructor(object: &It) -> bool {
    let object = item::through_duplicate(object);
    let is_regexp = matches!(
        &object.borrow().k,
        K::GetLex { raw, .. } if raw.rsplit(['.', ':']).next() == Some("RegExp")
    );
    is_regexp
}

fn regexp_literal_args(args: &[It]) -> Option<(String, String)> {
    if args.len() != 2 {
        return None;
    }
    let pattern = match &args[0].borrow().k {
        K::Str { value, .. } => value.clone(),
        _ => return None,
    };
    let modifier = match &args[1].borrow().k {
        K::Str { value, .. } => value.clone(),
        _ => return None,
    };
    Some((pattern, modifier))
}

// ---------------------------------------------------------------------------
// getlocal / setlocal (GetLocalTypeIns / SetLocalTypeIns)
// ---------------------------------------------------------------------------

/// `GetLocalTypeIns.translate` (live code only — the chained-assignment
/// sample blocks at Java L215/L303 are comments).
fn translate_get_local(ctx: &mut Ctx, stack: &mut Stack, output: &Output, src: usize, reg: i32) {
    let ls = Some(src);
    if reg == 0 {
        if ctx.class_index == -1 {
            stack.push(item::mk(
                K::This {
                    class_name: Some(DottedChain::parse_no_suffix("global")),
                    basic_object: false,
                    show_class_name: false,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
            return;
        }
        if ctx.class_index as usize >= ctx.abc.instances.len() {
            stack.push(item::mk(
                K::This {
                    class_name: Some(DottedChain::parse_no_suffix("Object")),
                    basic_object: false,
                    show_class_name: false,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
            return;
        }
        if ctx.is_static {
            let name = ctx.abc.instances[ctx.class_index as usize].name;
            let chain = ctx.class_receiver(name);
            stack.push(item::mk(
                K::Class {
                    class_name: name as i32,
                    class_name_as_str: Some(chain),
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        } else {
            let name = ctx.abc.instances[ctx.class_index as usize].name;
            let chain = ctx.names.get_name_with_ns(name, true);
            stack.push(item::mk(
                K::This {
                    class_name: Some(chain),
                    basic_object: ctx.this_d2p,
                    show_class_name: false,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                None,
            ));
        }
        return;
    }
    let computed_value = ctx.local_regs.get(&reg).cloned();
    let ty = match ctx.local_reg_types.get(&reg) {
        Some(t) => t.clone(),
        None => computed_value
            .as_ref()
            .map_or_else(unbounded_item, behav::return_type),
    };
    let result = item::mk(
        K::LocalReg {
            reg,
            computed_value: computed_value.clone(),
            ty: Some(ty),
            computed_result: None,
            is_ct: false,
        },
        Some(src),
        ls,
        prec::PRIMARY,
        None,
    );
    stack.finish_block(output, false);
    // single-use SetLocal of the same register: its value flows here
    let single_use_set_local = {
        let outb = output.borrow();
        let last = outb.last().cloned();
        last.and_then(|last| {
            let hit = match &last.borrow().k {
                K::SetLocal { reg: r, .. } => *r == reg,
                _ => false,
            };
            if !hit {
                return None;
            }
            let src_ip = last.borrow().src;
            let single = src_ip.map_or(false, |ip| {
                ctx.set_local_usages.get(&ip).copied().unwrap_or(0) == 1
            });
            if !single {
                return None;
            }
            let outb2 = output.borrow();
            if outb2.len() >= 2 && matches!(&outb2[outb2.len() - 2].borrow().k, K::Push { .. }) {
                Some(value_of(&last))
            } else {
                None
            }
        })
    };
    if let Some(v) = single_use_set_local {
        output.borrow_mut().pop();
        stack.move_to_stack(output);
        stack.push(v);
        return;
    }
    // IncLocal/DecLocal in the output of the same register → PreInc/PreDec
    let incdec = {
        let outb = output.borrow();
        outb.last().and_then(|last| match &last.borrow().k {
            K::IncLocal { reg: r, ty } if *r == reg => Some((true, ty.clone())),
            K::DecLocal { reg: r, ty } if *r == reg => Some((false, ty.clone())),
            _ => None,
        })
    };
    if let Some((is_inc, ty)) = incdec {
        output.borrow_mut().pop();
        stack.move_to_stack(output);
        let op = if is_inc {
            super::item::UnOp::PreIncrement
        } else {
            super::item::UnOp::PreDecrement
        };
        stack.push(item::mk(
            K::UnaryOp { op, ty },
            Some(src),
            ls,
            prec::UNARY,
            Some(result.clone()),
        ));
        return;
    }
    stack.move_to_stack(output);
    stack.push(result);
}

/// `SwapIns.translate`.
fn translate_swap(ctx: &mut Ctx, stack: &mut Stack, output: &Output, src: usize) {
    let o1 = stack.pop();
    let o2 = stack.pop();
    let simple =
        |i: &It| behav::is_simple_value(i) && !matches!(&i.borrow().k, K::Duplicate { .. });
    let esc = |i: &It| matches!(&i.borrow().k, K::EscapeXAttr);
    if (matches!(&o1.borrow().k, K::Exception { .. })
        && matches!(&o2.borrow().k, K::Exception { .. }))
        || ((simple(&o1) || esc(&o1)) && (simple(&o2) || esc(&o2)))
    {
        stack.push(o1);
        stack.push(o2);
        return;
    }
    let o2_passthrough = matches!(
        o2.borrow().k,
        K::Temporary { .. } | K::Duplicate { .. } | K::DuplicateSource { .. }
    );
    if o2_passthrough {
        stack.push(o1);
        stack.push(o2);
        return;
    }
    let temp = *ctx.max_temp.borrow_mut() + 1;
    *ctx.max_temp.borrow_mut() = temp;
    stack.finish_block(output, false);
    let st = item::mk(
        K::SetTemporary {
            temp,
            declaration: false,
            ref_count: 1,
            suffix: "swap".to_string(),
        },
        Some(src),
        Some(src),
        prec::ASSIGNMENT,
        Some(o2.clone()),
    );
    stack.add_to_output(st);
    stack.push(o1);
    stack.push(item::mk(
        K::Temporary { temp },
        Some(src),
        Some(src),
        prec::PRIMARY,
        Some(o2),
    ));
    stack.finish_block(output, false);
}

/// `SetLocalTypeIns.translate`.
fn translate_set_local(ctx: &mut Ctx, stack: &mut Stack, output: &Output, src: usize, reg: i32) {
    let ls = Some(src);
    let value = stack.pop();
    // An exception has already been bound to the catch parameter. DupIns
    // gives its second stack copy temp index zero, which has no backing
    // SetTemporary. A local assignment can read the bound exception directly.
    let value = if matches!(&value.borrow().k, K::Duplicate { temp: 0 }) {
        let original = value.borrow().value.clone();
        original
            .filter(|item| matches!(&item.borrow().k, K::Exception { .. }))
            .unwrap_or(value.clone())
    } else {
        value
    };
    let duplicate = item::not_coerced_no_dup(&value);
    let duplicate_info = match &duplicate.borrow().k {
        K::Duplicate { temp } => duplicate
            .borrow()
            .value
            .clone()
            .map(|source| (*temp, source)),
        _ => None,
    };
    if let Some((temp, source)) = duplicate_info {
        // setlocal consumes the DuplicateItem copy; the other AVM2 stack
        // value must remain available for the instruction that follows.
        let source_is_on_stack = !stack.is_empty()
            && matches!(
                stack.peek().borrow().k,
                K::DuplicateSource { temp: source_temp, .. } if source_temp == temp
            );
        // DupIns leaves the original activation/exception on the stack when
        // its duplicate has temp index zero. There is no temporary assignment
        // to back a new DuplicateSource in this case.
        if temp != 0 && !source_is_on_stack {
            if let Some(last) = output.borrow().last().cloned() {
                if let K::SetTemporary {
                    temp: set_temp,
                    ref_count,
                    ..
                } = &mut last.borrow_mut().k
                {
                    if *set_temp == temp {
                        *ref_count = 2;
                    }
                }
            }
            stack.push(item::mk(
                K::DuplicateSource {
                    temp,
                    declaration: false,
                },
                Some(src),
                ls,
                prec::PRIMARY,
                Some(source),
            ));
        }
    }
    // remember the register's computed value (Comma keeps the last command)
    if let K::CommaExpression { commands } = &value.borrow().k {
        if let Some(last) = commands.last() {
            ctx.local_regs.insert(reg, last.clone());
        }
    } else if !matches!(&value.borrow().k, K::Pop { .. }) {
        ctx.local_regs.insert(reg, value.clone());
    }
    *ctx.reg_assign_count.entry(reg).or_insert(0) += 1;
    if matches!(
        &super::item::through_duplicate(&value).borrow().k,
        K::NewActivation { .. }
    ) {
        stack.add_to_output(item::mk(
            K::StoreNewActivation { reg },
            Some(src),
            ls,
            prec::PRIMARY,
            None,
        ));
        return;
    }
    if matches!(&value.borrow().k, K::FindProperty { .. }) {
        return;
    }
    // increment/decrement of the same register
    let nc = super::item::not_coerced(&value);
    let is_incdec = matches!(nc.borrow().k, K::Increment | K::Decrement);
    let is_inc = matches!(nc.borrow().k, K::Increment);
    if is_incdec {
        // `SetLocalTypeIns.translate` checks the operand after stripping
        // coercions and duplicate wrappers, but deliberately does not follow
        // a local register's cached/computed value. Following that cache can
        // turn the source local into its initializer and miss `x = x +/- 1`.
        let inside = super::item::through_duplicate(&super::item::not_coerced(&value_of(&nc)));
        let same_reg = matches!(&inside.borrow().k, K::LocalReg { reg: r, .. } if *r == reg);
        if same_reg {
            let number_ty = get_number_type(&value);
            let top = if stack.is_empty() {
                None
            } else {
                Some(super::item::through_duplicate(&super::item::not_coerced(
                    &stack.peek(),
                )))
            };
            if top.as_ref().is_some_and(|top| Rc::ptr_eq(top, &inside)) {
                // FFDec's `checkDup(stack.pop(), decrement.value)` path.
                let dup_source = stack.pop();
                let duplicate = value_of(&nc);
                item_check_dup(stack, output, &dup_source, &duplicate);
                stack.push(item::mk(
                    if is_inc {
                        K::PostIncrement {
                            object: inside,
                            ty: Some(number_ty),
                        }
                    } else {
                        K::PostDecrement {
                            object: inside,
                            ty: Some(number_ty),
                        }
                    },
                    Some(src),
                    ls,
                    prec::POSTFIX,
                    None,
                ));
            } else if top.as_ref().is_some_and(|top| {
                let top = top.borrow();
                matches!(
                    (&top.k, &top.value),
                    (K::Increment, Some(value)) | (K::Decrement, Some(value))
                        if Rc::ptr_eq(&super::item::not_coerced(value), &inside)
                )
            }) {
                // FFDec's `checkDup(stack.pop(), value)` path for a retained
                // increment/decrement expression.
                let dup_source = stack.pop();
                item_check_dup(stack, output, &dup_source, &value);
                let op = if is_inc {
                    super::item::UnOp::PreIncrement
                } else {
                    super::item::UnOp::PreDecrement
                };
                stack.push(item::mk(
                    K::UnaryOp {
                        op,
                        ty: Some(number_ty),
                    },
                    Some(src),
                    ls,
                    prec::UNARY,
                    Some(inside),
                ));
            } else {
                stack.add_to_output(item::mk(
                    if is_inc {
                        K::PostIncrement {
                            object: inside,
                            ty: Some(number_ty),
                        }
                    } else {
                        K::PostDecrement {
                            object: inside,
                            ty: Some(number_ty),
                        }
                    },
                    Some(src),
                    ls,
                    prec::POSTFIX,
                    None,
                ));
            }
            return;
        }
    }
    // compoundable binary op on the same register (`x = x + y` → `x += y`)
    let mut compound: Option<(It, String)> = None;
    {
        let nc = super::item::not_coerced(&value);
        let is_compound = {
            let b = nc.borrow();
            match &b.k {
                K::BinaryOp { op, .. } => op.is_compoundable(),
                _ => false,
            }
        };
        if is_compound {
            let (left_nc, right) = {
                let b = nc.borrow();
                match &b.k {
                    K::BinaryOp {
                        op, left, right, ..
                    } if op.is_compoundable() => (super::item::not_coerced(left), right.clone()),
                    _ => return,
                }
            };
            let hit = {
                let b = left_nc.borrow();
                match &b.k {
                    K::LocalReg { reg: r, .. } => *r == reg,
                    _ => false,
                }
            };
            if hit {
                let opname = {
                    let b = nc.borrow();
                    match &b.k {
                        K::BinaryOp { op, .. } => op.operator().to_string(),
                        _ => String::new(),
                    }
                };
                compound = Some((right, opname));
            }
        }
    }
    let directly_dup = matches!(&value.borrow().k, K::Duplicate { .. });
    // A lexical class reference denotes its constructor object. Keep the
    // instance type for member lookup, but declare the stored value as Class.
    let ret_ty = if matches!(
        item::through_duplicate(&value).borrow().k,
        K::GetLex { is_static: true, .. }
    ) {
        behav::type_named("Class")
    } else {
        behav::return_type(&value)
    };
    let result = item::mk(
        K::SetLocal {
            reg,
            declaration: None,
            compound_value: compound.as_ref().map(|(v, _)| v.clone()),
            compound_operator: compound.as_ref().map(|(_, o)| o.clone()),
            ty: Some(ret_ty),
            hide_value: false,
            caused_by_dup: false,
            directly_caused_by_dup: directly_dup,
        },
        Some(src),
        ls,
        prec::ASSIGNMENT,
        Some(value.clone()),
    );
    // SetTypeIns.handleResult: enqueue into the output (declarations later)
    stack.add_to_output(result);
}

fn stack_peek_item(stack: &mut Stack) -> It {
    stack.peek()
}

/// `GraphTargetItem.checkDup`.
fn item_check_dup(stack: &mut Stack, output: &Output, duplicate_source: &It, duplicate: &It) {
    if output.borrow().is_empty() {
        return;
    }
    let last = output.borrow().last().cloned();
    let Some(st) = last else { return };
    if !matches!(&st.borrow().k, K::SetTemporary { .. }) {
        return;
    }
    let duplicate = super::item::not_coerced_no_dup(duplicate);
    if !matches!(&duplicate.borrow().k, K::Duplicate { .. }) {
        return;
    }
    let st_temp = match &st.borrow().k {
        K::SetTemporary { temp, .. } => *temp,
        _ => return,
    };
    let d_temp = match &duplicate.borrow().k {
        K::Duplicate { temp, .. } => *temp,
        _ => return,
    };
    let ds_temp = match &super::item::not_coerced_no_dup(duplicate_source).borrow().k {
        K::DuplicateSource { temp, .. } => *temp,
        _ => return,
    };
    if ds_temp != d_temp || d_temp != st_temp {
        return;
    }
    output.borrow_mut().pop();
    stack.move_to_stack(output);
}

// ---------------------------------------------------------------------------
// toSourceOutput driver
// ---------------------------------------------------------------------------

/// `AVM2Code.toSourceOutput`: walk `[start, end]` translating each
/// instruction once. `visited` gates re-entry.
pub fn to_source_output(
    ctx: &mut Ctx,
    stack: &mut Stack,
    output: &Output,
    insns: &[crate::insn::Insn],
    start: usize,
    end: usize,
    visited: &mut [bool],
) -> Result<(), String> {
    let mut ip = start;
    while ip <= end && ip < insns.len() {
        if visited[ip] {
            break;
        }
        visited[ip] = true;
        let ins = &insns[ip];
        let name = ins.name;
        // ASC 1 cannot parse float literals. A finite binary32 constant
        // stored once and read only for string concatenation can be widened
        // exactly, without widening any float arithmetic.
        if name == "pushfloat" && ip + 2 <= end && ip + 2 < insns.len()
            && insns[ip + 1].name == "convert_f"
        {
            if let (Some(reg), Some(value)) = (super::graph::local_write(&insns[ip + 2]),
                ctx.abc.pool.float(ins.values[0] as u32).filter(|v| v.is_finite()))
            {
                let mut reads = insns.iter().enumerate().filter(|(_, op)| super::graph::local_read(op) == Some(reg));
                if let Some((read, _)) = reads.next() {
                    if read > ip + 2 && reads.next().is_none() && insns[read - 1].name == "pushstring"
                        && insns.get(read + 1).is_some_and(|op| op.name == "add")
                        && insns.iter().filter(|op| super::graph::local_write(op) == Some(reg)).count() == 1
                        && value.to_string() == (value as f64).to_string()
                    {
                        stack.push(item::mk(K::Double(value as f64), Some(ip), Some(ip), prec::PRIMARY, None));
                        visited[ip + 1] = true;
                        ip += 2;
                        continue;
                    }
                }
            }
        }
        // A constant runtime name consumed by both findpropstrict and
        // constructprop (or getproperty/construct) is a lexical constructor.
        if name == "pushstring" && ip + 3 <= end && ip + 3 < insns.len() {
            let tail = &insns[ip..];
            let count = match tail[3].name {
                "constructprop" if tail[3].values.get(1) == Some(&0) => 4,
                "getproperty" if ip + 4 <= end && tail.get(4)
                    .is_some_and(|i| i.name == "construct" && i.values == [0]) => 5,
                _ => 0,
            };
            if count > 0 && tail[1].name == "findpropstrict" && tail[2].name == "pushstring"
                && tail[2].values == ins.values && tail[1].values.first() == tail[3].values.first()
            {
                let pool = &ctx.abc.pool;
                let pkg = pool.multiname(tail[1].values[0] as u32)
                    .filter(|m| m.kind == mn_kind::MULTINAMEL)
                    .and_then(|m| pool.ns_set(m.ns_set)).filter(|set| set.ns.len() == 1)
                    .and_then(|set| pool.namespace(set.ns[0])).filter(|ns| ns.kind == ns_kind::PACKAGE)
                    .and_then(|ns| pool.string(ns.name));
                if let (Some(package), Some(class)) = (pkg, pool.string(ins.values[0] as u32)) {
                    let q = if package.is_empty() { class.to_owned() } else { format!("{package}.{class}") };
                    if q.split('.').all(|part| !part.is_empty() && part.chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '$' | '_'))) {
                        let object = item::mk(K::Unparsed { value: q }, Some(ip), Some(ip), prec::PRIMARY, None);
                        stack.push(item::mk(K::Construct { object, args: vec![] }, Some(ip), Some(ip), prec::PRIMARY, None));
                        visited[ip..ip + count].fill(true);
                        ip += count;
                        continue;
                    }
                }
            }
        }
        if name == "dup" && ip > 0 && matches!(insns[ip - 1].name, "construct" | "constructprop")
            && matches!(insns[ip - 1].values.last(), Some(0))
        {
            if let Some(count) = short_circuit_assignment(ctx, stack, insns, ip, end) {
                visited[ip..ip + count].fill(true);
                ip += count;
                continue;
            }
        }
        // SetTypeIns.handleResult coordinates the duplicate consumed by the
        // assignment with the copy left on the stack. For a terminal write
        // to an ordinary local, that write is dead: keep the original value
        // on the stack once, rather than emitting both E and x op= rhs.
        // Limit this to a no-op coerce_a and an uninterrupted return with
        // no exception handler that could observe the assigned register.
        if name == "dup"
            && ip + 2 <= end
            && ctx.body.exceptions.is_empty()
            && insns.get(ip.wrapping_sub(1)).is_some_and(|i| i.name == "coerce_a")
            && ip + 2 < insns.len()
            && insns[ip + 2].name == "returnvalue"
            && !visited[ip + 1]
            && !visited[ip + 2]
        {
            let store = &insns[ip + 1];
            let ret = &insns[ip + 2];
            let reg = match store.name {
                "setlocal1" => Some(1),
                "setlocal2" => Some(2),
                "setlocal3" => Some(3),
                "setlocal" => store.values.first().copied()
                    .and_then(|reg| i32::try_from(reg).ok())
                    .filter(|&reg| reg > 0),
                _ => None,
            };
            let is_compound_local = reg.is_some_and(|reg| {
                !stack.is_empty() && {
                    let value = item::not_coerced(&stack.peek());
                    let value = value.borrow();
                    matches!(&value.k, K::BinaryOp { op, left, .. }
                        if op.is_compoundable()
                            && item::local_reg(&item::not_coerced(left)) == Some(reg))
                }
            });
            if is_compound_local
                && !insns.iter().any(|i| i.targets.iter()
                    .any(|&target| ins.offset <= target && target <= ret.offset))
            {
                visited[ip + 1] = true;
                ip += 2;
                continue;
            }
        }
        // ASC may spill both the scope object and the updated value.
        // Rendering the scope object as a value would produce count.count.
        if name == "findpropstrict" && ip + 10 <= end && ip + 10 < insns.len() {
            let seq = &insns[ip..ip + 11];
            if cached_static_update(ctx, seq, insns) {
                // The QName denotes a statically bound slot. Recreate the
                // lexical lookup for the read without duplicating its value.
                for off in [0, 0, 3, 4, 8, 9, 10] {
                    translate_insn(ctx, stack, output, ip + off, seq[off].name, &seq[off].values)?;
                }
                visited[ip..ip + 11].fill(true);
                ip += 11;
                continue;
            }
        }
        // The temporary holds the lexical receiver, not the method itself.
        if name == "findpropstrict" && ip + 12 <= end && ip + 12 < insns.len()
            && !ctx.player_traits.custom_members.is_empty()
        {
            if let Some(mn) = bound_namespace_call(ctx, &insns[ip..ip + 13], insns) {
                translate_insn(ctx, stack, output, ip + 3, "findpropstrict", &[mn])?;
                translate_insn(ctx, stack, output, ip + 11, "callproperty", &[mn, 0])?;
                visited[ip..ip + 13].fill(true);
                ip += 13;
                continue;
            }
        }
        // ASC stores a named function in a fresh with-scope to bind its
        // recursive name. Require a closed, single-entry instruction sequence.
        if name == "newobject" && ip + 7 <= end && ip + 7 < insns.len() {
            let seq = &insns[ip..ip + 8];
            if let Some(binding) = named_function_binding(ctx, seq, insns) {
                translate_insn(ctx, stack, output, ip + 2, "newfunction", &seq[2].values)?;
                if let K::NewFunction { function_name, .. } = &mut stack.peek().borrow_mut().k {
                    *function_name = binding;
                }
                visited[ip..ip + 8].fill(true);
                ip += 8;
                continue;
            }
        }
        // newfunction followed by pop: dead lambda, skip both
        if name == "newfunction"
            && ip + 1 <= end
            && ip + 1 < insns.len()
            && insns[ip + 1].name == "pop"
        {
            ip += 2;
            continue;
        }
        if matches!(name, "returnvoid" | "returnvalue" | "throw") {
            translate_insn(ctx, stack, output, ip, name, &ins.values)?;
            break;
        }
        translate_insn(ctx, stack, output, ip, name, &ins.values)?;
        ip += 1;
    }
    Ok(())
}

// An ASC short-circuit arm can both store and yield the same new object.
// Keep the store inside the expression so the constructor runs only once.
fn short_circuit_assignment(
    ctx: &mut Ctx, stack: &mut Stack, code: &[crate::insn::Insn], ip: usize, end: usize,
) -> Option<usize> {
    let tail = code.get(ip..=end.min(code.len() - 1))?;
    let pop = code[..ip].iter().rposition(|i| i.name == "pop")?;
    if ip - pop > 8 || pop == 0 || !matches!(code[pop - 1].name, "iftrue" | "iffalse") {
        return None;
    }
    let reg = |i: &crate::insn::Insn, prefix: &str| match i.name.strip_prefix(prefix)? {
        "" => i.values.first().copied(), suffix => suffix.parse::<i64>().ok(),
    };
    let closed = |n: usize| {
        let last = tail[n - 1].offset;
        code[pop - 1].target().is_some_and(|target| target > last)
            && !code.iter().any(|op| op.targets.iter().any(|&t| code[pop].offset <= t && t <= last))
    };
    let field = |op: &crate::insn::Insn| {
        let mn = *op.values.first()? as u32;
        ctx.abc.instances.get(ctx.class_index as usize)?.traits.iter()
            .find(|t| t.name == mn && t.kind & 7 == trait_kind::SLOT)?;
        let m = ctx.abc.pool.multiname(mn)?;
        (m.kind == mn_kind::QNAME).then_some(mn)
    };
    let store = match tail {
        [_, save, write, load, kill, ..] if matches!(write.name, "initproperty" | "setproperty")
            && kill.name == "kill" && reg(save, "setlocal") == kill.values.first().copied()
            && reg(load, "getlocal") == kill.values.first().copied() && kill.values != [0]
            && closed(5) && matches!(stack.peek_n(2).borrow().k, K::This { .. }) =>
            Some((field(write)?, 5, true)),
        [_, find, swap, write, ..] if find.name == "findproperty" && swap.name == "swap"
            && write.name == "setproperty" && find.values == write.values && closed(4) =>
            Some((field(write)?, 4, false)),
        _ => None,
    };
    if let Some((mn, count, explicit)) = store {
        let value = stack.pop();
        let object = explicit.then(|| stack.pop());
        let prop = item::mk(K::FullMultiname {
            mn: mn as i32, name: None, ns: None, property: true, resolved: Some(ctx.mn_name(mn)),
        }, Some(ip), Some(ip), prec::PRIMARY, None);
        stack.push(item::mk(K::SetProperty {
            object, prop, declaration: None, compound_value: None, compound_operator: None,
            ty: None, call_ty: None, is_static: false,
        }, Some(ip), Some(ip), prec::ASSIGNMENT, Some(value)));
        return Some(count);
    }
    let (cast, dest, count) = match tail {
        [_, save, cast, dest, load, kill, ..] if kill.name == "kill"
            && reg(save, "setlocal") == kill.values.first().copied()
            && reg(load, "getlocal") == kill.values.first().copied()
            && kill.values != [0] && reg(dest, "setlocal") != kill.values.first().copied() =>
            (cast, dest, 6),
        [_, cast, dest, ..] => (cast, dest, 3),
        _ => return None,
    };
    let target = reg(dest, "setlocal")? as i32;
    if target <= 0 || !closed(count) || cast.name != "coerce"
        || crate::classgen::type_name(ctx.abc, cast.values[0] as u32) != "Object" { return None; }
    let value = stack.pop();
    ctx.local_regs.insert(target, value.clone());
    stack.push(item::mk(K::SetLocal {
        reg: target, declaration: None, compound_value: None, compound_operator: None,
        ty: Some(behav::type_named("Object")), hide_value: false, caused_by_dup: false,
        directly_caused_by_dup: false,
    }, Some(ip), Some(ip), prec::ASSIGNMENT, Some(value)));
    Some(count)
}

// Flex lowers ns::method() to two reads of the same namespace constant,
// a cached findpropstrict receiver, getproperty and call. Recombine only a
// uniquely declared namespace method on the enclosing instance.
fn bound_namespace_call(ctx: &Ctx, seq: &[crate::insn::Insn], code: &[crate::insn::Insn]) -> Option<i64> {
    let [find, get, cast, owner, dup, save, find2, get2, cast2, method, load, call, kill] = seq else {
        return None;
    };
    if ctx.is_static || find.name != "findpropstrict" || get.name != "getproperty"
        || cast.name != "coerce" || owner.name != "findpropstrict" || dup.name != "dup"
        || find2.name != find.name || get2.name != get.name || cast2.name != cast.name
        || method.name != "getproperty" || call.name != "call" || call.values != [0]
        || kill.name != "kill" || find.values != get.values || find.values != find2.values
        || get2.values != get.values || cast.values != cast2.values || owner.values != method.values
    { return None; }
    let reg = |ins: &crate::insn::Insn, prefix: &str| match ins.name.strip_prefix(prefix)? {
        "" => ins.values.first().copied(), suffix => suffix.parse::<i64>().ok(),
    };
    let temp = reg(save, "setlocal")?;
    if temp <= 0 || reg(load, "getlocal")? != temp || kill.values != [temp]
        || code.iter().any(|op| op.targets.iter().any(|&t| find.offset < t && t <= kill.offset))
        || crate::classgen::type_name(ctx.abc, cast.values[0] as u32) != "Namespace"
    { return None; }
    let key = ctx.abc.pool.multiname(method.values[0] as u32)?;
    if key.kind != mn_kind::RTQNAME { return None; }
    let alias = crate::classgen::type_name(ctx.abc, find.values[0] as u32);
    let inst = ctx.abc.instances.get(ctx.class_index as usize)?;
    let mut matches = inst.traits.iter().filter(|t| t.kind & 7 == trait_kind::METHOD
        && ctx.player_traits.custom_members.get(&t.name) == Some(&alias)
        && ctx.abc.pool.multiname(t.name).is_some_and(|mn| mn.name == key.name));
    let name = matches.next()?.name;
    matches.next().is_none().then_some(i64::from(name))
}

fn cached_static_update(ctx: &Ctx, seq: &[crate::insn::Insn], code: &[crate::insn::Insn]) -> bool {
    let [find, dup, save, get, update, store, receiver, value, set, kill_value, kill_receiver] = seq
        else { return false };
    if dup.name != "dup" || get.name != "getproperty" || set.name != "setproperty"
        || !matches!(update.name, "increment_i" | "decrement_i")
        || find.values != get.values || find.values != set.values
        || kill_value.name != "kill" || kill_receiver.name != "kill"
    { return false; }
    let reg = |op: &crate::insn::Insn, prefix: &str| match op.name.strip_prefix(prefix)? {
        "" => op.values.first().copied(), suffix => suffix.parse::<i64>().ok(),
    };
    let (Some(a), Some(b)) = (reg(save, "setlocal"), reg(store, "setlocal")) else { return false };
    if a <= 0 || b <= 0 || a == b || reg(receiver, "getlocal") != Some(a)
        || reg(value, "getlocal") != Some(b) || kill_receiver.values != [a] || kill_value.values != [b]
    { return false; }
    let Some(&index) = find.values.first() else { return false };
    let index = index as u32;
    ctx.abc.pool.multiname(index).is_some_and(|m| m.kind == mn_kind::QNAME)
        && ctx.abc.classes.get(ctx.class_index as usize).is_some_and(|class|
            class.traits.iter().any(|t| t.name == index && t.kind & 7 == trait_kind::SLOT
                && matches!(t.data, TraitData::Slot { type_index, .. }
                    if crate::classgen::type_name(ctx.abc, type_index) == "int")))
        && !code.iter().any(|op| op.targets.iter().any(|&t| find.offset < t && t <= kill_receiver.offset))
}

fn named_function_binding(ctx: &Ctx, seq: &[crate::insn::Insn], code: &[crate::insn::Insn]) -> Option<String> {
    let [obj, scope, function, dup, target, swap, write, pop] = seq else { return None };
    if obj.values != [0] || scope.name != "pushwith" || function.name != "newfunction"
        || dup.name != "dup" || target.name != "getscopeobject"
        || target.values != [ctx.local_scope_stack.len() as i64] || swap.name != "swap"
        || write.name != "setproperty" || pop.name != "popscope"
        || code.iter().any(|op| op.targets.iter().any(|&t| obj.offset < t && t <= pop.offset))
    { return None; }
    let pool = &ctx.abc.pool;
    let mn = pool.multiname(write.values[0] as u32)?;
    let ns = pool.namespace(mn.ns)?;
    if mn.kind != mn_kind::QNAME || ns.kind != ns_kind::PACKAGE
        || !pool.string(ns.name).unwrap_or_default().is_empty() { return None; }
    let name = pool.string(mn.name)?;
    (name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$')))
        .then(|| name.to_owned())
}

/// Graph-stage inversion entry point (`GraphTargetItem.invert`).
pub fn invert_public(expr: &It) -> It {
    let src = expr.borrow().src.unwrap_or(0);
    invert(src, expr)
}

#[cfg(test)]
mod return_coerce_tests {
    use super::*;

    #[test]
    fn generic_type_identity_matches_player_traits_and_distinguishes_namespaces() {
        use swfdec_abc::model::{Multiname, Namespace};
        let mut abc = Abc::default();
        abc.pool.strings.extend(
            ["__AS3__.vec", "flash.geom", "fixture.geom", "Vector", "Vector3D"]
                .into_iter().map(str::to_owned),
        );
        for name in [1, 2, 3] {
            abc.pool.namespaces.push(Namespace { kind: ns_kind::PACKAGE, name });
        }
        for (name, ns) in [(4, 1), (5, 2), (5, 3)] {
            abc.pool.multinames.push(Multiname {
                kind: mn_kind::QNAME,
                name,
                ns,
                ns_set: 0,
                qname: 0,
                params: vec![],
            });
        }
        for parameter in [2, 3] {
            abc.pool.multinames.push(Multiname {
                kind: mn_kind::TYPENAME,
                name: 0,
                ns: 0,
                ns_set: 0,
                qname: 1,
                params: vec![parameter],
            });
        }
        let body = MethodBody {
            method: 0,
            max_stack: 1,
            local_count: 1,
            init_scope_depth: 0,
            max_scope_depth: 0,
            code: vec![],
            exceptions: vec![],
            traits: vec![],
        };
        let locals = HashMap::new();
        let ctx = Ctx::new(
            &abc, Names::new(&abc), &body, 0, 0, true, -1, -1, &locals,
            Rc::new(RefCell::new(0)),
        );
        let from_opcode = ctx.multiname_to_type(4);
        let from_player = player_trait_type("Vector.<flash.geom.Vector3D>");
        assert!(behav::type_equals(&from_opcode, &from_player));
        assert!(!behav::type_equals(&ctx.multiname_to_type(5), &from_player));
    }

    #[test]
    fn host_lookup_requires_an_absent_owner_and_public_method_in_a_partial_package() {
        use swfdec_abc::model::{InstanceInfo, Multiname, Namespace};
        let mut abc = Abc::default();
        abc.pool.strings.extend(["host.util", "Local", "External", "run", "other"]
            .into_iter().map(str::to_owned));
        for name in [0, 1, 5] {
            abc.pool.namespaces.push(Namespace { kind: ns_kind::PACKAGE, name });
        }
        for (name, ns) in [(2, 2), (3, 2), (4, 1), (4, 2), (3, 3)] {
            abc.pool.multinames.push(Multiname {
                kind: mn_kind::QNAME, name, ns, ns_set: 0, qname: 0, params: vec![],
            });
        }
        abc.instances.push(InstanceInfo {
            name: 1, super_index: 0, flags: 0, protected_ns: 0, interfaces: vec![],
            iinit: 0, traits: vec![],
        });
        let body = MethodBody {
            method: 0, max_stack: 2, local_count: 1, init_scope_depth: 0,
            max_scope_depth: 0, exceptions: vec![], traits: vec![], code: vec![],
        };
        let locals = HashMap::new();
        let ctx = Ctx::new(&abc, Names::new(&abc), &body, 0, 0, true, -1, -1,
            &locals, Rc::new(RefCell::new(0)));
        for (property_name, method, expected) in [(2, 3, true), (1, 3, false), (2, 4, false), (5, 3, false)] {
            let receiver = item::mk(K::GetLex {
                property_name, raw: String::new(), ty: None, call_ty: None, is_static: true,
            }, None, None, prec::PRIMARY, None);
            assert_eq!(host_receiver(&ctx, &receiver, method).is_some(), expected);
        }
    }

    #[test]
    fn player_constant_lookup_requires_the_platform_owner_and_public_key() {
        use swfdec_abc::model::{Multiname, Namespace};
        let mut abc = Abc::default();
        abc.pool.strings.extend(["flash.events", "fixture", "MouseEvent", "RIGHT_CLICK", "CLICK"]
            .into_iter().map(str::to_owned));
        for name in [0, 1, 2] {
            abc.pool.namespaces.push(Namespace { kind: ns_kind::PACKAGE, name });
        }
        for (name, ns) in [(3, 2), (3, 3), (4, 1), (5, 1), (4, 3)] {
            abc.pool.multinames.push(Multiname {
                kind: mn_kind::QNAME, name, ns, ns_set: 0, qname: 0, params: vec![],
            });
        }
        for (owner, key, dynamic) in [(1, 3, true), (2, 3, false), (1, 4, false), (1, 5, false)] {
            let code = vec![0x60, owner, 0x66, key, 0x48];
            let body = MethodBody {
                method: 0, max_stack: 2, local_count: 2, init_scope_depth: 0,
                max_scope_depth: 0, exceptions: vec![], traits: vec![], code,
            };
            let locals = HashMap::new();
            let insns = crate::insn::decode_insns(&body.code).unwrap();
            let temps = Rc::new(RefCell::new(0));
            let mut ctx = Ctx::new(
                &abc, Names::new(&abc), &body, 0, 0, true, -1, -1, &locals, temps.clone(),
            );
            let mut stack = Stack::new(temps);
            let output = Output::default();
            stack.set_connected_output(0, output.clone());
            let mut visited = vec![false; insns.len()];
            to_source_output(
                &mut ctx, &mut stack, &output, &insns, 0, insns.len() - 1, &mut visited,
            ).unwrap();
            let text = crate::fd::render::body_to_source(&output.borrow(), &Default::default()).unwrap();
            assert_eq!(text.contains(r#"["RIGHT_CLICK"]"#), dynamic, "{text}");
        }
    }

    #[test]
    fn static_local_zero_constructs_file_private_class_without_uri() {
        use swfdec_abc::model::{ClassInfo, InstanceInfo, Multiname, Namespace, ScriptInfo, Trait};
        let mut abc = Abc::default();
        abc.pool.strings.extend(["Owner.as$1".into(), "Helper".into(), "pkg".into()]);
        abc.pool.namespaces.extend([
            Namespace { kind: ns_kind::PRIVATE, name: 1 },
            Namespace { kind: ns_kind::PACKAGE, name: 3 },
        ]);
        for ns in [1, 2] {
            abc.pool.multinames.push(Multiname {
                kind: mn_kind::QNAME, name: 2, ns, ns_set: 0, qname: 0, params: vec![],
            });
        }
        abc.instances.push(InstanceInfo {
            name: 1, super_index: 0, flags: 0, protected_ns: 0, interfaces: vec![],
            iinit: 0, traits: vec![],
        });
        abc.classes.push(ClassInfo { cinit: 0, traits: vec![] });
        abc.scripts.push(ScriptInfo { init: 0, traits: vec![Trait {
            name: 1, kind: trait_kind::CLASS, metadata: vec![],
            data: TraitData::Class { slot_id: 1, class_info: 0 },
        }] });
        for (code, expected) in [
            (vec![0xd0, 0x42, 0, 0x48], "return new Helper();"),
            (vec![0xd1, 0x5d, 2, 0x66, 2, 0x87, 0x48], "return _loc1_ as (pkg.Helper);"),
            (vec![0xd1, 0xd1, 0x66, 2, 0x87, 0x48], "return _loc1_ as _loc1_.Helper;"),
        ] {
            let body = MethodBody {
                method: 0, max_stack: 2, local_count: 2, init_scope_depth: 0,
                max_scope_depth: 0, exceptions: vec![], traits: vec![], code,
            };
            let locals = HashMap::new();
            let insns = crate::insn::decode_insns(&body.code).unwrap();
            let temps = Rc::new(RefCell::new(0));
            let mut ctx = Ctx::new(
                &abc, Names::new(&abc), &body, 0, 0, true, 0, 0, &locals, temps.clone(),
            );
            let mut stack = Stack::new(temps);
            let output = Output::default();
            stack.set_connected_output(0, output.clone());
            let mut visited = vec![false; insns.len()];
            to_source_output(
                &mut ctx, &mut stack, &output, &insns, 0, insns.len() - 1, &mut visited,
            ).unwrap();
            let text = crate::fd::render::body_to_source(&output.borrow(), &Default::default()).unwrap();
            assert_eq!(text.trim(), expected);
        }
    }

    #[test]
    fn named_function_requires_the_fresh_scope_and_public_key() {
        use swfdec_abc::model::{Multiname, Namespace};
        let mut abc = Abc::default();
        abc.pool.strings.push("recursive".into());
        abc.pool.namespaces.push(Namespace { kind: ns_kind::PACKAGE, name: 0 });
        abc.pool.multinames.push(Multiname {
            name: 1, ns: 1, kind: mn_kind::QNAME, qname: 0, ns_set: 0, params: vec![],
        });
        let body = MethodBody {
            method: 0, max_stack: 3, local_count: 1, init_scope_depth: 0, max_scope_depth: 1,
            exceptions: vec![], traits: vec![], code: vec![],
        };
        let locals = HashMap::new();
        let ctx = Ctx::new(&abc, Names::new(&abc), &body, 0, 0, false, 0, -1,
            &locals, Rc::new(RefCell::new(0)));
        let mut code = crate::insn::decode_insns(&[
            0x55, 0, 0x1c, 0x40, 1, 0x2a, 0x65, 0, 0x2b, 0x61, 1, 0x1d,
        ]).unwrap();
        assert_eq!(named_function_binding(&ctx, &code, &code).as_deref(), Some("recursive"));
        code[4].values[0] = 1;
        assert!(named_function_binding(&ctx, &code, &code).is_none());
    }

    #[test]
    fn lexical_and_interface_properties_preserve_their_actual_receivers() {
        use swfdec_abc::model::{ClassInfo, InstanceInfo, Multiname, Namespace, Trait};
        let mut abc = Abc::default();
        abc.pool.strings.extend(["pkg:Owner".into(), "Factory".into(), "pkg".into(), "Owner".into()]);
        abc.pool.strings.extend([
            "http://www.adobe.com/2006/flex/mx/internal".into(), "Math".into(), "NaN".into(),
        ]);
        abc.pool.namespaces.extend([
            Namespace { kind: ns_kind::PRIVATE, name: 1 },
            Namespace { kind: ns_kind::PACKAGE, name: 3 },
            Namespace { kind: ns_kind::NAMESPACE, name: 1 },
            Namespace { kind: ns_kind::PACKAGE, name: 0 },
            Namespace { kind: ns_kind::NAMESPACE, name: 5 },
        ]);
        for (name, ns) in [(4, 2), (2, 1), (2, 2), (2, 3), (2, 4), (2, 5), (6, 4), (7, 4)] {
            abc.pool.multinames.push(Multiname {
                kind: mn_kind::QNAME, name, ns, ns_set: 0, qname: 0, params: vec![],
            });
        }
        abc.instances.push(InstanceInfo {
            name: 1, super_index: 0, flags: 0, protected_ns: 0, interfaces: vec![],
            iinit: 0, traits: vec![],
        });
        abc.classes.push(ClassInfo {
            cinit: 0,
            traits: vec![Trait {
                kind: trait_kind::SLOT,
                name: 2,
                data: TraitData::Slot { slot_id: 1, type_index: 0, value_index: 0, value_kind: 0 },
                metadata: vec![],
            }, Trait {
                kind: trait_kind::METHOD, name: 5,
                data: TraitData::Method { disp_id: 0, method_info: 1 }, metadata: vec![],
            }],
        });
        abc.pool.strings.extend(["MovieClip", "flash.display", "child"].map(String::from));
        abc.pool.namespaces.push(Namespace { kind: ns_kind::PACKAGE, name: 9 });
        abc.pool.multinames.push(Multiname {
            kind: mn_kind::QNAME, name: 8, ns: 6, ns_set: 0, qname: 0, params: vec![],
        });
        abc.instances[0].flags = 1;
        abc.instances[0].super_index = 9;
        for (ns_set, ns) in [(1, vec![4]), (2, vec![2])] {
            abc.pool.ns_sets.push(swfdec_abc::model::NsSet { ns });
            abc.pool.multinames.push(Multiname {
                kind: mn_kind::MULTINAME, name: 10, ns: 0, ns_set, qname: 0, params: vec![],
            });
        }
        for (code, shadow, expected) in [
            (vec![0xd0, 0x66, 10, 0x48], false, r#"return this["child"];"#),
            (vec![0xd0, 0x24, 1, 0x61, 10], false, r#"this["child"] = 1;"#),
            (vec![0xd0, 0x66, 11, 0x48], false, "return this.child;"),
            (vec![0x5d, 6, 0x4a, 6, 0, 0x48], false, "return new Factory();"),
            (vec![0x60, 7, 0x24, 1, 0x68, 8], false, r#"Math["NaN"] = 1;"#),
            (vec![0xd1, 0x24, 1, 0x68, 8], false, "_loc1_.NaN = 1;"),
            (vec![0x5d, 2, 0x4a, 2, 0, 0x48], false, "return new Factory();"),
            (vec![0x5d, 3, 0x4a, 3, 0, 0x48], false, "return new pkg.Factory();"),
            (vec![0xd1, 0x4a, 4, 0, 0x48], false, "return new _loc1_.Factory();"),
            (vec![0x5d, 5, 0x46, 5, 0, 0x48], false, "return Factory();"),
            (vec![0x5d, 5, 0x46, 5, 0, 0x48], true, "return Owner.Factory();"),
            (vec![0xd1, 0x46, 5, 0, 0x48], true, "return _loc1_.Factory();"),
        ] {
            let body = MethodBody {
                method: 0, max_stack: 2, local_count: 3, init_scope_depth: 0,
                max_scope_depth: 0, exceptions: vec![], traits: vec![],
                code,
            };
            let mut locals = HashMap::new();
            if shadow { locals.insert(2, "Factory".into()); }
            let insns = crate::insn::decode_insns(&body.code).unwrap();
            let temps = Rc::new(RefCell::new(0));
            let mut ctx = Ctx::new(
                &abc, Names::new(&abc), &body, 0, 0, false, 0, -1, &locals, temps.clone(),
            );
            let player = std::sync::Arc::make_mut(&mut ctx.player_traits);
            std::sync::Arc::make_mut(&mut player.movie_interfaces)
                .insert("pkg.Owner".into(), ["Factory".into()].into());
            let mut stack = Stack::new(temps);
            let output = Output::default();
            stack.set_connected_output(0, output.clone());
            let mut visited = vec![false; insns.len()];
            to_source_output(
                &mut ctx, &mut stack, &output, &insns, 0, insns.len() - 1, &mut visited,
            ).unwrap();
            assert!(stack.is_empty());
            let text = crate::fd::render::body_to_source(&output.borrow(), &Default::default()).unwrap();
            assert_eq!(text.trim(), expected);
        }
    }

    #[test]
    fn private_static_const_lex_read_keeps_explicit_int_conversion() {
        use swfdec_abc::model::{ClassInfo, InstanceInfo, Multiname, Namespace, Trait};
        let mut abc = Abc::default();
        abc.pool.strings.extend(["LocalClass".into(), "STATE".into(), "int".into()]);
        abc.pool.namespaces.extend([
            Namespace { kind: ns_kind::PRIVATE, name: 0 },
            Namespace { kind: ns_kind::PACKAGE, name: 0 },
        ]);
        for (name, ns) in [(1, 1), (2, 2), (3, 2)] {
            abc.pool.multinames.push(Multiname {
                kind: mn_kind::QNAME, name, ns, ns_set: 0, qname: 0, params: vec![],
            });
        }
        abc.instances.push(InstanceInfo {
            name: 1, super_index: 0, flags: 0, protected_ns: 0, interfaces: vec![],
            iinit: 0, traits: vec![],
        });
        abc.classes.push(ClassInfo {
            cinit: 0,
            traits: vec![Trait {
                kind: trait_kind::CONST,
                name: 2,
                data: TraitData::Slot { slot_id: 1, type_index: 3, value_index: 0, value_kind: 0 },
                metadata: vec![],
            }],
        });
        let body = MethodBody {
            method: 0, max_stack: 1, local_count: 2, init_scope_depth: 0, max_scope_depth: 0,
            code: vec![], exceptions: vec![], traits: vec![],
        };
        let locals = HashMap::new();
        let mut ctx = Ctx::new(
            &abc, Names::new(&abc), &body, 0, 0, true, 0, -1, &locals,
            Rc::new(RefCell::new(0)),
        );
        let (_, ty) = resolve_lex_type(&mut ctx, 2);
        assert!(behav::type_equals(&ty.unwrap(), &behav::type_unknown()));
        assert!(resolve_lex_type(&mut ctx, 3).1.is_none());
        ctx.is_static = false;
        assert!(resolve_lex_type(&mut ctx, 2).1.is_none());
    }

    #[test]
    fn static_increment_requires_matching_temporaries_and_single_entry() {
        use swfdec_abc::model::{ClassInfo, InstanceInfo, Multiname, Namespace, Trait};
        let mut abc = Abc::default();
        abc.pool.strings.extend(["Counter".into(), "count".into(), "int".into()]);
        abc.pool.namespaces.push(Namespace { kind: ns_kind::PACKAGE, name: 0 });
        for name in 1..=3 {
            abc.pool.multinames.push(Multiname {
                kind: mn_kind::QNAME, name, ns: 1, ns_set: 0, qname: 0, params: vec![],
            });
        }
        abc.instances.push(InstanceInfo {
            name: 1, super_index: 0, flags: 0, protected_ns: 0, interfaces: vec![],
            iinit: 0, traits: vec![],
        });
        abc.classes.push(ClassInfo {
            cinit: 0,
            traits: vec![Trait {
                kind: trait_kind::SLOT, name: 2,
                data: TraitData::Slot { slot_id: 1, type_index: 3, value_index: 0, value_kind: 0 },
                metadata: vec![],
            }],
        });
        let body = MethodBody {
            method: 0, max_stack: 2, local_count: 3, init_scope_depth: 0,
            max_scope_depth: 0, exceptions: vec![], traits: vec![],
            code: vec![0x5d,2,0x2a,0xd5,0x66,2,0xc0,0xd6,0xd1,0xd2,0x61,2,0x08,2,0x08,1],
        };
        let locals = HashMap::new();
        let temps = Rc::new(RefCell::new(0));
        let mut ctx = Ctx::new(&abc, Names::new(&abc), &body, 0, 0, false, 0, -1, &locals, temps.clone());
        let mut insns = crate::insn::decode_insns(&body.code).unwrap();
        let output = Output::default();
        let mut stack = Stack::new(temps);
        stack.set_connected_output(0, output.clone());
        let mut visited = vec![false; insns.len()];
        to_source_output(&mut ctx, &mut stack, &output, &insns, 0, insns.len() - 1, &mut visited).unwrap();
        assert!(stack.is_empty());
        let text = crate::fd::render::body_to_source(&output.borrow(), &Default::default()).unwrap();
        assert_eq!(text.trim(), "count = count + 1;");
        insns[9].values[0] = 1;
        assert!(!cached_static_update(&ctx, &insns, &insns));
        insns[9].values[0] = 2;
        let target = insns[4].offset;
        insns[0].targets.push(target);
        assert!(!cached_static_update(&ctx, &insns, &insns));
    }

    #[test]
    fn integer_arithmetic_consumes_both_operands_in_source_order() {
        let abc = Abc::default();
        let body = MethodBody {
            method: 0, max_stack: 2, local_count: 1, init_scope_depth: 0,
            max_scope_depth: 0, exceptions: vec![], traits: vec![],
            // -(10 - 4) * 2 + 1
            code: vec![0x24,10,0x24,4,0xc6,0xc4,0x24,2,0xc7,0x24,1,0xc5,0x48],
        };
        let locals = HashMap::new();
        let insns = crate::insn::decode_insns(&body.code).unwrap();
        let temps = Rc::new(RefCell::new(0));
        let mut ctx = Ctx::new(
            &abc, Names::new(&abc), &body, 0, 0, false, -1, -1, &locals, temps.clone(),
        );
        let mut stack = Stack::new(temps);
        let output = Output::default();
        stack.set_connected_output(0, output.clone());
        let mut visited = vec![false; insns.len()];
        to_source_output(
            &mut ctx, &mut stack, &output, &insns, 0, insns.len() - 1, &mut visited,
        ).unwrap();
        assert!(stack.is_empty());
        let text = crate::fd::render::body_to_source(&output.borrow(), &Default::default()).unwrap();
        assert_eq!(text.trim(), "return -(10 - 4) * 2 + 1;");
    }

    #[test]
    fn terminal_local_duplicate_returns_single_compound_value() {
        // getlocal1; getlocal2; add; coerce_a; dup; setlocal1; returnvalue
        let code = vec![0xd1, 0xd2, 0xa0, 0x82, 0x2a, 0xd5, 0x48];
        let abc = Abc::default();
        let body = MethodBody {
            method: 0, max_stack: 2, local_count: 3, init_scope_depth: 0,
            max_scope_depth: 0, code, exceptions: vec![], traits: vec![],
        };
        let locals = HashMap::new();
        let result = |branch_into_tail| {
            let mut insns = crate::insn::decode_insns(&body.code).unwrap();
            if branch_into_tail {
                let target = insns[5].offset;
                insns[0].targets.push(target);
            }
            let temps = Rc::new(RefCell::new(0));
            let mut ctx = Ctx::new(
                &abc, Names::new(&abc), &body, 0, 0, false, -1, -1, &locals, temps.clone(),
            );
            let mut stack = Stack::new(temps);
            let output = Output::default();
            stack.set_connected_output(0, output.clone());
            let mut visited = vec![false; insns.len()];
            to_source_output(
                &mut ctx, &mut stack, &output, &insns, 0, insns.len() - 1, &mut visited,
            ).unwrap();
            stack.finish_block(&output, false);
            assert!(visited.into_iter().all(|visited| visited));
            let output = output.borrow();
            if branch_into_tail {
                assert!(output.iter().any(|item| matches!(item.borrow().k, K::SetLocal { .. })));
            } else {
                assert_eq!(output.len(), 1);
                assert!(matches!(output[0].borrow().k, K::ReturnValue));
                let value = item::not_coerced(output[0].borrow().value.as_ref().unwrap());
                assert!(matches!(value.borrow().k, K::BinaryOp { op: item::BinOp::Add, .. }));
            }
        };
        result(false);
        result(true);
    }

    #[test]
    fn concrete_signature_conversions_preserve_null_and_dynamic_values() {
        let value = item::mk(K::Int(11), None, None, prec::PRIMARY, None);
        let cast = signature_coercion(&value, "String");
        assert!(matches!(cast.borrow().k, K::Convert { .. }));
        assert!(Rc::ptr_eq(&value, &signature_coercion(&value, "Number")));
        for k in [K::Null, K::Undefined] {
            let original = item::mk(k, None, None, prec::PRIMARY, None);
            assert!(Rc::ptr_eq(&original, &signature_coercion(&original, "String")));
        }
    }

    #[test]
    fn typed_return_drops_matching_coercions_from_ternary_branches() {
        let declared = behav::type_named("mx.core.DesignLayer");
        let make = |kind, value| item::mk(kind, None, None, prec::PRIMARY, value);
        let condition = make(K::True, None);
        let true_value = make(K::Null, None);
        let false_value = make(K::Null, None);
        let true_coerce = make(
            K::Coerce {
                ty: declared.clone(),
            },
            Some(true_value.clone()),
        );
        let false_coerce = make(
            K::Coerce {
                ty: declared.clone(),
            },
            Some(false_value.clone()),
        );
        let expression = make(
            K::Ternary {
                expression: condition,
                on_true: true_coerce,
                on_false: false_coerce,
            },
            None,
        );

        let simplified = strip_declared_return_coerce(&expression, &declared);
        let simplified = simplified.borrow();
        let K::Ternary {
            on_true, on_false, ..
        } = &simplified.k
        else {
            panic!("expected a ternary expression");
        };
        assert!(matches!(on_true.borrow().k, K::Null));
        assert!(matches!(on_false.borrow().k, K::Null));
    }

    #[test]
    fn compound_assignment_requires_the_same_runtime_property_operand() {
        let make = |kind| item::mk(kind, None, None, prec::PRIMARY, None);
        let dynamic = |reg| {
            make(K::FullMultiname {
                mn: 1,
                name: Some(make(K::LocalReg {
                    reg,
                    computed_value: None,
                    ty: None,
                    computed_result: None,
                    is_ct: false,
                })),
                ns: None,
                property: true,
                resolved: None,
            })
        };
        let this = make(K::This {
            class_name: None,
            basic_object: false,
            show_class_name: false,
        });
        assert!(same_assignment_operand(&dynamic(1), &dynamic(1)));
        assert!(!same_assignment_operand(&dynamic(1), &dynamic(2)));
        assert!(!same_assignment_operand(&this, &dynamic(1)));
    }

    #[test]
    fn typed_return_keeps_coercions_to_another_type() {
        let declared = behav::type_named("mx.core.DesignLayer");
        let other = behav::type_named("mx.core.OtherLayer");
        let inner = item::mk(K::Null, None, None, prec::PRIMARY, None);
        let coerce = item::mk(
            K::Coerce { ty: other },
            None,
            None,
            prec::PRIMARY,
            Some(inner),
        );

        let simplified = strip_declared_return_coerce(&coerce, &declared);
        assert!(matches!(simplified.borrow().k, K::Coerce { .. }));
    }
}
