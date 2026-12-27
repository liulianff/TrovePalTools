//! Java object semantics the FFDec code leans on: `equals` / `hashCode` of
//! the item classes, `Objects.equals`, `List.equals/hashCode`, and a
//! `HashMap`/`HashSet` with Java's bucket iteration order (FFDec iterates
//! hash sets in places, so the order is part of the output).

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hasher;
use std::rc::Rc;

use super::item::{It, K};
use super::names::DottedChain;

thread_local! {
    static NEXT_ID: RefCell<u32> = const { RefCell::new(1) };
}

/// A per-object identity hash standing in for Java's
/// `System.identityHashCode` (a pseudo-random value per object there; ours is
/// a scramble of an allocation counter — arbitrary but stable per item).
pub fn next_identity_hash() -> i32 {
    NEXT_ID.with(|c| {
        let mut n = c.borrow_mut();
        let id = *n;
        *n = n.wrapping_add(1);
        let mut x: u32 = id.wrapping_mul(0x9E37_79B9);
        x ^= x >> 16;
        x = x.wrapping_mul(0x85EB_CA6B);
        x ^= x >> 13;
        x as i32
    })
}

/// `String.hashCode`.
pub fn str_hash(s: &str) -> i32 {
    let mut h: i32 = 0;
    for c in s.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(c as i32);
    }
    h
}

/// `Boolean.hashCode`.
pub fn bool_hash(b: bool) -> i32 {
    if b {
        1231
    } else {
        1237
    }
}

/// `Double.doubleToLongBits`: every NaN collapses to one canonical NaN.
pub fn canonical_double_bits(d: f64) -> u64 {
    if d.is_nan() {
        0x7ff8_0000_0000_0000
    } else {
        d.to_bits()
    }
}

/// `Double.hashCode`: `(int) (bits ^ (bits >>> 32))`.
pub fn double_hash(d: f64) -> i32 {
    let bits = canonical_double_bits(d);
    (bits ^ (bits >> 32)) as i32
}

/// `Double.equals`.
pub fn double_eq(a: f64, b: f64) -> bool {
    canonical_double_bits(a) == canonical_double_bits(b)
}

/// `Float.hashCode` / `Float.equals`: `floatToIntBits`.
pub fn float_hash(f: f32) -> i32 {
    (if f.is_nan() {
        0x7fc0_0000u32
    } else {
        f.to_bits()
    }) as i32
}

pub fn float_eq(a: f32, b: f32) -> bool {
    float_hash(a) == float_hash(b)
}

/// `Long.hashCode`.
pub fn long_hash(v: i64) -> i32 {
    (v ^ (v >> 32)) as i32
}

/// `DottedChain.hashCode`: `41 * 7 + parts.hashCode()` (PathPart hash
/// `79*(79*(79*5 + name) + attribute) + suffix`).
pub fn dotted_hash(d: &DottedChain) -> i32 {
    let mut h = 1i32;
    for p in &d.parts {
        let mut ph = 5i32;
        ph = ph.wrapping_mul(79).wrapping_add(str_hash(&p.name));
        ph = ph
            .wrapping_mul(79)
            .wrapping_add(if p.attribute { 1 } else { 0 });
        ph = ph
            .wrapping_mul(79)
            .wrapping_add(str_hash(&p.namespace_suffix));
        h = h.wrapping_mul(31).wrapping_add(ph);
    }
    7i32.wrapping_mul(41).wrapping_add(h)
}

fn opt_str_hash(s: &Option<String>) -> i32 {
    s.as_ref().map_or(0, |s| str_hash(s))
}

/// Java `List.hashCode()` over items: `31 * h + e.hashCode()`.
pub fn list_hash(a: &[It]) -> i32 {
    let mut h = 1i32;
    for e in a {
        h = h.wrapping_mul(31).wrapping_add(java_hash(e));
    }
    h
}

/// `List.hashCode()` over `(name, value)` pairs (`NameValuePair.hashCode` is
/// `73 * 7 + name.hashCode()`).
fn pairs_hash(a: &[(It, It)]) -> i32 {
    let mut h = 1i32;
    for (n, _) in a {
        h = h
            .wrapping_mul(31)
            .wrapping_add(7i32.wrapping_mul(73).wrapping_add(java_hash(n)));
    }
    h
}

fn opt_hash(a: &Option<It>) -> i32 {
    a.as_ref().map_or(0, |e| java_hash(e))
}

fn list_eq(a: &[It], b: &[It]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| value_equals(x, y))
}

fn pairs_eq(a: &[(It, It)], b: &[(It, It)]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(x, y)| value_equals(&x.0, &y.0) && value_equals(&x.1, &y.1))
}

fn opt_eq(a: &Option<It>, b: &Option<It>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => value_equals(x, y),
        _ => false,
    }
}

thread_local! {
    /// Multiname index → Java `hashCode()` of the pool entry.
    static POOL_IDENTITY: RefCell<HashMap<u32, i32>> = RefCell::new(HashMap::new());
}

/// `Multiname.hashCode`: kind, the four indices and the *identity* hash of
/// the `int[] params` array (an array has no value `hashCode` in Java).
pub fn multiname_hash(index: u32) -> i32 {
    POOL_IDENTITY
        .with(|p| p.borrow().get(&index).copied())
        .unwrap_or(index as i32)
}

/// Compute and register `Multiname.hashCode()` for every pool multiname;
/// `params_hash[i]` stands in for the identity hash of entry `i`'s params
/// array (`0` when `params == null`).
pub fn register_pool_hashes(pool: &[swfdec_abc::model::Multiname], params_hash: &[i32]) {
    POOL_IDENTITY.with(|p| {
        let mut p = p.borrow_mut();
        p.clear();
        for (i, m) in pool.iter().enumerate() {
            let mut h = 7i32;
            h = h.wrapping_mul(53).wrapping_add(m.kind as i32);
            h = h.wrapping_mul(53).wrapping_add(m.name as i32);
            h = h.wrapping_mul(53).wrapping_add(m.ns as i32);
            h = h.wrapping_mul(53).wrapping_add(m.ns_set as i32);
            h = h.wrapping_mul(53).wrapping_add(m.qname as i32);
            h = h
                .wrapping_mul(53)
                .wrapping_add(params_hash.get(i).copied().unwrap_or(0));
            p.insert(i as u32 + 1, h);
        }
    });
}

/// The Java `hashCode()` of an item. Classes without an override get an
/// identity hash (`Item.id_hash`), exactly like Java's default.
pub fn java_hash(a: &It) -> i32 {
    let b = a.borrow();
    match &b.k {
        // classes with a constant hashCode
        K::Undefined
        | K::Null
        | K::Nan
        | K::DNan
        | K::Global
        | K::This { .. }
        | K::NewActivation { .. }
        | K::ReturnVoid
        | K::ReturnValue
        | K::Throw
        | K::Increment
        | K::Decrement
        | K::EscapeXAttr
        | K::EscapeXElem
        | K::Push { .. }
        | K::UnaryOp { .. }
        | K::True
        | K::False => 3,
        K::Bool(v) => 7i32.wrapping_mul(79).wrapping_add(bool_hash(*v)),
        K::Int(v) => 3i32.wrapping_mul(79).wrapping_add(*v),
        K::Double(v) => 7i32.wrapping_mul(53).wrapping_add(double_hash(*v)),
        K::Float(v) => 7i32.wrapping_mul(53).wrapping_add(float_hash(*v)),
        K::Float4(v) => {
            let mut h = 7i32;
            for f in v {
                h = h.wrapping_mul(53).wrapping_add(float_hash(*f));
            }
            h
        }
        K::Decimal(v) => {
            let mut h = 7i32;
            for x in v {
                h = h.wrapping_mul(53).wrapping_add(*x as i32);
            }
            h
        }
        K::Str { value, .. } => 7i32.wrapping_mul(67).wrapping_add(str_hash(value)),
        K::RegExp { pattern, modifier } => 7i32
            .wrapping_mul(89)
            .wrapping_add(str_hash(pattern))
            .wrapping_mul(89)
            .wrapping_add(str_hash(modifier)),
        K::XML { parts } => 3i32.wrapping_mul(59).wrapping_add(list_hash(parts)),
        K::LocalReg { reg, .. } => 3i32.wrapping_mul(67).wrapping_add(*reg),
        K::NameSpace { ns_index, .. } => 3i32.wrapping_mul(31).wrapping_add(*ns_index),
        K::FullMultiname {
            mn,
            name,
            ns,
            property,
            ..
        } => 3i32
            .wrapping_mul(29)
            .wrapping_add(*mn)
            .wrapping_mul(29)
            .wrapping_add(opt_hash(name))
            .wrapping_mul(29)
            .wrapping_add(opt_hash(ns))
            .wrapping_mul(29)
            .wrapping_add(if *property { 1 } else { 0 }),
        K::GetLex { property_name, .. } => 3i32
            .wrapping_mul(29)
            .wrapping_add(multiname_hash(*property_name as u32)),
        K::FindDef { property_name } => 5i32
            .wrapping_mul(83)
            .wrapping_add(multiname_hash(*property_name as u32)),
        K::FindProperty { prop } => 3i32.wrapping_mul(47).wrapping_add(java_hash(prop)),
        K::GetProperty { object, prop, .. } => 3i32
            .wrapping_mul(97)
            .wrapping_add(opt_hash(object))
            .wrapping_mul(97)
            .wrapping_add(java_hash(prop)),
        K::GetSlot {
            scope, slot_index, ..
        } => 3i32
            .wrapping_mul(67)
            .wrapping_add(opt_hash(scope))
            .wrapping_mul(67)
            .wrapping_add(*slot_index),
        K::GetSuper { object, prop, .. } => 3i32
            .wrapping_mul(29)
            .wrapping_add(java_hash(object))
            .wrapping_mul(29)
            .wrapping_add(java_hash(prop)),
        K::HasNext { index, obj } => 5i32
            .wrapping_mul(29)
            .wrapping_add(java_hash(index))
            .wrapping_mul(29)
            .wrapping_add(java_hash(obj)),
        K::NextName { index, obj, .. } => 7i32
            .wrapping_mul(89)
            .wrapping_add(java_hash(index))
            .wrapping_mul(89)
            .wrapping_add(java_hash(obj)),
        K::NextValue { index, obj, .. } => 5i32
            .wrapping_mul(53)
            .wrapping_add(java_hash(index))
            .wrapping_mul(53)
            .wrapping_add(java_hash(obj)),
        K::IncLocal { reg, .. } => 7i32.wrapping_mul(59).wrapping_add(*reg),
        K::DecLocal { reg, .. } => 3i32.wrapping_mul(73).wrapping_add(*reg),
        K::InitProperty { object, prop, .. } => 3i32
            .wrapping_mul(17)
            .wrapping_add(opt_hash(object))
            .wrapping_mul(17)
            .wrapping_add(java_hash(prop)),
        K::InitVector { subtype, args } => 5i32
            .wrapping_mul(31)
            .wrapping_add(java_hash(subtype))
            .wrapping_mul(31)
            .wrapping_add(list_hash(args)),
        K::NewArray { values } => 5i32.wrapping_mul(73).wrapping_add(list_hash(values)),
        K::NewFunction {
            function_name,
            method_index,
            ..
        } => 3i32
            .wrapping_mul(37)
            .wrapping_add(str_hash(function_name))
            .wrapping_mul(37)
            .wrapping_add(*method_index),
        K::NewObject { pairs } => 3i32.wrapping_mul(67).wrapping_add(pairs_hash(pairs)),
        K::PostDecrement { object, .. } => 3i32.wrapping_mul(67).wrapping_add(java_hash(object)),
        K::PostIncrement { object, .. } => 3i32.wrapping_mul(89).wrapping_add(java_hash(object)),
        K::SetLocal { reg, .. } => 7i32.wrapping_mul(67).wrapping_add(*reg),
        K::SetSlot {
            scope, slot_index, ..
        } => 3i32
            .wrapping_mul(29)
            .wrapping_add(opt_hash(scope))
            .wrapping_mul(29)
            .wrapping_add(*slot_index),
        K::SetSuper { object, prop, .. } => 5i32
            .wrapping_mul(67)
            .wrapping_add(java_hash(object))
            .wrapping_mul(67)
            .wrapping_add(java_hash(prop)),
        K::Unparsed { value } => 5i32.wrapping_mul(89).wrapping_add(str_hash(value)),
        K::With { scope, items } => 5i32
            .wrapping_mul(73)
            .wrapping_add(java_hash(scope))
            .wrapping_mul(73)
            .wrapping_add(list_hash(items)),
        K::WithEnd { scope } => 7i32.wrapping_mul(53).wrapping_add(java_hash(scope)),
        K::WithObject { scope } => 7i32.wrapping_mul(79).wrapping_add(java_hash(scope)),
        K::DeleteProperty { object, prop, .. } => 3i32
            .wrapping_mul(53)
            .wrapping_add(java_hash(object))
            .wrapping_mul(53)
            .wrapping_add(java_hash(prop)),
        K::ApplyType { object, params } => 3i32
            .wrapping_mul(79)
            .wrapping_add(java_hash(object))
            .wrapping_mul(79)
            .wrapping_add(list_hash(params)),
        K::Call {
            receiver,
            function,
            args,
        } => 5i32
            .wrapping_mul(97)
            .wrapping_add(opt_hash(receiver))
            .wrapping_mul(97)
            .wrapping_add(java_hash(function))
            .wrapping_mul(97)
            .wrapping_add(list_hash(args)),
        K::CallMethod {
            receiver,
            method_name,
            args,
        } => 7i32
            .wrapping_mul(61)
            .wrapping_add(opt_hash(receiver))
            .wrapping_mul(61)
            .wrapping_add(str_hash(method_name))
            .wrapping_mul(61)
            .wrapping_add(list_hash(args)),
        K::CallProperty {
            receiver,
            prop,
            args,
            is_void,
            ..
        } => 5i32
            .wrapping_mul(17)
            .wrapping_add(java_hash(receiver))
            .wrapping_mul(17)
            .wrapping_add(java_hash(prop))
            .wrapping_mul(17)
            .wrapping_add(list_hash(args))
            .wrapping_mul(17)
            .wrapping_add(if *is_void { 1 } else { 0 }),
        K::CallStatic {
            receiver,
            method_name,
            args,
        } => 7i32
            .wrapping_mul(29)
            .wrapping_add(java_hash(receiver))
            .wrapping_mul(29)
            .wrapping_add(str_hash(method_name))
            .wrapping_mul(29)
            .wrapping_add(list_hash(args)),
        K::CallSuper {
            receiver,
            multiname,
            args,
            is_void,
        } => 7i32
            .wrapping_mul(53)
            .wrapping_add(java_hash(receiver))
            .wrapping_mul(53)
            .wrapping_add(java_hash(multiname))
            .wrapping_mul(53)
            .wrapping_add(list_hash(args))
            .wrapping_mul(53)
            .wrapping_add(if *is_void { 1 } else { 0 }),
        K::Coerce { ty } => 5i32.wrapping_mul(67).wrapping_add(java_hash(ty)),
        K::Construct { object, args, .. } => 7i32
            .wrapping_mul(59)
            .wrapping_add(java_hash(object))
            .wrapping_mul(59)
            .wrapping_add(list_hash(args)),
        K::ConstructProp {
            object, prop, args, ..
        } => 7i32
            .wrapping_mul(67)
            .wrapping_add(java_hash(object))
            .wrapping_mul(67)
            .wrapping_add(java_hash(prop))
            .wrapping_mul(67)
            .wrapping_add(list_hash(args)),
        K::ConstructSuper { object, args } => 5i32
            .wrapping_mul(71)
            .wrapping_add(java_hash(object))
            .wrapping_mul(71)
            .wrapping_add(list_hash(args)),
        K::ForEachIn {
            iterator,
            collection,
            commands,
            ..
        } => 7i32
            .wrapping_mul(79)
            .wrapping_add(java_hash(iterator))
            .wrapping_mul(79)
            .wrapping_add(java_hash(collection))
            .wrapping_mul(79)
            .wrapping_add(list_hash(commands)),
        K::ForIn {
            iterator,
            collection,
            commands,
            ..
        } => 7i32
            .wrapping_mul(83)
            .wrapping_add(java_hash(iterator))
            .wrapping_mul(83)
            .wrapping_add(java_hash(collection))
            .wrapping_mul(83)
            .wrapping_add(list_hash(commands)),
        K::Convert { ty } => 3i32.wrapping_mul(23).wrapping_add(java_hash(ty)),
        K::GetDescendants {
            object, multiname, ..
        } => 7i32
            .wrapping_mul(67)
            .wrapping_add(java_hash(object))
            .wrapping_mul(67)
            .wrapping_add(java_hash(multiname)),
        K::DefaultXMLNamespace { ns } => 7i32.wrapping_mul(97).wrapping_add(java_hash(ns)),
        K::FilteredCheck { object } => 3i32.wrapping_mul(47).wrapping_add(java_hash(object)),
        K::BinaryOp {
            op, left, right, ..
        } => 7i32
            .wrapping_mul(71)
            .wrapping_add(java_hash(left))
            .wrapping_mul(71)
            .wrapping_add(java_hash(right))
            .wrapping_mul(71)
            .wrapping_add(str_hash(op.operator())),
        K::Ternary {
            expression,
            on_true,
            on_false,
        } => 5i32
            .wrapping_mul(61)
            .wrapping_add(java_hash(expression))
            .wrapping_mul(61)
            .wrapping_add(java_hash(on_true))
            .wrapping_mul(61)
            .wrapping_add(java_hash(on_false)),
        K::Type {
            full_type_name, ns, ..
        } => 5i32
            .wrapping_mul(17)
            .wrapping_add(dotted_hash(full_type_name))
            .wrapping_mul(17)
            .wrapping_add(opt_str_hash(ns)),
        K::AlchemyLoad { ty, size, ofs } => 7i32
            .wrapping_mul(79)
            .wrapping_add(java_hash(ty))
            .wrapping_mul(79)
            .wrapping_add(*size)
            .wrapping_mul(79)
            .wrapping_add(java_hash(ofs)),
        K::AlchemySignExtend { size } => 7i32.wrapping_mul(31).wrapping_add(*size),
        K::AlchemyStore { ty, size, ofs } => 5i32
            .wrapping_mul(97)
            .wrapping_add(java_hash(ty))
            .wrapping_mul(97)
            .wrapping_add(*size)
            .wrapping_mul(97)
            .wrapping_add(java_hash(ofs)),
        // no hashCode() override → identity hash
        _ => b.id_hash,
    }
}

/// Classes whose `equals(Object obj)` returns true for any object.
fn always_true(k: &K) -> bool {
    matches!(
        k,
        K::DNan
            | K::Global
            | K::Nan
            | K::NewActivation { .. }
            | K::Null
            | K::ReturnVoid
            | K::This { .. }
            | K::Undefined
            | K::True
            | K::False
    )
}

/// Classes casting to `GraphTargetItem` in `equals` and comparing `value`
/// only — equal to an item of *any* class carrying an equal `value`.
fn compares_base_value(k: &K) -> bool {
    matches!(
        k,
        K::Decrement
            | K::EscapeXAttr
            | K::EscapeXElem
            | K::Increment
            | K::ReturnValue
            | K::Throw
            | K::Push { .. }
            | K::UnaryOp { .. }
    )
}

/// `a.equals(b)` for items. Follows each class's `equals` body: classes
/// without an override fall back to identity; several classes cast the
/// argument to their own class (a `ClassCastException` in Java — treated as
/// "not equal" here since FFDec never reaches it on valid input).
pub fn value_equals(a: &It, b: &It) -> bool {
    if Rc::ptr_eq(a, b) {
        return true;
    }
    let ka = a.borrow();
    if always_true(&ka.k) {
        return true;
    }
    let kb = b.borrow();
    let kav = ka.value.clone();
    let kbv = kb.value.clone();
    if compares_base_value(&ka.k) {
        return opt_eq(&kav, &kbv);
    }
    match (&ka.k, &kb.k) {
        (K::Bool(x), K::Bool(y)) => x == y,
        (K::Int(x), K::Int(y)) => x == y,
        (K::Double(x), K::Double(y)) => double_eq(*x, *y),
        (K::Float(x), K::Float(y)) => float_eq(*x, *y),
        (K::Float4(x), K::Float4(y)) => x.iter().zip(y.iter()).all(|(p, q)| float_eq(*p, *q)),
        (K::Decimal(x), K::Decimal(y)) => x == y,
        (K::Str { value: x, .. }, K::Str { value: y, .. }) => x == y,
        (
            K::RegExp {
                pattern: p1,
                modifier: m1,
            },
            K::RegExp {
                pattern: p2,
                modifier: m2,
            },
        ) => p1 == p2 && m1 == m2,
        (K::XML { parts: x }, K::XML { parts: y }) => list_eq(x, y),
        (K::LocalReg { reg: x, .. }, K::LocalReg { reg: y, .. }) => x == y,
        (K::NameSpace { ns_index: x, .. }, K::NameSpace { ns_index: y, .. }) => x == y,
        (
            K::FullMultiname {
                mn: m1,
                name: n1,
                ns: s1,
                property: p1,
                ..
            },
            K::FullMultiname {
                mn: m2,
                name: n2,
                ns: s2,
                property: p2,
                ..
            },
        ) => m1 == m2 && p1 == p2 && opt_eq(n1, n2) && opt_eq(s1, s2),
        (
            K::GetLex {
                property_name: x, ..
            },
            K::GetLex {
                property_name: y, ..
            },
        ) => multiname_eq(*x, *y),
        (K::FindDef { property_name: x }, K::FindDef { property_name: y }) => multiname_eq(*x, *y),
        (K::FindProperty { prop: x }, K::FindProperty { prop: y }) => value_equals(x, y),
        (
            K::GetProperty {
                object: o1,
                prop: p1,
                ..
            },
            K::GetProperty {
                object: o2,
                prop: p2,
                ..
            },
        ) => opt_eq(o1, o2) && value_equals(p1, p2),
        (
            K::GetSlot {
                scope: s1,
                slot_index: i1,
                ..
            },
            K::GetSlot {
                scope: s2,
                slot_index: i2,
                ..
            },
        ) => i1 == i2 && opt_eq(s1, s2),
        (
            K::GetSuper {
                object: o1,
                prop: p1,
                ..
            },
            K::GetSuper {
                object: o2,
                prop: p2,
                ..
            },
        ) => value_equals(o1, o2) && value_equals(p1, p2),
        (K::HasNext { index: i1, obj: b1 }, K::HasNext { index: i2, obj: b2 }) => {
            value_equals(i1, i2) && value_equals(b1, b2)
        }
        (
            K::NextName {
                index: i1, obj: b1, ..
            },
            K::NextName {
                index: i2, obj: b2, ..
            },
        ) => value_equals(i1, i2) && value_equals(b1, b2),
        (
            K::NextValue {
                index: i1, obj: b1, ..
            },
            K::NextValue {
                index: i2, obj: b2, ..
            },
        ) => value_equals(i1, i2) && value_equals(b1, b2),
        (K::IncLocal { reg: x, .. }, K::IncLocal { reg: y, .. }) => x == y,
        (K::DecLocal { reg: x, .. }, K::DecLocal { reg: y, .. }) => x == y,
        (
            K::InitProperty {
                object: o1,
                prop: p1,
                ..
            },
            K::InitProperty {
                object: o2,
                prop: p2,
                ..
            },
        ) => opt_eq(o1, o2) && value_equals(p1, p2),
        (
            K::InitVector {
                subtype: s1,
                args: a1,
            },
            K::InitVector {
                subtype: s2,
                args: a2,
            },
        ) => value_equals(s1, s2) && list_eq(a1, a2),
        (K::NewArray { values: x }, K::NewArray { values: y }) => list_eq(x, y),
        (
            K::NewFunction {
                method_index: m1,
                function_name: f1,
                ..
            },
            K::NewFunction {
                method_index: m2,
                function_name: f2,
                ..
            },
        ) => m1 == m2 && f1 == f2,
        (K::NewObject { pairs: x }, K::NewObject { pairs: y }) => pairs_eq(x, y),
        (K::PostDecrement { object: x, .. }, K::PostDecrement { object: y, .. }) => {
            value_equals(x, y)
        }
        (K::PostIncrement { object: x, .. }, K::PostIncrement { object: y, .. }) => {
            value_equals(x, y)
        }
        (K::SetLocal { reg: x, .. }, K::SetLocal { reg: y, .. }) => x == y && opt_eq(&kav, &kbv),
        (
            K::SetSlot {
                slot_index: i1,
                scope: s1,
                ..
            },
            K::SetSlot {
                slot_index: i2,
                scope: s2,
                ..
            },
        ) => i1 == i2 && opt_eq(s1, s2) && opt_eq(&kav, &kbv),
        (
            K::SetSuper {
                object: o1,
                prop: p1,
                ..
            },
            K::SetSuper {
                object: o2,
                prop: p2,
                ..
            },
        ) => value_equals(o1, o2) && value_equals(p1, p2) && opt_eq(&kav, &kbv),
        (K::Unparsed { value: x }, K::Unparsed { value: y }) => x == y,
        (
            K::With {
                scope: s1,
                items: i1,
            },
            K::With {
                scope: s2,
                items: i2,
            },
        ) => value_equals(s1, s2) && list_eq(i1, i2),
        (K::WithEnd { scope: x }, K::WithEnd { scope: y }) => value_equals(x, y),
        (K::WithObject { scope: x }, K::WithObject { scope: y }) => value_equals(x, y),
        (
            K::DeleteProperty {
                object: o1,
                prop: p1,
                ..
            },
            K::DeleteProperty {
                object: o2,
                prop: p2,
                ..
            },
        ) => value_equals(o1, o2) && value_equals(p1, p2),
        (
            K::ApplyType {
                object: o1,
                params: p1,
            },
            K::ApplyType {
                object: o2,
                params: p2,
            },
        ) => value_equals(o1, o2) && list_eq(p1, p2),
        (
            K::Call {
                receiver: r1,
                function: f1,
                args: a1,
            },
            K::Call {
                receiver: r2,
                function: f2,
                args: a2,
            },
        ) => opt_eq(r1, r2) && value_equals(f1, f2) && list_eq(a1, a2),
        (
            K::CallMethod {
                receiver: r1,
                method_name: n1,
                args: a1,
            },
            K::CallMethod {
                receiver: r2,
                method_name: n2,
                args: a2,
            },
        ) => n1 == n2 && opt_eq(r1, r2) && list_eq(a1, a2),
        (
            K::CallProperty {
                receiver: r1,
                prop: p1,
                args: a1,
                is_void: v1,
                ..
            },
            K::CallProperty {
                receiver: r2,
                prop: p2,
                args: a2,
                is_void: v2,
                ..
            },
        ) => v1 == v2 && value_equals(r1, r2) && value_equals(p1, p2) && list_eq(a1, a2),
        (
            K::CallStatic {
                receiver: r1,
                method_name: n1,
                args: a1,
            },
            K::CallStatic {
                receiver: r2,
                method_name: n2,
                args: a2,
            },
        ) => n1 == n2 && value_equals(r1, r2) && list_eq(a1, a2),
        (
            K::CallSuper {
                receiver: r1,
                multiname: m1,
                args: a1,
                is_void: v1,
            },
            K::CallSuper {
                receiver: r2,
                multiname: m2,
                args: a2,
                is_void: v2,
            },
        ) => v1 == v2 && value_equals(r1, r2) && value_equals(m1, m2) && list_eq(a1, a2),
        (K::Coerce { ty: t1 }, K::Coerce { ty: t2 }) => value_equals(t1, t2) && opt_eq(&kav, &kbv),
        (
            K::Construct {
                object: o1,
                args: a1,
            },
            K::Construct {
                object: o2,
                args: a2,
            },
        ) => value_equals(o1, o2) && list_eq(a1, a2) && opt_eq(&kav, &kbv),
        (
            K::ConstructProp {
                object: o1,
                prop: p1,
                args: a1,
                ..
            },
            K::ConstructProp {
                object: o2,
                prop: p2,
                args: a2,
                ..
            },
        ) => value_equals(o1, o2) && value_equals(p1, p2) && list_eq(a1, a2),
        (
            K::ConstructSuper {
                object: o1,
                args: a1,
            },
            K::ConstructSuper {
                object: o2,
                args: a2,
            },
        ) => value_equals(o1, o2) && list_eq(a1, a2),
        (
            K::ForEachIn {
                iterator: i1,
                collection: c1,
                commands: a1,
                ..
            },
            K::ForEachIn {
                iterator: i2,
                collection: c2,
                commands: a2,
                ..
            },
        ) => value_equals(i1, i2) && value_equals(c1, c2) && list_eq(a1, a2),
        (
            K::ForIn {
                iterator: i1,
                collection: c1,
                commands: a1,
                ..
            },
            K::ForIn {
                iterator: i2,
                collection: c2,
                commands: a2,
                ..
            },
        ) => value_equals(i1, i2) && value_equals(c1, c2) && list_eq(a1, a2),
        (K::Convert { ty: t1 }, K::Convert { ty: t2 }) => {
            value_equals(t1, t2) && opt_eq(&kav, &kbv)
        }
        (
            K::GetDescendants {
                object: o1,
                multiname: m1,
                ..
            },
            K::GetDescendants {
                object: o2,
                multiname: m2,
                ..
            },
        ) => value_equals(o1, o2) && value_equals(m1, m2),
        (K::DefaultXMLNamespace { ns: n1 }, K::DefaultXMLNamespace { ns: n2 }) => {
            value_equals(n1, n2) && opt_eq(&kav, &kbv)
        }
        (K::FilteredCheck { object: x }, K::FilteredCheck { object: y }) => value_equals(x, y),
        (
            K::BinaryOp {
                op: o1,
                left: l1,
                right: r1,
                ..
            },
            K::BinaryOp {
                op: o2,
                left: l2,
                right: r2,
                ..
            },
        ) => o1 == o2 && value_equals(l1, l2) && value_equals(r1, r2),
        (
            K::Ternary {
                expression: e1,
                on_true: t1,
                on_false: f1,
            },
            K::Ternary {
                expression: e2,
                on_true: t2,
                on_false: f2,
            },
        ) => value_equals(e1, e2) && value_equals(t1, t2) && value_equals(f1, f2),
        (
            K::Type {
                full_type_name: n1,
                ns: s1,
                ..
            },
            K::Type {
                full_type_name: n2,
                ns: s2,
                ..
            },
        ) => n1 == n2 && s1 == s2,
        (
            K::AlchemyLoad {
                size: z1,
                ty: t1,
                ofs: f1,
            },
            K::AlchemyLoad {
                size: z2,
                ty: t2,
                ofs: f2,
            },
        ) => z1 == z2 && value_equals(t1, t2) && value_equals(f1, f2),
        (K::AlchemySignExtend { size: z1 }, K::AlchemySignExtend { size: z2 }) => {
            z1 == z2 && opt_eq(&kav, &kbv)
        }
        (
            K::AlchemyStore {
                size: z1,
                ty: t1,
                ofs: f1,
            },
            K::AlchemyStore {
                size: z2,
                ty: t2,
                ofs: f2,
            },
        ) => z1 == z2 && value_equals(t1, t2) && value_equals(f1, f2) && opt_eq(&kav, &kbv),
        _ => false,
    }
}

/// `Multiname.equals` of two pool entries: kind, name/namespace/set/qname
/// indices and the params arrays (`Arrays.equals`).
pub fn multiname_eq(a: i32, b: i32) -> bool {
    a == b || MULTINAME_EQ.with(|f| f.borrow().as_ref().map_or(false, |f| f(a, b)))
}

thread_local! {
    /// Structural `Multiname.equals` over the current constant pool.
    static MULTINAME_EQ: RefCell<Option<Box<dyn Fn(i32, i32) -> bool>>> = const { RefCell::new(None) };
}

/// Install the pool-aware `Multiname.equals`.
pub fn set_multiname_eq(f: Box<dyn Fn(i32, i32) -> bool>) {
    MULTINAME_EQ.with(|m| *m.borrow_mut() = Some(f));
}

/// `GraphTargetItem.objectsValueEquals`: items compare through
/// `valueEquals`, lists elementwise.
pub fn objects_value_equals(a: &Option<It>, b: &Option<It>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => value_equals(x, y),
        _ => false,
    }
}

/// `GraphTargetItem.valueEquals` (BinaryOp compares operands with
/// `objectsValueEquals`; everything else is `equals`).
pub fn value_equals_op(a: &It, b: &It) -> bool {
    value_equals(a, b)
}

/// `List.contains(item)` → `item.equals(element)` for some element.
pub fn list_contains(list: &[It], item: &It) -> bool {
    list.iter().any(|e| value_equals(item, e))
}

/// `List.indexOf(item)`.
pub fn list_index_of(list: &[It], item: &It) -> Option<usize> {
    list.iter().position(|e| value_equals(item, e))
}

/// `List.remove(Object)` → removes the first element equal to `item`.
pub fn list_remove(list: &mut Vec<It>, item: &It) -> bool {
    match list_index_of(list, item) {
        Some(i) => {
            list.remove(i);
            true
        }
        None => false,
    }
}

// ---------------------------------------------------------------------------
// Java-ordered HashMap / HashSet over items
// ---------------------------------------------------------------------------

/// `HashMap.hash(key)`: `(h = key.hashCode()) ^ (h >>> 16)`.
pub fn spread(h: i32) -> u32 {
    (h as u32) ^ ((h as u32) >> 16)
}

fn bucket(h: i32, table_len: usize) -> usize {
    (spread(h) as usize) & (table_len - 1)
}

/// A `HashMap<GraphTargetItem, V>` reproducing `java.util.HashMap`'s bucket
/// layout: initial table 16, resize when `size > 0.75 * table`, entries
/// appended to the tail of their bucket, iteration by bucket index then
/// insertion order. Lookup is `query.equals(storedKey)` with equal hashes.
#[derive(Clone)]
pub struct JMap<V> {
    entries: Vec<(i32, It, V)>,
    buckets: Vec<Vec<usize>>,
    live: Vec<bool>,
    table_len: usize,
    len: usize,
}

impl<V: Default> JMap<V> {
    pub fn new() -> JMap<V> {
        JMap {
            entries: Vec::new(),
            buckets: vec![Vec::new(); 16],
            live: Vec::new(),
            table_len: 16,
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Index of the live entry whose key equals `key` (same hash bucket).
    fn find(&self, h: i32, key: &It) -> Option<usize> {
        let b = bucket(h, self.table_len);
        self.buckets[b].iter().copied().find(|&ei| {
            self.live[ei] && {
                let (eh, ek, _) = &self.entries[ei];
                *eh == h && value_equals(key, ek)
            }
        })
    }

    fn relayout(&mut self, table_len: usize) {
        self.table_len = table_len;
        let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); table_len];
        for (ei, ((h, _, _), l)) in self.entries.iter().zip(self.live.iter()).enumerate() {
            if *l {
                buckets[bucket(*h, table_len)].push(ei);
            }
        }
        self.buckets = buckets;
    }

    /// `put(key, value)`; returns the previous value for an equal key.
    pub fn insert(&mut self, key: It, value: V) -> Option<V> {
        let h = java_hash(&key);
        if let Some(ei) = self.find(h, &key) {
            return Some(std::mem::replace(&mut self.entries[ei].2, value));
        }
        let ei = self.entries.len();
        self.entries.push((h, key, value));
        self.live.push(true);
        self.buckets[bucket(h, self.table_len)].push(ei);
        self.len += 1;
        if self.len > self.table_len * 3 / 4 {
            self.relayout(self.table_len * 2);
        }
        None
    }

    pub fn get(&self, key: &It) -> Option<&V> {
        self.find(java_hash(key), key).map(|ei| &self.entries[ei].2)
    }

    pub fn get_mut(&mut self, key: &It) -> Option<&mut V> {
        match self.find(java_hash(key), key) {
            Some(ei) => Some(&mut self.entries[ei].2),
            None => None,
        }
    }

    pub fn contains_key(&self, key: &It) -> bool {
        self.find(java_hash(key), key).is_some()
    }

    /// `remove(key)`: the previous value for an equal key.
    pub fn remove(&mut self, key: &It) -> Option<V> {
        let h = java_hash(key);
        let ei = self.find(h, key)?;
        let b = bucket(h, self.table_len);
        if let Some(pos) = self.buckets[b].iter().position(|&x| x == ei) {
            self.buckets[b].remove(pos);
        }
        self.live[ei] = false;
        self.len -= 1;
        Some(std::mem::take(&mut self.entries[ei].2))
    }

    /// Iterate in Java bucket order.
    pub fn iter(&self) -> impl Iterator<Item = (&It, &V)> {
        let order: Vec<usize> = self
            .buckets
            .iter()
            .flat_map(|b| b.iter().copied())
            .collect();
        order.into_iter().map(move |ei| {
            let (_, k, v) = &self.entries[ei];
            (k, v)
        })
    }

    pub fn keys(&self) -> Vec<It> {
        self.iter().map(|(k, _)| k.clone()).collect()
    }
}

impl<V: Default> Default for JMap<V> {
    fn default() -> JMap<V> {
        JMap::new()
    }
}

/// `HashSet<GraphTargetItem>` with `java.util.HashMap` bucket order.
#[derive(Clone, Default)]
pub struct JSet {
    map: JMap<()>,
}

impl JSet {
    pub fn new() -> JSet {
        JSet { map: JMap::new() }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// `add`: false when an equal item was already present.
    #[must_use]
    pub fn insert(&mut self, key: It) -> bool {
        self.map.insert(key, ()).is_none()
    }

    pub fn contains(&self, key: &It) -> bool {
        self.map.contains_key(key)
    }

    pub fn remove(&mut self, key: &It) -> bool {
        self.map.remove(key).is_some()
    }

    /// Iterate in Java bucket order.
    pub fn iter(&self) -> impl Iterator<Item = &It> {
        self.map.iter().map(|(k, _)| k)
    }

    pub fn to_vec(&self) -> Vec<It> {
        self.map.keys()
    }
}

/// Pointer-keyed wrapper: identity equality, keeps the item alive.
#[derive(Clone)]
pub struct PtrKey(pub It);

impl PartialEq for PtrKey {
    fn eq(&self, other: &PtrKey) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for PtrKey {}
impl std::hash::Hash for PtrKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_usize(Rc::as_ptr(&self.0) as usize);
    }
}

/// `LinkedIdentityHashSet<GraphTargetItem>`: insertion-ordered identity set.
#[derive(Clone, Default)]
pub struct LinkedIdSet {
    inner: std::collections::HashSet<PtrKey>,
    order: Vec<It>,
}

impl LinkedIdSet {
    pub fn new() -> LinkedIdSet {
        LinkedIdSet {
            inner: std::collections::HashSet::new(),
            order: Vec::new(),
        }
    }
    /// `add`: false when already present.
    #[must_use]
    pub fn insert(&mut self, it: It) -> bool {
        if self.inner.insert(PtrKey(it.clone())) {
            self.order.push(it);
            true
        } else {
            false
        }
    }
    pub fn contains(&self, it: &It) -> bool {
        self.inner.contains(&PtrKey(it.clone()))
    }
    pub fn remove(&mut self, it: &It) -> bool {
        if self.inner.remove(&PtrKey(it.clone())) {
            self.order.retain(|x| !Rc::ptr_eq(x, it));
            true
        } else {
            false
        }
    }
    pub fn len(&self) -> usize {
        self.order.len()
    }
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
    pub fn iter(&self) -> impl Iterator<Item = &It> {
        self.order.iter()
    }
}

/// Insertion-ordered identity map.
#[derive(Clone)]
pub struct IdMap<V> {
    inner: HashMap<PtrKey, V>,
    order: Vec<It>,
}

impl<V> Default for IdMap<V> {
    fn default() -> IdMap<V> {
        IdMap {
            inner: HashMap::new(),
            order: Vec::new(),
        }
    }
}

impl<V> IdMap<V> {
    pub fn new() -> IdMap<V> {
        IdMap::default()
    }
    pub fn insert(&mut self, it: It, v: V) -> Option<V> {
        if !self.contains_key(&it) {
            self.order.push(it.clone());
        }
        self.inner.insert(PtrKey(it), v)
    }
    pub fn get(&self, it: &It) -> Option<&V> {
        self.inner.get(&PtrKey(it.clone()))
    }
    pub fn get_mut(&mut self, it: &It) -> Option<&mut V> {
        self.inner.get_mut(&PtrKey(it.clone()))
    }
    pub fn contains_key(&self, it: &It) -> bool {
        self.inner.contains_key(&PtrKey(it.clone()))
    }
    pub fn remove(&mut self, it: &It) -> Option<V> {
        let v = self.inner.remove(&PtrKey(it.clone()));
        if v.is_some() {
            self.order.retain(|x| !Rc::ptr_eq(x, it));
        }
        v
    }
    pub fn keys(&self) -> impl Iterator<Item = &It> {
        self.order.iter()
    }
    pub fn len(&self) -> usize {
        self.order.len()
    }
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
}
