//! Basic SWF value types. Parsing-specific value types are added in later
//! milestones as on-demand decoders; this file holds what the container
//! layer itself needs.

use crate::bitio::{BitReader, BitWriter};
use crate::error::Result;

/// The SWF `RGB` type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub fn read(r: &mut BitReader) -> Result<Rgb> {
        let rr = r.u8()?;
        let g = r.u8()?;
        let b = r.u8()?;
        Ok(Rgb { r: rr, g, b })
    }

    pub fn css(&self, alpha: u8) -> String {
        if alpha == 255 {
            format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
        } else {
            format!("rgba({},{},{},{})", self.r, self.g, self.b, alpha)
        }
    }
}

/// The SWF `RGBA` type (byte order R,G,B,A on the wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub fn read(r: &mut BitReader) -> Result<Rgba> {
        let rr = r.u8()?;
        let g = r.u8()?;
        let b = r.u8()?;
        let a = r.u8()?;
        Ok(Rgba { r: rr, g, b, a })
    }

    pub fn css(&self) -> String {
        Rgb { r: self.r, g: self.g, b: self.b }.css(self.a)
    }
}

/// The SWF `MATRIX` type (scale/skew as 16.16 fixed point, translate in twips).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Matrix {
    pub scale_x: f64,
    pub scale_y: f64,
    pub rotate_skew0: f64,
    pub rotate_skew1: f64,
    pub translate_x: i32,
    pub translate_y: i32,
}

impl Matrix {
    pub const IDENTITY: Matrix = Matrix {
        scale_x: 1.0,
        scale_y: 1.0,
        rotate_skew0: 0.0,
        rotate_skew1: 0.0,
        translate_x: 0,
        translate_y: 0,
    };

    pub fn read(r: &mut BitReader) -> Result<Matrix> {
        let mut m = Matrix::IDENTITY;
        if r.ub(1)? == 1 {
            let n = r.ub(5)?;
            m.scale_x = r.fb(n)?;
            m.scale_y = r.fb(n)?;
        }
        if r.ub(1)? == 1 {
            let n = r.ub(5)?;
            m.rotate_skew0 = r.fb(n)?;
            m.rotate_skew1 = r.fb(n)?;
        }
        let n = r.ub(5)?;
        m.translate_x = r.sb(n)?;
        m.translate_y = r.sb(n)?;
        // FFDec's readMatrix ends with alignByte(): gradient/fill matrices
        // rarely end on a byte boundary, so whatever follows a MATRIX
        // (gradient records, the next matrix, …) starts byte-aligned.
        r.align();
        Ok(m)
    }

    /// Transforms a gradient-space point into shape space.
    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        (
            self.scale_x * x + self.rotate_skew0 * y + self.translate_x as f64,
            self.rotate_skew1 * x + self.scale_y * y + self.translate_y as f64,
        )
    }

    /// SVG `matrix(a b c d e f)` in pixel units.
    pub fn svg(&self) -> String {
        format!(
            "matrix({:.6} {:.6} {:.6} {:.6} {:.4} {:.4})",
            self.scale_x,
            self.rotate_skew1,
            self.rotate_skew0,
            self.scale_y,
            self.translate_x as f64 / 20.0,
            self.translate_y as f64 / 20.0
        )
    }
}

/// The SWF `CXFORMWITHALPHA` type: per-channel 8.8 multiplier + offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ColorTransform {
    pub red_mult: i32,
    pub green_mult: i32,
    pub blue_mult: i32,
    pub alpha_mult: i32,
    pub red_add: i32,
    pub green_add: i32,
    pub blue_add: i32,
    pub alpha_add: i32,
}

impl ColorTransform {
    pub fn read(r: &mut BitReader, with_alpha: bool) -> Result<ColorTransform> {
        let has_add = r.ub(1)? == 1;
        let has_mult = r.ub(1)? == 1;
        let n = r.ub(4)?;
        let mut t = ColorTransform {
            red_mult: 256,
            green_mult: 256,
            blue_mult: 256,
            alpha_mult: 256,
            ..Default::default()
        };
        if has_mult {
            t.red_mult = r.sb(n)?;
            t.green_mult = r.sb(n)?;
            t.blue_mult = r.sb(n)?;
            if with_alpha {
                t.alpha_mult = r.sb(n)?;
            }
        }
        if has_add {
            t.red_add = r.sb(n)?;
            t.green_add = r.sb(n)?;
            t.blue_add = r.sb(n)?;
            if with_alpha {
                t.alpha_add = r.sb(n)?;
            }
        }
        // FFDec's readCXFORM/readCXFORMWITHALPHA end with alignByte().
        r.align();
        Ok(t)
    }
}

/// The SWF `RECT` type: twip coordinates, bit-packed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x_min: i32,
    pub y_min: i32,
    pub x_max: i32,
    pub y_max: i32,
}

impl Rect {
    pub fn read(r: &mut BitReader) -> Result<Rect> {
        let n = r.ub(5)?;
        let rect = Rect {
            x_min: r.sb(n)?,
            x_max: r.sb(n)?,
            y_min: r.sb(n)?,
            y_max: r.sb(n)?,
        };
        // FFDec's readRECT ends with alignByte(): real-world writers pad
        // each RECT to a byte boundary, so a following RECT (e.g. the
        // DefineShape4 edge bounds) must start byte-aligned.
        r.align();
        Ok(rect)
    }

    pub fn write(&self, w: &mut BitWriter) {
        let n = self.nbits();
        w.ub(5, n as u32);
        w.sb(n, self.x_min);
        w.sb(n, self.x_max);
        w.sb(n, self.y_min);
        w.sb(n, self.y_max);
        w.align();
    }

    /// Bits needed to hold all four coordinates (sign included).
    fn nbits(&self) -> u32 {
        let mut n = 1u32;
        for v in [self.x_min, self.x_max, self.y_min, self.y_max] {
            n = n.max(sb_bits(v as i64));
        }
        n
    }

    pub fn width_px(&self) -> f64 {
        (self.x_max - self.x_min) as f64 / 20.0
    }

    pub fn height_px(&self) -> f64 {
        (self.y_max - self.y_min) as f64 / 20.0
    }
}

/// Smallest `n` such that the value fits in `SB[n]`
/// (two's complement range `[-2^(n-1), 2^(n-1)-1]`).
fn sb_bits(v: i64) -> u32 {
    let mut n = 1u32;
    if v > 0 {
        while (1i64 << (n - 1)) - 1 < v {
            n += 1;
        }
    } else if v < 0 {
        while -(1i64 << (n - 1)) > v {
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sb_bits_boundaries() {
        assert_eq!(sb_bits(0), 1);
        assert_eq!(sb_bits(-1), 1);
        assert_eq!(sb_bits(1), 2);
        assert_eq!(sb_bits(63), 7);
        assert_eq!(sb_bits(64), 8);
        assert_eq!(sb_bits(127), 8);
        assert_eq!(sb_bits(-127), 8);
        assert_eq!(sb_bits(-128), 8);
        assert_eq!(sb_bits(128), 9);
        assert_eq!(sb_bits(255), 9);
        assert_eq!(sb_bits(-100), 8);
    }

    #[test]
    fn rect_write_read_roundtrip() {
        let rect = Rect { x_min: -100, x_max: 200, y_min: -50, y_max: 150 };
        let mut w = BitWriter::new();
        rect.write(&mut w);
        let bytes = w.into_vec();
        let mut r = BitReader::new(&bytes);
        let back = Rect::read(&mut r).unwrap();
        assert_eq!(back, rect);
    }
}
