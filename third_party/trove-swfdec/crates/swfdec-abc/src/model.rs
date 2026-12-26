//! Plain data model for the ABC (AVM2 / ActionScript 3) container.
//!
//! All cpool references are stored as raw indices (`u32`, 1-based with the
//! implicit entry at 0) exactly as they appear in the file. Trait and
//! multiname kinds are stored as raw kind bytes so re-serialization is
//! lossless.

/// Namespace kinds understood by the reader (FFDec `Namespace.nameSpaceKinds`).
pub mod ns_kind {
    /// `Namespace` (0x08)
    pub const NAMESPACE: u8 = 8;
    /// `PrivateNamespace` (0x05)
    pub const PRIVATE: u8 = 5;
    /// `PackageNamespace` (0x16)
    pub const PACKAGE: u8 = 22;
    /// `PackageInternalNs` (0x17)
    pub const PACKAGE_INTERNAL: u8 = 23;
    /// `ProtectedNamespace` (0x18)
    pub const PROTECTED: u8 = 24;
    /// `ExplicitNamespace` (0x19)
    pub const EXPLICIT: u8 = 25;
    /// `StaticProtectedNs` (0x1A)
    pub const STATIC_PROTECTED: u8 = 26;

    /// True when `kind` is a known namespace kind (i.e. its name index is
    /// present in the file).
    pub fn is_known(kind: u8) -> bool {
        matches!(
            kind,
            NAMESPACE | PRIVATE | PACKAGE | PACKAGE_INTERNAL | PROTECTED | EXPLICIT
                | STATIC_PROTECTED
        )
    }
}

/// Multiname kinds (FFDec `Multiname` constants).
pub mod mn_kind {
    /// `QName` (0x07)
    pub const QNAME: u8 = 0x07;
    /// `QNameA` (0x0D)
    pub const QNAMEA: u8 = 0x0D;
    /// `RTQName` (0x0F)
    pub const RTQNAME: u8 = 0x0F;
    /// `RTQNameA` (0x10)
    pub const RTQNAMEA: u8 = 0x10;
    /// `RTQNameL` (0x11)
    pub const RTQNAMEL: u8 = 0x11;
    /// `RTQNameLA` (0x12)
    pub const RTQNAMELA: u8 = 0x12;
    /// `Multiname` (0x09)
    pub const MULTINAME: u8 = 0x09;
    /// `MultinameA` (0x0E)
    pub const MULTINAMEA: u8 = 0x0E;
    /// `MultinameL` (0x1B)
    pub const MULTINAMEL: u8 = 0x1B;
    /// `MultinameLA` (0x1C)
    pub const MULTINAMELA: u8 = 0x1C;
    /// `TypeName` (0x1D)
    pub const TYPENAME: u8 = 0x1D;
}

/// Trait kind base types (low nibble of the trait kind byte).
pub mod trait_kind {
    /// `Trait_Slot` (0x00)
    pub const SLOT: u8 = 0;
    /// `Trait_Method` (0x01)
    pub const METHOD: u8 = 1;
    /// `Trait_Getter` (0x02)
    pub const GETTER: u8 = 2;
    /// `Trait_Setter` (0x03)
    pub const SETTER: u8 = 3;
    /// `Trait_Class` (0x04)
    pub const CLASS: u8 = 4;
    /// `Trait_Function` (0x05)
    pub const FUNCTION: u8 = 5;
    /// `Trait_Const` (0x06)
    pub const CONST: u8 = 6;
}

/// Constant pool: every vector is indexed 0-based here but stores the
/// *explicit* entries (i.e. cpool index 1 is `vectors[0]`); index 0 is the
/// implicit `*` / `null` entry and never appears in the vectors.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConstantPool {
    /// Signed integer pool (`s32` entries; implicit 0 at index 0).
    pub ints: Vec<i32>,
    /// Unsigned integer pool (`u32` entries; implicit 0 at index 0).
    pub uints: Vec<u32>,
    /// Double pool (IEEE-754; implicit NaN at index 0).
    pub doubles: Vec<f64>,
    /// String pool (implicit `""` at index 0).
    pub strings: Vec<String>,
    /// Namespace pool (implicit `*` at index 0).
    pub namespaces: Vec<Namespace>,
    /// Namespace-set pool (implicit empty at index 0).
    pub ns_sets: Vec<NsSet>,
    /// Multiname pool (implicit `*` at index 0).
    pub multinames: Vec<Multiname>,
    /// Decimal pool, read only for ABC minor version >= 17 (raw Decimal128).
    pub decimals: Vec<[u8; 16]>,
    /// Float pool, read only for ABC version >= 47.16.
    pub floats: Vec<f32>,
}

/// A single namespace: kind byte plus an index into the string pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Namespace {
    /// Namespace kind byte.
    pub kind: u8,
    /// String-pool index of the namespace name (0 for unknown kinds).
    pub name: u32,
}

/// A namespace set: an ordered list of namespace indices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NsSet {
    /// Namespace indices.
    pub ns: Vec<u32>,
}

/// A multiname. Only the fields relevant to `kind` are meaningful; the
/// remaining ones are stored as 0. `params` is non-empty only for
/// `TypeName` multinames (each entry is a multiname index).
#[derive(Debug, Clone, PartialEq)]
pub struct Multiname {
    /// Multiname kind byte (see [`mn_kind`]).
    pub kind: u8,
    /// String-pool index of the name (QName / RTQName / Multiname).
    pub name: u32,
    /// Namespace-pool index (QName).
    pub ns: u32,
    /// Namespace-set index (Multiname / MultinameL).
    pub ns_set: u32,
    /// Multiname-pool index of the base qname (TypeName).
    pub qname: u32,
    /// Type parameters as multiname indices (TypeName).
    pub params: Vec<u32>,
}

/// Optional default value: cpool index plus the value kind byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionValue {
    /// Cpool index of the default value.
    pub value: u32,
    /// Value kind byte (0x01 int, 0x03 double, 0x06 true, ...).
    pub kind: u8,
}

/// Method signature info (`method_info`).
#[derive(Debug, Clone, PartialEq)]
pub struct MethodInfo {
    /// Parameter type multiname indices.
    pub params: Vec<u32>,
    /// Return type multiname index.
    pub return_type: u32,
    /// String-pool index of the method name.
    pub name: u32,
    /// Flags byte (1 need_arguments, 2 need_activation, 4 need_rest,
    /// 8 has_optional, 32 explicit, 128 has_param_names).
    pub flags: u8,
    /// Optional parameter default values (present when flags & 8).
    pub options: Vec<OptionValue>,
    /// Parameter name string indices (present when flags & 128).
    pub param_names: Vec<u32>,
}

/// Trait payload variants, one per trait base type.
#[derive(Debug, Clone, PartialEq)]
pub enum TraitData {
    /// Slot or const trait (base types 0 and 6).
    Slot {
        /// Slot id.
        slot_id: u32,
        /// Type multiname index (0 = any).
        type_index: u32,
        /// Cpool index of the default value (0 = none).
        value_index: u32,
        /// Value kind byte; only meaningful when `value_index != 0`.
        value_kind: u8,
    },
    /// Method / getter / setter trait (base types 1, 2, 3).
    Method {
        /// Display id.
        disp_id: u32,
        /// Method-info index.
        method_info: u32,
    },
    /// Class trait (base type 4).
    Class {
        /// Slot id.
        slot_id: u32,
        /// Class index.
        class_info: u32,
    },
    /// Function trait (base type 5).
    Function {
        /// Slot id.
        slot_id: u32,
        /// Method-info index.
        method_info: u32,
    },
}

/// A trait entry (`traits_info`).
#[derive(Debug, Clone, PartialEq)]
pub struct Trait {
    /// Raw kind byte: low nibble is the base type, high nibble holds the
    /// FINAL (0x1), OVERRIDE (0x2) and METADATA (0x4) flags.
    pub kind: u8,
    /// Multiname index of the trait name.
    pub name: u32,
    /// Type-specific payload.
    pub data: TraitData,
    /// Metadata indices (present when the METADATA kind flag is set).
    pub metadata: Vec<u32>,
}

/// Instance information (`instance_info`).
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceInfo {
    /// Multiname index of the class name.
    pub name: u32,
    /// Multiname index of the superclass (0 for interfaces).
    pub super_index: u32,
    /// Flags byte (8 = has protected namespace, 4 = interface).
    pub flags: u8,
    /// Namespace-pool index of the protected namespace (when flags & 8).
    pub protected_ns: u32,
    /// Interface multiname indices.
    pub interfaces: Vec<u32>,
    /// Method-info index of the instance constructor (`iinit`).
    pub iinit: u32,
    /// Instance traits.
    pub traits: Vec<Trait>,
}

/// Class information (`class_info`).
#[derive(Debug, Clone, PartialEq)]
pub struct ClassInfo {
    /// Method-info index of the static constructor (`cinit`).
    pub cinit: u32,
    /// Static traits.
    pub traits: Vec<Trait>,
}

/// Script information (`script_info`).
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptInfo {
    /// Method-info index of the script initializer (`init`).
    pub init: u32,
    /// Script traits.
    pub traits: Vec<Trait>,
}

/// Exception handler (`exception_info`). The `start` / `end` / `target`
/// values are byte offsets into the owning method body's code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExceptionInfo {
    /// Code offset where the try block starts.
    pub start: u32,
    /// Code offset where the try block ends.
    pub end: u32,
    /// Code offset of the handler entry.
    pub target: u32,
    /// Multiname index of the caught type (0 = any).
    pub type_index: u32,
    /// Multiname index of the exception variable name (0 = none; read only
    /// for ABC versions > 46.15).
    pub name_index: u32,
}

/// Method body (`method_body_info`).
#[derive(Debug, Clone, PartialEq)]
pub struct MethodBody {
    /// Method-info index this body belongs to.
    pub method: u32,
    /// Maximum operand-stack depth.
    pub max_stack: u32,
    /// Number of local registers.
    pub local_count: u32,
    /// Initial scope depth.
    pub init_scope_depth: u32,
    /// Maximum scope depth.
    pub max_scope_depth: u32,
    /// Raw AVM2 opcode bytes.
    pub code: Vec<u8>,
    /// Exception handlers.
    pub exceptions: Vec<ExceptionInfo>,
    /// Body-level traits.
    pub traits: Vec<Trait>,
}

/// A complete ABC container.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Abc {
    /// Minor version (usually 16).
    pub minor: u16,
    /// Major version (usually 46; 47 adds the float pool).
    pub major: u16,
    /// Constant pool.
    pub pool: ConstantPool,
    /// Method signatures.
    pub methods: Vec<MethodInfo>,
    /// Metadata entries.
    pub metadatas: Vec<MetadataInfo>,
    /// Instance information, one per class.
    pub instances: Vec<InstanceInfo>,
    /// Class information; `classes[i]` belongs to `instances[i]`.
    pub classes: Vec<ClassInfo>,
    /// Script information.
    pub scripts: Vec<ScriptInfo>,
    /// Method bodies.
    pub bodies: Vec<MethodBody>,
}

/// Metadata entry (`metadata_info`): a name plus ordered key/value pairs.
#[derive(Debug, Clone, PartialEq)]
pub struct MetadataInfo {
    /// String-pool index of the metadata name.
    pub name: u32,
    /// String-pool indices of the keys (empty strings allowed).
    pub keys: Vec<u32>,
    /// String-pool indices of the values, parallel to `keys`.
    pub values: Vec<u32>,
}
