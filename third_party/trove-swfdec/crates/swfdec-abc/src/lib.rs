//! AVM2 (ActionScript 3) bytecode: ABC container parsing, disassembly and
//! serialization.
//!
//! The implementation follows JPEXS Free Flash Decompiler's reading
//! semantics (`ABC.read()` / `ABCInputStream` / `AVM2Code`) including its
//! version gates (decimal pool for minor >= 17, float pool for >= 47.16,
//! exception name index only for versions > 46.15) and its tolerance of
//! unknown namespace kinds.
//!
//! # Example
//! ```no_run
//! use swfdec_abc::Abc;
//!
//! let bytes = std::fs::read("movie.abc").unwrap();
//! let abc = Abc::parse(&bytes).unwrap();
//! for body in &abc.bodies {
//!     let lines = swfdec_abc::disassemble(&abc, &body.code).unwrap();
//!     for line in lines {
//!         println!("{} {}", line.offset, line.text);
//!     }
//! }
//! let out = abc.serialize();
//! assert_eq!(Abc::parse(&out).unwrap().serialize(), out);
//! ```

pub mod asm;
pub mod disasm;
pub mod error;
pub mod model;
pub mod parse;
pub mod read;
pub mod replace;
pub mod write;

pub use asm::{assemble, replace_method_body};
pub use disasm::{disassemble, escape_pcode_string, format_number, multiname_to_string, Line};
pub use error::{AbcError, Result};
pub use model::{Abc, ConstantPool, MethodBody, MethodInfo, Trait};
pub use replace::replace_string;
