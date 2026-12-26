//! Error type shared by the parsing core.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("unexpected end of stream at byte {pos}")]
    Eof { pos: usize },

    #[error("file too short for a SWF header ({got} bytes, need 8)")]
    TooShort { got: usize },

    #[error("invalid SWF signature {sig:?}")]
    BadSignature { sig: String },

    #[error("harman-encrypted SWF ({sig:?}) is not supported yet")]
    HarmanEncrypted { sig: String },

    #[error("zlib decompression failed: {0}")]
    Zlib(String),

    #[error("lzma decompression failed: {0}")]
    Lzma(String),

    #[error("compression failed: {0}")]
    Compress(String),

    #[error("malformed data: {0}")]
    BadData(String),
}

pub type Result<T> = std::result::Result<T, Error>;
