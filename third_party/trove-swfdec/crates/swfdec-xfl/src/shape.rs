//! Shapes → `DOMShape` XML with FLA edge strings.
//!
//! Follows FFDec's `convertShapeLayer`/`convertShapeEdges` semantics:
//! edge coordinates stay in raw SWF twips, edge runs are split at style
//! changes into `Edge` elements, and `stateNewStyles` starts a new
//! `DOMShape` block. Small shapes (both bounds < 1000 twips) are
//! pre-scaled ×20 because Flash loses sub-twip detail otherwise.

use std::collections::HashMap;

use swfdec_core::shapes::{
    FillStyle, LineStyle, Shape, ShapeRecord, StyleArrays, FILL_CLIPPED_BITMAP,
    FILL_FOCAL_RADIAL_GRADIENT, FILL_LINEAR_GRADIENT, FILL_NON_SMOOTHED_CLIPPED,
    FILL_NON_SMOOTHED_REPEATING, FILL_RADIAL_GRADIENT, FILL_REPEATING_BITMAP, FILL_SOLID,
};
use swfdec_core::types::{Matrix, Rgba};

use crate::xml::{self, Xml};

/// Small-shape threshold in twips (FFDec `isShapeSmall` LIMIT).
const SMALL_LIMIT: i64 = 1000;
/// Small shapes are blown up by this factor; instance matrices compensate.
const SMALL_DIVISOR: f64 = 20.0;

/// `keyMode` for shape-tween layers (FFDec KEY_MODE_SHAPE_LAYERS).
pub const KEY_MODE_SHAPE_LAYERS: i64 = 8192;

pub fn hex_rgb(c: &Rgba) -> String {
    // FFDec writes hex colors lowercase (#0b1e2c).
    format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
}

/// FFDec `numEdgeToString`: integers as decimal, fractional values as
/// `#<last 6 hex digits of int part>.<2 hex digits of frac*256>`.
pub fn num_edge(v: f64) -> String {
    if v == v.floor() {
        return format!("{}", v as i64);
    }
    let int_part = v.floor() as i64;
    let frac = v - int_part as f64;
    let frac256 = (frac * 256.0).floor() as u32;
    let mut h = format!("{:X}", int_part as u64);
    if h.len() > 6 {
        h = h[h.len() - 6..].to_string();
    }
    format!("#{h}.{frac256:02X}")
}

pub fn is_small_shape(bounds: (f64, f64, f64, f64)) -> bool {
    let (min_x, min_y, max_x, max_y) = bounds;
    ((max_x - min_x) as i64) < SMALL_LIMIT && ((max_y - min_y) as i64) < SMALL_LIMIT
}

/// All-components scale used for style matrices of small shapes
/// (FFDec `ShapeTransformer.transformStyles` = `preConcatenate(scale)`).
fn scale_matrix(m: &Matrix, k: f64) -> Matrix {
    Matrix {
        scale_x: m.scale_x * k,
        scale_y: m.scale_y * k,
        rotate_skew0: m.rotate_skew0 * k,
        rotate_skew1: m.rotate_skew1 * k,
        translate_x: (m.translate_x as f64 * k).round() as i32,
        translate_y: (m.translate_y as f64 * k).round() as i32,
    }
}

/// Instance-matrix compensation for small shapes: divide the linear part
/// by 20 and keep the translation (records were scaled ×20, so the
/// placement maps the same registration point).
pub fn shrink_instance_matrix(m: &Matrix) -> Matrix {
    Matrix {
        scale_x: m.scale_x / SMALL_DIVISOR,
        scale_y: m.scale_y / SMALL_DIVISOR,
        rotate_skew0: m.rotate_skew0 / SMALL_DIVISOR,
        rotate_skew1: m.rotate_skew1 / SMALL_DIVISOR,
        translate_x: m.translate_x,
        translate_y: m.translate_y,
    }
}

/// Composes `outer ∘ inner` (apply `inner` first). Field naming follows the
/// SWF/XFL convention: x' = a·x + c·y + tx, y' = b·x + d·y + ty, i.e.
/// `rotate_skew0` = b, `rotate_skew1` = c.
pub fn concat(outer: &Matrix, inner: &Matrix) -> Matrix {
    let (a1, b1, c1, d1) = (
        outer.scale_x,
        outer.rotate_skew0,
        outer.rotate_skew1,
        outer.scale_y,
    );
    let (a2, b2, c2, d2) = (
        inner.scale_x,
        inner.rotate_skew0,
        inner.rotate_skew1,
        inner.scale_y,
    );
    Matrix {
        scale_x: a1 * a2 + c1 * b2,
        rotate_skew0: b1 * a2 + d1 * b2,
        rotate_skew1: a1 * c2 + c1 * d2,
        scale_y: b1 * c2 + d1 * d2,
        translate_x: (a1 * inner.translate_x as f64
            + c1 * inner.translate_y as f64
            + outer.translate_x as f64)
            .round() as i32,
        translate_y: (b1 * inner.translate_x as f64
            + d1 * inner.translate_y as f64
            + outer.translate_y as f64)
            .round() as i32,
    }
}

/// Applies the full matrix (translation included) to a twips point.
fn apply_point(m: &Matrix, x: f64, y: f64) -> (f64, f64) {
    (
        m.scale_x * x + m.rotate_skew1 * y + m.translate_x as f64,
        m.rotate_skew0 * x + m.scale_y * y + m.translate_y as f64,
    )
}

/// Applies only the linear part to a twips delta (edge deltas are relative).
fn apply_delta(m: &Matrix, dx: f64, dy: f64) -> (f64, f64) {
    (
        m.scale_x * dx + m.rotate_skew1 * dy,
        m.rotate_skew0 * dx + m.scale_y * dy,
    )
}

pub fn write_matrix(x: &mut Xml, m: &Matrix) {
    x.start("Matrix");
    x.attr_f64("tx", m.translate_x as f64 / 20.0);
    x.attr_f64("ty", m.translate_y as f64 / 20.0);
    if m.scale_x != 1.0 || m.scale_y != 1.0 {
        // FFDec keeps matrix coefficients in 32-bit floats; the XML shows
        // the float value widened to double (0.05 → 0.05000000074505806).
        x.attr_f64("a", m.scale_x as f32 as f64);
        x.attr_f64("d", m.scale_y as f32 as f64);
    }
    if m.rotate_skew0 != 0.0 || m.rotate_skew1 != 0.0 {
        x.attr_f64("b", m.rotate_skew0 as f32 as f64);
        x.attr_f64("c", m.rotate_skew1 as f32 as f64);
    }
    x.end();
}

fn write_gradient_entry(x: &mut Xml, rec: &swfdec_core::shapes::GradRecord, shape_num: u32) {
    x.start("GradientEntry");
    x.attr_s("color", hex_rgb(&rec.color));
    if shape_num >= 3 {
        x.attr_s("alpha", &xml::fmt_f32(rec.color.a as f64 / 255.0));
    }
    x.attr_s("ratio", &xml::fmt_f32(rec.ratio as f64 / 255.0));
    x.end();
}

pub fn write_fill_style(
    x: &mut Xml,
    fs: &FillStyle,
    shape_num: u32,
    bitmaps: &HashMap<u16, String>,
    mat: &Matrix,
) {
    match fs.fill_style_type {
        FILL_SOLID => write_solid(x, &fs.color, shape_num),
        FILL_REPEATING_BITMAP
        | FILL_CLIPPED_BITMAP
        | FILL_NON_SMOOTHED_REPEATING
        | FILL_NON_SMOOTHED_CLIPPED => {
            match bitmaps.get(&fs.bitmap_id) {
                Some(path) => {
                    x.start("BitmapFill");
                    x.attr_s("bitmapPath", path.clone());
                    if fs.fill_style_type == FILL_CLIPPED_BITMAP
                        || fs.fill_style_type == FILL_NON_SMOOTHED_CLIPPED
                    {
                        x.attr_bool("bitmapIsClipped", true);
                    }
                    x.start("matrix");
                    write_matrix(
                        x,
                        &concat(mat, fs.bitmap_matrix.as_ref().unwrap_or(&Matrix::IDENTITY)),
                    );
                    x.end();
                    x.end();
                }
                None => {
                    // Dangling bitmap reference: FFDec writes a white fill.
                    x.start("SolidColor");
                    x.attr_s("color", "#ffffff");
                    x.end();
                }
            }
        }
        FILL_LINEAR_GRADIENT | FILL_RADIAL_GRADIENT | FILL_FOCAL_RADIAL_GRADIENT => {
            let gradient = match &fs.gradient {
                Some(g) => g,
                None => return,
            };
            if fs.fill_style_type == FILL_LINEAR_GRADIENT {
                x.start("LinearGradient");
            } else {
                x.start("RadialGradient");
                x.attr_s(
                    "focalPointRatio",
                    &xml::fmt_f32(gradient.focal_point.unwrap_or(0.0)),
                );
            }
            // 1 = linear RGB interpolation; 1/2 = reflect/repeat spread.
            if gradient.interpolation_mode == 1 {
                x.attr_s("interpolationMethod", "linearRGB");
            }
            match gradient.spread_mode {
                1 => x.attr_s("spreadMethod", "reflect"),
                2 => x.attr_s("spreadMethod", "repeat"),
                _ => {}
            }
            x.start("matrix");
            write_matrix(
                x,
                &concat(
                    mat,
                    fs.gradient_matrix.as_ref().unwrap_or(&Matrix::IDENTITY),
                ),
            );
            x.end();
            for rec in &gradient.records {
                write_gradient_entry(x, rec, shape_num);
            }
            x.end();
        }
        _ => {
            // Unknown fill type: fall back to the stored color.
            write_solid(x, &fs.color, shape_num);
        }
    }
}

fn write_solid(x: &mut Xml, color: &Rgba, shape_num: u32) {
    x.start("SolidColor");
    x.attr_s("color", hex_rgb(color));
    // FFDec writes alpha for every DefineShape3+ solid (1.0 for opaque).
    if shape_num >= 3 {
        x.attr_s("alpha", &xml::fmt_f32(color.a as f64 / 255.0));
    }
    x.end();
}

fn scale_mode_of(ls2: Option<&swfdec_core::shapes::LineStyle2Extras>) -> &'static str {
    match ls2 {
        Some(e) if e.no_h_scale && e.no_v_scale => "none",
        Some(e) if e.no_h_scale => "vertical",
        Some(e) if e.no_v_scale => "horizontal",
        _ => "normal",
    }
}

pub fn write_line_style(
    x: &mut Xml,
    ls: &LineStyle,
    _shape_num: u32,
    bitmaps: &HashMap<u16, String>,
    mat: &Matrix,
) {
    // Stroke fills never carry the shape3+ unconditional alpha (FFDec
    // convertLineStyle writes SolidColor without alpha, LineStyle2 gradient
    // entries only when < 255).
    let stroke_fill_num = 1u32;
    let e = ls.line_style2.as_ref();
    x.start("SolidStroke");
    if let Some(e) = e {
        if e.pixel_hinting {
            x.attr_bool("pixelHinting", true);
        }
        if ls.width == 1 {
            x.attr_s("solidStyle", "hairline");
        }
        x.attr_s("scaleMode", scale_mode_of(Some(e)));
        match e.start_cap {
            1 => x.attr_s("caps", "none"),
            2 => x.attr_s("caps", "square"),
            _ => {}
        }
        match e.join {
            1 => x.attr_s("joints", "bevel"),
            2 => {
                x.attr_s("joints", "miter");
                if (e.miter_limit - 3.0).abs() > f64::EPSILON {
                    x.attr_f64("miterLimit", e.miter_limit);
                }
            }
            _ => {}
        }
    } else {
        x.attr_s("scaleMode", "normal");
    }
    x.attr_s("weight", &xml::fmt_f32(ls.width as f64 / 20.0));
    x.start("fill");
    if let Some(e) = e {
        if e.has_fill {
            if let Some(fs) = &e.fill {
                write_fill_style(x, fs, stroke_fill_num, bitmaps, mat);
            } else {
                write_solid(x, &ls.color, stroke_fill_num);
            }
        } else {
            write_solid(x, &ls.color, stroke_fill_num);
        }
    } else {
        write_solid(x, &ls.color, stroke_fill_num);
    }
    x.end(); // fill
    x.end(); // SolidStroke
}

/// `<fills>`/`<strokes>` blocks for one style-array set.
pub fn write_style_arrays(
    x: &mut Xml,
    fills: &[FillStyle],
    lines: &[LineStyle],
    shape_num: u32,
    bitmaps: &HashMap<u16, String>,
    mat: &Matrix,
) {
    if !fills.is_empty() {
        x.start("fills");
        for (i, fs) in fills.iter().enumerate() {
            x.start("FillStyle");
            x.attr_int("index", (i + 1) as i64);
            write_fill_style(x, fs, shape_num, bitmaps, mat);
            x.end();
        }
        x.end();
    }
    if !lines.is_empty() {
        x.start("strokes");
        for (i, ls) in lines.iter().enumerate() {
            x.start("StrokeStyle");
            x.attr_int("index", (i + 1) as i64);
            write_line_style(x, ls, shape_num, bitmaps, mat);
            x.end();
        }
        x.end();
    }
}

/// Builds the FLA edge string of one style run.
///
/// Segments are concatenated without separators (FFDec/Flash behaviour);
/// `start` is the position the run began at and is used as the implicit
/// move-to when the first segment has none.
fn edge_string(start: (f64, f64), pending: &[String]) -> String {
    let mut s = String::new();
    let has_move = pending.first().is_some_and(|e| e.starts_with('!'));
    if !has_move {
        s.push_str("! ");
        s.push_str(&num_edge(start.0));
        s.push(' ');
        s.push_str(&num_edge(start.1));
    }
    for e in pending {
        if e.is_empty() {
            continue;
        }
        s.push_str(e);
    }
    s
}

#[derive(Debug, Default)]
struct PendingRun {
    f0: i32,
    f1: i32,
    stroke: i32,
    strings: Vec<String>,
}

/// Emits one `Edge` element for the accumulated run (when it carries any
/// style) and returns the run start to use afterwards (`cur_pos`).
fn flush_run(
    run: &mut PendingRun,
    run_start: (f64, f64),
    x: &mut Xml,
    has_edge: &mut bool,
    cur_pos: (f64, f64),
) -> (f64, f64) {
    if !run.strings.is_empty() && (run.f0 > 0 || run.f1 > 0 || run.stroke > 0) {
        x.start("Edge");
        // FFDec always writes all three style attributes with the run's
        // last-known values (0 = "no style").
        x.attr_int("fillStyle0", run.f0.max(0) as i64);
        x.attr_int("fillStyle1", run.f1.max(0) as i64);
        x.attr_int("strokeStyle", run.stroke.max(0) as i64);
        x.attr_s("edges", edge_string(run_start, &run.strings));
        x.end();
        *has_edge = true;
    }
    run.strings.clear();
    cur_pos
}

/// Renders a `Shape` into one or more `<DOMShape .../>` fragments in the
/// shape's own coordinate space.
///
/// `bitmaps` maps a bitmap character id to its library path
/// (e.g. `"Bitmap 5.png"`). `small` selects the ×20 pre-scaling mode; the
/// caller must pass an already-scaled shape in that case (see
/// [`render_shape_for_symbol`]).
pub fn render_shape(shape: &Shape, shape_num: u32, bitmaps: &HashMap<u16, String>) -> String {
    render_shape_at(shape, shape_num, &Matrix::IDENTITY, bitmaps)
}

/// Like [`render_shape`], but every record point is mapped through `mat`
/// (twips space) before serialization — the inline single-use-shape path
/// (FFDec passes the placement matrix straight into `convertShape`).
pub fn render_shape_at(
    shape: &Shape,
    shape_num: u32,
    mat: &Matrix,
    bitmaps: &HashMap<u16, String>,
) -> String {
    let mut out = String::new();

    // Split records into style-array segments (DefineShape3+ embedded
    // `newStyles` starts a new DOMShape block).
    let mut segments: Vec<(&[FillStyle], &[LineStyle], Vec<&ShapeRecord>)> = Vec::new();
    let mut cur_styles: Option<(&[FillStyle], &[LineStyle])> =
        Some((&shape.fill_styles, &shape.line_styles));
    let mut cur: Vec<&ShapeRecord> = Vec::new();
    for rec in &shape.records {
        if let ShapeRecord::StyleChange(scr) = rec {
            if let Some(new_styles) = &scr.new_styles {
                let StyleArrays {
                    fill_styles,
                    line_styles,
                    ..
                } = new_styles.as_ref();
                if let Some(styles) = cur_styles.take() {
                    segments.push((styles.0, styles.1, std::mem::take(&mut cur)));
                }
                cur_styles = Some((fill_styles, line_styles));
            }
        }
        cur.push(rec);
    }
    if let Some(styles) = cur_styles {
        segments.push((styles.0, styles.1, cur));
    }

    for (fills, lines, records) in segments {
        let mut x = Xml::new();
        x.start("DOMShape");
        x.attr_s("isFloating", "true");
        write_style_arrays(&mut x, fills, lines, shape_num, bitmaps, mat);
        x.start("edges");

        let mut run = PendingRun {
            f0: -1,
            f1: -1,
            stroke: -1,
            strings: Vec::new(),
        };
        let mut pos: (f64, f64) = (0.0, 0.0);
        let mut run_start: (f64, f64) = (0.0, 0.0);
        let mut has_edge = false;

        for rec in records {
            match rec {
                ShapeRecord::StyleChange(scr) => {
                    // Flush the previous run with the OLD style indices
                    // before this record's changes apply (FFDec order).
                    run_start = flush_run(&mut run, run_start, &mut x, &mut has_edge, pos);
                    if let Some(v) = scr.fill_style0 {
                        run.f0 = v as i32;
                    }
                    if let Some(v) = scr.fill_style1 {
                        run.f1 = v as i32;
                    }
                    if let Some(v) = scr.line_style {
                        run.stroke = v as i32;
                    }
                    if let Some((mx, my)) = scr.move_to {
                        let (fx, fy) = apply_point(mat, mx as f64, my as f64);
                        run.strings
                            .push(format!("! {} {}", num_edge(fx), num_edge(fy)));
                        pos = (fx, fy);
                    }
                }
                ShapeRecord::StraightEdge { delta_x, delta_y } => {
                    let (dx, dy) = apply_delta(mat, *delta_x as f64, *delta_y as f64);
                    pos.0 += dx;
                    pos.1 += dy;
                    run.strings
                        .push(format!("| {} {}", num_edge(pos.0), num_edge(pos.1)));
                }
                ShapeRecord::CurvedEdge {
                    control_delta_x,
                    control_delta_y,
                    anchor_delta_x,
                    anchor_delta_y,
                } => {
                    let (cdx, cdy) =
                        apply_delta(mat, *control_delta_x as f64, *control_delta_y as f64);
                    let cx = pos.0 + cdx;
                    let cy = pos.1 + cdy;
                    let (adx, ady) =
                        apply_delta(mat, *anchor_delta_x as f64, *anchor_delta_y as f64);
                    let ax = cx + adx;
                    let ay = cy + ady;
                    run.strings.push(format!(
                        "[ {} {} {} {}",
                        num_edge(cx),
                        num_edge(cy),
                        num_edge(ax),
                        num_edge(ay)
                    ));
                    pos = (ax, ay);
                }
                ShapeRecord::End => break,
            }
        }
        let _ = flush_run(&mut run, run_start, &mut x, &mut has_edge, pos);

        x.end(); // edges
        x.end(); // DOMShape

        if has_edge {
            out.push_str(&x.finish());
        }
    }

    out
}

/// Renders a shape for a library symbol, applying the small-shape ×20
/// pre-scaling when its bounds are below the threshold.
pub fn render_shape_for_symbol(
    shape: &Shape,
    shape_num: u32,
    bounds: (f64, f64, f64, f64),
    bitmaps: &HashMap<u16, String>,
) -> String {
    if is_small_shape(bounds) {
        render_shape(&scale_shape(shape), shape_num, bitmaps)
    } else {
        render_shape(shape, shape_num, bitmaps)
    }
}

/// Bitmap character ids referenced by the shape's fill styles (top-level
/// arrays and embedded style banks alike).
pub fn shape_bitmap_fills(shape: &Shape) -> Vec<u16> {
    let mut out = Vec::new();
    let mut scan = |fills: &[FillStyle]| {
        for fs in fills {
            if matches!(
                fs.fill_style_type,
                FILL_REPEATING_BITMAP
                    | FILL_CLIPPED_BITMAP
                    | FILL_NON_SMOOTHED_REPEATING
                    | FILL_NON_SMOOTHED_CLIPPED
            ) && fs.bitmap_id != 0
            {
                out.push(fs.bitmap_id);
            }
        }
    };
    scan(&shape.fill_styles);
    for rec in &shape.records {
        if let ShapeRecord::StyleChange(sc) = rec {
            if let Some(ns) = &sc.new_styles {
                scan(&ns.fill_styles);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn scale_shape(shape: &Shape) -> Shape {
    let k = SMALL_DIVISOR;
    let mut out = shape.clone();
    out.fill_styles = shape
        .fill_styles
        .iter()
        .map(|fs| scale_fill(fs, k))
        .collect();
    out.line_styles = shape
        .line_styles
        .iter()
        .map(|ls| scale_line(ls, k))
        .collect();
    out.records = shape
        .records
        .iter()
        .map(|rec| match rec {
            ShapeRecord::StyleChange(scr) => {
                let mut s = scr.clone();
                if let Some((mx, my)) = s.move_to {
                    s.move_to = Some((
                        (mx as f64 * k).round() as i32,
                        (my as f64 * k).round() as i32,
                    ));
                }
                ShapeRecord::StyleChange(s)
            }
            ShapeRecord::StraightEdge { delta_x, delta_y } => ShapeRecord::StraightEdge {
                delta_x: (*delta_x as f64 * k).round() as i32,
                delta_y: (*delta_y as f64 * k).round() as i32,
            },
            ShapeRecord::CurvedEdge {
                control_delta_x,
                control_delta_y,
                anchor_delta_x,
                anchor_delta_y,
            } => ShapeRecord::CurvedEdge {
                control_delta_x: (*control_delta_x as f64 * k).round() as i32,
                control_delta_y: (*control_delta_y as f64 * k).round() as i32,
                anchor_delta_x: (*anchor_delta_x as f64 * k).round() as i32,
                anchor_delta_y: (*anchor_delta_y as f64 * k).round() as i32,
            },
            ShapeRecord::End => ShapeRecord::End,
        })
        .collect();
    out
}

fn scale_fill(fs: &FillStyle, k: f64) -> FillStyle {
    let mut out = fs.clone();
    if let Some(m) = &fs.gradient_matrix {
        out.gradient_matrix = Some(scale_matrix(m, k));
    }
    if let Some(m) = &fs.bitmap_matrix {
        out.bitmap_matrix = Some(scale_matrix(m, k));
    }
    out
}

fn scale_line(ls: &LineStyle, k: f64) -> LineStyle {
    let mut out = ls.clone();
    out.width = (ls.width as f64 * k).round() as u16;
    if let Some(e) = &mut out.line_style2 {
        if let Some(fs) = &e.fill {
            e.fill = Some(scale_fill(fs, k));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Style-bank layers (FFDec ShapeLayers / ShapePaints.hasCoincidentFillEdges)
// ---------------------------------------------------------------------------

use swfdec_core::shapes::StyleChangeRecord;

/// FFDec `ShapeLayers.split`: shapes with embedded style banks
/// (DefineShape3+ `stateNewStyles`) become one layer per bank, with
/// style indices re-based and compacted. Layers without edges are dropped.
pub fn split_style_layers(shape: &Shape) -> Vec<Shape> {
    let layered = shape
        .records
        .iter()
        .any(|rec| matches!(rec, ShapeRecord::StyleChange(scr) if scr.new_styles.is_some()));
    if !layered {
        return vec![shape.clone()];
    }

    // Accumulated (global) style arrays across banks.
    let mut fills: Vec<FillStyle> = shape.fill_styles.clone();
    let mut lines: Vec<LineStyle> = shape.line_styles.clone();

    let mut layers: Vec<Shape> = Vec::new();
    let mut fill_offset = 0usize;
    let mut line_offset = 0usize;
    let mut fill0 = 0u32;
    let mut fill1 = 0u32;
    let mut line = 0u32;
    let mut x = 0i32;
    let mut y = 0i32;
    let mut has_edges = false;
    let mut layer = Shape {
        fill_styles: Vec::new(),
        line_styles: Vec::new(),
        records: vec![ShapeRecord::StyleChange(StyleChangeRecord {
            move_to: Some((x, y)),
            fill_style0: None,
            fill_style1: None,
            line_style: None,
            new_styles: None,
        })],
    };

    macro_rules! finish_layer {
        () => {{
            if has_edges {
                let start_empty = match layer.records.first() {
                    Some(ShapeRecord::StyleChange(scr)) => {
                        scr.move_to.is_none()
                            && scr.fill_style0.is_none()
                            && scr.fill_style1.is_none()
                            && scr.line_style.is_none()
                    }
                    _ => false,
                };
                if start_empty {
                    layer.records.remove(0);
                }
                layer.records.push(ShapeRecord::End);
                layers.push(std::mem::replace(
                    &mut layer,
                    Shape {
                        fill_styles: Vec::new(),
                        line_styles: Vec::new(),
                        records: Vec::new(),
                    },
                ));
            } else {
                layer.records = vec![ShapeRecord::End];
            }
            has_edges = false;
        }};
    }

    for rec in &shape.records {
        match rec {
            ShapeRecord::StyleChange(scr) => {
                x += scr.move_to.map(|(mx, _)| mx).unwrap_or(0);
                y += scr.move_to.map(|(_, my)| my).unwrap_or(0);
                if let Some(new_styles) = &scr.new_styles {
                    let StyleArrays {
                        fill_styles,
                        line_styles,
                        ..
                    } = new_styles.as_ref();
                    finish_layer!();
                    fill_offset = fills.len();
                    line_offset = lines.len();
                    fills.extend(fill_styles.iter().cloned());
                    lines.extend(line_styles.iter().cloned());
                }
                let mut change = scr.clone();
                if let Some(v) = change.fill_style0 {
                    change.fill_style0 = Some(if v == 0 { 0 } else { v + fill_offset as u32 });
                    fill0 = change.fill_style0.unwrap();
                }
                if let Some(v) = change.fill_style1 {
                    change.fill_style1 = Some(if v == 0 { 0 } else { v + fill_offset as u32 });
                    fill1 = change.fill_style1.unwrap();
                }
                if let Some(v) = change.line_style {
                    change.line_style = Some(if v == 0 { 0 } else { v + line_offset as u32 });
                    line = change.line_style.unwrap();
                }
                if scr.new_styles.is_some() {
                    layer.records = vec![ShapeRecord::StyleChange(StyleChangeRecord {
                        move_to: Some((x, y)),
                        fill_style0: if fill0 != 0 { Some(fill0) } else { None },
                        fill_style1: if fill1 != 0 { Some(fill1) } else { None },
                        line_style: if line != 0 { Some(line) } else { None },
                        new_styles: None,
                    })];
                } else {
                    if scr.move_to.is_some() && !has_edges {
                        // An explicit move supersedes the inherited pen.
                        if let Some(ShapeRecord::StyleChange(first)) = layer.records.first_mut() {
                            first.move_to = None;
                        }
                    }
                    layer.records.push(ShapeRecord::StyleChange(change));
                }
            }
            ShapeRecord::StraightEdge { .. } | ShapeRecord::CurvedEdge { .. } => {
                layer.records.push(rec.clone());
                has_edges = true;
            }
            ShapeRecord::End => {}
        }
    }
    finish_layer!();

    // Compact each layer's styles to the subset its edges reference.
    for part in layers.iter_mut() {
        compact_styles(part, &fills, &lines);
    }
    layers.retain(|l| !l.records.is_empty() && has_edge_records(l));
    layers
}

fn has_edge_records(shape: &Shape) -> bool {
    shape.records.iter().any(|r| {
        matches!(
            r,
            ShapeRecord::StraightEdge { .. } | ShapeRecord::CurvedEdge { .. }
        )
    })
}

/// FFDec `compactStyles`: renumber style indices to a layer-local array.
fn compact_styles(layer: &mut Shape, fills: &[FillStyle], lines: &[LineStyle]) {
    let mut used_fills: Vec<bool> = vec![false];
    let mut used_lines: Vec<bool> = vec![false];
    for rec in &layer.records {
        if let ShapeRecord::StyleChange(scr) = rec {
            if let Some(v) = scr.fill_style0 {
                mark_used(&mut used_fills, v);
            }
            if let Some(v) = scr.fill_style1 {
                mark_used(&mut used_fills, v);
            }
            if let Some(v) = scr.line_style {
                mark_used(&mut used_lines, v);
            }
        } else if matches!(
            rec,
            ShapeRecord::StraightEdge { .. } | ShapeRecord::CurvedEdge { .. }
        ) {
            // Uses whatever styles are currently active; captured above.
        }
    }
    // Active-style tracking: walk again recording styles used at edges.
    let mut fill0 = 0u32;
    let mut fill1 = 0u32;
    let mut line = 0u32;
    for rec in &layer.records {
        match rec {
            ShapeRecord::StyleChange(scr) => {
                if let Some(v) = scr.fill_style0 {
                    fill0 = v;
                }
                if let Some(v) = scr.fill_style1 {
                    fill1 = v;
                }
                if let Some(v) = scr.line_style {
                    line = v;
                }
            }
            ShapeRecord::StraightEdge { .. } | ShapeRecord::CurvedEdge { .. } => {
                mark_used(&mut used_fills, fill0);
                mark_used(&mut used_fills, fill1);
                mark_used(&mut used_lines, line);
            }
            ShapeRecord::End => {}
        }
    }

    let mut fill_map: Vec<u32> = vec![0; fills.len() + 1];
    let mut local_fills: Vec<FillStyle> = Vec::new();
    for (i, used) in used_fills.iter().enumerate().skip(1) {
        if *used && i < fill_map.len() {
            if let Some(fs) = fills.get(i - 1) {
                local_fills.push(fs.clone());
            }
            fill_map[i] = local_fills.len() as u32;
        }
    }
    let mut line_map: Vec<u32> = vec![0; lines.len() + 1];
    let mut local_lines: Vec<LineStyle> = Vec::new();
    for (i, used) in used_lines.iter().enumerate().skip(1) {
        if *used && i < line_map.len() {
            if let Some(ls) = lines.get(i - 1) {
                local_lines.push(ls.clone());
            }
            line_map[i] = local_lines.len() as u32;
        }
    }

    layer.fill_styles = local_fills;
    layer.line_styles = local_lines;
    let remap = |map: &[u32], v: u32| -> u32 { map.get(v as usize).copied().unwrap_or(0) };
    for rec in &mut layer.records {
        if let ShapeRecord::StyleChange(scr) = rec {
            if let Some(v) = scr.fill_style0 {
                scr.fill_style0 = Some(remap(&fill_map, v));
            }
            if let Some(v) = scr.fill_style1 {
                scr.fill_style1 = Some(remap(&fill_map, v));
            }
            if let Some(v) = scr.line_style {
                scr.line_style = Some(remap(&line_map, v));
            }
        }
    }
}

fn mark_used(vec: &mut Vec<bool>, index: u32) {
    let i = index as usize;
    if i >= vec.len() {
        vec.resize(i + 1, false);
    }
    vec[i] = true;
}

/// FFDec `ShapePaints.hasCoincidentFillEdges`: two different fill pairs
/// sharing one boundary. The FLA editor merges coincident edges and may
/// discard a region, so such shapes must be split into DOMLayers.
pub fn has_coincident_fill_edges(shape: &Shape) -> bool {
    // Edge set keyed by rounded geometry (start, end, control).
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    struct EdgeKey(i64, i64, i64, i64, i64, i64, i64, i64);
    let mut edges: std::collections::HashSet<EdgeKey> = std::collections::HashSet::new();
    let mut x = 0i64;
    let mut y = 0i64;
    let mut fill0 = 0u32;
    let mut fill1 = 0u32;
    for rec in &shape.records {
        let mut key: Option<EdgeKey> = None;
        match rec {
            ShapeRecord::StyleChange(scr) => {
                if scr.new_styles.is_some() {
                    edges.clear();
                }
                if let Some(v) = scr.fill_style0 {
                    fill0 = v;
                }
                if let Some(v) = scr.fill_style1 {
                    fill1 = v;
                }
            }
            ShapeRecord::StraightEdge { delta_x, delta_y } if fill0 != fill1 => {
                key = Some(EdgeKey(
                    x,
                    y,
                    0,
                    0,
                    x + *delta_x as i64,
                    y + *delta_y as i64,
                    0,
                    0,
                ));
            }
            ShapeRecord::CurvedEdge {
                control_delta_x,
                control_delta_y,
                anchor_delta_x,
                anchor_delta_y,
            } if fill0 != fill1 => {
                // Collinear monotone curves compare like straight edges via
                // the control point; FFDec calls this shrinkToLine().
                let cx = x + *control_delta_x as i64;
                let cy = y + *control_delta_y as i64;
                let ax = cx + *anchor_delta_x as i64;
                let ay = cy + *anchor_delta_y as i64;
                key = Some(EdgeKey(x, y, cx, cy, ax, ay, 0, 0));
            }
            _ => {}
        }
        x += rec_change_x(rec);
        y += rec_change_y(rec);
        if let Some(k) = key {
            let rev = EdgeKey(k.4, k.5, k.3, k.2, k.1, k.0, 0, 0);
            if edges.contains(&k) || edges.contains(&rev) {
                return true;
            }
            edges.insert(k);
        }
    }
    false
}

fn rec_change_x(rec: &ShapeRecord) -> i64 {
    match rec {
        ShapeRecord::StyleChange(scr) => scr.move_to.map(|(mx, _)| mx as i64).unwrap_or(0),
        ShapeRecord::StraightEdge { delta_x, .. } => *delta_x as i64,
        ShapeRecord::CurvedEdge {
            control_delta_x,
            anchor_delta_x,
            ..
        } => (*control_delta_x + *anchor_delta_x) as i64,
        ShapeRecord::End => 0,
    }
}

fn rec_change_y(rec: &ShapeRecord) -> i64 {
    match rec {
        ShapeRecord::StyleChange(scr) => scr.move_to.map(|(_, my)| my as i64).unwrap_or(0),
        ShapeRecord::StraightEdge { delta_y, .. } => *delta_y as i64,
        ShapeRecord::CurvedEdge {
            control_delta_y,
            anchor_delta_y,
            ..
        } => (*control_delta_y + *anchor_delta_y) as i64,
        ShapeRecord::End => 0,
    }
}

/// Multi-layer shape rendering (FFDec `convertShape` with `useLayers`):
/// one `DOMLayer` per style bank, painted back to front — the first bank
/// ends up as the LAST DOMLayer (FFDec reverses the paint list so later
/// banks stack on top).
pub fn render_shape_layers(
    shape: &Shape,
    shape_num: u32,
    bitmaps: &HashMap<u16, String>,
) -> Vec<String> {
    let mut layers: Vec<String> = split_style_layers(shape)
        .iter()
        .map(|layer| render_shape(layer, shape_num, bitmaps))
        .filter(|s| !s.trim().is_empty())
        .collect();
    layers.reverse();
    layers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn num_edge_formats() {
        assert_eq!(num_edge(804.0), "804");
        assert_eq!(num_edge(-463.0), "-463");
        // 12.5 → int part C, frac 0.5*256 = 128 = 80
        assert_eq!(num_edge(12.5), "#C.80");
        // -0.25 → int part -1 → 64-bit two's complement truncated to FFFFFF
        assert_eq!(num_edge(-0.25), "#FFFFFF.C0");
    }

    #[test]
    fn edge_string_implicit_move() {
        let s = edge_string((10.0, 20.0), &["| 30 40".to_string()]);
        assert_eq!(s, "! 10 20| 30 40");
        let s = edge_string((0.0, 0.0), &["! 5 6".to_string(), "| 7 8".to_string()]);
        assert_eq!(s, "! 5 6| 7 8");
    }

    #[test]
    fn simple_square() {
        let shape = Shape {
            fill_styles: vec![FillStyle {
                fill_style_type: FILL_SOLID,
                color: Rgba {
                    r: 0xff,
                    g: 0x99,
                    b: 0x00,
                    a: 255,
                },
                gradient_matrix: None,
                gradient: None,
                bitmap_id: 0,
                bitmap_matrix: None,
            }],
            line_styles: vec![LineStyle {
                width: 20,
                color: Rgba {
                    r: 0,
                    g: 0,
                    b: 0,
                    a: 255,
                },
                line_style2: None,
            }],
            records: vec![
                ShapeRecord::StyleChange(swfdec_core::shapes::StyleChangeRecord {
                    move_to: Some((0, 0)),
                    fill_style0: None,
                    fill_style1: Some(1),
                    line_style: Some(1),
                    new_styles: None,
                }),
                ShapeRecord::StraightEdge {
                    delta_x: 4000,
                    delta_y: 0,
                },
                ShapeRecord::StraightEdge {
                    delta_x: 0,
                    delta_y: 4000,
                },
                ShapeRecord::StraightEdge {
                    delta_x: -4000,
                    delta_y: 0,
                },
                ShapeRecord::StraightEdge {
                    delta_x: 0,
                    delta_y: -4000,
                },
                ShapeRecord::End,
            ],
        };
        let xml = render_shape(&shape, 1, &HashMap::new());
        assert!(xml.contains("<DOMShape"));
        assert!(xml.contains("<SolidColor color=\"#ff9900\"/>"));
        assert!(xml.contains("weight=\"1.0\""));
        assert!(xml.contains(
            "fillStyle0=\"0\" fillStyle1=\"1\" strokeStyle=\"1\" edges=\"! 0 0| 4000 0| 4000 4000| 0 4000| 0 0\""
        ));
    }
}
