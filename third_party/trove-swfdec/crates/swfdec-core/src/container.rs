//! The 8-byte SWF header, compression and decompression of the body.
//!
//! Supported signatures: `FWS`/`GFX` (uncompressed), `CWS`/`CFX` (zlib),
//! `ZWS` (LZMA with a 4-byte compressed-length prefix), `ABC` (non-standard
//! LZMA with an 8-byte uncompressed-length prefix). Lowercase signatures
//! (`fWS`/`cWS`/`zWS`) are Harman-encrypted files, not supported yet.

use std::io::{Cursor, Read, Write};

use flate2::bufread::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression as ZlibLevel;
use lzma_rust2::{LzmaOptions, LzmaReader, LzmaWriter};

use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    None,
    Zlib,
    Lzma,
    /// Non-standard LZMA container with the `ABC` signature.
    LzmaAbc,
}

impl Compression {
    pub fn parse(s: &str) -> Option<Compression> {
        match s.to_ascii_lowercase().as_str() {
            "none" | "fws" => Some(Compression::None),
            "zlib" | "cws" => Some(Compression::Zlib),
            "lzma" | "zws" => Some(Compression::Lzma),
            "abc" | "lzma_abc" => Some(Compression::LzmaAbc),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Header {
    pub signature: [u8; 3],
    pub compression: Compression,
    pub gfx: bool,
    pub encrypted: bool,
    pub version: u8,
    /// Declared total file size from the header (may disagree with the file).
    pub file_size: u32,
    /// LZMA decoder properties (5 bytes) when the file uses LZMA.
    pub lzma_props: Option<[u8; 5]>,
}

pub struct Decoded {
    pub header: Header,
    /// Uncompressed body: everything after the 8-byte header.
    pub body: Vec<u8>,
    pub warnings: Vec<String>,
}

const LZMA_DEFAULT_PROPS: [u8; 5] = [93, 0, 0, 32, 0]; // lc=3 lp=0 pb=2, dict 32 MiB

/// Signature bytes for a compression + Scaleform-GFX combination.
pub fn signature_for(compression: Compression, gfx: bool) -> [u8; 3] {
    match compression {
        Compression::None => {
            if gfx {
                *b"GFX"
            } else {
                *b"FWS"
            }
        }
        Compression::Zlib => {
            if gfx {
                *b"CFX"
            } else {
                *b"CWS"
            }
        }
        Compression::Lzma => *b"ZWS",
        Compression::LzmaAbc => *b"ABC",
    }
}

/// Checks only the three signature bytes accepted by the container decoder.
pub fn is_signature(sig: [u8; 3]) -> bool {
    matches!(
        (sig[0], sig[1], sig[2]),
        (b'F', b'W', b'S')
            | (b'C', b'W', b'S')
            | (b'Z', b'W', b'S')
            | (b'G', b'F', b'X')
            | (b'C', b'F', b'X')
            | (b'A', b'B', b'C')
            | (b'f', b'W', b'S')
            | (b'c', b'W', b'S')
            | (b'z', b'W', b'S')
    )
}

/// Decodes the header and decompresses the body. The body is *all* remaining
/// bytes after the 8-byte header — nothing is truncated, so re-saving an
/// unmodified file is byte-exact even when the declared size is wrong
/// (a known quirk of some old GFX files).
pub fn decode(data: &[u8]) -> Result<Decoded> {
    if data.len() < 8 {
        return Err(Error::TooShort { got: data.len() });
    }

    let sig = [data[0], data[1], data[2]];
    if !is_signature(sig) {
        return Err(Error::BadSignature {
            sig: sig.iter().map(|b| char::from(*b)).collect(),
        });
    }

    let version = data[3];
    let file_size = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
    let gfx = sig[1] == b'F' && sig[2] == b'X';
    if sig[0].is_ascii_lowercase() {
        // Harman-encrypted: decrypt into a plain SWF and decode that.
        let decrypted = crate::harman::decrypt_file(data)?;
        let mut inner = decode(&decrypted)?;
        inner.header.encrypted = true;
        inner.warnings.push("harman-encrypted file, decrypted transparently".into());
        return Ok(inner);
    }
    let encrypted = false;

    let compression = match sig[0] {
        b'F' | b'G' => Compression::None,
        b'C' => Compression::Zlib,
        b'Z' => Compression::Lzma,
        b'A' => Compression::LzmaAbc,
        _ => unreachable!("signature already validated"),
    };

    let mut warnings = Vec::new();
    let mut lzma_props = None;
    let declared_body = file_size.saturating_sub(8) as usize;

    let body = match compression {
        Compression::None => data[8..].to_vec(),
        Compression::Zlib => {
            // The input slice is already buffered. The size is only a
            // reservation hint; retain the full output even if it is wrong.
            // Bound the hint so tiny files cannot force large reservations.
            let compressed = &data[8..];
            let hint = declared_body.min(compressed.len().saturating_mul(8).max(64 * 1024));
            let mut out = Vec::with_capacity(hint);
            ZlibDecoder::new(compressed)
                .read_to_end(&mut out)
                .map_err(|e| Error::Zlib(e.to_string()))?;
            out
        }
        Compression::Lzma => {
            // ZWS: [8-byte header][u32 compressed length][5 props][lzma data]
            if data.len() < 17 {
                return Err(Error::BadData("ZWS file shorter than LZMA header".into()));
            }
            let mut props = [0u8; 5];
            props.copy_from_slice(&data[12..17]);
            lzma_props = Some(props);
            lzma_decode(&data[17..], file_size.saturating_sub(8) as u64, &props)?
        }
        Compression::LzmaAbc => {
            // ABC: [8-byte header][5 props][u64 uncompressed length][lzma data]
            if data.len() < 21 {
                return Err(Error::BadData("ABC file shorter than LZMA header".into()));
            }
            let mut props = [0u8; 5];
            props.copy_from_slice(&data[8..13]);
            lzma_props = Some(props);
            let uncomp = u64::from_le_bytes([
                data[13], data[14], data[15], data[16], data[17], data[18], data[19], data[20],
            ]);
            lzma_decode(&data[21..], uncomp, &props)?
        }
    };

    if body.len() != declared_body {
        warnings.push(format!(
            "declared body size {declared_body} != actual {}",
            body.len()
        ));
    }

    Ok(Decoded {
        header: Header {
            signature: sig,
            compression,
            gfx,
            encrypted,
            version,
            file_size,
            lzma_props,
        },
        body,
        warnings,
    })
}

fn lzma_decode(input: &[u8], uncomp_size: u64, props: &[u8; 5]) -> Result<Vec<u8>> {
    let dict_size = u32::from_le_bytes([props[1], props[2], props[3], props[4]]);
    let reader = LzmaReader::new_with_props(
        Cursor::new(input),
        uncomp_size,
        props[0],
        dict_size,
        None,
    )
    .map_err(|e| Error::Lzma(e.to_string()))?;
    // `take` bounds the read even if the stream were malformed enough to
    // keep producing output.
    let mut limited = reader.take(uncomp_size);
    let mut out = Vec::with_capacity(uncomp_size.min(u32::MAX as u64) as usize);
    limited
        .read_to_end(&mut out)
        .map_err(|e| Error::Lzma(e.to_string()))?;
    if out.len() != uncomp_size as usize {
        return Err(Error::Lzma(format!(
            "decompressed {} bytes, expected {uncomp_size}",
            out.len()
        )));
    }
    Ok(out)
}

/// Produces the bytes that follow the 8-byte header for the given
/// compression: the body itself for `None`, otherwise the compressed form.
pub fn compress(body: &[u8], compression: Compression, lzma_props: Option<[u8; 5]>) -> Result<Vec<u8>> {
    match compression {
        Compression::None => Ok(body.to_vec()),
        Compression::Zlib => {
            let mut enc = ZlibEncoder::new(Vec::new(), ZlibLevel::new(6));
            enc.write_all(body).map_err(|e| Error::Compress(e.to_string()))?;
            enc.finish().map_err(|e| Error::Compress(e.to_string()))
        }
        Compression::Lzma | Compression::LzmaAbc => {
            let props = lzma_props.unwrap_or(LZMA_DEFAULT_PROPS);
            let lc = (props[0] % 9) as u32;
            let rest = props[0] / 9;
            let lp = (rest % 5) as u32;
            let pb = (rest / 5) as u32;
            let dict_size = u32::from_le_bytes([props[1], props[2], props[3], props[4]]);
            let options = LzmaOptions {
                dict_size,
                lc,
                lp,
                pb,
                ..LzmaOptions::default()
            };
            // Encode first: the ZWS form needs the compressed length up front.
            let mut lzma = Vec::new();
            {
                let mut w = LzmaWriter::new_no_header(&mut lzma, &options, true)
                    .map_err(|e| Error::Compress(e.to_string()))?;
                w.write_all(body).map_err(|e| Error::Compress(e.to_string()))?;
                w.finish().map_err(|e| Error::Compress(e.to_string()))?;
            }
            let mut out = Vec::with_capacity(lzma.len() + 13);
            match compression {
                Compression::Lzma => {
                    out.extend_from_slice(&(lzma.len() as u32).to_le_bytes());
                    out.extend_from_slice(&props);
                    out.extend_from_slice(&lzma);
                }
                Compression::LzmaAbc => {
                    out.extend_from_slice(&props);
                    out.extend_from_slice(&(body.len() as u64).to_le_bytes());
                    out.extend_from_slice(&lzma);
                }
                _ => unreachable!(),
            }
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uncompressed(body: &[u8], version: u8) -> Vec<u8> {
        let mut f = vec![b'F', b'W', b'S', version];
        f.extend_from_slice(&((8 + body.len()) as u32).to_le_bytes());
        f.extend_from_slice(body);
        f
    }

    #[test]
    fn zlib_roundtrip() {
        let body = b"hello hello hello hello world".repeat(10);
        let mut f = vec![b'C', b'W', b'S', 32];
        f.extend_from_slice(&((8 + body.len()) as u32).to_le_bytes());
        let payload = compress(&body, Compression::Zlib, None).unwrap();
        f.extend_from_slice(&payload);
        let decoded = decode(&f).unwrap();
        assert_eq!(decoded.body, body);
        assert_eq!(decoded.header.compression, Compression::Zlib);
        assert!(decoded.warnings.is_empty());
    }

    #[test]
    fn lzma_roundtrip_zws() {
        let body = vec![0x5au8; 100_000];
        let payload = compress(&body, Compression::Lzma, None).unwrap();
        let mut f = vec![b'Z', b'W', b'S', 32];
        f.extend_from_slice(&((8 + body.len()) as u32).to_le_bytes());
        f.extend_from_slice(&payload);
        let decoded = decode(&f).unwrap();
        assert_eq!(decoded.body, body);
        assert_eq!(decoded.header.compression, Compression::Lzma);
    }

    #[test]
    fn lzma_roundtrip_abc() {
        let body = vec![0x41u8; 50_000];
        let payload = compress(&body, Compression::LzmaAbc, None).unwrap();
        let mut f = vec![b'A', b'B', b'C', 32];
        f.extend_from_slice(&((8 + body.len()) as u32).to_le_bytes());
        f.extend_from_slice(&payload);
        let decoded = decode(&f).unwrap();
        assert_eq!(decoded.body, body);
        assert_eq!(decoded.header.compression, Compression::LzmaAbc);
    }

    #[test]
    fn lzma_decode_with_foreign_props() {
        // Decode with a small dictionary to ensure props are honored.
        let body = b"abcabcabc".to_vec();
        let props = [93, 0, 0, 1, 0]; // dict 256 bytes
        let payload = compress(&body, Compression::LzmaAbc, Some(props)).unwrap();
        let mut f = vec![b'A', b'B', b'C', 32];
        f.extend_from_slice(&((8 + body.len()) as u32).to_le_bytes());
        f.extend_from_slice(&payload);
        let decoded = decode(&f).unwrap();
        assert_eq!(decoded.body, body);
    }

    #[test]
    fn bad_signature_rejected() {
        assert!(matches!(
            decode(b"RWS\x06\x00\x00\x00\x00"),
            Err(Error::BadSignature { .. })
        ));
        assert!(matches!(decode(b"FW"), Err(Error::TooShort { .. })));
    }

    #[test]
    fn harman_short_file_reports_clear_error() {
        let mut f = uncompressed(b"", 6);
        f[0] = b'f';
        // too short to even contain the harman payload → clear error
        assert!(matches!(decode(&f), Err(Error::BadData(_))));
    }

    #[test]
    fn zlib_declared_length_is_only_a_hint() {
        let payload = vec![b'X'; 128 * 1024];
        let mut input = b"CWS\x0a".to_vec();
        input.extend(9u32.to_le_bytes());
        input.extend(compress(&payload, Compression::Zlib, None).unwrap());
        let decoded = decode(&input).unwrap();
        assert_eq!(decoded.body, payload);
        assert_eq!(decoded.warnings.len(), 1);
    }

    #[test]
    fn size_mismatch_warns_not_fails() {
        let mut f = uncompressed(b"abc", 6);
        // declared size off by 2 (old GFX style quirk)
        let declared = u32::from_le_bytes([f[4], f[5], f[6], f[7]]);
        f[4..8].copy_from_slice(&(declared - 2).to_le_bytes());
        let decoded = decode(&f).unwrap();
        assert_eq!(decoded.body, b"abc");
        assert_eq!(decoded.warnings.len(), 1);
    }
}
