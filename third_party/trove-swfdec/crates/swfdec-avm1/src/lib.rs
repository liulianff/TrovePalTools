//! `swfdec-avm1` — AVM1 (ActionScript 1/2) bytecode in Rust.
//!
//! AVM1 code lives in SWF tags (DoAction, DoInitAction, button actions, ...)
//! as a stream of *action records*. This crate parses that framing exactly,
//! decodes structured operands on demand, renders an FFDec-style listing and
//! re-serializes records byte-exactly.
//!
//! The model follows the workspace convention "raw bytes are the source of
//! truth": [`parse::parse_actions_with_trailing`] splits a stream into
//! [`model::Action`] records (each keeping its operand bytes verbatim) plus
//! any bytes found after the End record, and [`write::serialize`]
//! reproduces the original stream byte for byte. Truncated records are kept
//! (with [`model::Action::truncated`]) instead of dropped, so even damaged
//! streams round-trip exactly.
//!
//! # Example
//!
//! ```
//! use swfdec_avm1::{disassemble, parse_actions_with_trailing, serialize};
//!
//! // Stop; End; junk after End
//! let data = [0x07, 0x00, 0xDE, 0xAD];
//! let (actions, trailing) = parse_actions_with_trailing(&data);
//! assert_eq!(actions.len(), 2); // Stop, End
//! assert_eq!(trailing, vec![0xDE, 0xAD]);
//! assert_eq!(serialize(&actions, &trailing), data.to_vec());
//!
//! let lines = disassemble(&data).unwrap();
//! assert_eq!(lines[0].text, "Stop");
//! assert_eq!(lines[1].text, "End");
//! ```

pub mod disasm;
pub mod error;
pub mod model;
pub mod asm;
pub mod parse;
pub mod write;

pub use disasm::{disassemble, Line};
pub use error::{Avm1Error, Result};
pub use model::{
    opcode_name, Action, ActionData, DefineFunction, DefineFunction2, Function2Param, PushValue,
    TryBlock, TryCatch,
};
pub use asm::{assemble, assemble_lines};
pub use parse::{decode, parse_actions, parse_actions_with_trailing};
pub use write::serialize;
