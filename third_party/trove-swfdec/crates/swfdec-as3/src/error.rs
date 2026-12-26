//! Error type for the AS3 decompiler.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum As3Error {
    #[error("unexpected end of method body at byte {pos}")]
    Eof { pos: usize },

    #[error("malformed bytecode: {0}")]
    BadCode(String),

    #[error("unsupported construct: {0}")]
    Unsupported(String),
}

pub type Result<T> = std::result::Result<T, As3Error>;
