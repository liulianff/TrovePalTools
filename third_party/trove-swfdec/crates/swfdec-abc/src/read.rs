//! Low-level primitive reader over an in-memory ABC byte stream.
//!
//! Semantics follow FFDec's `ABCInputStream`: variable-length integers are
//! little-endian 7-bit groups, U30 masks to 30 bits, S32 truncates to 32
//! bits, and every failure carries the absolute byte position.

use crate::error::{AbcError, Result};

/// Byte-oriented reader with position tracking.
pub struct AbcReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> AbcReader<'a> {
    /// Creates a reader over `data`, starting at position 0.
    pub fn new(data: &'a [u8]) -> Self {
        AbcReader { data, pos: 0 }
    }

    /// Current absolute byte position.
    pub fn pos(&self) -> usize {
        self.pos
    }

    /// Number of bytes left until the end of the buffer.
    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    /// True when all bytes have been consumed.
    pub fn is_empty(&self) -> bool {
        self.pos >= self.data.len()
    }

    /// Reads a single unsigned byte.
    pub fn u8(&mut self) -> Result<u8> {
        if self.pos >= self.data.len() {
            return Err(AbcError::Eof { pos: self.pos });
        }
        let b = self.data[self.pos];
        self.pos += 1;
        Ok(b)
    }

    /// Reads a little-endian unsigned 16-bit integer.
    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes([self.u8()?, self.u8()?]))
    }

    /// Reads a little-endian signed 24-bit integer.
    pub fn s24(&mut self) -> Result<i32> {
        let mut v = self.u8()? as u32;
        v |= (self.u8()? as u32) << 8;
        v |= (self.u8()? as u32) << 16;
        if v & 0x80_0000 != 0 {
            v |= 0xff00_0000;
        }
        Ok(v as i32)
    }

    /// Reads a variable-length unsigned integer (up to 5 bytes, 35 bits),
    /// truncated to 32 bits.
    pub fn u32(&mut self) -> Result<u32> {
        let mut pos = self.pos;
        let mut value = 0;
        let mut shift = 0;
        while shift < 35 {
            if pos >= self.data.len() {
                self.pos = pos;
                return Err(AbcError::Eof { pos });
            }
            let byte = self.data[pos];
            pos += 1;
            value |= ((byte & 0x7f) as u32) << shift;
            if byte < 0x80 {
                break;
            }
            shift += 7;
        }
        self.pos = pos;
        Ok(value)
    }

    /// Reads a variable-length unsigned integer truncated to 30 bits.
    pub fn u30(&mut self) -> Result<u32> {
        Ok(self.u32()? & 0x3fff_ffff)
    }

    /// Reads a variable-length signed integer: the accumulated 35-bit value
    /// truncated to 32 bits, interpreted as two's complement.
    pub fn s32(&mut self) -> Result<i32> {
        Ok(self.u32()? as i32)
    }

    /// Reads a little-endian IEEE-754 64-bit double.
    pub fn d64(&mut self) -> Result<f64> {
        Ok(f64::from_le_bytes(self.float_bytes()?))
    }

    /// Reads a little-endian IEEE-754 32-bit float.
    pub fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_le_bytes(self.float_bytes()?))
    }

    fn float_bytes<const N: usize>(&mut self) -> Result<[u8; N]> {
        if self.remaining() < N {
            // Preserve the error offset and consumed bytes on short reads.
            self.pos = self.data.len();
            return Err(AbcError::Eof { pos: self.pos });
        }
        let mut bytes = [0; N];
        bytes.copy_from_slice(&self.data[self.pos..self.pos + N]);
        self.pos += N;
        Ok(bytes)
    }

    /// Reads a cpool string: U30 length followed by raw bytes, decoded
    /// lossily as UTF-8 (FFDec tolerates broken sequences as well).
    pub fn cpool_string(&mut self) -> Result<String> {
        let len = self.u30()? as usize;
        let bytes = self.bytes(len)?;
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }

    /// Reads exactly `n` raw bytes.
    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.remaining() < n {
            return Err(AbcError::Eof { pos: self.pos });
        }
        let out = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }

    /// Reads 16 raw bytes (a Decimal128 value; kept opaque).
    pub fn decimal(&mut self) -> Result<[u8; 16]> {
        let mut out = [0u8; 16];
        out.copy_from_slice(self.bytes(16)?);
        Ok(out)
    }
}

/// Encodes `value` as a minimal variable-length (U30/U32) byte sequence.
pub fn write_u32_buf(out: &mut Vec<u8>, value: u32) {
    let mut v = value;
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

/// Encodes a signed 32-bit value as a variable-length sequence, matching
/// FFDec's `writeS32` (and therefore `writeU30`): negative values keep the
/// continuation bit set through the fifth group, which is masked to four
/// bits, so decoding truncates to 32 bits back into the signed value.
pub fn write_s32_buf(out: &mut Vec<u8>, value: i32) {
    let mut v = value as i64; // arithmetic shifts, like Java
    let below_zero = value < 0;
    let mut bitcount = 0u32;
    loop {
        bitcount += 7;
        let mut byte = (v & 0x7f) as u8;
        if v < 0x80 {
            if below_zero {
                byte |= 0x80;
            } else if bitcount != 35 {
                // no continuation bit, final group
                out.push(byte);
                break;
            }
        } else {
            byte |= 0x80;
        }
        if bitcount == 35 {
            out.push(byte & 0x0f);
            break;
        }
        out.push(byte);
        v >>= 7;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s32_roundtrip_varint() {
        for v in [
            0i32,
            1,
            127,
            128,
            -1,
            -2,
            -64,
            -128,
            -129,
            0x7f_ff_ff,
            -0x7f_ff_ff,
            i32::MIN,
            i32::MAX,
            -1234567,
        ] {
            let mut buf = Vec::new();
            write_s32_buf(&mut buf, v);
            let mut r = AbcReader::new(&buf);
            assert_eq!(r.s32().unwrap(), v, "value {v} encoded as {buf:02x?}");
        }
        // FFDec encodes -1 as FF FF FF FF 0F
        let mut buf = Vec::new();
        write_s32_buf(&mut buf, -1);
        assert_eq!(buf, vec![0xff, 0xff, 0xff, 0xff, 0x0f]);
    }

    #[test]
    fn varints() {
        // 0 encoded minimally
        let mut r = AbcReader::new(&[0x00]);
        assert_eq!(r.u30().unwrap(), 0);
        // non-minimal 5-byte zero still decodes to 0
        let mut r = AbcReader::new(&[0x80, 0x80, 0x80, 0x80, 0x00]);
        assert_eq!(r.u32().unwrap(), 0);
        // 0x3FFFFFFF (max u30)
        let mut r = AbcReader::new(&[0xFF, 0xFF, 0xFF, 0xFF, 0x03]);
        assert_eq!(r.u30().unwrap(), 0x3FFF_FFFF);
        // s32 -1
        let mut r = AbcReader::new(&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]);
        assert_eq!(r.s32().unwrap(), -1);
        // s24 negative
        let mut r = AbcReader::new(&[0xFF, 0xFF, 0xFF]);
        assert_eq!(r.s24().unwrap(), -1);
        // eof carries position
        let mut r = AbcReader::new(&[0x80]);
        assert_eq!(r.u30().unwrap_err(), AbcError::Eof { pos: 1 });
    }

    #[test]
    fn varint_consumes_at_most_five_bytes() {
        let mut r = AbcReader::new(&[0xff, 0xff, 0xff, 0xff, 0xff, 0x2a]);
        assert_eq!(r.u32().unwrap(), u32::MAX);
        assert_eq!(r.pos(), 5);
        assert_eq!(r.u32().unwrap(), 42);
    }

    #[test]
    fn float_reads_keep_bits_and_eof_position() {
        let bits = 0x7ff8_0000_0000_0001u64;
        let bytes = bits.to_le_bytes();
        let mut r = AbcReader::new(&bytes);
        assert_eq!(r.d64().unwrap().to_bits(), bits);
        assert_eq!(r.pos(), 8);
        let mut r = AbcReader::new(&bytes[..7]);
        assert_eq!(r.d64(), Err(AbcError::Eof { pos: 7 }));
        assert_eq!(r.pos(), 7);
        let mut r = AbcReader::new(&bytes[..3]);
        assert_eq!(r.f32(), Err(AbcError::Eof { pos: 3 }));
        assert_eq!(r.pos(), 3);
        let f = (-1.5f32).to_le_bytes();
        assert_eq!(AbcReader::new(&f).f32().unwrap(), -1.5);
    }

    #[test]
    fn minimal_u30_encoding() {
        let mut buf = Vec::new();
        write_u32_buf(&mut buf, 0);
        assert_eq!(buf, vec![0x00]);
        buf.clear();
        write_u32_buf(&mut buf, 127);
        assert_eq!(buf, vec![0x7f]);
        buf.clear();
        write_u32_buf(&mut buf, 128);
        assert_eq!(buf, vec![0x80, 0x01]);
        buf.clear();
        write_u32_buf(&mut buf, 0x3FFF_FFFF);
        assert_eq!(buf, vec![0xFF, 0xFF, 0xFF, 0xFF, 0x03]);
    }
}
