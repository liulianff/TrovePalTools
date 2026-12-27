//! The item tree of FFDec's decompiler: `graph.GraphTargetItem` and every
//! subclass under `graph.model` / `flash.abc.avm2.model`.
//!
//! Java's class hierarchy maps onto one `enum K` (a variant per class) plus
//! the base-class fields in `Item`. Items are shared and mutated in place
//! (`Rc<RefCell<Item>>`), like the Java object references.
//!
//! Three equality notions of the Java code are kept apart:
//! * `==`                → `Rc::ptr_eq` (identity)
//! * `.equals()` / `List.contains` → [`crate::fd::equal::value_equals`] (value based,
//!   per-class `equals` bodies)
//! * `HashSet` / `HashMap` → [`crate::fd::equal::ValSet`] / `ValMap`, keyed by the
//!   per-class `hashCode` + `equals`.

use std::cell::{Ref, RefCell, RefMut};
use std::collections::HashMap;
use std::rc::Rc;

use super::names::DottedChain;
use super::value::Val;

pub type It = Rc<RefCell<Item>>;

/// `GraphTargetItem` precedence constants.
pub mod prec {
    pub const PRIMARY: u8 = 0;
    pub const POSTFIX: u8 = 1;
    pub const UNARY: u8 = 2;
    pub const MULTIPLICATIVE: u8 = 3;
    pub const ADDITIVE: u8 = 4;
    pub const BITWISESHIFT: u8 = 5;
    pub const RELATIONAL: u8 = 6;
    pub const EQUALITY: u8 = 7;
    pub const BITWISEAND: u8 = 8;
    pub const BITWISEXOR: u8 = 9;
    pub const BITWISEOR: u8 = 10;
    pub const LOGICALAND: u8 = 11;
    pub const LOGICALOR: u8 = 12;
    pub const NULLCOALESCE: u8 = 13;
    pub const CONDITIONAL: u8 = 14;
    pub const ASSIGNMENT: u8 = 15;
    pub const COMMA: u8 = 16;
    pub const NOPRECEDENCE: u8 = 17;
}

/// Instruction indices in a method body: `AVM2Instruction` identity is its
/// position in the code list.
pub type Src = usize;

/// Base class `GraphTargetItem` fields.
pub struct Item {
    pub k: K,
    /// `src`: the instruction the item was created from.
    pub src: Option<Src>,
    /// `lineStartItem`.
    pub ls: Option<Src>,
    pub precedence: u8,
    /// Base-class `value` (many subclasses keep their operand here).
    pub value: Option<It>,
    pub first_part: Option<usize>,
    pub comment: String,
    pub pos: i32,
    pub output_pos: i32,
    /// Stand-in for Java's identity hash (classes without `hashCode()`).
    pub id_hash: i32,
}

/// `BinaryOpItem` subclasses (the operator class decides precedence,
/// rendering details, `invert` and the `LogicalOpItem` / `CompoundableBinaryOp`
/// marker interfaces).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BinOp {
    Add,
    Subtract,
    Multiply,
    Divide,
    Modulo,
    LShift,
    RShift,
    URShift,
    BitAnd,
    BitOr,
    BitXor,
    Eq,
    StrictEq,
    Neq,
    StrictNeq,
    Lt,
    Le,
    Gt,
    Ge,
    AsType,
    IsType,
    InstanceOf,
    In,
    NullCoalesce,
    And,
    Or,
}

impl BinOp {
    /// The `operator` string of the class constructor.
    pub fn operator(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Subtract => "-",
            BinOp::Multiply => "*",
            BinOp::Divide => "/",
            BinOp::Modulo => "%",
            BinOp::LShift => "<<",
            BinOp::RShift => ">>",
            BinOp::URShift => ">>>",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Eq => "==",
            BinOp::StrictEq => "===",
            BinOp::Neq => "!=",
            BinOp::StrictNeq => "!==",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::AsType => "as",
            BinOp::IsType => "is",
            BinOp::InstanceOf => "instanceof",
            BinOp::In => "in",
            BinOp::NullCoalesce => "??",
            BinOp::And => "&&",
            BinOp::Or => "||",
        }
    }

    /// The precedence passed to the super constructor.
    pub fn precedence(self) -> u8 {
        match self {
            BinOp::Add | BinOp::Subtract => prec::ADDITIVE,
            BinOp::Multiply | BinOp::Divide | BinOp::Modulo => prec::MULTIPLICATIVE,
            BinOp::LShift | BinOp::RShift | BinOp::URShift => prec::BITWISESHIFT,
            BinOp::BitAnd => prec::BITWISEAND,
            BinOp::BitOr => prec::BITWISEOR,
            BinOp::BitXor => prec::BITWISEXOR,
            BinOp::Eq | BinOp::StrictEq | BinOp::Neq | BinOp::StrictNeq => prec::EQUALITY,
            BinOp::Lt
            | BinOp::Le
            | BinOp::Gt
            | BinOp::Ge
            | BinOp::AsType
            | BinOp::IsType
            | BinOp::InstanceOf
            | BinOp::In => prec::RELATIONAL,
            BinOp::NullCoalesce => prec::NULLCOALESCE,
            BinOp::And => prec::LOGICALAND,
            BinOp::Or => prec::LOGICALOR,
        }
    }

    /// `coerceLeft` of the constructor (`None` for the null passed by `??`).
    pub fn coerce_left(self) -> Option<&'static str> {
        match self {
            BinOp::Divide
            | BinOp::Modulo
            | BinOp::Multiply
            | BinOp::LShift
            | BinOp::RShift
            | BinOp::URShift
            | BinOp::Subtract
            | BinOp::BitAnd
            | BinOp::BitOr
            | BinOp::BitXor => Some("Number"),
            BinOp::And | BinOp::Or => Some("Boolean"),
            BinOp::NullCoalesce => None,
            _ => Some(""),
        }
    }

    pub fn coerce_right(self) -> Option<&'static str> {
        self.coerce_left()
    }

    /// `instanceof LogicalOpItem`.
    pub fn is_logical(self) -> bool {
        matches!(
            self,
            BinOp::And
                | BinOp::Or
                | BinOp::Eq
                | BinOp::Neq
                | BinOp::StrictEq
                | BinOp::StrictNeq
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
        )
    }

    /// `instanceof CompoundableBinaryOp` (`x = x op y` → `x op= y`).
    pub fn is_compoundable(self) -> bool {
        matches!(
            self,
            BinOp::And
                | BinOp::Or
                | BinOp::Add
                | BinOp::BitAnd
                | BinOp::BitOr
                | BinOp::BitXor
                | BinOp::Divide
                | BinOp::LShift
                | BinOp::Modulo
                | BinOp::Multiply
                | BinOp::RShift
                | BinOp::Subtract
                | BinOp::URShift
        )
    }

    /// `instanceof BitwiseBinaryOpAVM2Item`.
    pub fn is_bitwise(self) -> bool {
        matches!(self, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor)
    }

    /// `LogicalOpItem.invert` / the comparison `invert` overrides.
    pub fn invert(self) -> BinOp {
        match self {
            BinOp::Eq => BinOp::Neq,
            BinOp::Neq => BinOp::Eq,
            BinOp::StrictEq => BinOp::StrictNeq,
            BinOp::StrictNeq => BinOp::StrictEq,
            BinOp::Lt => BinOp::Ge,
            BinOp::Ge => BinOp::Lt,
            BinOp::Gt => BinOp::Le,
            BinOp::Le => BinOp::Gt,
            other => other,
        }
    }
}

/// `UnaryOpItem` subclasses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnOp {
    Not,
    Neg,
    UnPlus,
    BitNot,
    TypeOf,
    PreIncrement,
    PreDecrement,
}

impl UnOp {
    pub fn operator(self) -> &'static str {
        match self {
            UnOp::Not => "!",
            UnOp::Neg => "-",
            UnOp::UnPlus => "+",
            UnOp::BitNot => "~",
            UnOp::TypeOf => "typeof ",
            UnOp::PreIncrement => "++",
            UnOp::PreDecrement => "--",
        }
    }

    pub fn precedence(self) -> u8 {
        prec::UNARY
    }

    /// `coerce` of the constructor.
    pub fn coerce(self) -> &'static str {
        match self {
            UnOp::Not => "Boolean",
            UnOp::Neg | UnOp::UnPlus => "Number",
            UnOp::BitNot => "int",
            UnOp::TypeOf | UnOp::PreIncrement | UnOp::PreDecrement => "",
        }
    }
}

/// The item classes. Variant names follow the Java class names.
pub enum K {
    // ------------------------------------------------------------------
    // simple values
    // ------------------------------------------------------------------
    Undefined,
    Null,
    /// `NanAVM2Item`.
    Nan,
    /// `DNanAVM2Item`.
    DNan,
    /// `BooleanAVM2Item`.
    Bool(bool),
    /// `IntegerValueAVM2Item` (`value` is a Java `Integer`).
    Int(i32),
    /// `DoubleValueAVM2Item`.
    Double(f64),
    /// `FloatValueAVM2Item`.
    Float(f32),
    /// `Float4ValueAVM2Item`.
    Float4([f32; 4]),
    /// `DecimalValueAVM2Item` (16-byte decimal).
    Decimal([u8; 16]),
    /// `StringAVM2Item`.
    Str {
        value: String,
        number_value: Option<f64>,
    },
    /// `RegExpAvm2Item`.
    RegExp {
        pattern: String,
        modifier: String,
    },
    /// `XMLAVM2Item`.
    XML {
        parts: Vec<It>,
    },
    /// `ThisAVM2Item`.
    This {
        class_name: Option<DottedChain>,
        basic_object: bool,
        show_class_name: bool,
    },
    /// `GlobalAVM2Item`.
    Global,
    /// `LocalRegAVM2Item`.
    LocalReg {
        reg: i32,
        computed_value: Option<It>,
        ty: Option<It>,
        computed_result: Option<Rc<Val>>,
        is_ct: bool,
    },
    /// `NameSpaceAVM2Item`.
    NameSpace {
        ns_index: i32,
        uri: Option<String>,
    },
    /// `FullMultinameAVM2Item`.
    FullMultiname {
        mn: i32,
        name: Option<It>,
        ns: Option<It>,
        property: bool,
        resolved: Option<String>,
    },
    /// `GetLexAVM2Item` (`propertyName` is a pool multiname; `raw` is
    /// `getNameWithNamespace(..., false).toRawString()`).
    GetLex {
        property_name: i32,
        raw: String,
        ty: Option<It>,
        call_ty: Option<It>,
        is_static: bool,
    },
    /// `FindPropertyAVM2Item`.
    FindProperty {
        prop: It,
    },
    /// `FindDefAVM2Item`.
    FindDef {
        property_name: i32,
    },
    /// `GetPropertyAVM2Item`.
    GetProperty {
        object: Option<It>,
        prop: It,
        ty: Option<It>,
        call_ty: Option<It>,
        is_static: bool,
        null_condition: bool,
    },
    /// `SetPropertyAVM2Item` (the assigned value is `Item.value`).
    SetProperty {
        object: Option<It>,
        prop: It,
        declaration: Option<It>,
        compound_value: Option<It>,
        compound_operator: Option<String>,
        ty: Option<It>,
        call_ty: Option<It>,
        is_static: bool,
    },
    /// `InitPropertyAVM2Item`.
    InitProperty {
        object: Option<It>,
        prop: It,
        declaration: Option<It>,
        compound_value: Option<It>,
        compound_operator: Option<String>,
        ty: Option<It>,
        call_ty: Option<It>,
        is_static: bool,
    },
    /// `SetSuperAVM2Item`.
    SetSuper {
        object: It,
        prop: It,
        declaration: Option<It>,
        compound_value: Option<It>,
        compound_operator: Option<String>,
        ty: Option<It>,
        call_ty: Option<It>,
        is_static: bool,
    },
    /// `GetSuperAVM2Item`.
    GetSuper {
        object: It,
        prop: It,
        ty: Option<It>,
        call_ty: Option<It>,
        is_static: bool,
    },
    /// `DeletePropertyAVM2Item`.
    DeleteProperty {
        object: It,
        prop: It,
        is_static: bool,
    },
    /// `GetDescendantsAVM2Item`.
    GetDescendants {
        object: It,
        multiname: It,
        opened_namespaces: Vec<It>,
        name_str: Option<String>,
    },
    /// `GetSlotAVM2Item`.
    GetSlot {
        slot_name: Option<i32>,
        scope: Option<It>,
        slot_object: Option<It>,
        slot_index: i32,
        slot_ty: Option<It>,
    },
    /// `SetSlotAVM2Item` (the assigned value is `Item.value`).
    SetSlot {
        slot_name: Option<i32>,
        scope: Option<It>,
        declaration: Option<It>,
        slot_object: Option<It>,
        slot_index: i32,
        compound_value: Option<It>,
        compound_operator: Option<String>,
        ty: Option<It>,
    },
    /// `CallPropertyAVM2Item`.
    CallProperty {
        receiver: It,
        prop: It,
        args: Vec<It>,
        is_void: bool,
        ty: Option<It>,
        is_static: bool,
    },
    /// `CallSuperAVM2Item`.
    CallSuper {
        receiver: It,
        multiname: It,
        args: Vec<It>,
        is_void: bool,
    },
    /// `CallAVM2Item`.
    Call {
        receiver: Option<It>,
        function: It,
        args: Vec<It>,
    },
    /// `CallMethodAVM2Item`.
    CallMethod {
        receiver: Option<It>,
        method_name: String,
        args: Vec<It>,
    },
    /// `CallStaticAVM2Item`.
    CallStatic {
        receiver: It,
        method_name: String,
        args: Vec<It>,
    },
    /// `ConstructAVM2Item` (`value` participates in equals).
    Construct {
        object: It,
        args: Vec<It>,
    },
    /// `ConstructPropAVM2Item`.
    ConstructProp {
        object: It,
        prop: It,
        args: Vec<It>,
        ty: Option<It>,
        is_static: bool,
    },
    /// `ConstructSuperAVM2Item`.
    ConstructSuper {
        object: It,
        args: Vec<It>,
    },
    /// `InitVectorAVM2Item`.
    InitVector {
        subtype: It,
        args: Vec<It>,
    },
    /// `NewArrayAVM2Item`.
    NewArray {
        values: Vec<It>,
    },
    /// `NewObjectAVM2Item` (`NameValuePair` = (name, value)).
    NewObject {
        pairs: Vec<(It, It)>,
    },
    /// `NewFunctionAVM2Item`.
    NewFunction {
        function_name: String,
        path: String,
        is_static: bool,
        script_index: i32,
        class_index: i32,
        method_index: i32,
        scope_stack: Vec<It>,
        local_scope_stack: Vec<It>,
    },
    /// `NewActivationAVM2Item` (`slots`: slot index → value).
    NewActivation {
        slots: HashMap<i32, It>,
    },
    /// `StoreNewActivationAVM2Item`.
    StoreNewActivation {
        reg: i32,
    },
    /// `HasNextAVM2Item`.
    HasNext {
        index: It,
        obj: It,
    },
    /// `NextNameAVM2Item`.
    NextName {
        index: It,
        obj: It,
        local_reg: Option<It>,
    },
    /// `NextValueAVM2Item`.
    NextValue {
        index: It,
        obj: It,
        local_reg: Option<It>,
    },
    /// `CoerceAVM2Item` (operand in `Item.value`).
    Coerce {
        ty: It,
    },
    /// `ConvertAVM2Item` (operand in `Item.value`).
    Convert {
        ty: It,
    },
    /// `ApplyTypeAVM2Item`.
    ApplyType {
        object: It,
        params: Vec<It>,
    },
    /// `ClassAVM2Item`.
    Class {
        class_name: i32,
        class_name_as_str: Option<DottedChain>,
    },
    /// `IncLocalAVM2Item`.
    IncLocal {
        reg: i32,
        ty: Option<It>,
    },
    /// `DecLocalAVM2Item`.
    DecLocal {
        reg: i32,
        ty: Option<It>,
    },
    /// `IncrementAVM2Item` (operand in `Item.value`).
    Increment,
    /// `DecrementAVM2Item` (operand in `Item.value`).
    Decrement,
    /// `PostIncrementAVM2Item`.
    PostIncrement {
        object: It,
        ty: Option<It>,
    },
    /// `PostDecrementAVM2Item`.
    PostDecrement {
        object: It,
        ty: Option<It>,
    },
    /// `EscapeXAttrAVM2Item`.
    EscapeXAttr,
    /// `EscapeXElemAVM2Item`.
    EscapeXElem,
    /// `FilteredCheckAVM2Item`.
    FilteredCheck {
        object: It,
    },
    /// `SetLocalAVM2Item` (the assigned value is `Item.value`).
    SetLocal {
        reg: i32,
        declaration: Option<It>,
        compound_value: Option<It>,
        compound_operator: Option<String>,
        ty: Option<It>,
        hide_value: bool,
        caused_by_dup: bool,
        directly_caused_by_dup: bool,
    },
    /// `ReturnVoidAVM2Item`.
    ReturnVoid,
    /// `ReturnValueAVM2Item`.
    ReturnValue,
    /// `ThrowAVM2Item`.
    Throw,
    /// `TraitSlotConstAVM2Item`.
    TraitSlotConst {
        trait_index: usize,
        is_static: bool,
        script_index: i32,
        class_index: i32,
        initializer: i32,
        method_index: i32,
        assigned_value: Option<It>,
    },
    /// `UnparsedAVM2Item`.
    Unparsed {
        value: String,
    },
    /// `WithAVM2Item`.
    With {
        scope: It,
        items: Vec<It>,
    },
    /// `WithEndAVM2Item`.
    WithEnd {
        scope: It,
    },
    /// `WithObjectAVM2Item`.
    WithObject {
        scope: It,
    },
    /// `DefaultXMLNamespace`.
    DefaultXMLNamespace {
        ns: It,
    },
    /// `AlchemyLoadAVM2Item`.
    AlchemyLoad {
        size: i32,
        ty: It,
        ofs: It,
    },
    /// `AlchemySignExtendAVM2Item`.
    AlchemySignExtend {
        size: i32,
    },
    /// `AlchemyStoreAVM2Item`.
    AlchemyStore {
        size: i32,
        ty: It,
        ofs: It,
    },

    // ------------------------------------------------------------------
    // clauses
    // ------------------------------------------------------------------
    /// `DeclarationAVM2Item` (`assignment` is the `SetLocalAVM2Item`).
    Declaration {
        assignment: It,
        ty: Option<It>,
        type_is_null: bool,
        type_is_undefined: bool,
        type_is_numeric_default: bool,
        show_value: bool,
    },
    /// `ExceptionAVM2Item`.
    Exception {
        exception: i32,
        catch_all: bool,
        name: String,
    },
    /// `FilterAVM2Item`.
    Filter {
        expression: It,
        collection: It,
    },
    /// `ForEachInAVM2Item`.
    ForEachIn {
        loop_id: i32,
        iterator: It,
        collection: It,
        commands: Vec<It>,
    },
    /// `ForInAVM2Item`.
    ForIn {
        loop_id: i32,
        iterator: It,
        collection: It,
        commands: Vec<It>,
    },
    /// `TryAVM2Item`.
    Try {
        try_commands: Vec<It>,
        catch_exceptions: Vec<i32>,
        catch_names: Vec<String>,
        catch_types: Vec<String>,
        catch_commands: Vec<Vec<It>>,
        finally_commands: Vec<It>,
        fin_catch_name: Option<String>,
    },

    // ------------------------------------------------------------------
    // graph items
    // ------------------------------------------------------------------
    /// `BinaryOpItem` family.
    BinaryOp {
        op: BinOp,
        left: It,
        right: It,
        coerce_left: Option<String>,
        coerce_right: Option<String>,
    },
    /// `UnaryOpItem` family (operand in `Item.value`); PreInc/PreDec carry `type`.
    UnaryOp {
        op: UnOp,
        ty: Option<It>,
    },
    /// `ParenthesisItem`.
    Parenthesis,
    /// `TrueItem`.
    True,
    /// `FalseItem`.
    False,
    /// `BlockItem`.
    Block {
        subs: Vec<Vec<It>>,
    },
    /// `BreakItem`.
    Break {
        loop_id: i64,
        is_script_end: bool,
    },
    /// `ContinueItem`.
    Continue {
        loop_id: i64,
    },
    /// `CommaExpressionItem`.
    CommaExpression {
        commands: Vec<It>,
    },
    /// `CommentItem`.
    Comment,
    /// `DocCommentItem`.
    DocComment,
    /// `EmptyCommand`.
    Empty,
    /// `DefaultItem`.
    Default,
    /// `AnyItem`.
    Any,
    /// `ScriptEndItem`.
    ScriptEnd,
    /// `DuplicateItem`.
    Duplicate {
        temp: i32,
    },
    /// `DuplicateSourceItem`.
    DuplicateSource {
        temp: i32,
        declaration: bool,
    },
    /// `IfItem`.
    If {
        expression: It,
        on_true: Vec<It>,
        on_false: Vec<It>,
        decision_part: i32,
        on_true_part: i32,
        on_false_part: i32,
    },
    /// `LabelItem`.
    Label {
        label_name: String,
    },
    /// `GotoItem`.
    Goto {
        /// Java sets this to null when the label is used only once.
        label_name: Option<String>,
        target_commands: Vec<It>,
    },
    /// `PopItem`.
    Pop {
        order: i64,
        resolved_value: Option<It>,
    },
    /// `PushItem`.
    Push {
        as_comment: bool,
    },
    /// `SetTemporaryItem`.
    SetTemporary {
        temp: i32,
        declaration: bool,
        ref_count: i32,
        suffix: String,
    },
    /// `SwapItem`.
    Swap,
    /// `TemporaryItem`.
    Temporary {
        temp: i32,
    },
    /// `TernarOpItem`.
    Ternary {
        expression: It,
        on_true: It,
        on_false: It,
    },
    /// `WhileItem` (`loop` indexes the decompile's loop table).
    While {
        loop_id: i32,
        expression: Vec<It>,
        commands: Vec<It>,
    },
    /// `UniversalLoopItem` (extends `WhileItem`).
    UniversalLoop {
        loop_id: i32,
        expression: Vec<It>,
        commands: Vec<It>,
    },
    /// `DoWhileItem`.
    DoWhile {
        loop_id: i32,
        commands: Vec<It>,
        expression: Vec<It>,
    },
    /// `ForItem`.
    For {
        loop_id: i32,
        first_commands: Vec<It>,
        expression: Option<It>,
        final_commands: Vec<It>,
        commands: Vec<It>,
    },
    /// `SwitchItem`.
    Switch {
        loop_id: i32,
        switched_object: Option<It>,
        case_values: Vec<It>,
        case_commands: Vec<Vec<It>>,
        values_mapping: Vec<i32>,
        additional_default_position: i32,
        label_used: bool,
    },
    /// `TypeItem`.
    Type {
        full_type_name: DottedChain,
        ns: Option<String>,
        subtypes: Vec<It>,
    },
    /// `UnboundedTypeItem` (a different class from `TypeItem("*")`).
    UnboundedType,
    /// `TypeFunctionItem` (AS1/2 only; present for completeness).
    TypeFunction,
    /// `NotCompileTimeItem` wrapper.
    NotCompileTime,
}

impl Item {
    /// Java `new X(dialect, src, lineStart, precedence, value)`.
    pub fn new(k: K, src: Option<Src>, ls: Option<Src>, precedence: u8, value: Option<It>) -> Item {
        Item {
            k,
            src,
            ls,
            precedence,
            value,
            first_part: None,
            comment: String::new(),
            pos: 0,
            output_pos: -1,
            id_hash: super::equal::next_identity_hash(),
        }
    }
}

/// Allocate an item.
pub fn mk(k: K, src: Option<Src>, ls: Option<Src>, precedence: u8, value: Option<It>) -> It {
    Rc::new(RefCell::new(Item::new(k, src, ls, precedence, value)))
}

/// Borrow the kind.
pub fn k<'a>(it: &'a It) -> Ref<'a, K> {
    Ref::map(it.borrow(), |i| &i.k)
}

/// Mutably borrow the kind.
pub fn km<'a>(it: &'a It) -> RefMut<'a, K> {
    RefMut::map(it.borrow_mut(), |i| &mut i.k)
}

/// `item.value`.
pub fn value(it: &It) -> Option<It> {
    it.borrow().value.clone()
}

/// Set `item.value`.
pub fn set_value(it: &It, v: Option<It>) {
    it.borrow_mut().value = v;
}

pub fn precedence(it: &It) -> u8 {
    it.borrow().precedence
}

/// `getPrecedence()` (overridden by binary/unary operators to return their
/// fixed precedence — identical to the stored one in practice).
pub fn get_precedence(it: &It) -> u8 {
    it.borrow().precedence
}

pub fn comment(it: &It) -> String {
    it.borrow().comment.clone()
}

pub fn set_comment(it: &It, c: String) {
    it.borrow_mut().comment = c;
}

// ---------------------------------------------------------------------------
// base-class accessors (GraphTargetItem)
// ---------------------------------------------------------------------------

fn dup_like(i: &Item) -> bool {
    matches!(
        i.k,
        K::Duplicate { .. }
            | K::DuplicateSource { .. }
            | K::Push { .. }
            | K::SetTemporary { .. }
            | K::Temporary { .. }
    )
}

/// `getThroughDuplicate()`: through `Duplicate/DuplicateSource/Push/
/// SetTemporary/Temporary` wrappers.
pub fn through_duplicate(it: &It) -> It {
    let mut cur = it.clone();
    loop {
        let next = {
            let b = cur.borrow();
            if dup_like(&b) {
                b.value.clone()
            } else {
                None
            }
        };
        match next {
            Some(v) => cur = v,
            None => return cur,
        }
    }
}

/// `getThroughRegister()`: the dup-like wrappers plus `LocalRegAVM2Item`
/// with a computed value.
pub fn through_register(it: &It) -> It {
    let mut cur = it.clone();
    loop {
        let next = {
            let b = cur.borrow();
            match &b.k {
                K::LocalReg {
                    computed_value: Some(c),
                    ..
                } => Some(c.clone()),
                _ if dup_like(&b) => b.value.clone(),
                _ => None,
            }
        };
        match next {
            Some(v) => cur = v,
            None => return cur,
        }
    }
}

/// `getThroughNotCompilable()`.
pub fn through_not_compilable(it: &It) -> It {
    let mut cur = it.clone();
    loop {
        let next = {
            let b = cur.borrow();
            if matches!(b.k, K::NotCompileTime) {
                b.value.clone()
            } else {
                None
            }
        };
        match next {
            Some(v) => cur = v,
            None => return cur,
        }
    }
}

/// `getNotCoerced()`: through `Coerce`/`Convert` and the dup-like wrappers.
pub fn not_coerced(it: &It) -> It {
    let mut cur = it.clone();
    loop {
        let next = {
            let b = cur.borrow();
            match &b.k {
                K::Coerce { .. } | K::Convert { .. } => b.value.clone(),
                _ if dup_like(&b) => b.value.clone(),
                _ => None,
            }
        };
        match next {
            Some(v) => cur = v,
            None => return cur,
        }
    }
}

/// `getNotCoercedNoDup()`: like `getNotCoerced` but stops at `Duplicate`/
/// `DuplicateSource`/`SetTemporary`/`Temporary` (their overrides return
/// `this`); `PushItem`, `Coerce` and `Convert` delegate to their value.
pub fn not_coerced_no_dup(it: &It) -> It {
    let mut cur = it.clone();
    loop {
        let next = {
            let b = cur.borrow();
            match &b.k {
                K::Coerce { .. } | K::Convert { .. } | K::Push { .. } => b.value.clone(),
                _ => None,
            }
        };
        match next {
            Some(v) => cur = v,
            None => return cur,
        }
    }
}

/// `getFirstPart()`.
pub fn first_part(it: &It) -> Option<usize> {
    let b = it.borrow();
    match &b.value {
        None => b.first_part,
        Some(v) => first_part(v).or(b.first_part),
    }
}

pub fn is_a(it: &It, f: fn(&K) -> bool) -> bool {
    f(&it.borrow().k)
}

// --- class predicates (Java `instanceof X`) --------------------------------

pub fn is_local_reg(it: &It) -> bool {
    matches!(it.borrow().k, K::LocalReg { .. })
}
pub fn is_duplicate(it: &It) -> bool {
    matches!(it.borrow().k, K::Duplicate { .. })
}
pub fn is_duplicate_source(it: &It) -> bool {
    matches!(it.borrow().k, K::DuplicateSource { .. })
}
pub fn is_push(it: &It) -> bool {
    matches!(it.borrow().k, K::Push { .. })
}
pub fn is_pop(it: &It) -> bool {
    matches!(it.borrow().k, K::Pop { .. })
}
pub fn is_set_temporary(it: &It) -> bool {
    matches!(it.borrow().k, K::SetTemporary { .. })
}
pub fn is_temporary(it: &It) -> bool {
    matches!(it.borrow().k, K::Temporary { .. })
}
pub fn is_set_local(it: &It) -> bool {
    matches!(it.borrow().k, K::SetLocal { .. })
}
pub fn is_declaration(it: &It) -> bool {
    matches!(it.borrow().k, K::Declaration { .. })
}
pub fn is_full_multiname(it: &It) -> bool {
    matches!(it.borrow().k, K::FullMultiname { .. })
}
pub fn is_find_property(it: &It) -> bool {
    matches!(it.borrow().k, K::FindProperty { .. })
}
pub fn is_get_lex(it: &It) -> bool {
    matches!(it.borrow().k, K::GetLex { .. })
}
pub fn is_get_property(it: &It) -> bool {
    matches!(it.borrow().k, K::GetProperty { .. })
}
pub fn is_type(it: &It) -> bool {
    matches!(it.borrow().k, K::Type { .. })
}
pub fn is_unbounded(it: &It) -> bool {
    matches!(it.borrow().k, K::UnboundedType)
}
pub fn is_binary_op(it: &It) -> bool {
    matches!(it.borrow().k, K::BinaryOp { .. })
}
pub fn is_unary_op(it: &It) -> bool {
    matches!(it.borrow().k, K::UnaryOp { .. })
}
pub fn is_not(it: &It) -> bool {
    matches!(it.borrow().k, K::UnaryOp { op: UnOp::Not, .. })
}
/// `instanceof LogicalOpItem`: `Not`, `True`, `False`, `&&`, `||` and the
/// eight comparison operators.
pub fn is_logical_op(it: &It) -> bool {
    match &it.borrow().k {
        K::UnaryOp { op: UnOp::Not, .. } | K::True | K::False => true,
        K::BinaryOp { op, .. } => op.is_logical(),
        _ => false,
    }
}
pub fn is_block(it: &It) -> bool {
    matches!(
        it.borrow().k,
        K::Block { .. }
            | K::If { .. }
            | K::While { .. }
            | K::UniversalLoop { .. }
            | K::DoWhile { .. }
            | K::For { .. }
            | K::Switch { .. }
            | K::Goto { .. }
            | K::ForEachIn { .. }
            | K::ForIn { .. }
            | K::Try { .. }
            | K::Class { .. }
    )
}
pub fn is_exit(it: &It) -> bool {
    matches!(
        it.borrow().k,
        K::ScriptEnd | K::ReturnValue | K::ReturnVoid | K::Throw
    )
}
pub fn is_break(it: &It) -> bool {
    matches!(it.borrow().k, K::Break { .. })
}
pub fn is_continue(it: &It) -> bool {
    matches!(it.borrow().k, K::Continue { .. })
}
pub fn is_if(it: &It) -> bool {
    matches!(it.borrow().k, K::If { .. })
}
pub fn is_ternary(it: &It) -> bool {
    matches!(it.borrow().k, K::Ternary { .. })
}
pub fn is_new_function(it: &It) -> bool {
    matches!(it.borrow().k, K::NewFunction { .. })
}
pub fn is_new_activation(it: &It) -> bool {
    matches!(it.borrow().k, K::NewActivation { .. })
}
pub fn is_exception(it: &It) -> bool {
    matches!(it.borrow().k, K::Exception { .. })
}
pub fn is_int_value(it: &It) -> bool {
    matches!(it.borrow().k, K::Int(_))
}
pub fn is_this(it: &It) -> bool {
    matches!(it.borrow().k, K::This { .. })
}
pub fn is_comma(it: &It) -> bool {
    matches!(it.borrow().k, K::CommaExpression { .. })
}
pub fn is_parenthesis(it: &It) -> bool {
    matches!(it.borrow().k, K::Parenthesis)
}

/// `HasTempIndex`.
pub fn temp_index(it: &It) -> Option<i32> {
    match &it.borrow().k {
        K::Duplicate { temp }
        | K::DuplicateSource { temp, .. }
        | K::SetTemporary { temp, .. }
        | K::Temporary { temp } => Some(*temp),
        _ => None,
    }
}

/// Local register index of a `LocalRegAVM2Item`.
pub fn local_reg(it: &It) -> Option<i32> {
    match &it.borrow().k {
        K::LocalReg { reg, .. } => Some(*reg),
        _ => None,
    }
}
