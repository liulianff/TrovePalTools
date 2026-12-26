//! Per-class behavior tables of the item tree: `returnType()`,
//! `hasReturnValue()`, `isCompileTime()` / `isConvertedCompileTime()`,
//! `getResult()` (+ number/string/boolean views), `hasSideEffect()`, the
//! `visit()` sub-items and the `SimpleValue` predicate. Every arm cites the
//! Java class whose override it mirrors; `_` arms are the `GraphTargetItem` /
//! `AVM2Item` base implementations.

use std::rc::Rc;

use super::ecma::{self, EcmaType};
use super::equal::{value_equals, JSet};
use super::item::{self, prec, It, K};
use super::names::DottedChain;
use super::value::{Val, ValObject};

// ---------------------------------------------------------------------------
// type items
// ---------------------------------------------------------------------------

fn t(name: &str) -> It {
    item_mk_type(&DottedChain::parse_no_suffix(name))
}

fn item_mk_type(name: &DottedChain) -> It {
    item::mk(
        K::Type {
            full_type_name: name.clone(),
            ns: None,
            subtypes: Vec::new(),
        },
        None,
        None,
        prec::NOPRECEDENCE,
        None,
    )
}

/// `TypeItem.UNKNOWN = new TypeItem("--UNKNOWN--")`.
pub fn type_unknown() -> It {
    t("--UNKNOWN--")
}
pub fn type_boolean() -> It {
    t("Boolean")
}
pub fn type_string() -> It {
    t("String")
}
pub fn type_number() -> It {
    t("Number")
}
pub fn type_int() -> It {
    t("int")
}
pub fn type_uint() -> It {
    t("uint")
}
pub fn type_undefined() -> It {
    t("Undefined")
}
pub fn type_array() -> It {
    t("Array")
}
pub fn type_null() -> It {
    t("null")
}
pub fn type_object() -> It {
    t("Object")
}
pub fn type_function() -> It {
    t("Function")
}
pub fn type_namespace() -> It {
    t("Namespace")
}
pub fn type_decimal() -> It {
    t("decimal")
}
pub fn type_named(name: &str) -> It {
    t(name)
}
pub fn type_of_chain(chain: DottedChain) -> It {
    item_mk_type(&chain)
}

/// `TypeItem.equals` on two items.
pub fn type_equals(a: &It, b: &It) -> bool {
    value_equals(a, b)
}

/// `UnboundedTypeItem` singleton (a distinct class from `TypeItem("*")`).
pub fn unbounded() -> It {
    item::mk(K::UnboundedType, None, None, prec::NOPRECEDENCE, None)
}

/// `Vector.<T>` apply-type shaper used by `InitVectorAVM2Item.returnType`.
pub fn vector_apply_type(subtype: &It) -> It {
    let vector_type = t("__AS3__.vec.Vector");
    item::mk(
        K::ApplyType {
            object: vector_type,
            params: vec![subtype.clone()],
        },
        None,
        None,
        prec::PRIMARY,
        None,
    )
}

/// `toString()` of a type-shaped item (`TypeItem.toString` = raw chain).
fn type_item_to_string(it: &It) -> String {
    match &it.borrow().k {
        K::Type { full_type_name, .. } => full_type_name.to_raw(),
        K::UnboundedType => "*".to_string(),
        _ => String::new(),
    }
}

// ---------------------------------------------------------------------------
// SimpleValue predicate
// ---------------------------------------------------------------------------

/// `instanceof SimpleValue` (all implementations return true).
pub fn is_simple_value(it: &It) -> bool {
    matches!(
        it.borrow().k,
        K::Duplicate { .. }
            | K::DuplicateSource { .. }
            | K::SetTemporary { .. }
            | K::Temporary { .. }
            | K::True
            | K::False
            | K::Nan
            | K::DNan
            | K::Null
            | K::Undefined
            | K::Str { .. }
            | K::Int(_)
            | K::Double(_)
            | K::Float(_)
            | K::Float4(_)
            | K::Decimal(_)
    )
}

/// `ThisAVM2Item.isBasicObject()`.
pub fn is_basic_object(it: &It) -> bool {
    matches!(
        &it.borrow().k,
        K::This {
            basic_object: true,
            ..
        }
    )
}

// ---------------------------------------------------------------------------
// visit() sub-items (base `visit`: the `value` field only)
// ---------------------------------------------------------------------------

pub fn sub_items(it: &It) -> Vec<It> {
    let b = it.borrow();
    let mut out: Vec<It> = Vec::new();
    match &b.k {
        K::BinaryOp { left, right, .. } => {
            out.push(left.clone());
            out.push(right.clone());
        }
        K::FullMultiname { name, ns, .. } => {
            out.extend(name.iter().cloned());
            out.extend(ns.iter().cloned());
        }
        K::FindProperty { prop } => out.push(prop.clone()),
        K::GetProperty { object, prop, .. } => {
            out.extend(object.iter().cloned());
            out.push(prop.clone());
        }
        K::SetProperty { object, prop, .. } | K::InitProperty { object, prop, .. } => {
            out.extend(object.iter().cloned());
            out.push(prop.clone());
            out.extend(b.value.iter().cloned());
        }
        K::SetSuper { object, prop, .. } => {
            out.push(object.clone());
            out.push(prop.clone());
            out.extend(b.value.iter().cloned());
        }
        K::DeleteProperty { object, prop, .. } => {
            out.push(object.clone());
            out.push(prop.clone());
        }
        K::GetSlot {
            scope, slot_object, ..
        }
        | K::SetSlot {
            scope, slot_object, ..
        } => {
            out.extend(scope.iter().cloned());
            out.extend(slot_object.iter().cloned());
            if matches!(&b.k, K::SetSlot { .. }) {
                out.extend(b.value.iter().cloned());
            }
        }
        K::CallProperty {
            receiver,
            prop,
            args,
            ..
        } => {
            out.push(receiver.clone());
            out.push(prop.clone());
            out.extend(args.iter().cloned());
        }
        K::CallSuper {
            receiver,
            multiname,
            args,
            ..
        } => {
            out.push(receiver.clone());
            out.push(multiname.clone());
            out.extend(args.iter().cloned());
        }
        K::Call {
            receiver,
            function,
            args,
        } => {
            out.extend(receiver.iter().cloned());
            out.push(function.clone());
            out.extend(args.iter().cloned());
        }
        K::CallMethod { receiver, args, .. } => {
            out.extend(receiver.iter().cloned());
            out.extend(args.iter().cloned());
        }
        K::CallStatic { receiver, args, .. } => {
            out.push(receiver.clone());
            out.extend(args.iter().cloned());
        }
        K::Construct { object, args } | K::ConstructSuper { object, args } => {
            out.push(object.clone());
            out.extend(args.iter().cloned());
        }
        K::ConstructProp {
            object, prop, args, ..
        } => {
            out.push(object.clone());
            out.push(prop.clone());
            out.extend(args.iter().cloned());
        }
        K::InitVector { subtype, args } => {
            out.push(subtype.clone());
            out.extend(args.iter().cloned());
        }
        K::NewArray { values } => out.extend(values.iter().cloned()),
        K::NewObject { pairs } => {
            for (n, v) in pairs {
                out.push(n.clone());
                out.push(v.clone());
            }
        }
        K::HasNext { index, obj }
        | K::NextName { index, obj, .. }
        | K::NextValue { index, obj, .. } => {
            out.push(index.clone());
            out.push(obj.clone());
        }
        K::PostIncrement { object, .. } | K::PostDecrement { object, .. } => {
            out.push(object.clone())
        }
        K::ApplyType { object, params } => {
            out.push(object.clone());
            out.extend(params.iter().cloned());
        }
        K::With { scope, items } => {
            out.push(scope.clone());
            out.extend(items.iter().cloned());
        }
        K::WithEnd { scope } | K::WithObject { scope } => out.push(scope.clone()),
        K::DefaultXMLNamespace { ns } => out.push(ns.clone()),
        K::FilteredCheck { object } => out.push(object.clone()),
        K::XML { parts } => out.extend(parts.iter().cloned()),
        K::AlchemyLoad { ofs, .. } | K::AlchemyStore { ofs, .. } => out.push(ofs.clone()),
        K::Declaration { assignment, ty, .. } => {
            out.extend(ty.iter().cloned());
            out.push(assignment.clone());
        }
        K::Filter {
            expression,
            collection,
        } => {
            out.push(expression.clone());
            out.push(collection.clone());
        }
        K::ForEachIn {
            iterator,
            collection,
            commands,
            ..
        }
        | K::ForIn {
            iterator,
            collection,
            commands,
            ..
        } => {
            out.push(iterator.clone());
            out.push(collection.clone());
            out.extend(commands.iter().cloned());
        }
        K::Try {
            try_commands,
            catch_commands,
            finally_commands,
            ..
        } => {
            out.extend(try_commands.iter().cloned());
            for c in catch_commands {
                out.extend(c.iter().cloned());
            }
            out.extend(finally_commands.iter().cloned());
        }
        K::If {
            expression,
            on_true,
            on_false,
            ..
        } => {
            out.push(expression.clone());
            out.extend(on_true.iter().cloned());
            out.extend(on_false.iter().cloned());
        }
        K::While {
            expression,
            commands,
            ..
        }
        | K::UniversalLoop {
            expression,
            commands,
            ..
        } => {
            out.extend(expression.iter().cloned());
            out.extend(commands.iter().cloned());
        }
        K::DoWhile {
            commands,
            expression,
            ..
        } => {
            out.extend(commands.iter().cloned());
            out.extend(expression.iter().cloned());
        }
        K::For {
            first_commands,
            expression,
            final_commands,
            commands,
            ..
        } => {
            out.extend(first_commands.iter().cloned());
            out.extend(expression.iter().cloned());
            out.extend(commands.iter().cloned());
            out.extend(final_commands.iter().cloned());
        }
        K::Switch {
            switched_object,
            case_values,
            case_commands,
            ..
        } => {
            out.extend(switched_object.iter().cloned());
            out.extend(case_values.iter().cloned());
            for c in case_commands {
                out.extend(c.iter().cloned());
            }
        }
        K::Block { subs } => {
            for s in subs {
                out.extend(s.iter().cloned());
            }
        }
        K::CommaExpression { commands } => out.extend(commands.iter().cloned()),
        K::Goto {
            target_commands, ..
        } => out.extend(target_commands.iter().cloned()),
        K::Ternary {
            expression,
            on_true,
            on_false,
        } => {
            out.push(expression.clone());
            out.push(on_true.clone());
            out.push(on_false.clone());
        }
        K::GetDescendants { object, .. } => out.push(object.clone()),
        // DuplicateItem / TemporaryItem: empty visit()
        K::Duplicate { .. } | K::Temporary { .. } => {}
        // base visit(): the `value` field only
        _ => {
            if let Some(v) = &b.value {
                out.push(v.clone());
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// returnType()
// ---------------------------------------------------------------------------

/// `returnType()` per class. `TraitSlotConstAVM2Item` / `PackageAVM2Item`
/// return Java `null`; the port hands back `*` at those two spots (the only
/// consumers downstream are initializer rendering, reworked later).
pub fn return_type(it: &It) -> It {
    let b = it.borrow();
    match &b.k {
        K::AlchemyLoad { ty, .. } => match type_item_to_string(ty).as_str() {
            "i" => type_int(),
            "f" => type_number(),
            "f4" => type_named("float4"),
            _ => unbounded(),
        },
        K::AlchemySignExtend { .. } => type_int(),
        K::AlchemyStore { .. } => unbounded(),
        K::ApplyType { .. } => unbounded(),
        K::Bool(_) => type_boolean(),
        // NullAVM2Item.returnType: null is not the unconstrained type (*).
        K::Null => type_null(),
        K::Int(_) => type_int(),
        K::Double(_) | K::Decimal(_) | K::Nan | K::DNan => type_number(),
        K::Float(_) => type_named("float"),
        K::Float4(_) => type_number(),
        K::Str { .. } => type_string(),
        K::RegExp { .. } => type_named("RegExp"),
        K::XML { .. } => type_named("XML"),
        K::This { class_name, .. } => type_of_chain(class_name.clone().unwrap_or_default()),
        K::Global => type_named("global"),
        K::LocalReg { ty, .. } => ty.clone().unwrap_or_else(unbounded),
        K::NameSpace { .. } => type_namespace(),
        K::FullMultiname { .. } => unbounded(),
        K::GetLex { ty, .. } => ty.clone().unwrap_or_else(unbounded),
        K::FindProperty { .. } => unbounded(),
        K::FindDef { .. } => unbounded(),
        K::GetProperty {
            ty, object, prop, ..
        } => {
            // object is a findproperty whose multiname equals ours: the slot
            // read resolves to NaN / undefined
            let hit = {
                let is_find = object
                    .as_ref()
                    .is_some_and(|o| matches!(&o.borrow().k, K::FindProperty { .. }));
                if is_find {
                    let fp = object.as_ref().unwrap().borrow();
                    if let K::FindProperty { prop: fprop } = &fp.k {
                        let fb = fprop.borrow();
                        if let (
                            K::FullMultiname { resolved: r1, .. },
                            K::FullMultiname { resolved: r2, .. },
                        ) = (&fb.k, &prop.borrow().k)
                        {
                            r1.as_deref() == r2.as_deref() && r1.is_some()
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                } else {
                    false
                }
            };
            if hit {
                let name = match &prop.borrow().k {
                    K::FullMultiname { resolved, .. } => resolved.clone().unwrap_or_default(),
                    _ => String::new(),
                };
                match name.as_str() {
                    "NaN" => return type_number(),
                    "undefined" => return type_undefined(),
                    _ => {}
                }
            }
            ty.clone().unwrap_or_else(unbounded)
        }
        K::SetProperty { ty, .. } => ty.clone().unwrap_or_else(unbounded),
        K::InitProperty { .. } => unbounded(),
        K::SetSuper { .. } => b.value.as_ref().map_or_else(unbounded, return_type),
        K::GetSuper { ty, .. } => ty.clone().unwrap_or_else(unbounded),
        K::DeleteProperty { .. } => type_boolean(),
        K::GetDescendants { .. } => unbounded(),
        K::GetSlot { slot_ty, .. } => slot_ty.clone().unwrap_or_else(unbounded),
        K::SetSlot { ty, .. } => ty.clone().unwrap_or_else(unbounded),
        K::CallProperty { ty, .. } => ty.clone().unwrap_or_else(unbounded),
        K::CallSuper { .. } => unbounded(),
        K::Call { function, .. } => match &function.borrow().k {
            K::GetProperty { call_ty, .. } => call_ty.clone().unwrap_or_else(unbounded),
            K::GetLex { call_ty, .. } => call_ty.clone().unwrap_or_else(unbounded),
            _ => unbounded(),
        },
        K::CallMethod { .. } | K::CallStatic { .. } => unbounded(),
        K::Construct { object, .. } => return_type(object),
        K::ConstructProp { ty, .. } => ty.clone().unwrap_or_else(unbounded),
        K::ConstructSuper { .. } => unbounded(),
        K::InitVector { subtype, .. } => vector_apply_type(subtype),
        K::NewArray { .. } => type_array(),
        K::NewObject { .. } => type_object(),
        K::NewFunction { .. } => type_function(),
        K::NewActivation { .. } | K::StoreNewActivation { .. } => unbounded(),
        K::HasNext { .. } => type_boolean(),
        K::NextName { .. } | K::NextValue { .. } => unbounded(),
        K::Coerce { ty, .. } => ty.clone(),
        K::Convert { ty } => ty.clone(),
        K::Class { .. } => unbounded(),
        K::IncLocal { .. } | K::DecLocal { .. } => unbounded(),
        K::Increment | K::Decrement => type_number(),
        K::PostIncrement { ty, .. } | K::PostDecrement { ty, .. } => {
            ty.clone().unwrap_or_else(unbounded)
        }
        K::EscapeXAttr | K::EscapeXElem => unbounded(),
        K::FilteredCheck { .. } => unbounded(),
        K::SetLocal { ty, .. } => ty.clone().unwrap_or_else(unbounded),
        K::ReturnVoid | K::ReturnValue => unbounded(),
        K::Throw => unbounded(),
        // TraitSlotConstAVM2Item returns Java null here
        K::TraitSlotConst { .. } => unbounded(),
        K::Unparsed { .. } => unbounded(),
        K::With { .. } | K::WithEnd { .. } | K::WithObject { .. } => unbounded(),
        K::DefaultXMLNamespace { .. } => unbounded(),
        K::Declaration { ty, .. } => ty.clone().unwrap_or_else(unbounded),
        K::Exception { .. }
        | K::Filter { .. }
        | K::ForEachIn { .. }
        | K::ForIn { .. }
        | K::Try { .. } => unbounded(),
        K::BinaryOp {
            op, left, right, ..
        } => match op {
            super::item::BinOp::Add => {
                let lt = return_type(left);
                let rt = return_type(right);
                if type_equals(&lt, &type_string()) || type_equals(&rt, &type_string()) {
                    type_string()
                } else {
                    type_number()
                }
            }
            super::item::BinOp::AsType => return_type(right),
            super::item::BinOp::BitAnd
            | super::item::BinOp::BitOr
            | super::item::BinOp::BitXor
            | super::item::BinOp::LShift
            | super::item::BinOp::RShift
            | super::item::BinOp::URShift => type_int(),
            super::item::BinOp::Eq
            | super::item::BinOp::StrictEq
            | super::item::BinOp::Neq
            | super::item::BinOp::StrictNeq
            | super::item::BinOp::Lt
            | super::item::BinOp::Le
            | super::item::BinOp::Gt
            | super::item::BinOp::Ge
            | super::item::BinOp::IsType
            | super::item::BinOp::InstanceOf
            | super::item::BinOp::In => type_boolean(),
            super::item::BinOp::And | super::item::BinOp::Or => type_boolean(),
            super::item::BinOp::NullCoalesce => return_type(left),
            _ => type_number(),
        },
        K::UnaryOp { op, ty, .. } => match op {
            super::item::UnOp::PreIncrement | super::item::UnOp::PreDecrement => {
                ty.clone().unwrap_or_else(unbounded)
            }
            super::item::UnOp::Not => type_boolean(),
            super::item::UnOp::TypeOf => type_string(),
            super::item::UnOp::BitNot => type_int(),
            _ => type_number(),
        },
        K::Parenthesis => b.value.as_ref().map_or_else(unbounded, return_type),
        K::True | K::False => type_boolean(),
        K::CommaExpression { commands } => commands.last().map_or_else(unbounded, return_type),
        K::Duplicate { .. }
        | K::DuplicateSource { .. }
        | K::SetTemporary { .. }
        | K::Temporary { .. } => b.value.as_ref().map_or_else(unbounded, return_type),
        K::Pop { resolved_value, .. } => {
            resolved_value.as_ref().map_or_else(unbounded, return_type)
        }
        K::Type { .. } | K::UnboundedType => it.clone(),
        _ => unbounded(),
    }
}

// ---------------------------------------------------------------------------
// hasReturnValue()
// ---------------------------------------------------------------------------

/// `hasReturnValue()`: `AVM2Item` defaults to **false**; the graph operator
/// families (`BinaryOpItem` / `UnaryOpItem` subclasses) return true.
pub fn has_return_value(it: &It) -> bool {
    match &it.borrow().k {
        // true overrides
        K::AlchemyLoad { .. }
        | K::AlchemySignExtend { .. }
        | K::ApplyType { .. }
        | K::BinaryOp { .. }
        | K::Bool(_)
        | K::Int(_)
        | K::Double(_)
        | K::Float(_)
        | K::Float4(_)
        | K::Decimal(_)
        | K::Str { .. }
        | K::RegExp { .. }
        | K::XML { .. }
        | K::This { .. }
        | K::Global
        | K::LocalReg { .. }
        | K::NameSpace { .. }
        | K::GetLex { .. }
        | K::FindProperty { .. }
        | K::FindDef { .. }
        | K::GetProperty { .. }
        | K::GetSlot { .. }
        | K::GetSuper { .. }
        | K::HasNext { .. }
        | K::NextName { .. }
        | K::NextValue { .. }
        | K::Coerce { .. }
        | K::Convert { .. }
        | K::Construct { .. }
        | K::ConstructProp { .. }
        | K::InitVector { .. }
        | K::NewArray { .. }
        | K::NewFunction { .. }
        | K::NewObject { .. }
        | K::NewActivation { .. }
        | K::Null
        | K::Nan
        | K::DNan
        | K::Undefined
        | K::DeleteProperty { .. }
        | K::Increment
        | K::Decrement
        | K::PostIncrement { .. }
        | K::PostDecrement { .. }
        | K::UnaryOp { .. }
        | K::Parenthesis
        | K::True
        | K::False
        | K::Pop { .. }
        | K::SetTemporary { .. }
        | K::Temporary { .. }
        | K::Duplicate { .. }
        | K::DuplicateSource { .. }
        | K::Ternary { .. }
        | K::Type { .. }
        | K::UnboundedType => true,
        // everything else: AVM2Item / explicit false overrides
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// isCompileTime / isConvertedCompileTime
// ---------------------------------------------------------------------------

/// `GraphTargetItem.isCompileTime()` (no-arg): seed with `this` unless it is
/// a `SimpleValue`.
pub fn is_compile_time_root(it: &It) -> bool {
    let mut deps = JSet::new();
    if !is_simple_value(it) {
        deps.insert(it.clone());
    }
    is_compile_time(it, &mut deps)
}

/// `isCompileTime(Set<GraphTargetItem> dependencies)`.
pub fn is_compile_time(it: &It, deps: &mut JSet) -> bool {
    let b = it.borrow();
    match &b.k {
        // constant leaves
        K::Bool(_)
        | K::Decimal(_)
        | K::Double(_)
        | K::False
        | K::True
        | K::Float4(_)
        | K::Float(_)
        | K::Int(_)
        | K::Null
        | K::Str { .. }
        | K::Undefined
        | K::RegExp { .. } => true,
        // LocalRegAVM2Item
        K::LocalReg {
            computed_value: Some(c),
            ..
        } => matches!(&c.borrow().k, K::Undefined),
        K::LocalReg { .. } => false,
        // CoerceAVM2Item
        K::Coerce { ty, .. } => {
            let value = match &b.value {
                Some(v) => v.clone(),
                None => return false,
            };
            if deps.contains(&value) {
                return false;
            }
            deps.insert(value.clone());
            let name = type_item_to_string(ty);
            if matches!(
                name.as_str(),
                "String" | "Boolean" | "int" | "uint" | "Number" | "float" | "float4"
            ) {
                is_converted_compile_time(&value, deps)
            } else {
                false
            }
        }
        // TypeOfAVM2Item overrides UnaryOpItem's pattern
        K::UnaryOp {
            op: super::item::UnOp::TypeOf,
            ..
        } => {
            let Some(value) = &b.value else { return false };
            if deps.contains(value) {
                return false;
            }
            if !is_simple_value(value) {
                deps.insert(value.clone());
            }
            is_compile_time(value, deps)
        }
        // ConvertAVM2Item / UnaryOpItem (Neg, UnPlus, BitNot, ++x, --x)
        K::Convert { .. } | K::UnaryOp { .. } => {
            let Some(value) = &b.value else { return false };
            if deps.contains(value) {
                return false;
            }
            deps.insert(value.clone());
            is_converted_compile_time(value, deps)
        }
        // Increment / Decrement / NotItem / Duplicate family /
        // SetTemporaryItem / TemporaryItem / TypeOfAVM2Item
        K::Increment
        | K::Decrement
        | K::Duplicate { .. }
        | K::DuplicateSource { .. }
        | K::SetTemporary { .. }
        | K::Temporary { .. } => {
            let Some(value) = &b.value else { return false };
            if deps.contains(value) {
                return false;
            }
            if !is_simple_value(value) {
                deps.insert(value.clone());
            }
            is_compile_time(value, deps)
        }
        // BinaryOpItem
        K::BinaryOp { left, right, .. } => {
            if deps.contains(left) {
                return false;
            }
            if !is_simple_value(left) {
                deps.insert(left.clone());
            }
            if !Rc::ptr_eq(left, right) && deps.contains(right) {
                return false;
            }
            if !is_simple_value(right) {
                deps.insert(right.clone());
            }
            is_converted_compile_time(left, deps) && is_converted_compile_time(right, deps)
        }
        // IfItem
        K::If { expression, .. } => {
            if deps.contains(expression) {
                return false;
            }
            if !is_simple_value(expression) {
                deps.insert(expression.clone());
            }
            is_compile_time(expression, deps)
        }
        // NewArrayAVM2Item
        K::NewArray { values } => values.iter().all(|v| is_compile_time(v, deps)),
        // NewObjectAVM2Item
        K::NewObject { pairs } => pairs
            .iter()
            .all(|(n, v)| is_compile_time(n, deps) && is_compile_time(v, deps)),
        // CallAVM2Item
        K::Call { function, args, .. } => {
            if args.iter().any(|a| !is_compile_time(a, deps)) {
                return false;
            }
            if let K::GetLex { raw, .. } = &function.borrow().k {
                return ecma::is_bundled(raw);
            }
            false
        }
        // TypeOfAVM2Item
        _ => {
            drop(b);
            // GetPropertyAVM2Item.isCompileTime
            let bb = it.borrow();
            if let K::GetProperty {
                object: Some(o), ..
            } = &bb.k
            {
                if is_simple_value(o) {
                    return true;
                }
                let ob = o.borrow();
                if let K::NewArray { values } = &ob.k {
                    if values.is_empty() {
                        return true;
                    }
                }
                if let K::NewObject { pairs } = &ob.k {
                    if pairs.is_empty() {
                        return true;
                    }
                }
                return false;
            }
            false
        }
    }
}

/// `isConvertedCompileTime(Set)`: the base delegates to `isCompileTime()`
/// (the no-arg form with a fresh dependency set).
pub fn is_converted_compile_time(it: &It, deps: &mut JSet) -> bool {
    let b = it.borrow();
    match &b.k {
        // LocalRegAVM2Item
        K::LocalReg { computed_value, .. } => match computed_value {
            Some(c) => {
                matches!(&c.borrow().k, K::This { .. }) && is_converted_compile_time(c, deps)
            }
            None => false,
        },
        // ThisAVM2Item
        K::This { basic_object, .. } => *basic_object,
        // GetPropertyAVM2Item: the `x.constructor` special case
        K::GetProperty {
            object: Some(o),
            prop,
            ..
        } => {
            let constructor_named = {
                let pb = prop.borrow();
                if let K::FullMultiname { name: Some(n), .. } = &pb.k {
                    is_compile_time(n, &mut JSet::new()) && {
                        matches!(&n.borrow().k, K::Str { value, .. } if value == "constructor")
                    }
                } else {
                    false
                }
            };
            if constructor_named {
                if let Some(obj) = get_result(o) {
                    let t = ecma::ecma_type(&obj);
                    if t != EcmaType::Object && t.class_name().is_some() {
                        return true;
                    }
                    if matches!(obj, Val::Object(_)) {
                        return true;
                    }
                }
            }
            drop(b);
            is_compile_time(it, deps)
        }
        _ => {
            drop(b);
            is_compile_time_root(it)
        }
    }
}

// ---------------------------------------------------------------------------
// getResult() and the views
// ---------------------------------------------------------------------------

/// `getResult()` per class; `None` stands for Java `null`.
pub fn get_result(it: &It) -> Option<Val> {
    let b = it.borrow();
    match &b.k {
        K::Bool(v) => Some(Val::Bool(*v)),
        K::Int(v) => Some(Val::Int(*v)),
        K::Double(v) => Some(Val::Double(*v)),
        K::Float(v) => Some(Val::Float(*v)),
        K::Float4(v) => Some(Val::Float4(*v)),
        K::Decimal(v) => Some(Val::Decimal(*v)),
        K::Str { value, .. } => Some(Val::Str(value.clone())),
        K::Null => Some(Val::Null),
        K::Undefined => Some(Val::Undefined),
        K::True => Some(Val::Bool(true)),
        K::False => Some(Val::Bool(false)),
        // LocalRegAVM2Item
        K::LocalReg { computed_value, .. } => computed_value.as_ref().and_then(get_result),
        // IncrementAVM2Item / DecrementAVM2Item
        K::Increment => Some(Val::Double(result_as_number(b.value.as_ref()?) + 1.0)),
        K::Decrement => Some(Val::Double(result_as_number(b.value.as_ref()?) - 1.0)),
        // DuplicateItem / DuplicateSourceItem / SetTemporaryItem / TemporaryItem
        K::Duplicate { .. }
        | K::DuplicateSource { .. }
        | K::SetTemporary { .. }
        | K::Temporary { .. } => b.value.as_ref().and_then(get_result),
        // PopItemAVM2Item
        K::Pop { resolved_value, .. } => {
            return match resolved_value {
                Some(v) => get_result(v),
                None => Some(Val::Null),
            };
        }
        // NewArrayAVM2Item
        K::NewArray { values } => {
            let mut ovalues = Vec::new();
            for v in values {
                match get_result(v) {
                    Some(o) => ovalues.push(o),
                    None => return None,
                }
            }
            Some(Val::Object(Rc::new(ValObject::array(ovalues))))
        }
        // NewObjectAVM2Item
        K::NewObject { pairs } => {
            let mut attributes = std::collections::HashMap::new();
            for (n, v) in pairs {
                let key = match get_result(n) {
                    Some(k) => ecma::to_string(&k),
                    // toString(null) == "null"
                    None => "null".to_string(),
                };
                attributes.insert(key, get_result(v).unwrap_or(Val::Undefined));
            }
            Some(Val::Object(Rc::new(ValObject {
                values: None,
                attributes,
                type_name: "Object".to_string(),
                raw_to_string: None,
            })))
        }
        // GlobalAVM2Item
        K::Global => Some(Val::Object(Rc::new(ValObject {
            values: None,
            attributes: std::collections::HashMap::new(),
            type_name: String::new(),
            raw_to_string: Some("global".to_string()),
        }))),
        // ThisAVM2Item
        K::This {
            class_name,
            basic_object,
            ..
        } => {
            if *basic_object {
                let tn = class_name
                    .as_ref()
                    .map(|c| c.last().to_string())
                    .unwrap_or_default();
                Some(Val::Object(Rc::new(ValObject {
                    values: None,
                    attributes: std::collections::HashMap::new(),
                    type_name: tn,
                    raw_to_string: None,
                })))
            } else {
                None
            }
        }
        // GetPropertyAVM2Item
        K::GetProperty {
            object: Some(o),
            prop,
            ..
        } => {
            let ores = get_result(o);
            let t = ores.as_ref().map_or(EcmaType::Null, ecma::ecma_type);
            let resolved = match &prop.borrow().k {
                K::FullMultiname { resolved, .. } => resolved.clone(),
                _ => None,
            };
            if let (Some(ores_val), Some(name)) = (&ores, &resolved) {
                if t != EcmaType::Object {
                    if let Some(p) = t.get_property(ores_val, name) {
                        return Some(p);
                    }
                }
            }
            let ob = o.borrow();
            if let K::NewArray { values } = &ob.k {
                if values.is_empty() {
                    return Some(Val::Undefined);
                }
            }
            if let K::NewObject { pairs } = &ob.k {
                if pairs.is_empty() {
                    return Some(Val::Undefined);
                }
            }
            None
        }
        // BinaryOpItem family
        K::BinaryOp {
            op, left, right, ..
        } => binary_result(*op, left, right),
        // UnaryOpItem family
        K::UnaryOp { op, .. } => {
            let value = b.value.as_ref()?;
            match op {
                super::item::UnOp::Not => Some(Val::Bool(!result_as_boolean(value))),
                super::item::UnOp::Neg => Some(Val::Double(-result_as_number(value))),
                super::item::UnOp::UnPlus => Some(Val::Double(result_as_number(value))),
                super::item::UnOp::BitNot => Some(Val::Long(!result_as_long(value))),
                super::item::UnOp::TypeOf => Some(Val::Str(typeof_result(value))),
                super::item::UnOp::PreIncrement | super::item::UnOp::PreDecrement => None,
            }
        }
        // CallAVM2Item
        K::Call { function, args, .. } => {
            // guard: isCompileTime()
            if !is_compile_time_root(it) {
                return None;
            }
            let mut oargs = Vec::new();
            for a in args {
                match get_result(a) {
                    Some(r) => oargs.push(r),
                    // Java quirk: `return false` when an argument is null
                    None => return Some(Val::Bool(false)),
                }
            }
            if let K::GetLex { raw, .. } = &function.borrow().k {
                return ecma::bundled_call(raw, &oargs);
            }
            None
        }
        // CoerceAVM2Item
        K::Coerce { ty, .. } => {
            let value = b.value.as_ref()?;
            let ret = get_result(value);
            let name = type_item_to_string(ty);
            match name.as_str() {
                "String" => match &ret {
                    // Java: ret == Null.INSTANCE → ret
                    Some(Val::Null) => ret,
                    // Java: ret == Undefined.INSTANCE → Null
                    Some(Val::Undefined) => Some(Val::Null),
                    _ => Some(Val::Str(result_as_string(value))),
                },
                _ => ret,
            }
        }
        // ConvertAVM2Item
        K::Convert { ty } => {
            let value = b.value.as_ref()?;
            match type_item_to_string(ty).as_str() {
                "Boolean" => Some(Val::Bool(
                    get_result(value).map_or(false, |v| ecma::to_boolean(&v)),
                )),
                "Number" => Some(Val::Double(result_as_number(value))),
                "int" => Some(Val::Int(ecma::to_int32(&Val::Double(result_as_number(
                    value,
                ))))),
                "uint" => Some(Val::Long(ecma::to_uint32(
                    &get_result(value).unwrap_or(Val::Undefined),
                ) as i64)),
                "String" => Some(Val::Str(result_as_string(value))),
                "Object" => get_result(value),
                _ => Some(Val::Object(Rc::new(ValObject::object()))),
            }
        }
        _ => None,
    }
}

trait OptionValExt {}
impl OptionValExt for Option<Val> {}

/// Marker alias kept for readability.
#[allow(dead_code)]
type ObjectMarker = EcmaType;

/// `getResultAsNumber()`: base `EcmaScript.toNumberAs2(getResult())`.
pub fn result_as_number(it: &It) -> f64 {
    let b = it.borrow();
    match &b.k {
        // LocalRegAVM2Item
        K::LocalReg { computed_value, .. } => computed_value.as_ref().map_or(0.0, result_as_number),
        _ => match get_result(it) {
            // toNumberAs2(null) → toNumber(null) → 0.0
            None => 0.0,
            Some(v) => ecma::to_number_as2(&v),
        },
    }
}

/// `getResultAsBoolean()`: base `EcmaScript.toBoolean(getResult())`;
/// `ThisAVM2Item` returns true.
pub fn result_as_boolean(it: &It) -> bool {
    if matches!(&it.borrow().k, K::This { .. }) {
        return true;
    }
    get_result(it).map_or(false, |v| ecma::to_boolean(&v))
}

/// `getResultAsString()`: base `EcmaScript.toString(getResult())`;
/// `GetPropertyAVM2Item` has the `x.constructor` override.
pub fn result_as_string(it: &It) -> String {
    if let K::GetProperty {
        object: Some(o),
        prop,
        ..
    } = &it.borrow().k
    {
        let constructor_named = {
            let pb = prop.borrow();
            if let K::FullMultiname { name: Some(n), .. } = &pb.k {
                is_compile_time(n, &mut JSet::new())
                    && matches!(&n.borrow().k, K::Str { value, .. } if value == "constructor")
            } else {
                false
            }
        };
        if constructor_named {
            if let Some(obj) = get_result(o) {
                let t = ecma::ecma_type(&obj);
                if t != EcmaType::Object {
                    if let Some(cls) = t.class_name() {
                        return format!("[class {cls}]");
                    }
                }
                if let Val::Object(o) = obj {
                    return format!("[class {}]", o.type_name);
                }
            }
            return get_result(it).map_or("null".to_string(), |v| ecma::to_string(&v));
        }
    }
    get_result(it).map_or("null".to_string(), |v| ecma::to_string(&v))
}

fn result_as_long(it: &It) -> i64 {
    result_as_number(it) as i64
}

fn typeof_result(it: &It) -> String {
    let res = get_result(it);
    match res.as_ref().map_or(EcmaType::Null, ecma::ecma_type) {
        EcmaType::Undefined => "undefined".to_string(),
        EcmaType::Null => "object".to_string(),
        EcmaType::Boolean => "Boolean".to_string(),
        EcmaType::Number => "number".to_string(),
        EcmaType::String => "string".to_string(),
        // OBJECT and the unlisted FLOAT / FLOAT4 arms fall through to
        // the trailing `return "object"` in the Java switch
        _ => "object".to_string(),
    }
}

/// The `BinaryOpItem` subclass `getResult()` bodies.
fn binary_result(op: super::item::BinOp, left: &It, right: &It) -> Option<Val> {
    let ln = result_as_number(left);
    let rn = result_as_number(right);
    Some(match op {
        super::item::BinOp::Add => {
            let l = get_result(left).map(|v| ecma::to_primitive(&v, ""));
            let r = get_result(right).map(|v| ecma::to_primitive(&v, ""));
            let lt = l.as_ref().map_or(EcmaType::Null, ecma::ecma_type);
            let rt = r.as_ref().map_or(EcmaType::Null, ecma::ecma_type);
            if lt == EcmaType::String || rt == EcmaType::String {
                let ls = l.as_ref().map_or("null".to_string(), ecma::to_string);
                let rs = r.as_ref().map_or("null".to_string(), ecma::to_string);
                return Some(Val::Str(format!("{ls}{rs}")));
            }
            let ln = l.as_ref().map_or(0.0, ecma::to_number);
            let rn = r.as_ref().map_or(0.0, ecma::to_number);
            Val::Double(ln + rn)
        }
        super::item::BinOp::Subtract => Val::Double(ln - rn),
        super::item::BinOp::Multiply => Val::Double(ln * rn),
        super::item::BinOp::Divide => {
            if rn == 0.0 && !rn.is_nan() {
                if ln < 0.0 {
                    Val::Double(f64::NEG_INFINITY)
                } else if ln > 0.0 {
                    Val::Double(f64::INFINITY)
                } else {
                    Val::Double(f64::NAN)
                }
            } else {
                Val::Double(ln / rn)
            }
        }
        super::item::BinOp::Modulo => {
            if rn.is_nan() || rn == 0.0 {
                Val::Double(f64::NAN)
            } else {
                Val::Long((ln as i64).wrapping_rem(rn as i64))
            }
        }
        super::item::BinOp::LShift => Val::Int((ln as i32).wrapping_shl(rn as u32)),
        // Java `>>` on longs: shift count is the low 6 bits (rn as i64 & 63)
        super::item::BinOp::RShift => Val::Long((ln as i64).wrapping_shr((rn as i64 & 63) as u32)),
        // Java `>>>` on longs
        super::item::BinOp::URShift => {
            Val::Long(((ln as i64) as u64).wrapping_shr((rn as i64 & 63) as u32) as i64)
        }
        super::item::BinOp::BitAnd => Val::Long((ln as i64) & (rn as i64)),
        super::item::BinOp::BitOr => Val::Long((ln as i64) | (rn as i64)),
        super::item::BinOp::BitXor => Val::Long((ln as i64) ^ (rn as i64)),
        super::item::BinOp::Eq => Val::Bool(
            get_result(left)
                .zip(get_result(right))
                .map_or(false, |(x, y)| ecma::equals(&x, &y)),
        ),
        super::item::BinOp::Neq => Val::Bool(
            !get_result(left)
                .zip(get_result(right))
                .map_or(false, |(x, y)| ecma::equals(&x, &y)),
        ),
        super::item::BinOp::StrictEq => {
            let (x, y) = get_result(left).zip(get_result(right))?;
            Val::Bool(ecma::ecma_type(&x) == ecma::ecma_type(&y) && ecma::equals(&x, &y))
        }
        super::item::BinOp::StrictNeq => {
            let (x, y) = get_result(left).zip(get_result(right))?;
            Val::Bool(ecma::ecma_type(&x) != ecma::ecma_type(&y) || !ecma::equals(&x, &y))
        }
        super::item::BinOp::Lt => cmp_branch(left, right, false, false),
        super::item::BinOp::Le => cmp_branch(left, right, true, false),
        super::item::BinOp::Gt => cmp_branch(left, right, false, true),
        super::item::BinOp::Ge => cmp_branch(left, right, true, true),
        _ => return None,
    })
}

/// `Lt`: `compare(L, R) == -1`; `Le`: `compare(R, L) != -1`;
/// `Gt`: `compare(R, L) == -1`; `Ge`: `compare(L, R) != -1`.
/// `swap` selects the compare argument order; `neg` selects `== -1`.
fn cmp_branch(left: &It, right: &It, swap: bool, neg: bool) -> Val {
    let (a, b) = if swap { (right, left) } else { (left, right) };
    let (x, y) = match get_result(a).zip(get_result(b)) {
        Some(pair) => pair,
        None => return Val::Bool(false),
    };
    let ret = ecma::compare(&x, &y);
    match ret {
        Val::Undefined => Val::Undefined,
        Val::Int(reti) => {
            let is_minus_one = reti == -1;
            Val::Bool(if neg { is_minus_one } else { !is_minus_one })
        }
        _ => Val::Bool(false),
    }
}

// ---------------------------------------------------------------------------
// hasSideEffect()
// ---------------------------------------------------------------------------

/// `hasSideEffect()`: overriding classes answer directly, wrappers delegate,
/// the base walks `visit()` recursively.
pub fn has_side_effect(it: &It) -> bool {
    {
        let b = it.borrow();
        match &b.k {
            // override → true
            K::Call { .. }
            | K::CallMethod { .. }
            | K::CallProperty { .. }
            | K::CallStatic { .. }
            | K::CallSuper { .. }
            | K::Construct { .. }
            | K::ConstructProp { .. }
            | K::ConstructSuper { .. }
            | K::DecLocal { .. }
            | K::IncLocal { .. }
            | K::ReturnValue
            | K::ReturnVoid
            | K::SetLocal { .. }
            | K::SetProperty { .. }
            | K::SetSlot { .. }
            | K::SetSuper { .. }
            | K::Throw
            | K::PostDecrement { .. }
            | K::PostIncrement { .. }
            // PreIncrementAVM2Item / PreDecrementAVM2Item
            | K::UnaryOp { op: super::item::UnOp::PreIncrement, .. }
            | K::UnaryOp { op: super::item::UnOp::PreDecrement, .. }
            | K::Swap => return true,
            // delegating overrides
            K::BinaryOp { left, right, .. } => {
                let l = has_side_effect(left);
                if l {
                    return true;
                }
                return has_side_effect(right);
            }
            K::NewArray { values } => return values.iter().any(has_side_effect),
            K::NewObject { pairs } => {
                return pairs.iter().any(|(n, v)| has_side_effect(n) || has_side_effect(v));
            }
            K::Pop { resolved_value, .. } => {
                return resolved_value.as_ref().map_or(true, |v| has_side_effect(v));
            }
            _ => {}
        }
    }
    // UnaryOpItem / Duplicate family delegate to `value`; everything else is
    // the base recursive walk over visit() sub-items
    let is_wrapper = matches!(
        it.borrow().k,
        K::UnaryOp { .. }
            | K::Duplicate { .. }
            | K::DuplicateSource { .. }
            | K::SetTemporary { .. }
            | K::Temporary { .. }
            | K::Increment
            | K::Decrement
            | K::Coerce { .. }
            | K::Convert { .. }
            | K::EscapeXAttr
            | K::EscapeXElem
            | K::NotCompileTime
            | K::Parenthesis
    );
    if is_wrapper {
        if let Some(v) = it.borrow().value.as_ref() {
            return has_side_effect(v);
        }
        return false;
    }
    sub_items(it).into_iter().any(|s| has_side_effect(&s))
}

/// Logical operators can return either operand, including null. Their
/// Boolean predicate type does not justify replacing coerce_s by String().
pub(super) fn needs_string_conversion(value: &It, source: &str) -> bool {
    matches!(source, "int" | "uint" | "Number" | "Boolean")
        && !matches!(&value.borrow().k, K::BinaryOp {
            op: super::item::BinOp::And | super::item::BinOp::Or, ..
        })
}
