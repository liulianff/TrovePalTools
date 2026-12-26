//! Bit-aligned reading and writing over plain byte buffers.
//!
//! SWF packs some fields into a continuous bit stream (UB/SB/FB values,
//! MSB-first within each byte) and interleaves them with byte-aligned
//! values: after any bit-packed value, the next byte-aligned value starts
//! at the *next* byte boundary. Both cursors here follow that rule, which
//! mirrors FFDec's `SWFInputStream` (`bitPos` reset on every byte read).

use crate::error::{Error, Result};

/// Reads bytes and bit-packed values from a borrowed slice.
pub struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    /// Next bit to read within `data[byte_pos]`; 0..=7.
    bit_pos: u32,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        BitReader { data, byte_pos: 0, bit_pos: 0 }
    }

    /// Byte position of the cursor. A partially consumed byte still counts
    /// as the current position; byte-aligned reads past it start one later.
    pub fn pos(&self) -> usize {
        self.byte_pos
    }

    /// Bytes remaining from the current byte (partial bits ignored).
    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.byte_pos)
    }

    /// Discards the remaining bits of the current byte.
    pub fn align(&mut self) {
        if self.bit_pos > 0 {
            self.bit_pos = 0;
            self.byte_pos += 1;
        }
    }

    fn take_bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        self.align();
        if self.byte_pos + n > self.data.len() {
            return Err(Error::Eof { pos: self.byte_pos });
        }
        let out = &self.data[self.byte_pos..self.byte_pos + n];
        self.byte_pos += n;
        Ok(out)
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.take_bytes(1)?[0])
    }

    pub fn i8(&mut self) -> Result<i8> {
        Ok(self.u8()? as i8)
    }

    pub fn u16(&mut self) -> Result<u16> {
        let b = self.take_bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn i16(&mut self) -> Result<i16> {
        let b = self.take_bytes(2)?;
        Ok(i16::from_le_bytes([b[0], b[1]]))
    }

    pub fn u32(&mut self) -> Result<u32> {
        let b = self.take_bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn i32(&mut self) -> Result<i32> {
        let b = self.take_bytes(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn u64(&mut self) -> Result<u64> {
        let b = self.take_bytes(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    pub fn read_bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        self.take_bytes(n)
    }

    pub fn skip(&mut self, n: usize) -> Result<()> {
        self.take_bytes(n)?;
        Ok(())
    }

    /// Reads an unsigned bit value `UB[n]`; MSB-first across byte boundaries.
    pub fn ub(&mut self, n: u32) -> Result<u32> {
        if n == 0 {
            return Ok(0);
        }
        if n > 32 {
            return Err(Error::BadData(format!("UB[{n}] exceeds 32 bits")));
        }
        let mut ret: u32 = 0;
        for i in (0..n).rev() {
            if self.bit_pos == 0 && self.byte_pos >= self.data.len() {
                return Err(Error::Eof { pos: self.byte_pos });
            }
            let bit = (self.data[self.byte_pos] >> (7 - self.bit_pos)) & 1;
            ret |= (bit as u32) << i;
            self.bit_pos += 1;
            if self.bit_pos == 8 {
                self.bit_pos = 0;
                self.byte_pos += 1;
            }
        }
        Ok(ret)
    }

    /// Reads a signed bit value `SB[n]` (two's complement over `n` bits).
    pub fn sb(&mut self, n: u32) -> Result<i32> {
        if n == 0 {
            return Ok(0);
        }
        let raw = self.ub(n)? as i64;
        if raw & (1 << (n - 1)) != 0 {
            Ok((raw - (1i64 << n)) as i32)
        } else {
            Ok(raw as i32)
        }
    }

    /// Reads a 16.16 fixed point bit value `FB[n]`.
    pub fn fb(&mut self, n: u32) -> Result<f64> {
        Ok(self.sb(n)? as f64 / 65536.0)
    }

    /// Reads an unsigned 8.8 fixed point value (e.g. the frame rate).
    pub fn ufixed8(&mut self) -> Result<f64> {
        Ok(self.u16()? as f64 / 256.0)
    }

    /// Reads a signed 8.8 fixed point value.
    pub fn fixed8(&mut self) -> Result<f64> {
        Ok(self.i16()? as f64 / 256.0)
    }
}

/// Writes bit-packed and byte-aligned values into a growable buffer.
pub struct BitWriter {
    buf: Vec<u8>,
    /// Next bit to write within `buf.last()`; 0..=7 (0 = byte-aligned).
    bit_pos: u32,
}

impl BitWriter {
    pub fn new() -> Self {
        BitWriter { buf: Vec::new(), bit_pos: 0 }
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn pos(&self) -> usize {
        self.buf.len()
    }

    /// Zero-pads the current byte to the boundary; byte-aligned writes start here.
    pub fn align(&mut self) {
        self.bit_pos = 0;
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.buf
    }

    fn push_bit(&mut self, bit: u32) {
        if self.bit_pos == 0 {
            self.buf.push(0);
        }
        let last = self.buf.len() - 1;
        self.buf[last] |= (bit as u8) << (7 - self.bit_pos);
        self.bit_pos += 1;
        if self.bit_pos == 8 {
            self.bit_pos = 0;
        }
    }

    pub fn ub(&mut self, n: u32, value: u32) {
        for i in (0..n).rev() {
            self.push_bit((value >> i) & 1);
        }
    }

    /// Writes a signed value as `SB[n]` (low `n` bits, two's complement).
    pub fn sb(&mut self, n: u32, value: i32) {
        let mask = if n >= 32 { u32::MAX } else { (1u32 << n) - 1 };
        self.ub(n, (value as u32) & mask);
    }

    pub fn fb(&mut self, n: u32, value: f64) {
        let raw = (value * 65536.0).round();
        self.sb(n, raw.clamp(i32::MIN as f64, i32::MAX as f64) as i32);
    }

    pub fn fixed8(&mut self, value: f64) {
        self.i16((value * 256.0).round() as i16);
    }

    fn put_bytes(&mut self, bytes: &[u8]) {
        self.align();
        self.buf.extend_from_slice(bytes);
    }

    pub fn u8(&mut self, v: u8) {
        self.put_bytes(&[v]);
    }

    pub fn i16(&mut self, v: i16) {
        self.put_bytes(&v.to_le_bytes());
    }

    pub fn u16(&mut self, v: u16) {
        self.put_bytes(&v.to_le_bytes());
    }

    pub fn u32(&mut self, v: u32) {
        self.put_bytes(&v.to_le_bytes());
    }

    pub fn bytes(&mut self, bytes: &[u8]) {
        self.put_bytes(bytes);
    }
}

impl Default for BitWriter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ub_across_byte_boundary() {
        // 10110101 11001110
        let mut r = BitReader::new(&[0b1011_0101, 0b1100_1110]);
        assert_eq!(r.ub(5).unwrap(), 0b10110);
        assert_eq!(r.ub(7).unwrap(), 0b101_1100);
        assert_eq!(r.ub(4).unwrap(), 0b1110);
    }

    #[test]
    fn ub_zero_consumes_nothing() {
        let mut r = BitReader::new(&[0xff, 0xee]);
        assert_eq!(r.ub(0).unwrap(), 0);
        assert_eq!(r.ub(8).unwrap(), 0xff);
    }

    #[test]
    fn sb_twos_complement() {
        let mut r = BitReader::new(&[0b1111_1111, 0b1000_0000, 0b0111_1111]);
        assert_eq!(r.sb(8).unwrap(), -1);
        assert_eq!(r.sb(4).unwrap(), -8);
        assert_eq!(r.sb(4).unwrap(), 0);
        assert_eq!(r.sb(7).unwrap(), 63);
    }

    #[test]
    fn sb_32_bits() {
        let mut r = BitReader::new(&[0xff, 0xff, 0xff, 0xff]);
        assert_eq!(r.sb(32).unwrap(), -1);
    }

    #[test]
    fn byte_reads_align_to_next_boundary() {
        let mut r = BitReader::new(&[0b1010_1010, 0x34, 0x12]);
        assert_eq!(r.ub(3).unwrap(), 0b101);
        // remaining bits of the first byte are discarded
        assert_eq!(r.u16().unwrap(), 0x1234);
    }

    #[test]
    fn rect_read_matches_ffdec_layout() {
        // RECT with nbits=9: -100, 200, -50, 150 (twips)
        let mut w = BitWriter::new();
        w.ub(5, 9);
        w.sb(9, -100);
        w.sb(9, 200);
        w.sb(9, -50);
        w.sb(9, 150);
        w.align();
        let bytes = w.into_vec();
        let mut r = BitReader::new(&bytes);
        let rect = crate::types::Rect::read(&mut r).unwrap();
        assert_eq!(rect.x_min, -100);
        assert_eq!(rect.x_max, 200);
        assert_eq!(rect.y_min, -50);
        assert_eq!(rect.y_max, 150);
    }

    #[test]
    fn writer_reader_roundtrip_mixed() {
        let mut w = BitWriter::new();
        w.ub(5, 7);
        w.ub(3, 5);
        w.sb(9, -123);
        w.u16(0xbeef);
        w.ub(17, 0x1_dead);
        w.fixed8(24.5);
        w.fb(32, 1.5);
        let bytes = w.into_vec();

        let mut r = BitReader::new(&bytes);
        assert_eq!(r.ub(5).unwrap(), 7);
        assert_eq!(r.ub(3).unwrap(), 5);
        assert_eq!(r.sb(9).unwrap(), -123);
        assert_eq!(r.u16().unwrap(), 0xbeef);
        assert_eq!(r.ub(17).unwrap(), 0x1_dead);
        assert!((r.fixed8().unwrap() - 24.5).abs() < 1e-9);
        assert!((r.fb(32).unwrap() - 1.5).abs() < 1e-9);
    }

    #[test]
    fn eof_errors() {
        let mut r = BitReader::new(&[0x00]);
        assert!(r.u32().is_err());
        let mut r2 = BitReader::new(&[]);
        assert!(matches!(r2.ub(1), Err(Error::Eof { .. })));
    }
}
