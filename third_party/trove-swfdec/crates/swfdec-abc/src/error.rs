//! Error type for ABC parsing, serialization and disassembly.

use std::fmt;

/// Error raised while reading, writing or disassembling AVM2 (ABC) data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbcError {
    /// Unexpected end of input at byte position `pos`.
    Eof {
        /// Byte offset at which the reader ran out of data.
        pos: usize,
    },
    /// Structurally invalid data (bad cpool index, unknown kind, ...).
    BadData(String),
    /// Feature this crate does not support.
    Unsupported(String),
}

impl fmt::Display for AbcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AbcError::Eof { pos } => write!(f, "unexpected end of data at offset {pos}"),
            AbcError::BadData(msg) => write!(f, "invalid ABC data: {msg}"),
            AbcError::Unsupported(msg) => write!(f, "unsupported ABC feature: {msg}"),
        }
    }
}

impl std::error::Error for AbcError {}

/// Convenience alias used throughout the crate.
pub type Result<T> = std::result::Result<T, AbcError>;
