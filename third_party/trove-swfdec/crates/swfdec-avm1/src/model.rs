//! Data model for AVM1 (ActionScript 1/2) action records.
//!
//! The model follows the workspace convention "raw bytes are the source of
//! truth": an [`Action`] keeps its operand bytes verbatim, so re-serializing
//! unmodified records reproduces the original stream byte for byte (see
//! [`crate::write::serialize`]). Structured operand decoding
//! ([`crate::parse::decode`]) is a pure function over those bytes.

/// One AVM1 `ACTIONRECORD` exactly as it appears in the file.
///
/// Record layout in the file:
///
/// ```text
/// code < 0x80:  | code (1 byte) |
/// code >= 0x80: | code (1 byte) | length (u16 LE) | data (`length` bytes) |
/// ```
///
/// Short records (`code < 0x80`) carry no length field and no operands.
/// A record whose stream ends early is kept as a *truncated* record rather
/// than dropped, so serialization stays byte-exact; see [`Action::truncated`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    /// Action code, e.g. `0x96` (`Push`). `0x00` is the End record that
    /// terminates an action stream.
    pub code: u8,

    /// The raw u16 length exactly as stored in the file, for records with a
    /// length field (`code >= 0x80`). `0` for short records, which have no
    /// length field.
    ///
    /// Note: for a truncated record the *declared* length is preserved here
    /// even though `data` holds fewer bytes (this is what makes
    /// re-serialization byte-exact).
    pub stored_len: u16,

    /// True when the record framing carries a length field (`code >= 0x80`).
    pub has_length_field: bool,

    /// True when the stream ended before this record was complete. Two cases:
    ///
    /// - The 2-byte length field was read but the operand data is shorter
    ///   than `stored_len` (`stored_len > 0`): `data` holds the partial
    ///   operand bytes.
    /// - Even the 2-byte length field itself was cut off
    ///   (`truncated && stored_len == 0 && has_length_field`): `data` holds
    ///   the partial length-field bytes instead of operands.
    pub truncated: bool,

    /// Operand bytes, exactly as stored in the file. Empty for short records
    /// (they have no length field, hence no data) and for the End record.
    pub data: Vec<u8>,
}

impl Action {
    /// Creates a short record (no length field, no operands), such as
    /// `Play` (`0x06`) or `Pop` (`0x17`).
    pub fn simple(code: u8) -> Action {
        Action {
            code,
            stored_len: 0,
            has_length_field: false,
            truncated: false,
            data: Vec::new(),
        }
    }

    /// Creates the End record (`code 0x00`) that terminates an action stream.
    pub fn end() -> Action {
        Action::simple(0x00)
    }

    /// True for the End record (`code == 0x00`).
    pub fn is_end(&self) -> bool {
        self.code == 0x00
    }

    /// Number of bytes this record occupies in the stream (code byte plus
    /// length field plus data), i.e. its exact serialized size.
    ///
    /// For an incomplete-length-header record ([`Action::truncated`] with
    /// `stored_len == 0`), `data` holds the partial length-field bytes, so
    /// only the code byte plus `data` are counted.
    pub fn record_len(&self) -> usize {
        let mut n = 1;
        if self.has_length_field && !(self.truncated && self.stored_len == 0) {
            n += 2;
        }
        n + self.data.len()
    }
}

/// One value pushed by the `Push` (`0x96`) action.
///
/// Constant-pool references (`Constant8` / `Constant16`) are kept as indices;
/// [`crate::parse::decode`] resolves them to [`PushValue::Str`] when a pool
/// is supplied and the index is in range.
#[derive(Debug, Clone, PartialEq)]
pub enum PushValue {
    /// Type 0: a NUL-terminated string.
    Str(String),
    /// Type 1: 32-bit IEEE float.
    Float(f32),
    /// Type 2: `null`.
    Null,
    /// Type 3: `undefined`.
    Undefined,
    /// Type 4: register number.
    Register(u8),
    /// Type 5: boolean (stored as a u8, non-zero is true).
    Bool(bool),
    /// Type 6: 64-bit IEEE double.
    Double(f64),
    /// Type 7: signed 32-bit integer.
    Int(i32),
    /// Type 8: 8-bit constant-pool index.
    Constant8(u8),
    /// Type 9: 16-bit constant-pool index.
    Constant16(u16),
}

/// Operands of `DefineFunction` (`0x9B`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefineFunction {
    /// Function name (may be empty for anonymous functions).
    pub name: String,
    /// Parameter names.
    pub params: Vec<String>,
    /// Size in bytes of the function body (nested action records).
    pub code_size: u16,
}

/// One parameter of `DefineFunction2` (`0x8E`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function2Param {
    /// Register the parameter is preloaded into (`0` when it is not).
    pub register: u8,
    /// Parameter name.
    pub name: String,
}

/// Operands of `DefineFunction2` (`0x8E`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefineFunction2 {
    /// Function name (may be empty for anonymous functions).
    pub name: String,
    /// Number of local registers used by the function.
    pub register_count: u8,
    /// The two flag bytes exactly as stored in the file, combined as
    /// `(flags1 << 8) | flags2`. `flags1` holds the preload/suppress bits
    /// (`this`, `arguments`, `super`, `root`, `parent`, `global`);
    /// `flags2` holds 7 reserved bits plus the `preload_global` flag in bit 0.
    pub flags: u16,
    /// Parameters, each with its target register.
    pub params: Vec<Function2Param>,
    /// Size in bytes of the function body (nested action records).
    pub code_size: u16,
}

/// What the `Try` (`0x8F`) action catches: a register or a variable name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TryCatch {
    /// `catchInRegisterFlag` set: the catch target is a register number.
    Register(u8),
    /// The catch target is a variable name.
    Name(String),
}

/// Operands of the `Try` (`0x8F`) action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TryBlock {
    /// Raw flags byte: 5 reserved bits, then `catchInRegisterFlag`,
    /// `finallyBlockFlag`, `catchBlockFlag` (MSB first).
    pub flags: u8,
    /// Size in bytes of the try block.
    pub try_size: u16,
    /// Size in bytes of the catch block.
    pub catch_size: u16,
    /// Size in bytes of the finally block.
    pub finally_size: u16,
    /// The catch target (register or variable name).
    pub catch: TryCatch,
}

/// Structured operands of an action record, produced by
/// [`crate::parse::decode`].
///
/// Opcodes with no operands (or opcodes this crate does not model) decode to
/// [`ActionData::Raw`]; the record's raw bytes remain available in
/// [`Action::data`] either way.
#[derive(Debug, Clone, PartialEq)]
pub enum ActionData {
    /// Opcode without modeled operands (including unknown opcodes).
    Raw,
    /// `0x00`: end of the action stream.
    End,
    /// `0x81`: go to the given frame number.
    GotoFrame { frame: u16 },
    /// `0x83`: fetch a URL into a target window/layer.
    GetURL { url: String, target: String },
    /// `0x8A`: wait for a frame; skip `skip_count` actions when not loaded.
    WaitForFrame { frame: u16, skip_count: u8 },
    /// `0x8B`: switch the action target context.
    SetTarget { target: String },
    /// `0x8C`: go to the frame carrying the given label.
    GoToLabel { label: String },
    /// `0x96`: push values onto the stack.
    Push { values: Vec<PushValue> },
    /// `0x99`: unconditional branch (signed offset from the next record).
    Jump { offset: i16 },
    /// `0x9D`: conditional branch (signed offset from the next record).
    If { offset: i16 },
    /// `0x9A`: URL fetch driven by stack values; raw flags byte
    /// (load-variables bit, load-target bit, 4 reserved bits,
    /// 2-bit send-vars method).
    GetURL2 { flags: u8 },
    /// `0x9F`: go to frame from the stack; raw flags byte (6 reserved bits,
    /// scene-bias flag, play flag) plus optional scene bias.
    GotoFrame2 { flags: u8, scene_bias: Option<u16> },
    /// `0x8D`: wait for a frame like `WaitForFrame`, but the frame number is
    /// on the stack.
    WaitForFrame2 { skip_count: u8 },
    /// `0x87`: store the stack top into a register.
    StoreRegister { register: u8 },
    /// `0x89` (Flash Lite): strict-mode toggle.
    StrictMode { mode: u8 },
    /// `0x88`: define the constant pool used by `Push` constant references.
    ConstantPool { constants: Vec<String> },
    /// `0x9B`: define a function with named parameters.
    DefineFunction(DefineFunction),
    /// `0x8E`: define a function with register-allocated parameters.
    DefineFunction2(DefineFunction2),
    /// `0x94`: the following `code_size` bytes run with the stack top's
    /// scope pushed.
    With { code_size: u16 },
    /// `0x8F`: try/catch/finally block.
    Try(TryBlock),
}

/// Display name for an action code, mirroring the opcode set FFDec covers
/// (SWF1 through SWF7, Flash Lite's `StrictMode`/`FSCommand2` included).
///
/// Returns `None` for codes without a name; the disassembler renders those
/// as `Unknown0xNN`.
pub fn opcode_name(code: u8) -> Option<&'static str> {
    Some(match code {
        0x00 => "End",
        // SWF1/2
        0x04 => "NextFrame",
        0x05 => "PrevFrame",
        0x06 => "Play",
        0x07 => "Stop",
        0x08 => "ToggleQuality",
        0x09 => "StopSounds",
        // SWF3
        0x81 => "GotoFrame",
        0x83 => "GetURL",
        0x8A => "WaitForFrame",
        0x8B => "SetTarget",
        0x8C => "GoToLabel",
        // SWF4
        0x96 => "Push",
        0x17 => "Pop",
        0x0A => "Add",
        0x0B => "Subtract",
        0x0C => "Multiply",
        0x0D => "Divide",
        0x0E => "Equals",
        0x0F => "Less",
        0x10 => "And",
        0x11 => "Or",
        0x12 => "Not",
        0x13 => "StringEquals",
        0x14 => "StringLength",
        0x21 => "StringAdd",
        0x15 => "StringExtract",
        0x29 => "StringLess",
        0x31 => "MBStringLength",
        0x35 => "MBStringExtract",
        0x18 => "ToInteger",
        0x32 => "CharToAscii",
        0x33 => "AsciiToChar",
        0x36 => "MBCharToAscii",
        0x37 => "MBAsciiToChar",
        0x99 => "Jump",
        0x9D => "If",
        0x9E => "Call",
        0x1C => "GetVariable",
        0x1D => "SetVariable",
        0x9A => "GetURL2",
        0x9F => "GotoFrame2",
        0x20 => "SetTarget2",
        0x22 => "GetProperty",
        0x23 => "SetProperty",
        0x24 => "CloneSprite",
        0x25 => "RemoveSprite",
        0x27 => "StartDrag",
        0x28 => "EndDrag",
        0x8D => "WaitForFrame2",
        0x26 => "Trace",
        0x34 => "GetTime",
        0x30 => "RandomNumber",
        // SWF5
        0x3D => "CallFunction",
        0x52 => "CallMethod",
        0x88 => "ConstantPool",
        0x9B => "DefineFunction",
        0x3C => "DefineLocal",
        0x41 => "DefineLocal2",
        0x3A => "Delete",
        0x3B => "Delete2",
        0x46 => "Enumerate",
        0x49 => "Equals2",
        0x4E => "GetMember",
        0x42 => "InitArray",
        0x43 => "InitObject",
        0x53 => "NewMethod",
        0x40 => "NewObject",
        0x4F => "SetMember",
        0x45 => "TargetPath",
        0x94 => "With",
        0x4A => "ToNumber",
        0x4B => "ToString",
        0x44 => "TypeOf",
        0x47 => "Add2",
        0x48 => "Less2",
        0x3F => "Modulo",
        0x60 => "BitAnd",
        0x63 => "BitLShift",
        0x61 => "BitOr",
        0x64 => "BitRShift",
        0x65 => "BitURShift",
        0x62 => "BitXor",
        0x51 => "Decrement",
        0x50 => "Increment",
        0x4C => "PushDuplicate",
        0x3E => "Return",
        0x4D => "StackSwap",
        0x87 => "StoreRegister",
        // Flash Lite
        0x89 => "StrictMode",
        0x2D => "FSCommand2",
        // SWF6
        0x54 => "InstanceOf",
        0x55 => "Enumerate2",
        0x66 => "StrictEquals",
        0x67 => "Greater",
        0x68 => "StringGreater",
        // SWF7
        0x8E => "DefineFunction2",
        0x69 => "Extends",
        0x2B => "CastOp",
        0x2C => "ImplementsOp",
        0x8F => "Try",
        0x2A => "Throw",
        _ => return None,
    })
}
