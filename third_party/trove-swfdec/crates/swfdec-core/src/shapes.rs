//! On-demand decoders for shape tags: `DefineShape1–4` and
//! `DefineMorphShape1/2`, plus SVG export of the parsed geometry.
//!
//! All parsing follows FFDec's `SWFInputStream` field order exactly
//! (`readSHAPEWITHSTYLE` / `readSHAPERECORD` / `readFILLSTYLE` …).

use crate::bitio::BitReader;
use crate::error::{Error, Result};
use crate::types::{Matrix, Rgba};

// ---------------------------------------------------------------------------
// Shape records
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum ShapeRecord {
    End,
    StyleChange(StyleChangeRecord),
    StraightEdge {
        delta_x: i32,
        delta_y: i32,
    },
    CurvedEdge {
        control_delta_x: i32,
        control_delta_y: i32,
        anchor_delta_x: i32,
        anchor_delta_y: i32,
    },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct StyleChangeRecord {
    pub move_to: Option<(i32, i32)>,
    /// fill style *index* (1-based as stored; 0 = none)
    pub fill_style0: Option<u32>,
    pub fill_style1: Option<u32>,
    pub line_style: Option<u32>,
    pub new_styles: Option<Box<StyleArrays>>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct StyleArrays {
    pub fill_styles: Vec<FillStyle>,
    pub line_styles: Vec<LineStyle>,
    pub num_fill_bits: u32,
    pub num_line_bits: u32,
}

// ---------------------------------------------------------------------------
// Styles
// ---------------------------------------------------------------------------

pub const FILL_SOLID: u8 = 0x00;
pub const FILL_LINEAR_GRADIENT: u8 = 0x10;
pub const FILL_RADIAL_GRADIENT: u8 = 0x12;
pub const FILL_FOCAL_RADIAL_GRADIENT: u8 = 0x13;
pub const FILL_REPEATING_BITMAP: u8 = 0x40;
pub const FILL_CLIPPED_BITMAP: u8 = 0x41;
pub const FILL_NON_SMOOTHED_REPEATING: u8 = 0x42;
pub const FILL_NON_SMOOTHED_CLIPPED: u8 = 0x43;

#[derive(Debug, Clone, PartialEq)]
pub struct FillStyle {
    pub fill_style_type: u8,
    /// Solid color; alpha meaningful for shapeNum >= 3 / morph.
    pub color: Rgba,
    pub gradient_matrix: Option<Matrix>,
    pub gradient: Option<Gradient>,
    pub bitmap_id: u16,
    pub bitmap_matrix: Option<Matrix>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    pub spread_mode: u8,
    pub interpolation_mode: u8,
    pub records: Vec<GradRecord>,
    /// Focal radial only (shape 4).
    pub focal_point: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GradRecord {
    pub ratio: u8,
    pub color: Rgba,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LineStyle {
    pub width: u16,
    pub color: Rgba,
    /// LINESTYLE2 extras (shape 4).
    pub line_style2: Option<LineStyle2Extras>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LineStyle2Extras {
    pub start_cap: u8,
    pub end_cap: u8,
    pub join: u8,
    pub has_fill: bool,
    pub no_h_scale: bool,
    pub no_v_scale: bool,
    pub pixel_hinting: bool,
    pub no_close: bool,
    pub miter_limit: f64,
    /// Stroke fill style when `has_fill` (kept for XFL export; SVG drops it).
    pub fill: Option<FillStyle>,
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

fn read_fill_style(r: &mut BitReader, shape_num: u32) -> Result<FillStyle> {
    let t = r.u8()?;
    let mut fs = FillStyle {
        fill_style_type: t,
        color: Rgba { r: 0, g: 0, b: 0, a: 255 },
        gradient_matrix: None,
        gradient: None,
        bitmap_id: 0,
        bitmap_matrix: None,
    };
    if t == FILL_SOLID {
        fs.color = if shape_num >= 3 {
            Rgba::read(r)?
        } else {
            let rgb = crate::types::Rgb::read(r)?;
            Rgba { r: rgb.r, g: rgb.g, b: rgb.b, a: 255 }
        };
    }
    if t == FILL_LINEAR_GRADIENT || t == FILL_RADIAL_GRADIENT || t == FILL_FOCAL_RADIAL_GRADIENT {
        fs.gradient_matrix = Some(Matrix::read(r)?);
    }
    if t == FILL_LINEAR_GRADIENT || t == FILL_RADIAL_GRADIENT {
        fs.gradient = Some(read_gradient(r, shape_num, None)?);
    }
    if t == FILL_FOCAL_RADIAL_GRADIENT {
        fs.gradient = Some(read_gradient(r, shape_num, Some(()))?);
    }
    if (0x40..=0x43).contains(&t) {
        fs.bitmap_id = r.u16()?;
        fs.bitmap_matrix = Some(Matrix::read(r)?);
    }
    Ok(fs)
}

fn read_gradient(r: &mut BitReader, shape_num: u32, focal: Option<()>) -> Result<Gradient> {
    let spread = r.ub(2)?;
    let interp = r.ub(2)?;
    let n = r.ub(4)?;
    let mut records = Vec::with_capacity(n as usize);
    for _ in 0..n {
        let ratio = r.u8()?;
        let color = if shape_num >= 3 {
            Rgba::read(r)?
        } else {
            let rgb = crate::types::Rgb::read(r)?;
            Rgba { r: rgb.r, g: rgb.g, b: rgb.b, a: 255 }
        };
        records.push(GradRecord { ratio, color });
    }
    let focal_point = if focal.is_some() {
        Some(r.i16()? as f64 / 256.0)
    } else {
        None
    };
    Ok(Gradient {
        spread_mode: spread as u8,
        interpolation_mode: interp as u8,
        records,
        focal_point,
    })
}

fn read_line_style(r: &mut BitReader, shape_num: u32) -> Result<LineStyle> {
    let width = r.u16()?;
    let color = if shape_num <= 2 {
        let rgb = crate::types::Rgb::read(r)?;
        Rgba { r: rgb.r, g: rgb.g, b: rgb.b, a: 255 }
    } else {
        Rgba::read(r)?
    };
    Ok(LineStyle { width, color, line_style2: None })
}

fn read_line_style2(r: &mut BitReader, shape_num: u32) -> Result<LineStyle> {
    let width = r.u16()?;
    let start_cap = r.ub(2)?;
    let join = r.ub(2)?;
    let has_fill = r.ub(1)? == 1;
    let no_h = r.ub(1)? == 1;
    let no_v = r.ub(1)? == 1;
    let hinting = r.ub(1)? == 1;
    let _reserved = r.ub(5)?;
    let no_close = r.ub(1)? == 1;
    let end_cap = r.ub(2)?;
    let mut miter = 0.0f64;
    if join == 2 {
        miter = r.ufixed8()?;
    }
    // LINESTYLE2 carries either a fill or an RGBA, never both.
    let (color, fill) = if has_fill {
        let fill = read_fill_style(r, shape_num)?;
        (fill.color, Some(fill))
    } else {
        (Rgba::read(r)?, None)
    };
    Ok(LineStyle {
        width,
        color,
        line_style2: Some(LineStyle2Extras {
            start_cap: start_cap as u8,
            end_cap: end_cap as u8,
            join: join as u8,
            has_fill,
            no_h_scale: no_h,
            no_v_scale: no_v,
            pixel_hinting: hinting,
            no_close,
            miter_limit: miter,
            fill,
        }),
    })
}

fn read_fill_style_array(r: &mut BitReader, shape_num: u32) -> Result<Vec<FillStyle>> {
    let mut count = r.u8()? as usize;
    if shape_num > 1 && count == 0xff {
        count = r.u16()? as usize;
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(read_fill_style(r, shape_num)?);
    }
    Ok(out)
}

fn read_line_style_array(r: &mut BitReader, shape_num: u32) -> Result<Vec<LineStyle>> {
    let mut count = r.u8()? as usize;
    if shape_num > 1 && count == 0xff {
        count = r.u16()? as usize;
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(if shape_num == 4 {
            read_line_style2(r, shape_num)?
        } else {
            read_line_style(r, shape_num)?
        });
    }
    Ok(out)
}

fn read_shape_records(
    r: &mut BitReader,
    mut fill_bits: u32,
    mut line_bits: u32,
    shape_num: u32,
    morph: bool,
) -> Result<Vec<ShapeRecord>> {
    let mut out = Vec::new();
    loop {
        if r.ub(1)? == 0 {
            let state_new_styles = r.ub(1)? == 1;
            let state_line = r.ub(1)? == 1;
            let state_fill1 = r.ub(1)? == 1;
            let state_fill0 = r.ub(1)? == 1;
            let state_move = r.ub(1)? == 1;
            if !state_new_styles && !state_line && !state_fill1 && !state_fill0 && !state_move {
                out.push(ShapeRecord::End);
                return Ok(out);
            }
            let mut rec = StyleChangeRecord::default();
            if state_move {
                let n = r.ub(5)?;
                let dx = r.sb(n)?;
                let dy = r.sb(n)?;
                rec.move_to = Some((dx, dy));
            }
            if state_fill0 {
                rec.fill_style0 = Some(r.ub(fill_bits)?);
            }
            if state_fill1 {
                rec.fill_style1 = Some(r.ub(fill_bits)?);
            }
            if state_line {
                rec.line_style = Some(r.ub(line_bits)?);
            }
            if state_new_styles {
                if morph {
                    return Err(Error::BadData("morph shape must not have new styles".into()));
                }
                rec.new_styles = Some(Box::new(StyleArrays {
                    fill_styles: read_fill_style_array(r, shape_num)?,
                    line_styles: read_line_style_array(r, shape_num)?,
                    num_fill_bits: 0,
                    num_line_bits: 0,
                }));
                let nf = r.ub(4)?;
                let nl = r.ub(4)?;
                rec.new_styles.as_mut().unwrap().num_fill_bits = nf;
                rec.new_styles.as_mut().unwrap().num_line_bits = nl;
                fill_bits = nf;
                line_bits = nl;
            }
            out.push(ShapeRecord::StyleChange(rec));
        } else {
            let straight = r.ub(1)? == 1;
            if straight {
                let n = r.ub(4)? + 2;
                let general = r.ub(1)? == 1;
                let mut delta_x = 0;
                let mut delta_y = 0;
                let mut vert = false;
                if !general {
                    vert = r.ub(1)? == 1;
                }
                if general || !vert {
                    delta_x = r.sb(n)?;
                }
                if general || vert {
                    delta_y = r.sb(n)?;
                }
                out.push(ShapeRecord::StraightEdge { delta_x, delta_y });
            } else {
                let n = r.ub(4)? + 2;
                let cx = r.sb(n)?;
                let cy = r.sb(n)?;
                let ax = r.sb(n)?;
                let ay = r.sb(n)?;
                out.push(ShapeRecord::CurvedEdge {
                    control_delta_x: cx,
                    control_delta_y: cy,
                    anchor_delta_x: ax,
                    anchor_delta_y: ay,
                });
            }
        }
    }
}

/// A parsed `SHAPEWITHSTYLE` (DefineShape) or the edges portion of a morph.
#[derive(Debug, Clone, Default)]
pub struct Shape {
    pub fill_styles: Vec<FillStyle>,
    pub line_styles: Vec<LineStyle>,
    pub records: Vec<ShapeRecord>,
}

pub fn read_shape_with_style(r: &mut BitReader, shape_num: u32) -> Result<Shape> {
    let fill_styles = read_fill_style_array(r, shape_num)?;
    let line_styles = read_line_style_array(r, shape_num)?;
    let nf = r.ub(4)?;
    let nl = r.ub(4)?;
    let records = read_shape_records(r, nf, nl, shape_num, false)?;
    // FFDec's readSHAPEWITHSTYLE ends with alignByte().
    r.align();
    Ok(Shape { fill_styles, line_styles, records })
}

pub fn read_shape(r: &mut BitReader, shape_num: u32) -> Result<Shape> {
    let nf = r.ub(4)?;
    let nl = r.ub(4)?;
    let records = read_shape_records(r, nf, nl, shape_num, false)?;
    Ok(Shape { fill_styles: Vec::new(), line_styles: Vec::new(), records })
}

// ---------------------------------------------------------------------------
// Tag decoding: DefineShape1–4
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct DecodedShape {
    pub char_id: u16,
    /// DefineShape4 stroke flags (false for shapes 1–3).
    pub uses_non_scaling_strokes: bool,
    pub uses_scaling_strokes: bool,
    pub shape: Shape,
}

pub const SHAPE_TAG_CODES: &[u16] = &[
    crate::tags::code::DEFINE_SHAPE,
    crate::tags::code::DEFINE_SHAPE2,
    crate::tags::code::DEFINE_SHAPE3,
    crate::tags::code::DEFINE_SHAPE4,
];

pub fn decode_shape_tag(code: u16, body: &[u8]) -> Result<DecodedShape> {
    let shape_num = match code {
        crate::tags::code::DEFINE_SHAPE => 1u32,
        crate::tags::code::DEFINE_SHAPE2 => 2,
        crate::tags::code::DEFINE_SHAPE3 => 3,
        crate::tags::code::DEFINE_SHAPE4 => 4,
        _ => return Err(Error::BadData(format!("not a shape tag code: {code}"))),
    };
    if body.len() < 2 {
        return Err(Error::BadData("shape body too short".into()));
    }
    let char_id = u16::from_le_bytes([body[0], body[1]]);
    let mut r = BitReader::new(&body[2..]);
    if shape_num == 4 {
        // Rect::read pads each RECT to a byte boundary (FFDec readRECT
        // alignByte), so the edge-bounds RECT starts byte-aligned.
        let _bounds = crate::types::Rect::read(&mut r)?;
        let _edge_bounds = crate::types::Rect::read(&mut r)?;
        let _reserved = r.ub(6)?;
        let non_v = r.ub(1)? == 1;
        let scaling = r.ub(1)? == 1;
        let shape = read_shape_with_style(&mut r, shape_num)?;
        return Ok(DecodedShape {
            char_id,
            uses_non_scaling_strokes: non_v,
            uses_scaling_strokes: scaling,
            shape,
        });
    }
    // Shapes 1–3 carry one ShapeBounds RECT before the style arrays.
    let _bounds = crate::types::Rect::read(&mut r)?;
    let shape = read_shape_with_style(&mut r, shape_num)?;
    Ok(DecodedShape {
        char_id,
        uses_non_scaling_strokes: false,
        uses_scaling_strokes: false,
        shape,
    })
}

// ---------------------------------------------------------------------------
// SVG export
// ---------------------------------------------------------------------------

const TWIP: f64 = 20.0;
/// Radius of the gradient "circle" in gradient space (16384 twips).
const GRADIENT_R: f64 = 16384.0 / TWIP;

fn spread_css(mode: u8) -> &'static str {
    match mode {
        1 => "reflect",
        2 => "repeat",
        _ => "pad",
    }
}

fn css_interpolation(mode: u8) -> &'static str {
    // SVG only supports sRGB linearly; linearRGB approximates FFDec's
    // "linear RGB" interpolation mode.
    match mode {
        1 => "linearRGB",
        _ => "sRGB",
    }
}

/// Builds the SVG for a single shape. Bitmap fills reference
/// `img/<bitmapId>_<slot>.png` files that the export command writes next to it.
pub fn shape_to_svg(shape: &DecodedShape) -> String {
    let (min_x, min_y, max_x, max_y) = shape_bounds(shape);
    let w = ((max_x - min_x) / TWIP).max(1.0);
    let h = ((max_y - min_y) / TWIP).max(1.0);

    let mut svg = String::new();
    svg.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"{w:.2}\" height=\"{h:.2}\" viewBox=\"{:.3} {:.3} {w:.3} {h:.3}\">\n",
        min_x / TWIP,
        min_y / TWIP
    ));

    // gradients + bitmap fills
    let mut defs = String::new();
    let mut grad_index: usize = 0;
    let mut bitmap_index: usize = 0;
    let mut fill_ids: Vec<String> = Vec::new();
    let mut line_ids: Vec<String> = Vec::new();

    for fs in shape.shape.fill_styles.iter() {
        let id = match fs.fill_style_type {
            FILL_LINEAR_GRADIENT => {
                grad_index += 1;
                defs.push_str(&linear_gradient_svg(fs, grad_index));
                format!("url(#grad{grad_index})")
            }
            FILL_RADIAL_GRADIENT | FILL_FOCAL_RADIAL_GRADIENT => {
                grad_index += 1;
                defs.push_str(&radial_gradient_svg(fs, grad_index));
                format!("url(#grad{grad_index})")
            }
            0x40..=0x43 => {
                bitmap_index += 1;
                defs.push_str(&bitmap_pattern_svg(fs, bitmap_index));
                format!("url(#bmp{bitmap_index})")
            }
            _ => fs.color.css(),
        };
        fill_ids.push(id);
    }
    for ls in shape.shape.line_styles.iter() {
        let id = match &ls.line_style2 {
            Some(e) if e.has_fill => "none".to_string(), // stroke fill styles unsupported
            _ => ls.color.css(),
        };
        line_ids.push(id);
    }
    if !defs.is_empty() {
        svg.push_str("<defs>\n");
        svg.push_str(&defs);
        svg.push_str("</defs>\n");
    }

    // paths: segment on style changes
    let mut cur_x: f64 = 0.0;
    let mut cur_y: f64 = 0.0;
    let mut fill0: Option<usize> = None;
    let mut fill1: Option<usize> = None;
    let mut line: Option<usize> = None;
    let mut d = String::new();

    for rec in &shape.shape.records {
        match rec {
            ShapeRecord::End => break,
            ShapeRecord::StyleChange(s) => {
                if !d.is_empty() && s.move_to.is_some() {
                    // flush accumulated subpath only when styles changed
                }
                if let Some((dx, dy)) = s.move_to {
                    cur_x = dx as f64 / TWIP;
                    cur_y = dy as f64 / TWIP;
                    d.push_str(&format!("M {cur_x:.3} {cur_y:.3} "));
                }
                let changed = s.fill_style0.is_some()
                    || s.fill_style1.is_some()
                    || s.line_style.is_some();
                if changed {
                    flush_segment(&mut svg, &d, fill0, fill1, line, &fill_ids, &line_ids, &shape.shape.line_styles);
                    d.clear();
                }
                if let Some(v) = s.fill_style0 {
                    fill0 = if v == 0 { None } else { Some(v as usize - 1) };
                }
                if let Some(v) = s.fill_style1 {
                    fill1 = if v == 0 { None } else { Some(v as usize - 1) };
                }
                if let Some(v) = s.line_style {
                    line = if v == 0 { None } else { Some(v as usize - 1) };
                }
                if let Some(ns) = &s.new_styles {
                    // mid-shape style arrays: append (fills referenced by index continue)
                    let _ = (ns, &mut fill_ids, &mut line_ids);
                }
            }
            ShapeRecord::StraightEdge { delta_x, delta_y } => {
                cur_x += *delta_x as f64 / TWIP;
                cur_y += *delta_y as f64 / TWIP;
                d.push_str(&format!("L {cur_x:.3} {cur_y:.3} "));
            }
            ShapeRecord::CurvedEdge { control_delta_x, control_delta_y, anchor_delta_x, anchor_delta_y } => {
                let cx = cur_x + *control_delta_x as f64 / TWIP;
                let cy = cur_y + *control_delta_y as f64 / TWIP;
                cur_x += *anchor_delta_x as f64 / TWIP;
                cur_y += *anchor_delta_y as f64 / TWIP;
                d.push_str(&format!("Q {cx:.3} {cy:.3} {cur_x:.3} {cur_y:.3} "));
            }
        }
    }
    flush_segment(&mut svg, &d, fill0, fill1, line, &fill_ids, &line_ids, &shape.shape.line_styles);

    svg.push_str("</svg>\n");
    svg
}

#[allow(clippy::too_many_arguments)]
fn flush_segment(
    svg: &mut String,
    d: &str,
    fill0: Option<usize>,
    fill1: Option<usize>,
    line: Option<usize>,
    fill_ids: &[String],
    line_ids: &[String],
    line_styles: &[LineStyle],
) {
    if d.is_empty() {
        return;
    }
    if let Some(f0) = fill0 {
        // FFDec-style: draw the fill-0 path with even-odd fill, offset by 2px
        let id = fill_ids.get(f0).map(String::as_str).unwrap_or("none");
        svg.push_str(&format!(
            "<path d=\"{d}\" fill=\"{id}\" fill-rule=\"evenodd\" transform=\"translate(2 2)\"/>\n"
        ));
    }
    if let Some(f1) = fill1 {
        let id = fill_ids.get(f1).map(String::as_str).unwrap_or("none");
        svg.push_str(&format!("<path d=\"{d}\" fill=\"{id}\"/>\n"));
    } else if fill1.is_none() && fill0.is_none() {
        // stroke-only segment
    }
    if let Some(l) = line {
        let id = line_ids.get(l).map(String::as_str).unwrap_or("none");
        let width = line_styles
            .get(l)
            .map(|ls| ls.width as f64 / TWIP)
            .unwrap_or(1.0);
        svg.push_str(&format!(
            "<path d=\"{d}\" fill=\"none\" stroke=\"{id}\" stroke-width=\"{width:.3}\"/>\n"
        ));
    }
}

fn linear_gradient_svg(fs: &FillStyle, idx: usize) -> String {
    let m = fs.gradient_matrix.unwrap_or(Matrix::IDENTITY);
    let (x1, y1) = m.apply(-GRADIENT_R, 0.0);
    let (x2, y2) = m.apply(GRADIENT_R, 0.0);
    let g = fs.gradient.as_ref().unwrap();
    let mut s = format!(
        "<linearGradient id=\"grad{idx}\" gradientUnits=\"userSpaceOnUse\" x1=\"{:.3}\" y1=\"{:.3}\" x2=\"{:.3}\" y2=\"{:.3}\" spreadMethod=\"{}\" color-interpolation=\"{}\">\n",
        x1 / TWIP, y1 / TWIP, x2 / TWIP, y2 / TWIP,
        spread_css(g.spread_mode),
        css_interpolation(g.interpolation_mode)
    );
    for rec in &g.records {
        s.push_str(&format!(
            "<stop offset=\"{:.4}\" stop-color=\"{}\"/>\n",
            rec.ratio as f64 / 255.0,
            rec.color.css()
        ));
    }
    s.push_str("</linearGradient>\n");
    s
}

fn radial_gradient_svg(fs: &FillStyle, idx: usize) -> String {
    let m = fs.gradient_matrix.unwrap_or(Matrix::IDENTITY);
    let g = fs.gradient.as_ref().unwrap();
    let mut s = format!(
        "<radialGradient id=\"grad{idx}\" gradientUnits=\"userSpaceOnUse\" cx=\"0\" cy=\"0\" r=\"{:.3}\" gradientTransform=\"{}\" spreadMethod=\"{}\" color-interpolation=\"{}\"",
        GRADIENT_R,
        m.svg(),
        spread_css(g.spread_mode),
        css_interpolation(g.interpolation_mode)
    );
    if let Some(focal) = g.focal_point {
        // FX coords are in gradient space, scaled by r
        s.push_str(&format!(" fx=\"{:.3}\" fy=\"0\"", focal * GRADIENT_R));
    }
    s.push_str(">\n");
    for rec in &g.records {
        s.push_str(&format!(
            "<stop offset=\"{:.4}\" stop-color=\"{}\"/>\n",
            rec.ratio as f64 / 255.0,
            rec.color.css()
        ));
    }
    s.push_str("</radialGradient>\n");
    s
}

fn bitmap_pattern_svg(fs: &FillStyle, idx: usize) -> String {
    let m = fs.bitmap_matrix.unwrap_or(Matrix::IDENTITY);
    format!(
        "<pattern id=\"bmp{idx}\" patternUnits=\"userSpaceOnUse\" patternTransform=\"{}\" width=\"1\" height=\"1\"><image xlink:href=\"img/{}.png\"/></pattern>\n",
        m.svg(),
        fs.bitmap_id
    )
}

/// Computes the shape's bounding box in twips from its edges.
pub fn shape_bounds(shape: &DecodedShape) -> (f64, f64, f64, f64) {
    let mut min_x = f64::MAX;
    let mut min_y = f64::MAX;
    let mut max_x = f64::MIN;
    let mut max_y = f64::MIN;
    let mut cur_x = 0.0;
    let mut cur_y = 0.0;
    let mut any = false;
    let visit = |x: f64, y: f64, min_x: &mut f64, min_y: &mut f64, max_x: &mut f64, max_y: &mut f64, any: &mut bool| {
        *any = true;
        *min_x = min_x.min(x);
        *min_y = min_y.min(y);
        *max_x = max_x.max(x);
        *max_y = max_y.max(y);
    };
    for rec in &shape.shape.records {
        match rec {
            ShapeRecord::StyleChange(s) => {
                if let Some((dx, dy)) = s.move_to {
                    cur_x = dx as f64;
                    cur_y = dy as f64;
                    visit(cur_x, cur_y, &mut min_x, &mut min_y, &mut max_x, &mut max_y, &mut any);
                }
            }
            ShapeRecord::StraightEdge { delta_x, delta_y } => {
                cur_x += *delta_x as f64;
                cur_y += *delta_y as f64;
                visit(cur_x, cur_y, &mut min_x, &mut min_y, &mut max_x, &mut max_y, &mut any);
            }
            ShapeRecord::CurvedEdge { control_delta_x, control_delta_y, anchor_delta_x, anchor_delta_y } => {
                visit(
                    cur_x + *control_delta_x as f64,
                    cur_y + *control_delta_y as f64,
                    &mut min_x, &mut min_y, &mut max_x, &mut max_y, &mut any,
                );
                cur_x += *anchor_delta_x as f64;
                cur_y += *anchor_delta_y as f64;
                visit(cur_x, cur_y, &mut min_x, &mut min_y, &mut max_x, &mut max_y, &mut any);
            }
            ShapeRecord::End => break,
        }
    }
    if !any {
        (0.0, 0.0, 0.0, 0.0)
    } else {
        (min_x, min_y, max_x, max_y)
    }
}
