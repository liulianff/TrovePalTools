//! Error type for AVM1 action parsing and operand decoding.

use thiserror::Error;

/// Errors produced while working with AVM1 action data.
///
/// Stream *framing* is resilient by design: truncated or malformed records
/// are represented in the [`crate::model::Action`] model (see
/// [`crate::model::Action::truncated`]) instead of failing the whole stream.
/// These errors surface when *decoding structured operands*
/// ([`crate::parse::decode`]) from record data that is incomplete or
/// inconsistent with the operand encoding.
#[derive(Debug, Error)]
pub enum Avm1Error {
    /// Structured operand decoding ran past the end of the record data.
    #[error("unexpected end of AVM1 data at offset {offset}")]
    Eof {
        /// Byte offset (within the record's operand data) where the read failed.
        offset: usize,
    },

    /// The record data is inconsistent with the operand encoding.
    #[error("bad AVM1 data: {0}")]
    BadData(String),
}

/// Convenient result alias used throughout this crate.
pub type Result<T> = std::result::Result<T, Avm1Error>;
