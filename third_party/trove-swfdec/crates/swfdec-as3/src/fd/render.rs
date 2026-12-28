//! Port of the rendering stage: `GraphTargetItem.appendTo` /
//! `toStringSemicoloned` / `Graph.graphToString` (Graph.java orig 5623) and
//! `Helper.escapeActionScriptString`.
//!
//! Only the variants the chat.swf corpus produces are covered; anything else
//! reports [`RenderError::Unsupported`] with the variant tag so gaps stay
//! visible instead of silently emitting wrong source.

use std::cell::RefCell;
use std::rc::Rc;

use super::ecma;
use super::item::{self, BinOp, It, UnOp, K};
use super::names;
use super::writer::Writer;

/// Rendering failure: either an unimplemented item or a broken tree.
#[derive(Debug)]
pub enum RenderError {
    Unsupported(&'static str),
    Broken(String),
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenderError::Unsupported(tag) => write!(f, "render: unsupported item {tag}"),
            RenderError::Broken(msg) => write!(f, "render: {msg}"),
        }
    }
}

/// Local-data bits the renderers need.
pub struct RenderCtx {
    /// Lexical Multinames not bound by the movie or method.
    pub late_lexicals: std::collections::HashMap<i32, String>,
    /// `localRegNames`: register id → local name (`_locN_` fallback).
    pub local_reg_names: std::collections::HashMap<i32, String>,
    /// Resolved slot multiname indices, when rendering with an owning ABC.
    pub slot_names: std::sync::Arc<std::collections::HashMap<i32, String>>,
    /// The class whose method is being rendered (`getShadowedTraitQualifier`).
    pub this_class: Option<names::DottedChain>,
    /// Unique owners for static `getlex` names whose ABC namespace is hidden
    /// from the rendered identifier.
    pub getlex_static_owners: std::sync::Arc<std::collections::HashMap<String, String>>,
    /// The current class and its known superclass chain.
    pub getlex_visible_static_owners: std::collections::HashSet<String>,
    /// Source-level aliases for namespace URIs declared in any movie ABC.
    pub namespace_aliases: std::collections::HashMap<String, String>,
    /// Fixed Adobe Flex QName indices whose lexical writes may explicitly use
    /// the mx_internal namespace imported by the class shell.
    pub private_qnames: std::sync::Arc<std::collections::HashSet<i32>>,
    pub mx_internal_qnames: std::sync::Arc<std::collections::HashSet<i32>>,
    pub file_private_getlex: Option<(i32, String)>,
    /// Decompiled bodies for anonymous `newfunction` items, keyed by ABC method index.
    pub functions: std::collections::HashMap<i32, FunctionRender>,
    /// `abc != null` marker for the implicit-coerce rules.
    pub is_as3: bool,
}

/// The body and lexical rendering context of an anonymous function.
#[derive(Clone)]
pub struct FunctionRender {
    pub activation: Vec<(String, String)>,
    pub params: String,
    pub return_type: String,
    pub body: Vec<It>,
    pub local_reg_names: std::collections::HashMap<i32, String>,
    pub this_class: Option<names::DottedChain>,
}

impl Default for RenderCtx {
    fn default() -> Self {
        RenderCtx {
            late_lexicals: Default::default(),
            local_reg_names: std::collections::HashMap::new(),
            slot_names: Default::default(),
            this_class: None,
            getlex_static_owners: Default::default(),
            getlex_visible_static_owners: std::collections::HashSet::new(),
            namespace_aliases: std::collections::HashMap::new(),
            private_qnames: Default::default(),
            mx_internal_qnames: Default::default(),
            file_private_getlex: None,
            functions: std::collections::HashMap::new(),
            is_as3: true,
        }
    }
}

impl RenderCtx {
    /// `localRegName`.
    pub fn local_reg_name(&self, reg: i32) -> String {
        if let Some(n) = self.local_reg_names.get(&reg) {
            return n.clone();
        }
        format!("_loc{reg}_")
    }
}

/// Variant tag for diagnostics.
pub fn variant_tag(it: &It) -> &'static str {
    match &it.borrow().k {
        K::Undefined | K::Null | K::Nan | K::DNan | K::This { .. } | K::Global => "value",
        K::Bool(_) => "Bool",
        K::Int(_) => "Int",
        K::Double(_) => "Double",
        K::Float(_) => "Float",
        K::Float4(_) => "Float4",
        K::Decimal(_) => "Decimal",
        K::Str { .. } => "Str",
        K::RegExp { .. } => "RegExp",
        K::XML { .. } => "XML",
        K::LocalReg { .. } => "LocalReg",
        K::NameSpace { .. } => "NameSpace",
        K::FullMultiname { .. } => "FullMultiname",
        K::GetLex { .. } => "GetLex",
        K::FindProperty { .. } => "FindProperty",
        K::FindDef { .. } => "FindDef",
        K::GetProperty { .. } => "GetProperty",
        K::SetProperty { .. } => "SetProperty",
        K::InitProperty { .. } => "InitProperty",
        K::SetSuper { .. } => "SetSuper",
        K::GetSuper { .. } => "GetSuper",
        K::DeleteProperty { .. } => "DeleteProperty",
        K::GetDescendants { .. } => "GetDescendants",
        K::GetSlot { .. } => "GetSlot",
        K::SetSlot { .. } => "SetSlot",
        K::CallProperty { .. } => "CallProperty",
        K::CallSuper { .. } => "CallSuper",
        K::Call { .. } => "Call",
        K::CallMethod { .. } => "CallMethod",
        K::CallStatic { .. } => "CallStatic",
        K::Construct { .. } => "Construct",
        K::ConstructProp { .. } => "ConstructProp",
        K::ConstructSuper { .. } => "ConstructSuper",
        K::InitVector { .. } => "InitVector",
        K::NewArray { .. } => "NewArray",
        K::NewObject { .. } => "NewObject",
        K::NewFunction { .. } => "NewFunction",
        K::NewActivation { .. } => "NewActivation",
        K::StoreNewActivation { .. } => "StoreNewActivation",
        K::HasNext { .. } => "HasNext",
        K::NextName { .. } => "NextName",
        K::NextValue { .. } => "NextValue",
        K::Coerce { .. } => "Coerce",
        K::Convert { .. } => "Convert",
        K::ApplyType { .. } => "ApplyType",
        K::Class { .. } => "Class",
        K::IncLocal { .. } => "IncLocal",
        K::DecLocal { .. } => "DecLocal",
        K::Increment => "Increment",
        K::Decrement => "Decrement",
        K::PostIncrement { .. } => "PostIncrement",
        K::PostDecrement { .. } => "PostDecrement",
        K::EscapeXAttr => "EscapeXAttr",
        K::EscapeXElem => "EscapeXElem",
        K::FilteredCheck { .. } => "FilteredCheck",
        K::SetLocal { .. } => "SetLocal",
        K::ReturnVoid => "ReturnVoid",
        K::ReturnValue => "ReturnValue",
        K::Throw => "Throw",
        K::TraitSlotConst { .. } => "TraitSlotConst",
        K::Unparsed { .. } => "Unparsed",
        K::With { .. } => "With",
        K::WithEnd { .. } => "WithEnd",
        K::WithObject { .. } => "WithObject",
        K::DefaultXMLNamespace { .. } => "DefaultXMLNamespace",
        K::AlchemyLoad { .. } => "AlchemyLoad",
        K::AlchemySignExtend { .. } => "AlchemySignExtend",
        K::AlchemyStore { .. } => "AlchemyStore",
        K::Declaration { .. } => "Declaration",
        K::Exception { .. } => "Exception",
        K::Filter { .. } => "Filter",
        K::ForEachIn { .. } => "ForEachIn",
        K::ForIn { .. } => "ForIn",
        K::Try { .. } => "Try",
        K::BinaryOp { .. } => "BinaryOp",
        K::UnaryOp { .. } => "UnaryOp",
        K::Parenthesis => "Parenthesis",
        K::True => "True",
        K::False => "False",
        K::Block { .. } => "Block",
        K::Break { .. } => "Break",
        K::Continue { .. } => "Continue",
        K::CommaExpression { .. } => "CommaExpression",
        K::Comment => "Comment",
        K::DocComment => "DocComment",
        K::Empty => "Empty",
        K::Default => "Default",
        K::Any => "Any",
        K::ScriptEnd => "ScriptEnd",
        K::Duplicate { .. } => "Duplicate",
        K::DuplicateSource { .. } => "DuplicateSource",
        K::If { .. } => "If",
        K::Label { .. } => "Label",
        K::Goto { .. } => "Goto",
        K::Pop { .. } => "Pop",
        K::Push { .. } => "Push",
        K::SetTemporary { .. } => "SetTemporary",
        K::Swap => "Swap",
        K::Temporary { .. } => "Temporary",
        K::Ternary { .. } => "Ternary",
        K::While { .. } => "While",
        K::UniversalLoop { .. } => "UniversalLoop",
        K::DoWhile { .. } => "DoWhile",
        K::For { .. } => "For",
        K::Switch { .. } => "Switch",
        K::Type { .. } => "Type",
        K::UnboundedType => "UnboundedType",
        K::TypeFunction => "TypeFunction",
        K::NotCompileTime => "NotCompileTime",
    }
}

/// `Helper.escapeActionScriptString`.
pub fn escape_action_script_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{c}' => out.push_str("\\f"),
            '\u{0}' => out.push_str("\\u0000"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn escape_regex_literal(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut backslashes = 0usize;
    for ch in pattern.chars() {
        match ch {
            '/' if backslashes % 2 == 0 => out.push_str("\\/"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
        if ch == '\\' {
            backslashes += 1;
        } else {
            backslashes = 0;
        }
    }
    out
}

/// `GraphTargetItem.appendTo` dispatch.
pub fn append_to(w: &mut Writer, it: &It, ctx: &RenderCtx) -> Result<(), RenderError> {
    let k = it.borrow();
    match &k.k {
        // ---- literals ----
        K::Undefined => {
            w.append("undefined");
        }
        K::Null => {
            w.append("null");
        }
        K::Nan => {
            w.append("NaN");
        }
        K::DNan => {
            w.append("Number.NaN");
        }
        K::Bool(b) => {
            w.append(if *b { "true" } else { "false" });
        }
        K::Int(v) => {
            w.append(&v.to_string());
        }
        K::Double(v) => {
            w.append(&ecma::number_to_string(*v));
        }
        K::Float(v) => {
            if v.is_finite() {
                w.append(&format!("{v}f"));
            } else {
                w.append(&format!("float({})", ecma::number_to_string(*v as f64)));
            }
        }
        K::Float4(v) => {
            w.append(&format!(
                "Vector.<Number>([{}, {}, {}, {}])",
                ecma::number_to_string(v[0] as f64),
                ecma::number_to_string(v[1] as f64),
                ecma::number_to_string(v[2] as f64),
                ecma::number_to_string(v[3] as f64)
            ));
        }
        K::Decimal(_) => {
            w.append("0");
        }
        K::Str { value, .. } => {
            w.append("\"");
            w.append(&escape_action_script_string(value));
            w.append("\"");
        }
        K::RegExp { pattern, modifier } => {
            w.append("/");
            w.append(&escape_regex_literal(pattern));
            w.append("/");
            w.append(modifier);
        }
        K::True => {
            w.append("true");
        }
        K::False => {
            w.append("false");
        }
        K::Any => {
            w.append("null");
        }
        K::Default => {
            w.append("default");
        }
        K::UnboundedType => {
            w.append("*");
        }
        K::TypeFunction => {
            w.append("Function");
        }
        K::This {
            class_name,
            show_class_name,
            ..
        } => {
            if *show_class_name {
                if let Some(cn) = class_name {
                    w.append(&cn.to_raw());
                } else {
                    w.append("this");
                }
            } else {
                w.append("this");
            }
        }
        K::Global => {
            // AS3 has no identifier for AVM2 getglobalscope. An unbound
            // Function called with a null receiver uses the global object.
            w.append("(function():Object { return this; }).call(null)");
        }
        // ---- locals ----
        K::LocalReg { reg, .. } => {
            w.append(&ctx.local_reg_name(*reg));
        }
        K::SetLocal {
            reg,
            compound_value,
            compound_operator,
            hide_value,
            ty,
            ..
        } => {
            w.append(&ctx.local_reg_name(*reg));
            if *hide_value {
            } else if let Some(op) = compound_operator {
                w.append(" ");
                w.append(op);
                w.append("= ");
                if let Some(cv) = compound_value {
                    append_to(w, cv, ctx)?;
                }
            } else {
                w.append(" = ");
                if let Some(v) = &it.borrow().value {
                    let value = ty
                        .as_ref()
                        .map_or_else(|| v.clone(), |target| set_type_coerce_value(v, target));
                    append_to(w, &value, ctx)?;
                }
            }
        }
        K::IncLocal { reg, .. } => {
            w.append(&ctx.local_reg_name(*reg));
            w.append("++");
        }
        K::DecLocal { reg, .. } => {
            w.append(&ctx.local_reg_name(*reg));
            w.append("--");
        }
        K::Temporary { temp } => {
            w.append(&format!("_temp_{temp}"));
        }
        K::SetTemporary {
            temp, declaration, ..
        } => {
            if *declaration {
                append_temporary_declaration(w, *temp, k.value.clone(), ctx)?;
            } else {
                w.append(&format!("_temp_{temp} = "));
                let value = k.value.as_ref().ok_or_else(|| {
                    RenderError::Broken(format!("temporary {temp} assignment has no value"))
                })?;
                append_to(w, value, ctx)?;
            }
        }
        // ---- operators ----
        K::BinaryOp {
            op, left, right, ..
        } => {
            let prec = op.precedence();
            // AVM2 permits comparisons between a String and a number or
            // array. Preserve the actual operand and the equality opcode:
            // pre-converting a nullable String to Number changes null == 0.
            let (widen_left, widen_right) = if matches!(op,
                BinOp::Eq | BinOp::Neq | BinOp::StrictEq | BinOp::StrictNeq |
                BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge)
            {
                let l = super::behav::return_type(left);
                let r = super::behav::return_type(right);
                let string = super::behav::type_string();
                let other = |ty: &It| is_numeric_type(Some(ty))
                    || super::behav::type_equals(ty, &super::behav::type_array());
                (super::behav::type_equals(&l, &string) && other(&r),
                 super::behav::type_equals(&r, &string) && other(&l))
            } else { (false, false) };
            let lp = left.borrow().precedence;
            if widen_left {
                w.append("((");
                append_to(w, left, ctx)?;
                w.append(") as Object)");
            } else if lp > prec || matches!(left.borrow().k, K::Ternary { .. }) {
                w.append("(");
                append_to(w, left, ctx)?;
                w.append(")");
            } else {
                append_to(w, left, ctx)?;
            }
            w.append(" ");
            w.append(op.operator());
            w.append(" ");
            let rp = right.borrow().precedence;
            if widen_right {
                w.append("((");
                append_to(w, right, ctx)?;
                w.append(") as Object)");
            } else if rp >= prec || matches!(right.borrow().k, K::Ternary { .. }) {
                w.append("(");
                append_to(w, right, ctx)?;
                w.append(")");
            } else if *op == BinOp::BitAnd {
                let hex_mask = match right.borrow().k {
                    K::Int(value) if matches!(value, 255 | 65535) => Some(value),
                    _ => None,
                };
                if let Some(value) = hex_mask {
                    w.append(&format!("0x{value:X}"));
                } else {
                    append_to(w, right, ctx)?;
                }
            } else {
                append_to(w, right, ctx)?;
            }
        }
        K::UnaryOp { op, .. } => match op {
            UnOp::Not => {
                let v = k.value.clone();
                let boolean_double_not = v.as_ref().and_then(|inner_not| {
                    let inner = {
                        let inner_not = inner_not.borrow();
                        if !matches!(inner_not.k, K::UnaryOp { op: UnOp::Not, .. }) {
                            return None;
                        }
                        inner_not.value.clone()?
                    };
                    let inner_type = super::behav::return_type(&inner);
                    super::behav::type_equals(&inner_type, &super::behav::type_boolean())
                        .then_some(inner)
                });
                if let Some(inner) = boolean_double_not {
                    append_to(w, &inner, ctx)?;
                } else {
                    w.append("!");
                    if let Some(v) = v {
                        let vp = v.borrow().precedence;
                        if vp > item::prec::UNARY {
                            w.append("(");
                            append_to(w, &v, ctx)?;
                            w.append(")");
                        } else {
                            append_to(w, &v, ctx)?;
                        }
                    }
                }
            }
            UnOp::Neg => {
                w.append("-");
                if let Some(v) = k.value.clone() {
                    let vp = v.borrow().precedence;
                    if vp > item::prec::UNARY {
                        w.append("(");
                        append_to(w, &v, ctx)?;
                        w.append(")");
                    } else {
                        append_to(w, &v, ctx)?;
                    }
                }
            }
            UnOp::BitNot => {
                w.append("~");
                if let Some(v) = k.value.clone() {
                    let vp = v.borrow().precedence;
                    if vp > item::prec::UNARY {
                        w.append("(");
                        append_to(w, &v, ctx)?;
                        w.append(")");
                    } else {
                        append_to(w, &v, ctx)?;
                    }
                }
            }
            UnOp::TypeOf => {
                w.append("typeof ");
                if let Some(v) = k.value.clone() {
                    append_to(w, &v, ctx)?;
                }
            }
            UnOp::UnPlus => {
                w.append("+");
                if let Some(v) = k.value.clone() {
                    append_to(w, &v, ctx)?;
                }
            }
            UnOp::PreIncrement => {
                w.append("++");
                if let Some(v) = k.value.clone() {
                    append_to(w, &v, ctx)?;
                }
            }
            UnOp::PreDecrement => {
                w.append("--");
                if let Some(v) = k.value.clone() {
                    append_to(w, &v, ctx)?;
                }
            }
        },
        K::Increment | K::Decrement => {
            let value = k.value.as_ref().ok_or_else(|| {
                RenderError::Broken("increment/decrement item has no value".to_string())
            })?;
            let op = if matches!(&k.k, K::Increment) {
                BinOp::Add
            } else {
                BinOp::Subtract
            };
            if value.borrow().precedence > op.precedence() {
                w.append("(");
                append_to(w, value, ctx)?;
                w.append(")");
            } else {
                append_to(w, value, ctx)?;
            }
            w.append(" ");
            w.append(op.operator());
            w.append(" 1");
        }
        K::PostIncrement { object, .. } => {
            append_to(w, object, ctx)?;
            w.append("++");
        }
        K::PostDecrement { object, .. } => {
            append_to(w, object, ctx)?;
            w.append("--");
        }
        K::Ternary {
            expression,
            on_true,
            on_false,
        } => {
            let prec = item::prec::CONDITIONAL;
            if let Some(unwrapped) = unwrap_double_not(expression) {
                append_to(w, &unwrapped, ctx)?;
            } else if expression.borrow().precedence >= prec {
                w.append("(");
                append_to(w, expression, ctx)?;
                w.append(")");
            } else {
                append_to(w, expression, ctx)?;
            }
            for (separator, arm) in [(" ? ", on_true), (" : ", on_false)] {
                w.append(separator);
                // FFDec TernarOpItem.appendTo parenthesizes nested
                // conditional and weaker-precedence arms.
                let arm_prec = arm.borrow().precedence;
                let wrap = arm_prec >= prec && arm_prec != item::prec::NOPRECEDENCE;
                if wrap {
                    w.append("(");
                }
                append_to(w, arm, ctx)?;
                if wrap {
                    w.append(")");
                }
            }
        }
        K::CommaExpression { commands } => {
            // `ThisAVM2Item` is a pure receiver placeholder in comma chains
            // left by stack recovery. FFDec omits it before the actual value.
            let commands: Vec<_> = commands
                .iter()
                .skip_while(|command| is_pure_this_placeholder(command))
                .collect();
            if commands.len() == 1 {
                append_to(w, commands[0], ctx)?;
                return Ok(());
            }
            w.append("(");
            let mut first = true;
            for c in commands {
                if !first {
                    w.append(", ");
                }
                first = false;
                append_to(w, c, ctx)?;
            }
            w.append(")");
        }
        // ---- multi-names / properties ----
        K::FullMultiname {
            name, ns, resolved, ..
        } => {
            // E4X selects attributes before resolving the namespace. A
            // runtime qualifier may itself be an expression (this.ttp).
            if let (Some(ns), None, Some(local)) =
                (ns, name, resolved.as_deref().and_then(|s| s.strip_prefix('@')))
            {
                w.append("@[new QName(");
                append_to(w, ns, ctx)?;
                w.append(",\"");
                w.append(&escape_action_script_string(local));
                w.append("\")]");
                return Ok(());
            }
            if let Some(ns) = ns {
                append_to(w, ns, ctx)?;
                w.append("::");
            }
            if let Some(n) = name {
                w.append("[");
                append_to(w, n, ctx)?;
                w.append("]");
            } else if let Some(r) = resolved {
                w.append(r);
            } else {
                w.append("§§multiname");
            }
        }
        K::NameSpace { uri, .. } => {
            if let Some(uri) = uri {
                if let Some(alias) = ctx.namespace_aliases.get(uri) {
                    w.append(alias);
                } else {
                    w.append("new Namespace(\"");
                    w.append(&escape_action_script_string(uri));
                    w.append("\")");
                }
            } else {
                w.append("§§namespace");
            }
        }
        K::FindProperty { prop } => {
            append_to(w, prop, ctx)?;
        }
        K::FindDef { .. } => {
            w.append("§§finddef");
        }
        K::Exception { name, .. } => {
            w.append(name);
        }
        K::GetLex { property_name, raw, .. } => {
            if let Some((qname, name)) = &ctx.file_private_getlex {
                if property_name == qname {
                    w.append(name);
                    return Ok(());
                }
            }
            // The file-level import binds the namespace, not its package.
            if raw == "mx.core.mx_internal" && !ctx.mx_internal_qnames.is_empty() {
                w.append("mx_internal");
                return Ok(());
            }
            let qualified = ctx
                .getlex_static_owners
                .get(raw)
                // Private QNames cannot resolve to another class's static member.
                .filter(|_| !ctx.private_qnames.contains(property_name))
                .filter(|owner| !is_visible_static_owner(owner, ctx))
                .map(|owner| format!("{owner}.{raw}"))
                .unwrap_or_else(|| raw.clone());
            let qualified = ctx
                .namespace_aliases
                .iter()
                .find_map(|(uri, alias)| {
                    let suffix = qualified.strip_prefix(uri)?;
                    suffix.starts_with('.').then(|| format!("{alias}{suffix}"))
                })
                .unwrap_or(qualified);
            if let Some(member) = current_class_getlex_member(&qualified, ctx) {
                w.append(member);
            } else if let Some(member) = visible_static_getlex_member(&qualified, ctx) {
                w.append(member);
            } else {
                w.append(&qualified);
            }
        }
        K::GetProperty {
            object,
            prop,
            is_static,
            ..
        } => {
            format_property(w, object.as_ref(), prop, ctx, *is_static)?;
        }
        K::SetProperty {
            object,
            prop,
            compound_value,
            compound_operator,
            is_static,
            ..
        } => {
            format_property(w, object.as_ref(), prop, ctx, *is_static)?;
            if let Some(op) = compound_operator {
                w.append(" ");
                w.append(op);
                w.append("= ");
                if let Some(cv) = compound_value {
                    append_to(w, cv, ctx)?;
                }
            } else {
                w.append(" = ");
                if let Some(v) = &it.borrow().value {
                    append_to(w, v, ctx)?;
                }
            }
        }
        K::InitProperty {
            object,
            prop,
            compound_value,
            compound_operator,
            is_static,
            ..
        } => {
            if is_mx_internal_lexical_initializer(object.as_ref(), prop, ctx) {
                w.append("mx_internal::");
            }
            format_property(w, object.as_ref(), prop, ctx, *is_static)?;
            if let Some(op) = compound_operator {
                w.append(" ");
                w.append(op);
                w.append("= ");
                if let Some(cv) = compound_value {
                    append_to(w, cv, ctx)?;
                }
            } else {
                w.append(" = ");
                if let Some(v) = &it.borrow().value {
                    append_to(w, v, ctx)?;
                }
            }
        }
        K::GetSuper { object, prop, .. } => {
            append_super_receiver(w, object, ctx)?;
            append_to(w, prop, ctx)?;
        }
        K::SetSuper {
            object,
            prop,
            compound_value,
            compound_operator,
            ..
        } => {
            append_super_receiver(w, object, ctx)?;
            append_to(w, prop, ctx)?;
            if let Some(op) = compound_operator {
                w.append(" ");
                w.append(op);
                w.append("= ");
                if let Some(cv) = compound_value {
                    append_to(w, cv, ctx)?;
                }
            } else {
                w.append(" = ");
                if let Some(v) = &it.borrow().value {
                    append_to(w, v, ctx)?;
                }
            }
        }
        K::DeleteProperty {
            object,
            prop,
            is_static,
        } => {
            w.append("delete ");
            format_property(w, Some(object), prop, ctx, *is_static)?;
        }
        K::GetDescendants {
            object, multiname, ..
        } => {
            let parens = object.borrow().precedence > item::prec::PRIMARY;
            if parens { w.append("("); }
            append_to(w, object, ctx)?;
            if parens { w.append(")"); }
            w.append("..");
            append_to(w, multiname, ctx)?;
        }
        K::GetSlot {
            slot_name,
            slot_object,
            ..
        } => {
            if let Some(n) = slot_name {
                if let Some(name) = ctx.slot_names.get(n) {
                    w.append(name);
                } else {
                    w.append(&format!("slot{n}"));
                }
            } else if let Some(o) = slot_object {
                append_to(w, o, ctx)?;
            } else {
                w.append("§§getslot");
            }
        }
        K::SetSlot {
            slot_name,
            slot_object,
            compound_value,
            compound_operator,
            ty,
            ..
        } => {
            if let Some(n) = slot_name {
                if let Some(name) = ctx.slot_names.get(n) {
                    w.append(name);
                } else {
                    w.append(&format!("slot{n}"));
                }
            } else if let Some(o) = slot_object {
                append_to(w, o, ctx)?;
            } else {
                w.append("§§setslot");
            }
            if let Some(op) = compound_operator {
                w.append(" ");
                w.append(op);
                w.append("= ");
                if let Some(cv) = compound_value {
                    append_to(w, cv, ctx)?;
                }
            } else {
                w.append(" = ");
                if let Some(v) = &it.borrow().value {
                    let value = ty
                        .as_ref()
                        .map_or_else(|| v.clone(), |target| set_type_coerce_value(v, target));
                    append_to(w, &value, ctx)?;
                }
            }
        }
        // ---- calls ----
        K::CallProperty {
            receiver,
            prop,
            args,
            is_void,
            is_static,
            ..
        } => {
            if *is_void {
                // still rendered as a call; the void-ness only affects stack
            }
            format_property(w, Some(receiver), prop, ctx, *is_static)?;
            w.space_before_call_parenthesis(args.len());
            w.append("(");
            append_args(w, args, ctx)?;
            w.append(")");
        }
        K::CallSuper {
            receiver,
            multiname,
            args,
            ..
        } => {
            append_super_receiver(w, receiver, ctx)?;
            append_to(w, multiname, ctx)?;
            w.space_before_call_parenthesis(args.len());
            w.append("(");
            append_args(w, args, ctx)?;
            w.append(")");
        }
        K::Call {
            function,
            args,
            ..
        } => {
            // CallAVM2Item.appendTo: the AVM2 receiver supplies the call's
            // this value. Property selection is already in the callee.
            let parens = function.borrow().precedence > item::prec::PRIMARY
                || matches!(function.borrow().k, K::NewFunction { .. });
            if parens {
                w.append("(");
            }
            append_to(w, function, ctx)?;
            if parens {
                w.append(")");
            }
            w.space_before_call_parenthesis(args.len());
            w.append("(");
            append_args(w, args, ctx)?;
            w.append(")");
        }
        K::CallMethod {
            receiver,
            method_name,
            args,
        } => {
            if let Some(r) = receiver {
                append_to(w, r, ctx)?;
                w.append(".");
            }
            w.append(method_name);
            w.space_before_call_parenthesis(args.len());
            w.append("(");
            append_args(w, args, ctx)?;
            w.append(")");
        }
        K::CallStatic {
            receiver,
            method_name,
            args,
        } => {
            append_to(w, receiver, ctx)?;
            w.append(".");
            w.append(method_name);
            w.space_before_call_parenthesis(args.len());
            w.append("(");
            append_args(w, args, ctx)?;
            w.append(")");
        }
        K::Construct { object, args } => {
            if append_xml_literal(w, object, args, ctx)? { return Ok(()); }
            w.append("new ");
            let grouped = object.borrow().precedence > item::prec::PRIMARY;
            if grouped { w.append("("); }
            append_to(w, object, ctx)?;
            if grouped { w.append(")"); }
            w.space_before_call_parenthesis(args.len());
            w.append("(");
            append_args(w, args, ctx)?;
            w.append(")");
        }
        K::ConstructProp {
            object,
            prop,
            args,
            is_static,
            ..
        } => {
            if append_xml_literal(w, prop, args, ctx)? { return Ok(()); }
            w.append("new ");
            format_property(w, Some(object), prop, ctx, *is_static)?;
            w.space_before_call_parenthesis(args.len());
            w.append("(");
            append_args(w, args, ctx)?;
            w.append(")");
        }
        K::ConstructSuper { object, args } => {
            w.append("super");
            w.space_before_call_parenthesis(args.len());
            w.append("(");
            append_super_args(w, args, ctx)?;
            w.append(")");
            let _ = object;
        }
        K::NewArray { values } => {
            w.append("[");
            append_args(w, values, ctx)?;
            w.append("]");
        }
        K::InitVector { subtype, args } => {
            w.append("new Vector.<");
            append_to(w, subtype, ctx)?;
            w.append(">(");
            append_args(w, args, ctx)?;
            w.append(")");
        }
        K::NewObject { pairs } => {
            w.append("{");
            let single_line = pairs.len() < 2;
            if !single_line {
                w.new_line();
                w.indent();
            }
            for (index, (k2, v)) in pairs.iter().enumerate() {
                if index > 0 {
                    w.append(",");
                    w.new_line();
                }
                // Object literal keys are names, not general expressions.
                // AVM2 converts numeric keys to strings before newobject;
                // AS3 already does this for a numeric literal in key position.
                let numeric_key = {
                    let key = k2.borrow();
                    match &key.k {
                        K::Convert { ty } | K::Coerce { ty }
                            if super::behav::type_equals(ty, &super::behav::type_string()) =>
                            key.value.clone().filter(|v| matches!(v.borrow().k, K::Int(_) | K::Double(_))),
                        _ => None,
                    }
                };
                append_to(w, numeric_key.as_ref().unwrap_or(k2), ctx)?;
                w.append(":");
                if matches!(v.borrow().k, K::Ternary { .. }) {
                    w.append("(");
                    append_to(w, v, ctx)?;
                    w.append(")");
                } else {
                    append_to(w, v, ctx)?;
                }
            }
            if !single_line {
                w.new_line();
                w.unindent();
            }
            w.append("}");
        }
        K::NewFunction { method_index, function_name, .. } => {
            if let Some(function) = ctx.functions.get(method_index) {
                w.append("function");
                if !function_name.is_empty() {
                    w.append(" ");
                    w.append(function_name);
                }
                w.append("(");
                w.append(&function.params);
                w.append("):");
                w.append(&function.return_type);
                w.start_block();
                let function_ctx = RenderCtx {
                    late_lexicals: Default::default(),
                    local_reg_names: function.local_reg_names.clone(),
                    slot_names: ctx.slot_names.clone(),
                    this_class: function.this_class.clone(),
                    getlex_static_owners: ctx.getlex_static_owners.clone(),
                    getlex_visible_static_owners: ctx.getlex_visible_static_owners.clone(),
                    namespace_aliases: ctx.namespace_aliases.clone(),
                    file_private_getlex: ctx.file_private_getlex.clone(),
                    private_qnames: ctx.private_qnames.clone(),
                    mx_internal_qnames: ctx.mx_internal_qnames.clone(),
                    functions: ctx.functions.clone(),
                    is_as3: ctx.is_as3,
                };
                for (name, ty) in &function.activation {
                    w.append(&format!("var {name}:{ty};"));
                    w.new_line();
                }
                graph_to_string(&function.body, w, &function_ctx)?;
                w.end_block();
            } else {
                w.append(&format!("§§function(method#{method_index})"));
            }
        }
        K::NewActivation { .. } => {
            w.append("§§newactivation");
        }
        // StoreNewActivationAVM2Item is analysis metadata only in FFDec;
        // its appendTo adds method highlight data and emits no source text.
        K::StoreNewActivation { .. } => {}
        // ---- casts / conversions ----
        K::Coerce { ty } => {
            if let Some(v) = k.value.clone() {
                // Distribute coerce_s over a conditional. Only the chosen
                // operand executes and null keeps its coerce_s semantics.
                if super::behav::type_equals(ty, &super::behav::type_string()) {
                    if let K::Ternary { expression, on_true, on_false } = &v.borrow().k {
                        if [on_true, on_false].iter().any(|arm| display_primitive_coerce(arm, ty)) {
                            let cast = |arm: &It| item::mk(K::Coerce { ty: ty.clone() },
                                None, None, item::prec::PRIMARY, Some(arm.clone()));
                            let branch = item::mk(K::Ternary {
                                expression: expression.clone(),
                                on_true: cast(on_true),
                                on_false: cast(on_false),
                            }, k.src, k.ls, v.borrow().precedence, None);
                            return append_to(w, &branch, ctx);
                        }
                    }
                }
                // Array(x) allocates an array. A verifier coerce to Array
                // checks the value and throws on an incompatible primitive.
                if !is_implicit_reference_coerce(&v, ty)
                    && super::behav::type_equals(ty, &super::behav::type_named("Array"))
                    && super::behav::type_equals(&super::behav::return_type(&v), &super::behav::type_boolean())
                {
                    w.append("(function(value:*):Array { return value; })(");
                    append_to(w, &v, ctx)?;
                    w.append(")");
                } else if !is_implicit_reference_coerce(&v, ty) && display_primitive_coerce(&v, ty) {
                    append_to(w, ty, ctx)?;
                    w.append("(");
                    append_to(w, &v, ctx)?;
                    w.append(")");
                } else {
                    append_to(w, &v, ctx)?;
                }
            } else {
                append_to(w, ty, ctx)?;
                w.append("()");
            }
        }
        K::Convert { ty } => {
            if let Some(v) = k.value.clone() {
                let display = if super::behav::type_equals(ty, &super::behav::type_string()) {
                    // convert_s stringifies null and undefined, unlike coerce_s.
                    // A statically String value can still be null.
                    !matches!(&v.borrow().k, K::Str { .. })
                } else {
                    display_primitive_coerce(&v, ty)
                };
                if display {
                    append_to(w, ty, ctx)?;
                    w.append("(");
                    append_to(w, &v, ctx)?;
                    w.append(")");
                } else {
                    append_to(w, &v, ctx)?;
                }
            } else {
                append_to(w, ty, ctx)?;
                w.append("()");
            }
        }
        K::ApplyType { object, params } => {
            append_to(w, object, ctx)?;
            w.append(".<");
            append_args(w, params, ctx)?;
            w.append(">");
        }
        K::Class {
            class_name_as_str, ..
        } => {
            if let Some(cn) = class_name_as_str {
                w.append(&cn.to_raw());
            } else {
                w.append("§§class");
            }
        }
        K::Type { full_type_name, .. } => {
            let type_name = full_type_name.to_raw();
            w.append(if type_name == "--UNKNOWN--" {
                "*"
            } else {
                &type_name
            });
        }
        K::Filter { collection, expression } => {
            append_to(w, collection, ctx)?;
            w.append(".(");
            append_to(w, expression, ctx)?;
            w.append(")");
        }
        K::FilteredCheck { object } => {
            append_to(w, object, ctx)?;
            w.append(" is §filtered");
        }
        K::EscapeXAttr => {
            w.append("§§escapexattr");
        }
        K::EscapeXElem => {
            w.append("§§escapexelem");
        }
        K::Declaration {
            assignment,
            ty,
            show_value,
            ..
        } => {
            let reg = match &assignment.borrow().k {
                K::SetLocal { reg, .. } => Some(*reg),
                _ => None,
            };
            w.append("var ");
            if let Some(reg) = reg {
                w.append(&ctx.local_reg_name(reg));
            } else {
                return Err(RenderError::Broken(
                    "local declaration does not wrap SetLocal".to_string(),
                ));
            }
            w.append(":");
            // The verifier's global receiver type has no AS3 declaration.
            if let Some(ty) = ty.as_ref().filter(|t| !(ctx.this_class.is_none()
                && super::behav::type_equals(t, &super::behav::type_named("global")))) {
                append_to(w, ty, ctx)?;
            } else {
                w.append("*");
            }
            if *show_value {
                let value = assignment.borrow().value.clone();
                w.append(" = ");
                if let Some(value) = value {
                    let set_local_type = match &assignment.borrow().k {
                        K::SetLocal { ty, .. } => ty.clone(),
                        _ => None,
                    };
                    let target = set_local_type.as_ref().or(ty.as_ref());
                    let value = target.map_or(value.clone(), |target| {
                        set_type_coerce_value(&value, target)
                    });
                    append_to(w, &value, ctx)?;
                }
            }
        }
        K::HasNext { index, obj } => {
            append_to(w, index, ctx)?;
            w.append(" < ");
            append_to(w, obj, ctx)?;
            w.append(".length");
        }
        K::NextName { index, obj, .. } | K::NextValue { index, obj, .. } => {
            append_to(w, obj, ctx)?;
            w.append("[");
            append_to(w, index, ctx)?;
            w.append("]");
        }
        K::Parenthesis => {
            if let Some(v) = k.value.clone() {
                w.append("(");
                append_to(w, &v, ctx)?;
                w.append(")");
            }
        }
        K::Pop { resolved_value, .. } => match resolved_value {
            Some(v) => append_to(w, v, ctx)?,
            None => {
                w.append("§§pop()");
            }
        },
        K::Push { .. } => {
            if let Some(v) = k.value.clone() {
                append_to(w, &v, ctx)?;
            }
        }
        K::Duplicate { temp } => {
            if *temp == 0 {
                append_zero_duplicate(w, "§§dup", k.value.as_ref(), ctx)?;
            } else {
                w.append(&format!("_temp_{temp}"));
            }
        }
        K::DuplicateSource { temp, declaration } => {
            if *temp == 0 {
                append_zero_duplicate(w, "§§dupsrc", k.value.as_ref(), ctx)?;
            } else if *declaration {
                append_temporary_declaration(w, *temp, k.value.clone(), ctx)?;
            } else {
                w.append(&format!("_temp_{temp}"));
            }
        }
        K::Swap => {
            w.append("§§swap");
        }
        K::Unparsed { value } => {
            w.append(value);
        }
        K::WithObject { scope } => {
            append_to(w, scope, ctx)?;
        }
        K::WithEnd { .. } => {}
        K::Comment | K::DocComment | K::Empty | K::NotCompileTime => {}
        // statements are handled by append_statement
        K::ReturnValue
        | K::ReturnVoid
        | K::Throw
        | K::If { .. }
        | K::While { .. }
        | K::UniversalLoop { .. }
        | K::DoWhile { .. }
        | K::For { .. }
        | K::ForIn { .. }
        | K::ForEachIn { .. }
        | K::Switch { .. }
        | K::Try { .. }
        | K::Block { .. }
        | K::Break { .. }
        | K::Continue { .. }
        | K::Label { .. }
        | K::Goto { .. }
        | K::ScriptEnd
        | K::With { .. }
        | K::TraitSlotConst { .. }
        | K::AlchemyLoad { .. }
        | K::AlchemySignExtend { .. }
        | K::AlchemyStore { .. }
        | K::DefaultXMLNamespace { .. }
        | K::XML { .. } => return Err(RenderError::Unsupported(variant_tag(it))),
    }
    Ok(())
}

/// AVM2 temporary declarations unwrap aliases of the same temporary so the
/// initializer evaluates the original expression instead of reading itself.
fn append_temporary_declaration(
    w: &mut Writer,
    temp: i32,
    mut value: Option<It>,
    ctx: &RenderCtx,
) -> Result<(), RenderError> {
    let mut seen = std::collections::HashSet::new();
    while let Some(current) = value.as_ref() {
        if item::temp_index(current) != Some(temp) {
            break;
        }
        if !seen.insert(Rc::as_ptr(current) as usize) {
            return Err(RenderError::Broken(format!(
                "cyclic temporary {temp} initializer"
            )));
        }
        let next = current.borrow().value.clone();
        value = next;
    }
    w.append(&format!("var _temp_{temp}:*"));
    if let Some(value) = value {
        w.append(" = ");
        append_to(w, &value, ctx)?;
    }
    Ok(())
}

fn append_zero_duplicate(
    w: &mut Writer,
    marker: &str,
    value: Option<&It>,
    ctx: &RenderCtx,
) -> Result<(), RenderError> {
    let value = value.ok_or_else(|| RenderError::Broken(format!("{marker} has no value")))?;
    w.append(marker);
    w.append("(");
    append_to(w, value, ctx)?;
    w.append(")");
    Ok(())
}

fn append_super_receiver(
    w: &mut Writer,
    receiver: &It,
    ctx: &RenderCtx,
) -> Result<(), RenderError> {
    // ASC caches this in a register for read-modify-write on super.
    let underlying = item::through_duplicate(&item::through_register(receiver));
    if !matches!(
        underlying.borrow().k,
        K::This { .. } | K::FindProperty { .. }
    ) {
        append_to(w, receiver, ctx)?;
        w.append(".");
    }
    w.append("super.");
    Ok(())
}

/// FFDec CoerceAVM2Item.isDowncast excludes Object and also treats &&
/// / || and ternaries as any-typed when coercing to a reference type.
/// This rule does not apply to Convert or explicit class calls.
fn is_implicit_reference_coerce(value: &It, ty: &It) -> bool {
    let target = match &ty.borrow().k {
        K::Type { full_type_name, .. } => full_type_name.to_raw(),
        _ => return false,
    };
    match target.as_str() {
        "Object" => true,
        "*" | "Boolean" | "Number" | "float" | "int" | "uint" | "String" => false,
        _ => matches!(
            &item::not_coerced(value).borrow().k,
            K::BinaryOp {
                op: BinOp::And | BinOp::Or,
                ..
            } | K::Ternary { .. }
        ),
    }
}

/// FFDec omits primitive conversions that ActionScript performs implicitly.
/// Custom class casts are only shown when a concrete source type can be
/// compared with the target; an unbounded value is not enough to establish a
/// downcast in FFDec's `CoerceAVM2Item.isDowncast` path.
fn display_primitive_coerce(value: &It, ty: &It) -> bool {
    let type_name = |it: &It| match &it.borrow().k {
        K::Type { full_type_name, .. } => full_type_name.to_raw(),
        K::UnboundedType => "*".to_string(),
        _ => String::new(),
    };
    let target = type_name(ty);
    let source_type = super::behav::return_type(value);
    let source = type_name(&source_type);
    let source_is_unknown = matches!(source_type.borrow().k, K::UnboundedType)
        || super::behav::type_equals(&source_type, &super::behav::type_unknown());
    if target == "Number" && source_is_unknown && is_dimension_property_read(value) {
        return true;
    }
    if !target.is_empty() && target == source {
        return false;
    }
    match target.as_str() {
        "*" => false,
        "String" => super::behav::needs_string_conversion(value, &source),
        "Boolean" => {
            source != "Boolean" || matches!(&value.borrow().k, K::BinaryOp { op: BinOp::In, .. })
        }
        "Number" => !matches!(source.as_str(), "int" | "Number" | "uint"),
        "float" => !matches!(source.as_str(), "int" | "float" | "uint"),
        "int" => source != "int",
        "uint" => {
            if source == "int" {
                !matches!(&value.borrow().k, K::Int(n) if *n >= 0)
            } else {
                source != "uint"
            }
        }
        // FFDec's class-downcast path does not resolve null to a class.
        _ => !source_is_unknown && !source.is_empty() && source != "null",
    }
}

/// FFDec `SetTypeIns.handleSetCoerce` removes conversions only for its two
/// explicit cases; known equal source and destination types keep the node.
pub(crate) fn set_type_coerce_value(value: &It, target: &It) -> It {
    let inner = {
        let value_borrow = value.borrow();
        if matches!(&value_borrow.k, K::Convert { ty }
            if super::behav::type_equals(ty, &super::behav::type_string()))
        {
            // Typed stores do not imply convert_s for an unbounded operand.
            return value.clone();
        }
        if !matches!(value_borrow.k, K::Coerce { .. } | K::Convert { .. }) {
            return value.clone();
        }
        let Some(inner) = value_borrow.value.clone() else {
            return value.clone();
        };
        inner
    };

    if matches!(inner.borrow().k, K::Ternary { .. })
        && super::behav::type_equals(target, &super::behav::type_string())
    {
        return value.clone();
    }
    let inner_type = super::behav::return_type(&inner);
    // Preserve explicit Number conversions for dynamically typed display
    // dimensions. FFDec resolves those player-global reads more specifically
    // than this engine's local type information does.
    let inner_type_is_unknown = matches!(inner_type.borrow().k, K::UnboundedType)
        || super::behav::type_equals(&inner_type, &super::behav::type_unknown());
    if super::behav::type_equals(target, &super::behav::type_number())
        && inner_type_is_unknown
        && is_dimension_property_read(&inner)
    {
        return value.clone();
    }

    let conversion_type = super::behav::return_type(value);
    // `SetTypeIns.handleSetCoerce` removes a conversion here only when the
    // operand type is exactly UNBOUNDED. UNKNOWN is a distinct FFDec type and
    // keeps explicit `int(...)` / `uint(...)` conversions in the source.
    let source_type_is_unbounded = matches!(inner_type.borrow().k, K::UnboundedType);
    if super::behav::type_equals(target, &conversion_type)
        && source_type_is_unbounded
        && !matches!(target.borrow().k, K::UnboundedType)
    {
        return inner;
    }

    if (super::behav::type_equals(target, &super::behav::type_int())
        || super::behav::type_equals(target, &super::behav::type_uint()))
        && super::behav::type_equals(&inner_type, &super::behav::type_number())
    {
        return inner;
    }

    value.clone()
}

fn is_dimension_property_read(value: &It) -> bool {
    let value = super::item::not_coerced(value);
    let (owner, property) = match &value.borrow().k {
        K::GetProperty {
            object: Some(owner),
            prop,
            ..
        } => (owner.clone(), prop.clone()),
        _ => return false,
    };
    let owner_type = super::behav::return_type(&owner);
    if !matches!(owner_type.borrow().k, K::UnboundedType)
        && !super::behav::type_equals(&owner_type, &super::behav::type_unknown())
    {
        return false;
    }
    let property = property.borrow();
    matches!(
        &property.k,
        K::FullMultiname {
            resolved: Some(name),
            ..
        } if matches!(name.rsplit('.').next(), Some("width" | "height"))
    )
}

// ConstructIns.walkXML + XMLAVM2Item.appendTo. Keep ordinary string
// constructors intact unless escape instructions identify interpolation.
fn append_xml_literal(
    w: &mut Writer, target: &It, args: &[It], ctx: &RenderCtx,
) -> Result<bool, RenderError> {
    let [arg] = args else { return Ok(false) };
    let is_xml = |it: &It| matches!(&it.borrow().k,
        K::FullMultiname { resolved: Some(name), name: None, ns: None, .. } if name == "XML");
    let constructor = match &target.borrow().k {
        K::GetLex { raw, .. } => raw == "XML",
        K::GetProperty { object: Some(obj), prop, .. } =>
            matches!(obj.borrow().k, K::FindProperty { .. }) && is_xml(prop),
        _ => is_xml(target),
    };
    if !constructor { return Ok(false); }
    let mut pending = vec![arg.clone()];
    let mut pieces = Vec::new();
    let mut interpolated = false;
    while let Some(it) = pending.pop() {
        let node = it.borrow();
        match &node.k {
            K::BinaryOp { op: BinOp::Add, left, right, .. } => {
                pending.push(right.clone());
                pending.push(left.clone());
            }
            K::EscapeXElem | K::EscapeXAttr => {
                if node.value.is_none() { return Ok(false); }
                interpolated = true;
                pieces.push(it.clone());
            }
            _ => pieces.push(it.clone()),
        }
    }
    if !interpolated || !matches!(&pieces[0].borrow().k, K::Str { value, .. } if value.starts_with('<')) {
        return Ok(false);
    }
    let attr = |i| pieces.get(i).is_some_and(|it: &It| matches!(it.borrow().k, K::EscapeXAttr));
    for (i, part) in pieces.iter().enumerate() {
        let node = part.borrow();
        if let K::Str { value, .. } = &node.k {
            let mut text = value.as_str();
            if i>0 && attr(i-1) { text = text.strip_prefix('"').unwrap_or(text); }
            if attr(i+1) { text = text.strip_suffix('"').unwrap_or(text); }
            w.append(text);
        } else {
            let value = match node.k {
                K::EscapeXElem | K::EscapeXAttr => node.value.as_ref().unwrap(),
                _ => part,
            };
            w.append("{");
            append_to(w, value, ctx)?;
            w.append("}");
        }
    }
    Ok(true)
}

fn append_args(w: &mut Writer, args: &[It], ctx: &RenderCtx) -> Result<(), RenderError> {
    for (i, a) in args.iter().enumerate() {
        if i > 0 {
            w.allow_wrap_here();
            w.append(",");
        }
        append_to(w, a, ctx)?;
    }
    Ok(())
}

/// A static member used as an explicit base-constructor argument retains its
/// owning class qualifier in FFDec output, even when that owner is the current
/// class.
fn append_super_args(w: &mut Writer, args: &[It], ctx: &RenderCtx) -> Result<(), RenderError> {
    for (index, arg) in args.iter().enumerate() {
        if index > 0 {
            w.allow_wrap_here();
            w.append(",");
        }
        let source = item::through_duplicate(arg);
        let current_class_member = ctx.this_class.as_ref().and_then(|class| {
            let short_name = class.last();
            let source = source.borrow();
            match &source.k {
                K::GetLex { raw, .. } => {
                    let short = format!("{short_name}.");
                    let full = format!("{}.", class.to_raw());
                    raw.strip_prefix(&short)
                        .or_else(|| raw.strip_prefix(&full))
                        .map(|member| (short_name.to_string(), member.to_string()))
                }
                K::GetProperty {
                    object: Some(owner),
                    prop,
                    ..
                } => {
                    let owner = item::through_duplicate(owner);
                    let owner_raw = match &owner.borrow().k {
                        K::GetLex { raw, .. } => Some(raw.clone()),
                        _ => None,
                    }?;
                    if owner_raw.rsplit('.').next() != Some(short_name) {
                        return None;
                    }
                    let property_name = match &prop.borrow().k {
                        K::FullMultiname {
                            resolved: Some(name),
                            ..
                        } => Some(name.clone()),
                        _ => None,
                    }?;
                    Some((
                        short_name.to_string(),
                        property_name.rsplit('.').next()?.to_string(),
                    ))
                }
                _ => None,
            }
        });
        if let Some((class_name, member)) = current_class_member {
            w.append(&class_name);
            w.append(".");
            w.append(&member);
        } else {
            append_to(w, arg, ctx)?;
        }
    }
    Ok(())
}

/// `AVM2Item.formatProperty` for the non-empty object forms.
// FFDec's AVM2Item.formatProperty passes lexical FindProperty writes
// through FullMultinameAVM2Item's custom-QName path. The namespace alias
// below is also imported by the FD class shell for this exact Adobe URI.
// Do not alter runtime multinames, explicit receivers, or other namespaces.
fn is_mx_internal_lexical_initializer(
    object: Option<&It>,
    prop: &It,
    ctx: &RenderCtx,
) -> bool {
    let fixed_qname = |prop: &It| match &prop.borrow().k {
        K::FullMultiname { mn, name: None, ns: None, .. } => Some(*mn),
        _ => None,
    };
    let Some(mn) = fixed_qname(prop) else {
        return false;
    };
    if !ctx.mx_internal_qnames.contains(&mn)
        || ctx.local_reg_names.values().any(|name| name == "mx_internal")
    {
        return false;
    }
    object.is_some_and(|object| {
        let object = item::through_duplicate(object);
        let found = match &object.borrow().k {
            K::FindProperty { prop } => fixed_qname(prop),
            _ => None,
        };
        found == Some(mn)
    })
}

fn format_property(
    w: &mut Writer,
    object: Option<&It>,
    property: &It,
    ctx: &RenderCtx,
    is_static: bool,
) -> Result<(), RenderError> {
    let current_class_static_owner =
        is_static && object.is_some_and(|object| is_current_class_static_owner(object, ctx));
    let empty = if let Some(obj) = object {
        let od = item::through_duplicate(obj);
        let mut empty =
            current_class_static_owner || matches!(&od.borrow().k, K::FindProperty { .. });
        if !empty {
            let prec = obj.borrow().precedence;
            if prec > item::prec::PRIMARY || matches!(&obj.borrow().k, K::Int(_)) {
                w.append("(");
                append_to(w, obj, ctx)?;
                w.append(")");
            } else {
                let before = w.len();
                append_to(w, obj, ctx)?;
                if before == w.len() {
                    empty = true;
                }
            }
        }
        empty
    } else {
        true
    };
    if empty {
        // `getShadowedTraitQualifier`-less path: bare property name
        append_to(w, property, ctx)?;
    } else {
        // Literal member names that are not AS3 identifiers need indexed
        // access. Do not interpret a qualified name as a string key.
        if let K::FullMultiname { name: None, ns: None, resolved: Some(key), .. } = &property.borrow().k {
            if !key.is_empty() && (key.contains(' ') || key.bytes().all(|c| c.is_ascii_digit()))
                && key.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '$'))
            {
                w.append(&format!("[\"{key}\"]"));
                return Ok(());
            }
        }
        let runtime_name_without_ns = matches!(
            &property.borrow().k,
            K::FullMultiname {
                name: Some(_),
                ns: None,
                ..
            }
        );
        if !runtime_name_without_ns {
            w.append(".");
        }
        append_to(w, property, ctx)?;
    }
    Ok(())
}

/// FFDec omits the class qualifier when a method accesses a static member on
/// its own class. Keep explicit qualifiers for other classes and instance
/// properties.
fn is_current_class_static_owner(object: &It, ctx: &RenderCtx) -> bool {
    let Some(current_class) = ctx.this_class.as_ref() else {
        return false;
    };
    // FFDec keeps the explicit qualifier for package classes in these
    // accesses, while a default-package class member is emitted bare.
    if current_class.to_raw().contains('.') {
        return false;
    }
    let receiver = item::through_duplicate(object);
    let receiver = receiver.borrow();
    let raw = match &receiver.k {
        K::GetLex { raw, .. } => raw,
        _ => return false,
    };
    raw == current_class.last() || raw == &current_class.to_raw()
}

/// `getlex` may already contain the class qualifier in its multiname text.
/// FFDec omits that prefix for members of a default-package class.
fn current_class_getlex_member<'a>(raw: &'a str, ctx: &RenderCtx) -> Option<&'a str> {
    let current_class = ctx.this_class.as_ref()?;
    let class_name = current_class.to_raw();
    if class_name.contains('.') {
        return None;
    }
    raw.strip_prefix(&format!("{class_name}."))
}

fn is_visible_static_owner(owner: &str, ctx: &RenderCtx) -> bool {
    let owner = owner.replace(':', ".");
    let simple_owner = owner.rsplit('.').next().unwrap_or(&owner);
    ctx.getlex_visible_static_owners.iter().any(|visible| {
        let normalized_visible = visible.replace(':', ".");
        normalized_visible == owner
            || (!normalized_visible.contains('.') && normalized_visible == simple_owner)
    })
}

fn visible_static_getlex_member<'a>(raw: &'a str, ctx: &RenderCtx) -> Option<&'a str> {
    let (owner, member) = raw.rsplit_once('.')?;
    is_visible_static_owner(owner, ctx).then_some(member)
}

// ---------------------------------------------------------------------------
// Statements: `toStringSemicoloned`

/// `GraphTargetItem.needsSemicolon` (default true).
fn needs_semicolon(it: &It) -> bool {
    !matches!(
        &it.borrow().k,
        K::If { .. }
            | K::While { .. }
            | K::UniversalLoop { .. }
            | K::DoWhile { .. }
            | K::For { .. }
            | K::ForIn { .. }
            | K::ForEachIn { .. }
            | K::Switch { .. }
            | K::Try { .. }
            | K::Block { .. }
            | K::Label { .. }
            | K::With { .. }
            | K::ScriptEnd
            | K::Empty
            | K::StoreNewActivation { .. }
            | K::Comment
            | K::DocComment
    )
}

/// `GraphTargetItem.toStringSemicolonized`. dispatched through an `Act`
/// snapshot so the item borrow never spans a recursive render.
pub fn append_statement(w: &mut Writer, it: &It, ctx: &RenderCtx) -> Result<(), RenderError> {
    append_statement_with_following(w, it, ctx, &[], &[])
}

fn append_statement_with_following(
    w: &mut Writer,
    it: &It,
    ctx: &RenderCtx,
    following: &[It],
    loop_carried_reads: &[It],
) -> Result<(), RenderError> {
    if !ctx.late_lexicals.is_empty() {
        let mut pending = Vec::new();
        let mut strict_write = None;
        match &it.borrow().k {
            K::If { expression, .. } => pending.push(expression.clone()),
            K::SetProperty { object, prop, .. } => {
                if object.as_ref().is_some_and(|o| matches!(o.borrow().k, K::FindProperty { .. })) {
                    if let K::FullMultiname { mn, .. } = prop.borrow().k {
                        strict_write = ctx.late_lexicals.get(&mn);
                    }
                }
                pending.push(it.clone());
            }
            K::DeleteProperty { .. } | K::SetLocal { .. } => pending.push(it.clone()),
            _ => {}
        }
        let mut visited = std::collections::HashSet::new();
        let mut dynamic = strict_write.is_some();
        while let Some(node) = pending.pop() {
            if !visited.insert(std::rc::Rc::as_ptr(&node)) { continue; }
            if matches!(&node.borrow().k, K::GetLex { property_name, .. }
                if ctx.late_lexicals.contains_key(property_name)) {
                dynamic = true;
                break;
            }
            pending.extend(super::behav::sub_items(&node));
        }
        if dynamic {
            // ASC retains lexical reads inside a dynamic scope. A write alone
            // would use non-strict findproperty, so require resolution before
            // evaluating its RHS. A dynamic property on this does not
            // establish that findpropstrict can resolve a lexical name.
            w.append("with ({})");
            w.new_line();
            w.append("{");
            w.new_line();
            w.indent();
            if let Some(key) = strict_write {
                w.append(&format!("{key};"));
                w.new_line();
            }
            append_statement_inner(w, it, ctx, following, loop_carried_reads)?;
            w.new_line();
            w.unindent();
            w.append("}");
            return Ok(());
        }
    }
    append_statement_inner(w, it, ctx, following, loop_carried_reads)
}

fn append_statement_inner(
    w: &mut Writer, it: &It, ctx: &RenderCtx, following: &[It], loop_carried_reads: &[It],
) -> Result<(), RenderError> {
    enum Act {
        If {
            expr: It,
            on_true: Vec<It>,
            on_false: Vec<It>,
        },
        While {
            expression: Vec<It>,
            commands: Vec<It>,
        },
        Universal(Vec<It>),
        DoWhile {
            commands: Vec<It>,
            expression: Vec<It>,
        },
        For {
            first: Vec<It>,
            expression: Option<It>,
            fin: Vec<It>,
            commands: Vec<It>,
        },
        ForIn {
            each: bool,
            iterator: It,
            collection: It,
            commands: Vec<It>,
        },
        Try {
            try_commands: Vec<It>,
            catch_names: Vec<String>,
            catch_types: Vec<String>,
            catch_commands: Vec<Vec<It>>,
            finally_commands: Vec<It>,
        },
        Switch {
            loop_id: i32,
            switched_object: Option<It>,
            case_values: Vec<It>,
            case_commands: Vec<Vec<It>>,
            values_mapping: Vec<i32>,
            label_used: bool,
        },
        BlockS(Vec<Vec<It>>),
        BreakS {
            is_script_end: bool,
        },
        ContinueS,
        Label(String),
        Goto {
            label_name: Option<String>,
            target_commands: Vec<It>,
        },
        Return(Option<It>),
        ReturnVoidS,
        ThrowS(Option<It>),
        EmptyS,
        With {
            scope: It,
            items: Vec<It>,
        },
        Expr,
    }
    let act = {
        let k = it.borrow();
        match &k.k {
            K::If {
                expression,
                on_true,
                on_false,
                ..
            } => Act::If {
                expr: expression.clone(),
                on_true: on_true.clone(),
                on_false: on_false.clone(),
            },
            K::While {
                expression,
                commands,
                ..
            } => Act::While {
                expression: expression.clone(),
                commands: commands.clone(),
            },
            K::UniversalLoop { commands, .. } => Act::Universal(commands.clone()),
            K::DoWhile {
                commands,
                expression,
                ..
            } => Act::DoWhile {
                commands: commands.clone(),
                expression: expression.clone(),
            },
            K::For {
                first_commands,
                expression,
                final_commands,
                commands,
                ..
            } => Act::For {
                first: first_commands.clone(),
                expression: expression.clone(),
                fin: final_commands.clone(),
                commands: commands.clone(),
            },
            K::ForEachIn {
                iterator,
                collection,
                commands,
                ..
            } => Act::ForIn {
                each: true,
                iterator: iterator.clone(),
                collection: collection.clone(),
                commands: commands.clone(),
            },
            K::ForIn {
                iterator,
                collection,
                commands,
                ..
            } => Act::ForIn {
                each: false,
                iterator: iterator.clone(),
                collection: collection.clone(),
                commands: commands.clone(),
            },
            K::Try {
                try_commands,
                catch_names,
                catch_types,
                catch_commands,
                finally_commands,
                ..
            } => Act::Try {
                try_commands: try_commands.clone(),
                catch_names: catch_names.clone(),
                catch_types: catch_types.clone(),
                catch_commands: catch_commands.clone(),
                finally_commands: finally_commands.clone(),
            },
            K::Switch {
                loop_id,
                switched_object,
                case_values,
                case_commands,
                values_mapping,
                label_used,
                ..
            } => Act::Switch {
                loop_id: *loop_id,
                switched_object: switched_object.clone(),
                case_values: case_values.clone(),
                case_commands: case_commands.clone(),
                values_mapping: values_mapping.clone(),
                label_used: *label_used,
            },
            K::Block { subs } => Act::BlockS(subs.clone()),
            K::Break { is_script_end, .. } => Act::BreakS {
                is_script_end: *is_script_end,
            },
            K::Continue { .. } => Act::ContinueS,
            K::Label { label_name } => Act::Label(label_name.clone()),
            K::Goto {
                label_name,
                target_commands,
            } => Act::Goto {
                label_name: label_name.clone(),
                target_commands: target_commands.clone(),
            },
            K::ReturnValue => Act::Return(k.value.clone()),
            K::ReturnVoid => Act::ReturnVoidS,
            K::Throw => Act::ThrowS(k.value.clone()),
            K::ScriptEnd | K::Empty | K::Comment | K::DocComment => Act::EmptyS,
            K::With { scope, items } => Act::With {
                scope: scope.clone(),
                items: items.clone(),
            },
            _ => Act::Expr,
        }
    };
    match act {
        Act::If {
            expr,
            on_true,
            on_false,
        } => {
            let mut expr = expr;
            let mut if_branch = on_true;
            let mut else_branch = on_false;
            if if_branch.is_empty() {
                if else_branch.is_empty() {
                    let inner = {
                        let eb = expr.borrow();
                        match &eb.k {
                            K::UnaryOp { op: UnOp::Not, .. } => eb.value.clone(),
                            _ => None,
                        }
                    };
                    if let Some(v) = inner {
                        expr = v;
                    }
                } else {
                    expr = super::graph::invert_item(&expr);
                    if_branch = else_branch;
                    else_branch = Vec::new();
                }
            }
            w.append("if");
            w.append("(");
            if let Some(unwrapped) = unwrap_double_not(&expr) {
                append_to(w, &unwrapped, ctx)?;
            } else {
                append_to(w, &expr, ctx)?;
            }
            w.append(")");
            // AS3 var declarations are function scoped. A register first
            // assigned in the true arm can be reused in the false arm even
            // when the two assignments have disjoint bytecode lifetimes.
            let mut sibling_reads = loop_carried_reads.to_vec();
            sibling_reads.extend(else_branch.iter().cloned());
            append_block_with_following(w, &if_branch, ctx, following, &sibling_reads)?;
            if !else_branch.is_empty() {
                let else_if =
                    else_branch.len() == 1 && matches!(&else_branch[0].borrow().k, K::If { .. });
                w.new_line();
                w.append("else");
                if else_if {
                    w.append(" ");
                    append_statement_with_following(
                        w,
                        &else_branch[0],
                        ctx,
                        following,
                        loop_carried_reads,
                    )?;
                } else {
                    append_block_with_following(
                        w,
                        &else_branch,
                        ctx,
                        following,
                        loop_carried_reads,
                    )?;
                }
            }
            Ok(())
        }
        Act::While {
            expression,
            commands,
        } => {
            w.append("while");
            w.append("(");
            append_bool_expr(w, &expression, ctx)?;
            w.append(")");
            let mut loop_following = expression;
            loop_following.extend_from_slice(following);
            let mut loop_reads = loop_carried_reads.to_vec();
            loop_reads.extend(commands.iter().cloned());
            append_block_with_following(w, &commands, ctx, &loop_following, &loop_reads)
        }
        // UniversalLoopItem extends WhileItem with expression=[TrueItem]
        // (UniversalLoopItem.java), so it renders as `while(true)`.
        Act::Universal(commands) => {
            w.append("while");
            w.append("(");
            w.append("true");
            w.append(")");
            let mut loop_reads = loop_carried_reads.to_vec();
            loop_reads.extend(commands.iter().cloned());
            append_block_with_following(w, &commands, ctx, following, &loop_reads)
        }
        Act::DoWhile {
            commands,
            expression,
        } => {
            w.append("do");
            let mut loop_following = expression.clone();
            loop_following.extend_from_slice(following);
            let mut loop_reads = loop_carried_reads.to_vec();
            loop_reads.extend(commands.iter().cloned());
            append_block_with_following(w, &commands, ctx, &loop_following, &loop_reads)?;
            w.new_line();
            w.append("while");
            w.append("(");
            append_bool_expr(w, &expression, ctx)?;
            w.append(")");
            Ok(())
        }
        Act::For {
            first,
            expression,
            fin,
            commands,
        } => {
            w.append("for");
            w.append("(");
            let mut p = 0;
            for c in &first {
                if matches!(&c.borrow().k, K::Empty) {
                    continue;
                }
                if p > 0 {
                    w.append(",");
                }
                append_to(w, c, ctx)?;
                p += 1;
            }
            w.append("; ");
            if let Some(e) = &expression {
                append_to(w, e, ctx)?;
            }
            w.append("; ");
            let mut p = 0;
            for c in &fin {
                if matches!(&c.borrow().k, K::Empty) {
                    continue;
                }
                if p > 0 {
                    w.append(",");
                }
                append_to(w, c, ctx)?;
                p += 1;
            }
            w.append(")");
            let mut loop_following = expression.clone().into_iter().collect::<Vec<_>>();
            loop_following.extend(fin.iter().cloned());
            loop_following.extend_from_slice(following);
            let mut loop_reads = loop_carried_reads.to_vec();
            loop_reads.extend(commands.iter().cloned());
            append_block_with_following(w, &commands, ctx, &loop_following, &loop_reads)
        }
        Act::ForIn {
            each,
            iterator,
            collection,
            commands,
        } => {
            w.append(if each { "for each" } else { "for" });
            w.append("(");
            append_to(w, &iterator, ctx)?;
            w.append(" in ");
            append_to(w, &collection, ctx)?;
            w.append(")");
            let mut loop_reads = loop_carried_reads.to_vec();
            loop_reads.extend(commands.iter().cloned());
            append_block_with_following(w, &commands, ctx, following, &loop_reads)
        }
        Act::Try {
            try_commands,
            catch_names,
            catch_types,
            catch_commands,
            finally_commands,
        } => {
            w.append("try");
            append_block_with_following(w, &try_commands, ctx, following, loop_carried_reads)?;
            for (index, commands) in catch_commands.iter().enumerate() {
                w.new_line();
                w.append("catch");
                if w.fmt.space_before_catch_parentheses {
                    w.append(" ");
                }
                w.append("(");
                w.append(
                    catch_names
                        .get(index)
                        .map(String::as_str)
                        .unwrap_or("_loc_e_"),
                );
                w.append(":");
                w.append(catch_types.get(index).map(String::as_str).unwrap_or("*"));
                w.append(")");
                append_block_with_following(w, commands, ctx, following, loop_carried_reads)?;
            }
            if !finally_commands.is_empty() {
                w.new_line();
                w.append("finally");
                append_block_with_following(
                    w,
                    &finally_commands,
                    ctx,
                    following,
                    loop_carried_reads,
                )?;
            }
            Ok(())
        }
        Act::Switch {
            loop_id,
            switched_object,
            case_values,
            case_commands,
            values_mapping,
            label_used,
        } => {
            if label_used {
                w.append(&format!("loop{loop_id}:"));
                w.new_line();
            }
            w.append("switch");
            if w.fmt.space_before_switch_parentheses {
                w.append(" ");
            }
            w.append("(");
            if let Some(object) = switched_object {
                append_to(w, &object, ctx)?;
            } else {
                w.append("§§switch");
            }
            w.append(")");
            if w.fmt.begin_block_on_new_line {
                w.new_line();
            } else {
                w.append(" ");
            }
            w.append("{").new_line();
            w.indent();
            let last_case_with_statements = case_commands.iter().rposition(|commands| {
                commands
                    .iter()
                    .any(|command| !matches!(command.borrow().k, K::Empty))
            });
            for (case_index, commands) in case_commands.iter().enumerate() {
                for (value_index, value) in case_values.iter().enumerate() {
                    if values_mapping.get(value_index).copied() != Some(case_index as i32) {
                        continue;
                    }
                    let is_default = matches!(&value.borrow().k, K::Default);
                    // A default label with no statements still dispatches
                    // into the next case when it falls through.
                    if is_default
                        && last_case_with_statements.is_none_or(|last| case_index > last)
                        && commands
                            .iter()
                            .all(|command| matches!(command.borrow().k, K::Empty))
                    {
                        continue;
                    }
                    if !is_default {
                        w.append("case ");
                    }
                    append_to(w, value, ctx)?;
                    w.append(":");
                    w.new_line();
                }
                w.indent();
                let last_statement = commands
                    .iter()
                    .rposition(|command| !matches!(command.borrow().k, K::Empty));
                for (command_index, command) in commands.iter().enumerate() {
                    if matches!(&command.borrow().k, K::Empty) {
                        continue;
                    }
                    if Some(command_index) == last_statement
                        && matches!(
                            &command.borrow().k,
                            K::Break { loop_id: break_loop, is_script_end: true }
                                if *break_loop == loop_id as i64
                        )
                    {
                        w.append("break;");
                        w.new_line();
                        continue;
                    }
                    if Some(case_index) == last_case_with_statements
                        && Some(command_index) == last_statement
                        && matches!(
                            &command.borrow().k,
                            K::Break { loop_id: break_loop, is_script_end: false }
                                if *break_loop == loop_id as i64
                        )
                    {
                        continue;
                    }
                    append_statement_with_following(
                        w,
                        command,
                        ctx,
                        following,
                        loop_carried_reads,
                    )?;
                    w.new_line();
                }
                w.unindent();
            }
            w.unindent();
            w.append("}");
            Ok(())
        }
        Act::BlockS(subs) => {
            for sub in &subs {
                append_block_with_following(w, sub, ctx, following, loop_carried_reads)?;
            }
            Ok(())
        }
        Act::BreakS { is_script_end } => {
            w.append(if is_script_end { "return" } else { "break" });
            w.append(";");
            Ok(())
        }
        Act::ContinueS => {
            w.append("continue;");
            Ok(())
        }
        Act::Label(name) => {
            w.append(&name);
            w.append(":");
            Ok(())
        }
        Act::Goto {
            label_name,
            target_commands,
        } => {
            if target_commands.is_empty() {
                w.append(&format!(
                    "\u{00a7}\u{00a7}goto({})",
                    label_name.as_deref().unwrap_or("null")
                ));
            } else {
                if let Some(label_name) = label_name {
                    w.append(&label_name);
                    w.append(":");
                    w.new_line();
                }
                for c in &target_commands {
                    append_statement_with_following(w, c, ctx, following, loop_carried_reads)?;
                    w.new_line();
                }
            }
            Ok(())
        }
        Act::Return(v) => {
            w.append("return ");
            if let Some(v) = v {
                append_to(w, &v, ctx)?;
            }
            w.append(";");
            Ok(())
        }
        Act::ReturnVoidS => {
            w.append("return;");
            Ok(())
        }
        Act::ThrowS(v) => {
            w.append("throw ");
            if let Some(v) = v {
                append_to(w, &v, ctx)?;
            }
            w.append(";");
            Ok(())
        }
        Act::EmptyS => Ok(()),
        Act::With { scope, items } => {
            w.append("with (");
            append_to(w, &scope, ctx)?;
            w.append(")");
            append_block_with_following(w, &items, ctx, following, loop_carried_reads)
        }
        Act::Expr => {
            if let Some(reg) = statement_local_increment(it) {
                w.append(&ctx.local_reg_name(reg));
                w.append("++");
            } else {
                append_to(w, it, ctx)?;
            }
            if needs_semicolon(it) {
                w.append(";");
            }
            Ok(())
        }
    }
}

fn append_bool_expr(w: &mut Writer, expression: &[It], ctx: &RenderCtx) -> Result<(), RenderError> {
    let mut first = true;
    for (i, e) in expression.iter().enumerate() {
        if matches!(&e.borrow().k, K::Empty) {
            continue;
        }
        if !first {
            w.append(", ");
        }
        first = false;
        let _ = i;
        if let Some(rendered) = unwrap_double_not(e) {
            append_to(w, &rendered, ctx)?;
        } else {
            append_to(w, e, ctx)?;
        }
    }
    Ok(())
}

/// Double negation has no effect in an ActionScript boolean condition. FFDec
/// omits it for conditions even when the expression's inferred type is unknown.
fn unwrap_double_not(expression: &It) -> Option<It> {
    let inner = {
        let first = expression.borrow();
        if !matches!(first.k, K::UnaryOp { op: UnOp::Not, .. }) {
            return None;
        }
        first.value.clone()?
    };
    let inner = inner.borrow();
    if matches!(inner.k, K::UnaryOp { op: UnOp::Not, .. }) {
        inner.value.clone()
    } else {
        None
    }
}

/// `GraphTextWriter.startBlock` follows CodeFormatting's brace placement.
pub fn append_block(w: &mut Writer, commands: &[It], ctx: &RenderCtx) -> Result<(), RenderError> {
    append_block_with_following(w, commands, ctx, &[], &[])
}

fn append_block_with_following(
    w: &mut Writer,
    commands: &[It],
    ctx: &RenderCtx,
    outer_following: &[It],
    loop_carried_reads: &[It],
) -> Result<(), RenderError> {
    let collapsed = collapse_return_local(commands);
    let commands = collapsed.as_deref().unwrap_or(commands);
    if w.fmt.begin_block_on_new_line {
        w.new_line();
        w.append("{");
    } else {
        w.append(" {");
    }
    w.new_line();
    w.indent();
    for (index, c) in commands.iter().enumerate() {
        let mut following = commands[index + 1..].to_vec();
        following.extend_from_slice(outer_following);
        if matches!(&c.borrow().k, K::Empty | K::ScriptEnd)
            || is_noop_local_assignment(c, ctx)
            || is_dead_local_assignment(c, &following, loop_carried_reads)
        {
            continue;
        }
        append_statement_with_following(w, c, ctx, &following, loop_carried_reads)?;
        w.new_line();
    }
    w.unindent();
    w.append("}");
    Ok(())
}

/// `Graph.graphToString` (orig 5623).
pub fn graph_to_string(
    tree: &[It],
    writer: &mut Writer,
    ctx: &RenderCtx,
) -> Result<(), RenderError> {
    let collapsed = collapse_return_local(tree);
    let tree = collapsed.as_deref().unwrap_or(tree);
    let mut last_new_line = true;
    let mut tsize = tree.len();
    if !tree.is_empty() && matches!(&tree[tree.len() - 1].borrow().k, K::ScriptEnd) {
        tsize -= 1;
    }
    for i in 0..tsize {
        let ti = &tree[i];
        if matches!(&ti.borrow().k, K::Empty)
            || is_noop_local_assignment(ti, ctx)
            || is_dead_local_assignment(ti, &tree[i + 1..tsize], &[])
        {
            continue;
        }
        if !last_new_line {
            writer.new_line();
        }
        append_statement_with_following(writer, ti, ctx, &tree[i + 1..tsize], &[])?;
        writer.new_line();
        last_new_line = false;
        let _ = i;
        last_new_line = true;
    }
    Ok(())
}

/// FFDec removes a compiler-generated local when its sole observable use is
/// the immediately following return. Keep this deliberately narrow: moving
/// the initializer into the return is safe only when no earlier expression
/// can observe the local (including through a closure).
fn collapse_return_local(tree: &[It]) -> Option<Vec<It>> {
    let return_index = tree
        .iter()
        .rposition(|item| !matches!(item.borrow().k, K::Empty | K::ScriptEnd))?;
    let returned = tree.get(return_index)?.borrow();
    if !matches!(returned.k, K::ReturnValue) {
        return None;
    }
    let return_value = returned.value.clone()?;
    let reg = match return_value.borrow().k {
        K::LocalReg { reg, .. } => reg,
        _ => return None,
    };
    let return_src = returned.src;
    let return_ls = returned.ls;
    let return_precedence = returned.precedence;
    drop(returned);

    let declaration_index = tree[..return_index]
        .iter()
        .rposition(|item| !matches!(item.borrow().k, K::Empty | K::ScriptEnd))?;
    let declaration = tree[declaration_index].borrow();
    if let K::SetLocal {
        reg: assigned_reg,
        compound_value: Some(right),
        compound_operator: Some(operator),
        ty: assigned_type,
        ..
    } = &declaration.k
    {
        let return_type = match &return_value.borrow().k {
            K::LocalReg { ty, .. } => ty.clone(),
            _ => None,
        };
        let local_type = assigned_type.as_ref().or(return_type.as_ref());
        let is_string_local = local_type.is_some_and(|ty| {
            matches!(
                &ty.borrow().k,
                K::Type { full_type_name, .. } if full_type_name.to_raw() == "String"
            )
        });
        if *assigned_reg == reg
            && operator == "+"
            && is_string_local
            && !tree[..declaration_index]
                .iter()
                .any(|item| contains_closure_capture(item, reg))
        {
            let expression = item::mk(
                K::BinaryOp {
                    op: BinOp::Add,
                    left: return_value.clone(),
                    right: right.clone(),
                    coerce_left: None,
                    coerce_right: None,
                },
                None,
                None,
                BinOp::Add.precedence(),
                None,
            );
            let returned = item::mk(
                K::ReturnValue,
                return_src,
                return_ls,
                return_precedence,
                Some(expression),
            );
            drop(declaration);
            let mut collapsed = tree.to_vec();
            collapsed.remove(declaration_index);
            collapsed[return_index - 1] = returned;
            return Some(collapsed);
        }
    }
    let K::Declaration {
        assignment,
        ty,
        show_value: true,
        ..
    } = &declaration.k
    else {
        return None;
    };
    let assignment = assignment.clone();
    let declaration_type = ty.clone();
    drop(declaration);

    let (assigned_reg, assigned_value, assigned_type) = {
        let assignment = assignment.borrow();
        let K::SetLocal {
            reg,
            ty,
            hide_value: false,
            ..
        } = &assignment.k
        else {
            return None;
        };
        (*reg, assignment.value.clone()?, ty.clone())
    };
    if assigned_reg != reg || contains_local_register(&assigned_value, reg) {
        return None;
    }

    // A closure created before the declaration could capture the register.
    if tree[..declaration_index]
        .iter()
        .any(|item| contains_local_register(item, reg))
    {
        return None;
    }

    let target_type = assigned_type.or(declaration_type);
    let explicit_integer_convert = matches!(
        &assigned_value.borrow().k,
        K::Convert { ty }
            if super::behav::type_equals(ty, &super::behav::type_int())
                || super::behav::type_equals(ty, &super::behav::type_uint())
    );
    let assigned_value = if explicit_integer_convert {
        assigned_value
    } else {
        target_type.as_ref().map_or(assigned_value.clone(), |ty| {
            set_type_coerce_value(&assigned_value, ty)
        })
    };
    let return_item = item::mk(
        K::ReturnValue,
        return_src,
        return_ls,
        return_precedence,
        Some(assigned_value),
    );
    let mut collapsed = tree.to_vec();
    collapsed.remove(declaration_index);
    collapsed[return_index - 1] = return_item;
    Some(collapsed)
}

fn contains_local_register(root: &It, reg: i32) -> bool {
    let mut pending = vec![root.clone()];
    let mut seen = std::collections::HashSet::new();
    while let Some(item) = pending.pop() {
        let address = Rc::as_ptr(&item) as usize;
        if !seen.insert(address) {
            continue;
        }
        if matches!(item.borrow().k, K::LocalReg { reg: found, .. } if found == reg) {
            return true;
        }
        pending.extend(super::behav::sub_items(&item));
    }
    false
}

fn contains_closure_capture(root: &It, reg: i32) -> bool {
    let mut pending = vec![root.clone()];
    let mut seen = std::collections::HashSet::new();
    while let Some(item) = pending.pop() {
        let address = Rc::as_ptr(&item) as usize;
        if !seen.insert(address) {
            continue;
        }
        let is_function = matches!(item.borrow().k, K::NewFunction { .. });
        if is_function && contains_local_register(&item, reg) {
            return true;
        }
        pending.extend(super::behav::sub_items(&item));
    }
    false
}

/// FFDec prints numeric local assignments of the form `x = x + 1` as `x++`.
/// This rewrite is limited to standalone statements so it cannot change the
/// value observed by a surrounding expression.
fn statement_local_increment(item: &It) -> Option<i32> {
    let (reg, value, target_type) = {
        let borrowed = item.borrow();
        let K::SetLocal {
            reg,
            compound_operator: None,
            hide_value: false,
            ty,
            ..
        } = &borrowed.k
        else {
            return None;
        };
        (*reg, borrowed.value.clone()?, ty.clone())
    };
    let expression = super::item::not_coerced_no_dup(&value);
    let (left, right) = {
        let borrowed = expression.borrow();
        match &borrowed.k {
            K::Increment => (
                super::item::not_coerced_no_dup(borrowed.value.as_ref()?),
                None,
            ),
            K::BinaryOp {
                op: BinOp::Add,
                left,
                right,
                ..
            } => (
                super::item::not_coerced_no_dup(left),
                Some(super::item::not_coerced_no_dup(right)),
            ),
            _ => return None,
        }
    };
    let (left_reg, left_type) = {
        let borrowed = left.borrow();
        let K::LocalReg { reg, ty, .. } = &borrowed.k else {
            return None;
        };
        (*reg, ty.clone())
    };
    if left_reg != reg
        || !(is_numeric_type(target_type.as_ref()) || is_numeric_type(left_type.as_ref()))
        || right.as_ref().is_some_and(|right| !is_one_literal(right))
    {
        return None;
    }
    Some(reg)
}

fn is_numeric_type(ty: Option<&It>) -> bool {
    ty.is_some_and(|ty| {
        matches!(
            &ty.borrow().k,
            K::Type { full_type_name, .. }
                if matches!(full_type_name.to_raw().as_str(), "int" | "uint" | "Number")
        )
    })
}

fn is_one_literal(item: &It) -> bool {
    match &item.borrow().k {
        K::Int(1) => true,
        K::Double(value) => *value == 1.0,
        K::Float(value) => *value == 1.0,
        _ => false,
    }
}

fn is_noop_local_assignment(item: &It, ctx: &RenderCtx) -> bool {
    let borrowed = item.borrow();
    match &borrowed.k {
        K::SetLocal {
            reg,
            compound_operator: None,
            ..
        } => borrowed.value.as_ref().is_some_and(|value| match &value.borrow().k {
            K::LocalReg { reg: source, .. } => source == reg,
            K::Exception { name, .. } => ctx.local_reg_name(*reg) == *name,
            _ => false,
        }),
        K::SetSlot {
            slot_name: Some(slot),
            compound_operator: None,
            ..
        } => borrowed.value.as_ref().is_some_and(|value| {
            matches!(&value.borrow().k, K::Exception { name, .. } if ctx.slot_names.get(slot) == Some(name))
        }),
        _ => false,
    }
}

/// A local assignment can be omitted when its value is a side-effect-free
/// local/literal/compiler temporary, or when it was moved unchanged into a
/// following enumeration-loop header. Never drop a value read that may invoke
/// a getter.
fn is_dead_local_assignment(item: &It, following: &[It], loop_carried_reads: &[It]) -> bool {
    let (reg, value, is_declaration) = {
        let borrowed = item.borrow();
        match &borrowed.k {
            K::SetLocal {
                reg,
                compound_value: None,
                compound_operator: None,
                hide_value: false,
                ..
            } => (*reg, borrowed.value.clone(), false),
            K::Declaration {
                assignment,
                show_value,
                ..
            } => {
                let assignment = assignment.borrow();
                let K::SetLocal {
                    reg,
                    compound_value: None,
                    compound_operator: None,
                    hide_value: false,
                    ..
                } = &assignment.k
                else {
                    return false;
                };
                (
                    *reg,
                    if *show_value {
                        assignment.value.clone()
                    } else {
                        None
                    },
                    true,
                )
            }
            _ => return false,
        }
    };
    if reg == 0 {
        return false;
    }
    if following
        .iter()
        .any(|later| contains_local_register(later, reg) || contains_closure_capture(later, reg))
        || loop_carried_reads.iter().any(|later| {
            contains_local_register(later, reg) || contains_closure_capture(later, reg)
        })
    {
        return false;
    }
    // The initial value can be dead while the declaration is still
    // needed to bind a later write whose RHS must be evaluated.
    if is_declaration
        && following
            .iter()
            .chain(loop_carried_reads)
            // The surrounding loop's read set can contain this declaration.
            // Its initializer is not a *later* write requiring the binding.
            .any(|later| contains_effectful_local_write(later, reg, item))
    {
        return false;
    }
    let Some(value) = value else {
        return true;
    };
    is_pure_local_value(&value)
        || following
            .iter()
            .find(|later| !matches!(later.borrow().k, K::Empty | K::ScriptEnd))
            .is_some_and(|later| {
                let borrowed = later.borrow();
                match &borrowed.k {
                    K::ForEachIn { collection, .. } | K::ForIn { collection, .. } => {
                        is_same_enumeration_source(&value, collection)
                    }
                    _ => false,
                }
            })
}

/// Structural equality alone does not prove that two getter calls denote
/// the same evaluation. Allow the exact same IR value, or a clone from the
/// same bytecode instruction, ignoring only AVM2's no-op coerce_a wrapper.
fn is_same_enumeration_source(value: &It, collection: &It) -> bool {
    fn strip_coerce_any(item: &It) -> It {
        let mut current = item.clone();
        loop {
            let next = {
                let borrowed = current.borrow();
                match &borrowed.k {
                    K::Coerce { ty } if matches!(ty.borrow().k, K::UnboundedType) => {
                        borrowed.value.clone()
                    }
                    _ => None,
                }
            };
            match next {
                Some(next) => current = next,
                None => return current,
            }
        }
    }

    let value = strip_coerce_any(value);
    let collection = strip_coerce_any(collection);
    Rc::ptr_eq(&value, &collection)
        || (value.borrow().src.is_some()
            && value.borrow().src == collection.borrow().src
            && super::equal::value_equals(&value, &collection))
}

fn contains_effectful_local_write(root: &It, reg: i32, current: &It) -> bool {
    let mut pending = vec![root.clone()];
    let mut seen = std::collections::HashSet::new();
    while let Some(item) = pending.pop() {
        if Rc::ptr_eq(&item, current) || !seen.insert(Rc::as_ptr(&item)) {
            continue;
        }
        // A declaration split off from an assignment expression shares
        // that exact SetLocal. Even a literal assignment needs its binding
        // when the expression itself supplies a live value.
        if matches!(&current.borrow().k, K::Declaration { assignment, show_value: false, .. }
            if Rc::ptr_eq(assignment, &item)) {
            return true;
        }
        let keeps_binding = {
            let borrowed = item.borrow();
            match &borrowed.k {
                // A store inside a comma expression is printed even if
                // its result is unused. Keep its outer declaration in scope.
                K::CommaExpression { commands } => commands.iter().any(|cmd| {
                    matches!(&cmd.borrow().k, K::SetLocal { reg: found, hide_value: false, .. }
                        if *found == reg)
                }),
                // Switch cases render their direct statements without the
                // block dead-store pass. Even a literal store needs its name.
                K::Switch { case_commands, .. } => case_commands.iter().flatten().any(|cmd| {
                    matches!(&cmd.borrow().k, K::SetLocal { reg: found, hide_value: false, .. }
                        if *found == reg)
                }),
                K::SetLocal {
                    reg: found,
                    compound_operator,
                    compound_value,
                    hide_value: false,
                    ..
                } if *found == reg => {
                    compound_operator.is_some()
                        || compound_value.is_some()
                        || borrowed
                            .value
                            .as_ref()
                            .is_some_and(|value| !is_pure_local_value(value))
                }
                K::IncLocal { reg: found, .. } | K::DecLocal { reg: found, .. } => *found == reg,
                _ => false,
            }
        };
        if keeps_binding {
            return true;
        }
        pending.extend(super::behav::sub_items(&item));
    }
    false
}

fn is_pure_local_value(item: &It) -> bool {
    let borrowed = item.borrow();
    match borrowed.k {
        K::LocalReg { .. }
        | K::Undefined
        | K::Null
        | K::Bool(_)
        | K::Int(_)
        | K::Double(_)
        | K::Float(_)
        | K::Float4(_)
        | K::Decimal(_)
        | K::Str { .. }
        | K::This { .. }
        | K::Exception { .. }
        | K::Temporary { .. } => true,
        K::Coerce { .. } | K::Convert { .. } | K::Parenthesis | K::Push { .. } => {
            borrowed.value.as_ref().is_some_and(is_pure_local_value)
        }
        _ => false,
    }
}

fn is_pure_this_placeholder(item: &It) -> bool {
    let borrowed = item.borrow();
    match borrowed.k {
        K::This { .. } => true,
        K::Push { .. } | K::Parenthesis => borrowed
            .value
            .as_ref()
            .is_some_and(is_pure_this_placeholder),
        K::LocalReg { reg: 0, .. } => true,
        _ => false,
    }
}

/// Convenience: render a method body's item tree to source text.
pub fn body_to_source(tree: &[It], ctx: &RenderCtx) -> Result<String, RenderError> {
    let mut w = Writer::new(super::writer::Formatting::default(), 1);
    graph_to_string(tree, &mut w, ctx)?;
    Ok(w.to_string())
}

/// Shared helper used by tests: the item's operator precedence name.
pub fn binop_text(op: BinOp) -> &'static str {
    op.operator()
}

thread_local! {
    static _SCRATCH: RefCell<Vec<Rc<()>>> = const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
mod try_render_tests {
    use super::*;

    #[test]
    fn call_receiver_is_not_a_property_qualifier() {
        let make = |kind| item::mk(kind, None, None, item::prec::PRIMARY, None);
        let call = make(K::Call {
            function: make(K::LocalReg {
                reg: 5,
                computed_value: None,
                ty: None,
                computed_result: None,
                is_ct: false,
            }),
            receiver: Some(make(K::Global)),
            args: vec![make(K::Int(1))],
        });
        assert_eq!(body_to_source(&[call], &RenderCtx::default()).unwrap(),
                   "   _loc5_(1);\r\n");
    }

    #[test]
    fn runtime_attribute_uses_qname_without_changing_regular_members() {
        let make = |k| item::mk(k, None, None, item::prec::PRIMARY, None);
        for (raw, expected) in [
            ("@code", r#"@[new QName(ns,"code")];"#),
            ("code", "ns::code;"),
        ] {
            let prop = make(K::FullMultiname {
                mn: 1, name: None, property: true, resolved: Some(raw.into()),
                ns: Some(make(K::GetLex {
                    property_name: 2, raw: "ns".into(), ty: None, call_ty: None, is_static: false,
                })),
            });
            assert_eq!(body_to_source(&[prop], &RenderCtx::default()).unwrap().trim(), expected);
        }
    }

    #[test]
    fn action_script_strings_escape_apostrophes_like_ffdec() {
        assert_eq!(escape_action_script_string("it's"), "it\\'s");
    }

    #[test]
    fn bitmask_literals_keep_ffdec_hex_spelling_without_changing_values() {
        let make = |kind, value| item::mk(kind, None, None, item::prec::PRIMARY, value);
        let mask = make(K::Int(255), None);
        let bitand = make(
            K::BinaryOp {
                op: BinOp::BitAnd,
                left: make(K::Int(65536), None),
                right: mask,
                coerce_left: None,
                coerce_right: None,
            },
            None,
        );
        let masked_return = make(K::ReturnValue, Some(bitand));
        let integer_return = make(K::ReturnValue, Some(make(K::Int(255), None)));

        assert_eq!(
            body_to_source(&[masked_return], &RenderCtx::default()).unwrap(),
            "   return 65536 & 0xFF;\r\n"
        );
        assert_eq!(
            body_to_source(&[integer_return], &RenderCtx::default()).unwrap(),
            "   return 255;\r\n"
        );
    }

    #[test]
    fn typed_assignment_uses_ffdec_set_coerce_rules() {
        let make = |kind, value| item::mk(kind, None, None, item::prec::PRIMARY, value);
        let inner = make(K::Null, None);
        let target = super::super::behav::type_number();
        let coerce = make(K::Coerce { ty: target.clone() }, Some(inner.clone()));

        let simplified = set_type_coerce_value(&coerce, &target);
        assert!(Rc::ptr_eq(&simplified, &coerce));
        assert!(display_primitive_coerce(&inner, &target));
        assert!(!display_primitive_coerce(
            &inner,
            &super::super::behav::type_named("Widget")
        ));

        let other_type = super::super::behav::type_string();
        let unchanged = set_type_coerce_value(&coerce, &other_type);
        assert!(Rc::ptr_eq(&unchanged, &coerce));

        let unknown = super::super::behav::type_unknown();
        let unknown_conversion = make(K::Convert { ty: target.clone() }, Some(unknown.clone()));
        let unknown_simplified = set_type_coerce_value(&unknown_conversion, &target);
        assert!(Rc::ptr_eq(&unknown_simplified, &unknown_conversion));
    }

    #[test]
    fn coercion_to_the_existing_static_type_is_omitted() {
        let make = |kind, value| item::mk(kind, None, None, item::prec::PRIMARY, value);
        let class_type = super::super::behav::type_named("Widget");
        let value = make(
            K::LocalReg {
                reg: 1,
                computed_value: None,
                ty: Some(class_type.clone()),
                computed_result: None,
                is_ct: false,
            },
            None,
        );
        assert!(!display_primitive_coerce(&value, &class_type));

        let unrelated_type = super::super::behav::type_named("OtherWidget");
        assert!(display_primitive_coerce(&value, &unrelated_type));
    }

    #[test]
    fn object_upcast_is_implicit_but_object_conversion_is_explicit() {
        let make = |kind, value| item::mk(kind, None, None, item::prec::PRIMARY, value);
        let value = make(
            K::LocalReg {
                reg: 1,
                computed_value: None,
                ty: Some(super::super::behav::type_named("flash.display.DisplayObject")),
                computed_result: None,
                is_ct: false,
            },
            None,
        );
        let ty = super::super::behav::type_object();
        let implicit = make(K::Coerce { ty: ty.clone() }, Some(value.clone()));
        let explicit = make(K::Convert { ty }, Some(value));
        let ctx = RenderCtx::default();

        assert_eq!(body_to_source(&[implicit], &ctx).unwrap(), "   _loc1_;\r\n");
        assert_eq!(
            body_to_source(&[explicit], &ctx).unwrap(),
            "   Object(_loc1_);\r\n"
        );
    }

    #[test]
    fn explicit_string_conversion_preserves_unknown_and_nullable_values() {
        let make = |kind, value| item::mk(kind, None, None, item::prec::PRIMARY, value);
        let ty = super::super::behav::type_string();
        let ctx = RenderCtx::default();
        let local = |ty| {
            make(
                K::LocalReg {
                    reg: 1,
                    computed_value: None,
                    ty: Some(ty),
                    computed_result: None,
                    is_ct: false,
                },
                None,
            )
        };
        let convert = |value| make(K::Convert { ty: ty.clone() }, Some(value));

        for source in [super::super::behav::type_object(), ty.clone()] {
            assert_eq!(
                body_to_source(&[convert(local(source))], &ctx).unwrap(),
                "   String(_loc1_);\r\n"
            );
        }

        let unbounded = convert(local(make(K::UnboundedType, None)));
        assert!(Rc::ptr_eq(&set_type_coerce_value(&unbounded, &ty), &unbounded));
        assert_eq!(
            body_to_source(&[unbounded], &ctx).unwrap(),
            "   String(_loc1_);\r\n"
        );

        let null = make(K::Null, None);
        let explicit = convert(null.clone());
        let implicit = make(K::Coerce { ty: ty.clone() }, Some(null));
        assert_eq!(body_to_source(&[explicit], &ctx).unwrap(), "   String(null);\r\n");
        assert_eq!(body_to_source(&[implicit], &ctx).unwrap(), "   null;\r\n");

        let literal = make(K::Str { value: "hello".into(), number_value: None }, None);
        assert_eq!(
            body_to_source(&[convert(literal)], &ctx).unwrap(),
            "   \"hello\";\r\n"
        );
    }

    #[test]
    fn strict_lexical_assignment_resolves_before_evaluating_rhs() {
        let make = |kind| item::mk(kind, None, None, item::prec::PRIMARY, None);
        let prop = make(K::FullMultiname {
            mn: 7, name: None, ns: None, property: true, resolved: Some("_loc6_".into()),
        });
        let object = Some(make(K::FindProperty { prop: prop.clone() }));
        let write = item::mk(K::SetProperty {
            object, prop, declaration: None, compound_value: None, compound_operator: None,
            ty: None, call_ty: None, is_static: false,
        }, None, None, item::prec::PRIMARY, Some(make(K::Int(12))));
        let mut ctx = RenderCtx::default();
        let statements = [write];
        let render = |ctx: &RenderCtx| body_to_source(&statements, ctx).unwrap();
        assert!(!render(&ctx).contains("with ("));
        ctx.late_lexicals.insert(7, "_loc6_".into());
        let text = render(&ctx);
        assert!(text.contains("with ({})"), "{text}");
        assert!(!text.contains(" in this"), "{text}");
        assert!(text.find("_loc6_;").unwrap() < text.find("_loc6_ = 12").unwrap());
    }

    #[test]
    fn boolean_array_coerce_preserves_the_runtime_type_check() {
        let value = item::mk(K::True, None, None, item::prec::PRIMARY, None);
        let ty = super::super::behav::type_named("Array");
        let checked = item::mk(K::Coerce { ty }, None, None, item::prec::PRIMARY, Some(value));
        let source = body_to_source(&[checked], &RenderCtx::default()).unwrap();
        assert!(source.contains("(function(value:*):Array { return value; })(true)"), "{source}");
    }

    #[test]
    fn logical_value_keeps_primitive_conversion_but_not_reference_coerce() {
        let make = |kind, precedence, value| item::mk(kind, None, None, precedence, value);
        let logical = make(
            K::BinaryOp {
                op: BinOp::Or,
                left: make(K::True, item::prec::PRIMARY, None),
                right: make(K::NewArray { values: vec![] }, item::prec::PRIMARY, None),
                coerce_left: None,
                coerce_right: None,
            },
            item::prec::LOGICALOR,
            None,
        );
        assert!(!display_primitive_coerce(
            &logical, &super::super::behav::type_string(),
        ));
        let ty = super::super::behav::type_named("Array");
        let reference_coerce = make(
            K::Coerce { ty: ty.clone() },
            item::prec::LOGICALOR,
            Some(logical.clone()),
        );
        let reference_conversion = make(
            K::Convert { ty },
            item::prec::LOGICALOR,
            Some(logical.clone()),
        );
        let primitive_coerce = make(
            K::Coerce {
                ty: super::super::behav::type_int(),
            },
            item::prec::LOGICALOR,
            Some(logical),
        );
        let ctx = RenderCtx::default();

        assert_eq!(
            body_to_source(&[reference_coerce], &ctx).unwrap(),
            "   true || [];\r\n"
        );
        assert_eq!(
            body_to_source(&[reference_conversion], &ctx).unwrap(),
            "   Array(true || []);\r\n"
        );
        assert_eq!(
            body_to_source(&[primitive_coerce], &ctx).unwrap(),
            "   int(true || []);\r\n"
        );
    }

    #[test]
    fn otherwise_dead_declaration_binds_a_nested_effectful_write() {
        let make = |kind, value| item::mk(kind, None, None, item::prec::PRIMARY, value);
        let ty = super::super::behav::type_object();
        let set_local = |value| {
            make(
                K::SetLocal {
                    reg: 1,
                    declaration: None,
                    compound_value: None,
                    compound_operator: None,
                    ty: Some(ty.clone()),
                    hide_value: false,
                    caused_by_dup: false,
                    directly_caused_by_dup: false,
                },
                Some(value),
            )
        };
        let declaration = make(
            K::Declaration {
                assignment: set_local(make(K::Null, None)),
                ty: Some(ty.clone()),
                type_is_null: true,
                type_is_undefined: false,
                type_is_numeric_default: false,
                show_value: true,
            },
            None,
        );
        let conditional = |write| {
            make(
                K::If {
                    expression: make(K::True, None),
                    on_true: vec![write],
                    on_false: vec![],
                    decision_part: 0,
                    on_true_part: 1,
                    on_false_part: 2,
                },
                None,
            )
        };
        let pure = conditional(set_local(make(K::Null, None)));
        assert!(is_dead_local_assignment(&declaration, &[pure], &[]));
        let switch = make(K::Switch {
            loop_id: 0,
            switched_object: Some(make(K::Int(1), None)),
            case_values: vec![make(K::Int(1), None)],
            case_commands: vec![vec![set_local(make(K::Null, None))]],
            values_mapping: vec![0],
            additional_default_position: -1,
            label_used: false,
        }, None);
        assert!(!is_dead_local_assignment(&declaration, &[switch], &[]));
        let call = make(
            K::CallMethod {
                receiver: None,
                method_name: "observe".into(),
                args: vec![],
            },
            None,
        );
        let impure = conditional(set_local(call));
        let rendered = body_to_source(&[declaration, impure], &RenderCtx::default()).unwrap();
        assert!(rendered.contains("var _loc1_:Object = null;"), "{rendered}");
        assert!(rendered.contains("_loc1_ = observe();"), "{rendered}");
    }

    #[test]
    fn lexical_initializer_preserves_only_the_matching_flex_qname() {
        let make = |k| item::mk(k, None, None, item::prec::PRIMARY, None);
        let prop = |mn, name| {
            make(K::FullMultiname {
                mn,
                name,
                ns: None,
                property: true,
                resolved: Some("scaleValue".into()),
            })
        };
        let lexical = make(K::FindProperty { prop: prop(1, None) });
        let ctx = RenderCtx {
            mx_internal_qnames: std::sync::Arc::new([1].into()),
            ..RenderCtx::default()
        };
        assert!(is_mx_internal_lexical_initializer(Some(&lexical), &prop(1, None), &ctx));
        assert!(!is_mx_internal_lexical_initializer(Some(&lexical), &prop(2, None), &ctx));
        assert!(!is_mx_internal_lexical_initializer(
            Some(&lexical),
            &prop(1, Some(make(K::Int(0)))),
            &ctx,
        ));
        assert!(!is_mx_internal_lexical_initializer(None, &prop(1, None), &ctx));
    }

    #[test]
    fn enumeration_folds_only_the_same_effectful_evaluation() {
        let call = |src| {
            item::mk(
                K::CallMethod {
                    receiver: None,
                    method_name: "countedCollection".into(),
                    args: vec![],
                },
                Some(src),
                None,
                item::prec::PRIMARY,
                None,
            )
        };
        let evaluate = |collection| {
            item::mk(
                K::SetLocal {
                    reg: 7,
                    declaration: None,
                    compound_value: None,
                    compound_operator: None,
                    ty: None,
                    hide_value: false,
                    caused_by_dup: false,
                    directly_caused_by_dup: false,
                },
                Some(5),
                None,
                item::prec::PRIMARY,
                Some(collection),
            )
        };
        let for_in = |collection| {
            item::mk(
                K::ForIn {
                    loop_id: 0,
                    iterator: item::mk(
                        K::LocalReg {
                            reg: 3,
                            computed_value: None,
                            computed_result: None,
                            ty: None,
                            is_ct: false,
                        },
                        None,
                        None,
                        item::prec::PRIMARY,
                        None,
                    ),
                    collection,
                    commands: vec![],
                },
                None,
                None,
                item::prec::PRIMARY,
                None,
            )
        };
        let wrapped = item::mk(
            K::Coerce {
                ty: item::mk(K::UnboundedType, None, None, item::prec::PRIMARY, None),
            },
            Some(4),
            None,
            item::prec::PRIMARY,
            Some(call(3)),
        );
        let declaration = item::mk(
            K::Declaration {
                assignment: evaluate(wrapped.clone()),
                ty: None,
                show_value: true,
                type_is_null: false,
                type_is_undefined: false,
                type_is_numeric_default: false,
            },
            None,
            None,
            item::prec::PRIMARY,
            None,
        );
        let inner_loop = for_in(call(3));
        let loop_reads = [declaration.clone(), inner_loop.clone()];
        assert!(is_dead_local_assignment(&declaration, &[inner_loop], &loop_reads));
        assert!(!is_dead_local_assignment(
            &declaration,
            &[for_in(call(3))],
            &[declaration.clone(), evaluate(call(8))],
        ));
        let ctx = RenderCtx::default();
        let same = body_to_source(&[evaluate(wrapped.clone()), for_in(call(3))], &ctx).unwrap();
        assert_eq!(same.matches("countedCollection()").count(), 1, "{same}");
        let separate = body_to_source(&[evaluate(wrapped), for_in(call(6))], &ctx).unwrap();
        assert_eq!(separate.matches("countedCollection()").count(), 2, "{separate}");
    }

    #[test]
    fn return_of_a_fresh_local_is_inlined() {
        let make = |kind, value| item::mk(kind, None, None, item::prec::PRIMARY, value);
        let ty = super::super::behav::type_int();
        let assigned = make(K::Int(7), None);
        let set_local = make(
            K::SetLocal {
                reg: 1,
                declaration: None,
                compound_value: None,
                compound_operator: None,
                ty: Some(ty.clone()),
                hide_value: false,
                caused_by_dup: false,
                directly_caused_by_dup: false,
            },
            Some(assigned),
        );
        let declaration = make(
            K::Declaration {
                assignment: set_local,
                ty: Some(ty.clone()),
                type_is_null: false,
                type_is_undefined: false,
                type_is_numeric_default: false,
                show_value: true,
            },
            None,
        );
        let local = make(
            K::LocalReg {
                reg: 1,
                computed_value: None,
                ty: Some(ty),
                computed_result: None,
                is_ct: false,
            },
            None,
        );
        let returned = make(K::ReturnValue, Some(local));
        let end = make(K::ScriptEnd, None);

        assert_eq!(
            body_to_source(&[declaration, returned, end], &RenderCtx::default()).unwrap(),
            "   return 7;\r\n"
        );
    }

    #[test]
    fn final_compound_local_assignment_is_returned_as_an_expression() {
        let make = |kind, value| item::mk(kind, None, None, item::prec::PRIMARY, value);
        let ty = super::super::behav::type_string();
        let local = make(
            K::LocalReg {
                reg: 1,
                computed_value: None,
                ty: Some(ty.clone()),
                computed_result: None,
                is_ct: false,
            },
            None,
        );
        let right = make(K::Int(2), None);
        let assignment = make(
            K::SetLocal {
                reg: 1,
                declaration: None,
                compound_value: Some(right),
                compound_operator: Some("+".into()),
                ty: Some(ty),
                hide_value: false,
                caused_by_dup: false,
                directly_caused_by_dup: false,
            },
            None,
        );
        let returned = make(K::ReturnValue, Some(local));

        assert_eq!(
            body_to_source(&[assignment, returned], &RenderCtx::default()).unwrap(),
            "   return _loc1_ + 2;\r\n"
        );
    }

    #[test]
    fn self_assignment_to_a_local_register_is_omitted() {
        let make = |kind, value| item::mk(kind, None, None, item::prec::PRIMARY, value);
        let source = make(
            K::LocalReg {
                reg: 2,
                computed_value: None,
                ty: None,
                computed_result: None,
                is_ct: false,
            },
            None,
        );
        let assignment = make(
            K::SetLocal {
                reg: 2,
                declaration: None,
                compound_value: None,
                compound_operator: None,
                ty: None,
                hide_value: false,
                caused_by_dup: false,
                directly_caused_by_dup: false,
            },
            Some(source),
        );
        assert_eq!(
            body_to_source(&[assignment], &RenderCtx::default()).unwrap(),
            ""
        );
    }

    #[test]
    fn unread_local_copy_is_removed_but_a_later_read_keeps_it() {
        let make = |kind, value| item::mk(kind, None, None, item::prec::PRIMARY, value);
        let local = |reg| {
            make(
                K::LocalReg {
                    reg,
                    computed_value: None,
                    ty: None,
                    computed_result: None,
                    is_ct: false,
                },
                None,
            )
        };
        let copy = || {
            make(
                K::SetLocal {
                    reg: 1,
                    declaration: None,
                    compound_value: None,
                    compound_operator: None,
                    ty: None,
                    hide_value: false,
                    caused_by_dup: false,
                    directly_caused_by_dup: false,
                },
                Some(local(2)),
            )
        };

        assert_eq!(
            body_to_source(&[copy()], &RenderCtx::default()).unwrap(),
            ""
        );
        assert_eq!(
            body_to_source(
                &[copy(), make(K::ReturnValue, Some(local(1)))],
                &RenderCtx::default()
            )
            .unwrap(),
            "   _loc1_ = _loc2_;\r\n   return _loc1_;\r\n"
        );
    }

    #[test]
    fn pure_this_prefix_is_removed_from_comma_expressions() {
        let make = |kind, value| item::mk(kind, None, None, item::prec::PRIMARY, value);
        let this = make(
            K::This {
                class_name: None,
                basic_object: false,
                show_class_name: false,
            },
            None,
        );
        let receiver_push = make(K::Push { as_comment: false }, Some(this));
        let value = make(K::Int(12), None);
        let comma = make(
            K::CommaExpression {
                commands: vec![receiver_push, value],
            },
            None,
        );
        assert_eq!(
            body_to_source(&[comma], &RenderCtx::default()).unwrap(),
            "   12;\r\n"
        );
    }

    #[test]
    fn standalone_increment_and_decrement_render_as_arithmetic() {
        let make = |kind, value| item::mk(kind, None, None, item::prec::PRIMARY, value);
        let receiver = make(
            K::This {
                class_name: None,
                basic_object: false,
                show_class_name: false,
            },
            None,
        );
        let property = make(
            K::FullMultiname {
                mn: 1,
                name: None,
                ns: None,
                property: true,
                resolved: Some("width".into()),
            },
            None,
        );
        let value = make(
            K::GetProperty {
                object: Some(receiver),
                prop: property,
                ty: None,
                call_ty: None,
                is_static: false,
                null_condition: false,
            },
            None,
        );
        let increment = make(K::Increment, Some(value.clone()));
        let decrement = make(K::Decrement, Some(value));

        assert_eq!(
            body_to_source(&[increment, decrement], &RenderCtx::default()).unwrap(),
            "   this.width + 1;\r\n   this.width - 1;\r\n"
        );
    }

    #[test]
    fn double_negation_is_removed_from_conditions() {
        let make = |kind, value| item::mk(kind, None, None, item::prec::UNARY, value);
        let value = make(K::Bool(true), None);
        let once = make(
            K::UnaryOp {
                op: UnOp::Not,
                ty: None,
            },
            Some(value.clone()),
        );
        let twice = make(
            K::UnaryOp {
                op: UnOp::Not,
                ty: None,
            },
            Some(once),
        );
        let unwrapped = unwrap_double_not(&twice).expect("double negation");
        assert!(Rc::ptr_eq(&unwrapped, &value));
        assert!(unwrap_double_not(&value).is_none());
    }

    #[test]
    fn double_negation_of_a_boolean_expression_is_removed() {
        let make = |kind, value| item::mk(kind, None, None, item::prec::UNARY, value);
        let value = make(K::True, None);
        let once = make(
            K::UnaryOp {
                op: UnOp::Not,
                ty: Some(super::super::behav::type_boolean()),
            },
            Some(value),
        );
        let twice = make(
            K::UnaryOp {
                op: UnOp::Not,
                ty: Some(super::super::behav::type_boolean()),
            },
            Some(once),
        );
        let returned = make(K::ReturnValue, Some(twice));

        assert_eq!(
            body_to_source(&[returned], &RenderCtx::default()).unwrap(),
            "   return true;\r\n"
        );
    }

    #[test]
    fn double_negation_is_removed_from_ternary_conditions() {
        let make = |kind, precedence, value| item::mk(kind, None, None, precedence, value);
        let expression = make(K::True, item::prec::PRIMARY, None);
        let once = make(
            K::UnaryOp {
                op: UnOp::Not,
                ty: None,
            },
            item::prec::UNARY,
            Some(expression),
        );
        let twice = make(
            K::UnaryOp {
                op: UnOp::Not,
                ty: None,
            },
            item::prec::UNARY,
            Some(once),
        );
        let ternary = make(
            K::Ternary {
                expression: twice,
                on_true: make(K::Int(1), item::prec::PRIMARY, None),
                on_false: make(K::Int(0), item::prec::PRIMARY, None),
            },
            item::prec::CONDITIONAL,
            None,
        );

        assert_eq!(
            body_to_source(&[ternary], &RenderCtx::default()).unwrap(),
            "   true ? 1 : 0;\r\n"
        );
    }

    #[test]
    fn ternary_arms_parenthesize_nested_ternaries() {
        let make_int = |value| item::mk(K::Int(value), None, None, item::prec::PRIMARY, None);
        let make_ternary = |condition, on_true, on_false| {
            item::mk(
                K::Ternary {
                    expression: item::mk(condition, None, None, item::prec::PRIMARY, None),
                    on_true,
                    on_false,
                },
                None,
                None,
                item::prec::CONDITIONAL,
                None,
            )
        };
        let outer = make_ternary(
            K::True,
            make_ternary(K::False, make_int(1), make_int(2)),
            make_ternary(K::True, make_int(3), make_int(4)),
        );

        assert_eq!(
            body_to_source(&[outer], &RenderCtx::default()).unwrap(),
            "   true ? (false ? 1 : 2) : (true ? 3 : 4);\r\n"
        );
    }

    #[test]
    fn runtime_multiname_uses_brackets_without_a_dot() {
        let make = |kind, value| item::mk(kind, None, None, item::prec::PRIMARY, value);
        let this = make(
            K::This {
                class_name: None,
                basic_object: false,
                show_class_name: false,
            },
            None,
        );
        let dynamic = make(
            K::FullMultiname {
                mn: 1,
                name: Some(make(K::Int(3), None)),
                ns: None,
                property: true,
                resolved: Some("*".into()),
            },
            None,
        );
        let get = make(
            K::GetProperty {
                object: Some(this),
                prop: dynamic,
                ty: None,
                call_ty: None,
                is_static: false,
                null_condition: false,
            },
            None,
        );
        assert_eq!(
            body_to_source(&[get], &RenderCtx::default()).unwrap(),
            "   this[3];\r\n"
        );
    }

    #[test]
    fn super_access_keeps_the_super_qualifier() {
        let make = |kind, value| item::mk(kind, None, None, item::prec::PRIMARY, value);
        let this = make(
            K::This {
                class_name: None,
                basic_object: false,
                show_class_name: false,
            },
            None,
        );
        let property = make(
            K::FullMultiname {
                mn: 1,
                name: None,
                ns: None,
                property: true,
                resolved: Some("configUI".into()),
            },
            None,
        );
        let call = make(
            K::CallSuper {
                receiver: this.clone(),
                multiname: property.clone(),
                args: Vec::new(),
                is_void: true,
            },
            None,
        );
        let set = make(
            K::SetSuper {
                object: this,
                prop: property,
                declaration: None,
                compound_value: None,
                compound_operator: None,
                ty: None,
                call_ty: None,
                is_static: false,
            },
            Some(make(K::Int(3), None)),
        );
        assert_eq!(
            body_to_source(&[call, set], &RenderCtx::default()).unwrap(),
            "   super.configUI();\r\n   super.configUI = 3;\r\n"
        );
    }

    #[test]
    fn private_lexical_read_ignores_unrelated_static_owner() {
        let ctx = RenderCtx {
            private_qnames: std::sync::Arc::new([1].into()),
            getlex_static_owners: std::sync::Arc::new([("manager".into(), "Other".into())].into()),
            ..RenderCtx::default()
        };
        for (property_name, expected) in [(1, "manager;"), (2, "Other.manager;")] {
            let value = item::mk(
                K::GetLex {
                    property_name, raw: "manager".into(), ty: None, call_ty: None, is_static: false,
                },
                None, None, item::prec::PRIMARY, None,
            );
            assert_eq!(body_to_source(&[value], &ctx).unwrap().trim(), expected);
        }
    }

    #[test]
    fn current_class_static_property_omits_its_class_qualifier() {
        let class_name = names::DottedChain::parse_no_suffix("Owner");
        let class = item::mk(
            K::GetLex {
                property_name: 1,
                raw: "Owner".into(),
                ty: None,
                call_ty: None,
                is_static: true,
            },
            None,
            None,
            item::prec::PRIMARY,
            None,
        );
        let property = item::mk(
            K::FullMultiname {
                mn: 2,
                name: None,
                ns: None,
                property: true,
                resolved: Some("VALUE".into()),
            },
            None,
            None,
            item::prec::PRIMARY,
            None,
        );
        let get = item::mk(
            K::GetProperty {
                object: Some(class),
                prop: property,
                ty: None,
                call_ty: None,
                is_static: true,
                null_condition: false,
            },
            None,
            None,
            item::prec::PRIMARY,
            None,
        );
        let ctx = RenderCtx {
            this_class: Some(class_name),
            ..RenderCtx::default()
        };

        assert_eq!(body_to_source(&[get], &ctx).unwrap(), "   VALUE;\r\n");
    }

    #[test]
    fn current_class_static_getlex_keeps_its_owner_prefix() {
        let value = item::mk(
            K::GetLex {
                property_name: 2,
                raw: "Owner.VALUE".into(),
                ty: None,
                call_ty: None,
                is_static: false,
            },
            None,
            None,
            item::prec::PRIMARY,
            None,
        );
        let ctx = RenderCtx {
            this_class: Some(names::DottedChain::parse_no_suffix("sample.Owner")),
            ..RenderCtx::default()
        };

        assert_eq!(
            body_to_source(&[value], &ctx).unwrap(),
            "   Owner.VALUE;\r\n"
        );
    }

    #[test]
    fn current_default_package_static_getlex_omits_its_owner_prefix() {
        let value = item::mk(
            K::GetLex {
                property_name: 2,
                raw: "Owner.VALUE".into(),
                ty: None,
                call_ty: None,
                is_static: true,
            },
            None,
            None,
            item::prec::PRIMARY,
            None,
        );
        let ctx = RenderCtx {
            this_class: Some(names::DottedChain::parse_no_suffix("Owner")),
            ..RenderCtx::default()
        };

        assert_eq!(body_to_source(&[value], &ctx).unwrap(), "   VALUE;\r\n");
    }

    #[test]
    fn temporary_initializer_and_duplicate_reads_share_one_name() {
        let make = |kind, value| item::mk(kind, None, None, item::prec::PRIMARY, value);
        let constructor = make(
            K::Construct {
                object: make(
                    K::Unparsed {
                        value: "Widget".into(),
                    },
                    None,
                ),
                args: Vec::new(),
            },
            None,
        );
        let alias = make(K::Duplicate { temp: 7 }, Some(constructor));
        let declaration = make(
            K::SetTemporary {
                temp: 7,
                declaration: true,
                ref_count: 2,
                suffix: "dup".into(),
            },
            Some(alias.clone()),
        );
        let source = make(
            K::DuplicateSource {
                temp: 7,
                declaration: false,
            },
            None,
        );
        let read = make(K::Temporary { temp: 7 }, None);
        let text =
            body_to_source(&[declaration, alias, source, read], &RenderCtx::default()).unwrap();
        assert_eq!(
            text,
            concat!(
                "   var _temp_7:* = new Widget();\r\n",
                "   _temp_7;\r\n",
                "   _temp_7;\r\n",
                "   _temp_7;\r\n",
            )
        );
        assert_eq!(text.matches("new Widget()").count(), 1);
    }

    #[test]
    fn temporary_declarations_assignments_and_zero_duplicates_keep_their_values() {
        let make = |kind, value| item::mk(kind, None, None, item::prec::PRIMARY, value);
        let number = make(K::Int(3), None);
        let items = vec![
            make(
                K::SetTemporary {
                    temp: 1,
                    declaration: true,
                    ref_count: 1,
                    suffix: "swap".into(),
                },
                None,
            ),
            make(
                K::SetTemporary {
                    temp: 1,
                    declaration: false,
                    ref_count: 1,
                    suffix: "swap".into(),
                },
                Some(number.clone()),
            ),
            make(
                K::DuplicateSource {
                    temp: 2,
                    declaration: true,
                },
                Some(number.clone()),
            ),
            make(K::Duplicate { temp: 0 }, Some(number.clone())),
            make(
                K::DuplicateSource {
                    temp: 0,
                    declaration: false,
                },
                Some(number),
            ),
        ];
        let text = body_to_source(&items, &RenderCtx::default()).unwrap();
        assert_eq!(
            text,
            concat!(
                "   var _temp_1:*;\r\n",
                "   _temp_1 = 3;\r\n",
                "   var _temp_2:* = 3;\r\n",
                "   §§dup(3);\r\n",
                "   §§dupsrc(3);\r\n",
            )
        );
    }

    #[test]
    fn try_catch_uses_default_ffdec_spacing() {
        let try_item = item::mk(
            K::Try {
                try_commands: Vec::new(),
                catch_exceptions: vec![0],
                catch_names: vec!["error".to_string()],
                catch_types: vec!["Error".to_string()],
                catch_commands: vec![Vec::new()],
                finally_commands: Vec::new(),
                fin_catch_name: None,
            },
            None,
            None,
            item::prec::PRIMARY,
            None,
        );

        let text = body_to_source(&[try_item], &RenderCtx::default()).unwrap();

        assert_eq!(
            text,
            "   try\r\n   {\r\n   }\r\n   catch(error:Error)\r\n   {\r\n   }\r\n"
        );
    }

    #[test]
    fn empty_default_label_falls_through_to_the_next_case() {
        let node = |k| item::mk(k, None, None, item::prec::PRIMARY, None);
        let switch = node(K::Switch {
            loop_id: 4,
            switched_object: Some(node(K::Int(7))),
            case_values: vec![node(K::Default), node(K::Int(1))],
            case_commands: vec![vec![], vec![node(K::ReturnVoid)]],
            values_mapping: vec![0, 1],
            additional_default_position: -1,
            label_used: false,
        });
        let text = body_to_source(&[switch], &RenderCtx::default()).unwrap();
        assert!(text.contains("default:\r\n      case 1:\r\n         return;"), "{text}");
    }

    #[test]
    fn switch_renders_case_and_default_labels() {
        let switch_item = item::mk(
            K::Switch {
                loop_id: 4,
                switched_object: Some(item::mk(K::Int(7), None, None, item::prec::PRIMARY, None)),
                case_values: vec![
                    item::mk(K::Int(0), None, None, item::prec::PRIMARY, None),
                    item::mk(K::Default, None, None, item::prec::PRIMARY, None),
                ],
                case_commands: vec![
                    Vec::new(),
                    vec![item::mk(K::ReturnVoid, None, None, item::prec::PRIMARY, None)],
                ],
                values_mapping: vec![0, 1],
                additional_default_position: -1,
                label_used: false,
            },
            None,
            None,
            item::prec::PRIMARY,
            None,
        );

        let text = body_to_source(&[switch_item], &RenderCtx::default()).unwrap();

        assert_eq!(
            text,
            "   switch(7)\r\n   {\r\n      case 0:\r\n      default:\r\n         return;\r\n   }\r\n"
        );
    }

    #[test]
    fn switch_terminal_branch_break_is_not_rendered_as_method_return() {
        let switch_item = item::mk(
            K::Switch {
                loop_id: 4,
                switched_object: Some(item::mk(K::Int(7), None, None, item::prec::PRIMARY, None)),
                case_values: vec![item::mk(K::Int(0), None, None, item::prec::PRIMARY, None)],
                case_commands: vec![vec![item::mk(
                    K::Break {
                        loop_id: 4,
                        is_script_end: true,
                    },
                    None,
                    None,
                    item::prec::PRIMARY,
                    None,
                )]],
                values_mapping: vec![0],
                additional_default_position: -1,
                label_used: false,
            },
            None,
            None,
            item::prec::PRIMARY,
            None,
        );

        let text = body_to_source(&[switch_item], &RenderCtx::default()).unwrap();

        assert_eq!(
            text,
            "   switch(7)\r\n   {\r\n      case 0:\r\n         break;\r\n   }\r\n"
        );
    }
}
