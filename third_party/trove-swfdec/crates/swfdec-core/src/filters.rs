//! On-demand decoder for the SWF filter list (`FILTER` / `FILTERLIST`),
//! as attached to `PlaceObject3/4`, `DefineButton2` and shape 4 style
//! changes. Structures are parsed for inspection; SVG filter rendering is
//! out of scope.

use crate::bitio::BitReader;
use crate::error::{Error, Result};
use crate::types::Rgba;

#[derive(Debug, Clone, PartialEq)]
pub enum Filter {
    DropShadow {
        color: Rgba,
        blur_x: f64,
        blur_y: f64,
        angle: f64,
        distance: f64,
        strength: f64,
        inner_shadow: bool,
        knockout: bool,
        composite_source: bool,
        passes: u8,
    },
    Blur {
        blur_x: f64,
        blur_y: f64,
        passes: u8,
    },
    Glow {
        color: Rgba,
        blur_x: f64,
        blur_y: f64,
        strength: f64,
        inner_glow: bool,
        knockout: bool,
        composite_source: bool,
        passes: u8,
    },
    Bevel {
        /// FFDec note: highlight color comes *first* on the wire.
        highlight_color: Rgba,
        shadow_color: Rgba,
        blur_x: f64,
        blur_y: f64,
        angle: f64,
        distance: f64,
        strength: f64,
        inner_shadow: bool,
        knockout: bool,
        composite_source: bool,
        on_top: bool,
        passes: u8,
    },
    GradientGlow {
        colors: Vec<Rgba>,
        ratios: Vec<u8>,
        blur_x: f64,
        blur_y: f64,
        angle: f64,
        distance: f64,
        strength: f64,
        inner_shadow: bool,
        knockout: bool,
        composite_source: bool,
        on_top: bool,
        passes: u8,
    },
    Convolution {
        matrix_x: u8,
        matrix_y: u8,
        divisor: f32,
        bias: f32,
        matrix: Vec<f32>,
        default_color: Rgba,
        clamp: bool,
        preserve_alpha: bool,
    },
    ColorMatrix {
        /// 20 f32 cells, row-major (RGBA multiplier/add rows).
        matrix: [f32; 20],
    },
    GradientBevel {
        colors: Vec<Rgba>,
        ratios: Vec<u8>,
        blur_x: f64,
        blur_y: f64,
        angle: f64,
        distance: f64,
        strength: f64,
        inner_shadow: bool,
        knockout: bool,
        composite_source: bool,
        on_top: bool,
        passes: u8,
    },
}

fn fixed(r: &mut BitReader) -> Result<f64> {
    Ok(r.i32()? as f64 / 65536.0)
}

/// Reads one `FILTER`; `filter_id` is the lead byte (already consumed).
pub fn read_filter(r: &mut BitReader, filter_id: u8) -> Result<Filter> {
    Ok(match filter_id {
        0 => Filter::DropShadow {
            color: Rgba::read(r)?,
            blur_x: fixed(r)?,
            blur_y: fixed(r)?,
            angle: fixed(r)?,
            distance: fixed(r)?,
            strength: r.u16()? as f64 / 256.0,
            inner_shadow: r.ub(1)? == 1,
            knockout: r.ub(1)? == 1,
            composite_source: r.ub(1)? == 1,
            passes: r.ub(5)? as u8,
        },
        1 => Filter::Blur {
            blur_x: fixed(r)?,
            blur_y: fixed(r)?,
            passes: r.ub(5)? as u8,
        },
        2 => Filter::Glow {
            color: Rgba::read(r)?,
            blur_x: fixed(r)?,
            blur_y: fixed(r)?,
            strength: r.u16()? as f64 / 256.0,
            inner_glow: r.ub(1)? == 1,
            knockout: r.ub(1)? == 1,
            composite_source: r.ub(1)? == 1,
            passes: r.ub(5)? as u8,
        },
        3 => Filter::Bevel {
            highlight_color: Rgba::read(r)?,
            shadow_color: Rgba::read(r)?,
            blur_x: fixed(r)?,
            blur_y: fixed(r)?,
            angle: fixed(r)?,
            distance: fixed(r)?,
            strength: r.u16()? as f64 / 256.0,
            inner_shadow: r.ub(1)? == 1,
            knockout: r.ub(1)? == 1,
            composite_source: r.ub(1)? == 1,
            on_top: r.ub(1)? == 1,
            passes: r.ub(4)? as u8,
        },
        4 => {
            let (colors, ratios) = read_gradient_colors(r)?;
            Filter::GradientGlow {
                colors,
                ratios,
                blur_x: fixed(r)?,
                blur_y: fixed(r)?,
                angle: fixed(r)?,
                distance: fixed(r)?,
                strength: r.u16()? as f64 / 256.0,
                inner_shadow: r.ub(1)? == 1,
                knockout: r.ub(1)? == 1,
                composite_source: r.ub(1)? == 1,
                on_top: r.ub(1)? == 1,
                passes: r.ub(4)? as u8,
            }
        }
        5 => {
            let mx = r.u8()?;
            let my = r.u8()?;
            let divisor = r.u32()? as f32;
            let bias = r.u32()? as f32;
            let count = mx as usize * my as usize;
            let mut matrix = Vec::with_capacity(count);
            for _ in 0..count {
                matrix.push(r.u32()? as f32);
            }
            let default_color = Rgba::read(r)?;
            let _reserved = r.ub(6)?;
            let clamp = r.ub(1)? == 1;
            let preserve_alpha = r.ub(1)? == 1;
            Filter::Convolution {
                matrix_x: mx,
                matrix_y: my,
                divisor,
                bias,
                matrix,
                default_color,
                clamp,
                preserve_alpha,
            }
        }
        6 => {
            let mut matrix = [0f32; 20];
            for cell in matrix.iter_mut() {
                *cell = f32::from_bits(r.u32()?);
            }
            Filter::ColorMatrix { matrix }
        }
        7 => {
            let (colors, ratios) = read_gradient_colors(r)?;
            Filter::GradientBevel {
                colors,
                ratios,
                blur_x: fixed(r)?,
                blur_y: fixed(r)?,
                angle: fixed(r)?,
                distance: fixed(r)?,
                strength: r.u16()? as f64 / 256.0,
                inner_shadow: r.ub(1)? == 1,
                knockout: r.ub(1)? == 1,
                composite_source: r.ub(1)? == 1,
                on_top: r.ub(1)? == 1,
                passes: r.ub(4)? as u8,
            }
        }
        other => return Err(Error::BadData(format!("unknown filter id {other}"))),
    })
}

fn read_gradient_colors(r: &mut BitReader) -> Result<(Vec<Rgba>, Vec<u8>)> {
    let n = r.u8()? as usize;
    let mut colors = Vec::with_capacity(n);
    for _ in 0..n {
        colors.push(Rgba::read(r)?);
    }
    let mut ratios = Vec::with_capacity(n);
    for _ in 0..n {
        ratios.push(r.u8()?);
    }
    Ok((colors, ratios))
}

/// Reads a full `FILTERLIST` (u8 count then filters).
pub fn read_filter_list(r: &mut BitReader) -> Result<Vec<Filter>> {
    let count = r.u8()? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let id = r.u8()?;
        out.push(read_filter(r, id)?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitio::BitWriter;

    #[test]
    fn color_matrix_roundtrip() {
        let mut w = BitWriter::new();
        w.u8(6);
        for i in 0..20u32 {
            w.u32((i as f32 * 0.5 + 1.0).to_bits());
        }
        let bytes = w.into_vec();
        let mut r = BitReader::new(&bytes);
        let id = r.u8().unwrap();
        match read_filter(&mut r, id).unwrap() {
            Filter::ColorMatrix { matrix } => assert!((matrix[5] - 3.5).abs() < 1e-5),
            _ => panic!("wrong filter"),
        }
    }

    #[test]
    fn drop_shadow_fields() {
        let mut w = BitWriter::new();
        w.u8(0);
        w.u8(255);
        w.u8(0);
        w.u8(0);
        w.u8(128); // color
        w.u32((2.5f64 * 65536.0) as u32); // blurX
        w.u32(0); // blurY
        w.u32(0); // angle
        w.u32((10f64 * 65536.0) as u32); // distance
        w.u16((1.0f64 * 256.0) as u16); // strength
        w.ub(1, 1); // innerShadow
        w.ub(1, 0);
        w.ub(1, 1);
        w.ub(5, 3); // passes
        let bytes = w.into_vec();
        let mut r = BitReader::new(&bytes);
        let id = r.u8().unwrap();
        match read_filter(&mut r, id).unwrap() {
            Filter::DropShadow { blur_x, distance, inner_shadow, passes, .. } => {
                assert!((blur_x - 2.5).abs() < 1e-4);
                assert!((distance - 10.0).abs() < 1e-4);
                assert!(inner_shadow);
                assert_eq!(passes, 3);
            }
            _ => panic!("wrong filter"),
        }
    }
}
