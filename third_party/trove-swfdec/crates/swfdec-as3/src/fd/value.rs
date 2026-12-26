//! Runtime values of compile-time constant items (`GraphTargetItem.getResult()`).
//!
//! FFDec evaluates `SimpleValue`s and pure operators on them through
//! `com.jpexs.decompiler.flash.ecma.EcmaScript`; the results are plain Java
//! objects (`Integer`, `Long`, `Double`, `Boolean`, `String`,
//! `Undefined.INSTANCE`, `Null.INSTANCE`, `ObjectType` / `ArrayType`).
//! `Val` stands in for that `Object`; equality follows the Java box classes
//! (`Double.equals` compares bit patterns, `Integer` vs `Double` are never
//! equal).

use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone)]
pub enum Val {
    /// `Undefined.INSTANCE` (a singleton; `==` comparisons in Java).
    Undefined,
    /// `Null.INSTANCE`.
    Null,
    Bool(bool),
    /// Java `Integer`.
    Int(i32),
    /// Java `Long`.
    Long(i64),
    /// Java `Double`.
    Double(f64),
    /// Java `Float`.
    Float(f32),
    /// `Float4` (SWF19 vector float).
    Float4([f32; 4]),
    /// `Decimal128` placeholder (16 raw bytes).
    Decimal([u8; 16]),
    Str(String),
    /// `ObjectType` / `ArrayType` (and its anonymous subclasses).
    Object(Rc<ValObject>),
}

/// `flash.ecma.ObjectType` / `ArrayType`.
pub struct ValObject {
    /// `ArrayType.values` when this is an array.
    pub values: Option<Vec<Val>>,
    pub attributes: HashMap<String, Val>,
    /// `getTypeName()` ("Object" by default; the `[object X]` text).
    pub type_name: String,
    /// `toString()` override of the anonymous `ObjectType` subclasses
    /// (`global` of `GlobalAVM2Item`).
    pub raw_to_string: Option<String>,
}

impl ValObject {
    pub fn object() -> ValObject {
        ValObject { values: None, attributes: HashMap::new(), type_name: "Object".to_string(), raw_to_string: None }
    }

    pub fn array(values: Vec<Val>) -> ValObject {
        ValObject { values: Some(values), attributes: HashMap::new(), type_name: "Object".to_string(), raw_to_string: None }
    }

    /// `ArrayType.getAttribute`: `length` and numeric indices.
    pub fn get_attribute(&self, name: &str) -> Val {
        if let Some(values) = &self.values {
            if name == "length" {
                return Val::Long(values.len() as i64);
            }
            let numeric = !name.is_empty() && (name != "0" || name.len() == 1) && name.bytes().all(|b| b.is_ascii_digit()) && (name == "0" || !name.starts_with('0'));
            if numeric {
                if let Ok(index) = name.parse::<usize>() {
                    if index < values.len() {
                        return values[index].clone();
                    }
                }
            }
        }
        self.attributes.get(name).cloned().unwrap_or(Val::Undefined)
    }

    /// `toString()`.
    pub fn to_display_string(&self) -> String {
        if let Some(raw) = &self.raw_to_string {
            return raw.clone();
        }
        if let Some(values) = &self.values {
            let mut s = String::new();
            for (i, v) in values.iter().enumerate() {
                if i > 0 {
                    s.push(',');
                }
                s.push_str(&super::ecma::to_string(v));
            }
            return s;
        }
        format!("[object {}]", self.type_name)
    }
}

impl Val {
    /// `Double.valueOf(d).equals(...)`: NaN == NaN, +0 != -0.
    pub fn double_eq(a: f64, b: f64) -> bool {
        crate::fd::equal::double_hash(a) == crate::fd::equal::double_hash(b)
    }

    /// Java `equals` on the boxed values.
    pub fn java_equals(&self, other: &Val) -> bool {
        match (self, other) {
            (Val::Undefined, Val::Undefined) | (Val::Null, Val::Null) => true,
            (Val::Bool(a), Val::Bool(b)) => a == b,
            (Val::Int(a), Val::Int(b)) => a == b,
            (Val::Long(a), Val::Long(b)) => a == b,
            (Val::Double(a), Val::Double(b)) => Self::double_eq(*a, *b),
            (Val::Float(a), Val::Float(b)) => a.to_bits() == b.to_bits(),
            (Val::Float4(a), Val::Float4(b)) => a.iter().zip(b.iter()).all(|(x, y)| x.to_bits() == y.to_bits()),
            (Val::Decimal(a), Val::Decimal(b)) => a == b,
            (Val::Str(a), Val::Str(b)) => a == b,
            (Val::Object(a), Val::Object(b)) => Rc::ptr_eq(a, b) || (a.type_name == b.type_name && a.raw_to_string == b.raw_to_string && a.values == b.values && same_attributes(a, b)),
            _ => false,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Val::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

fn same_attributes(a: &ValObject, b: &ValObject) -> bool {
    a.attributes.len() == b.attributes.len()
        && a.attributes.iter().all(|(k, v)| b.attributes.get(k).is_some_and(|w| v.java_equals(w)))
}

impl PartialEq for Val {
    fn eq(&self, other: &Val) -> bool {
        self.java_equals(other)
    }
}
