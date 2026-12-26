//! Self-contained SVG renderer for SWF `DefineShape*` and `DefineSprite` frame 1.
//!
//! Unlike `swfdec_core::shapes::shape_to_svg`, this renderer:
//! - Emits contours per fill style (`fill0` reversed / `fill1` forward) with `M` properly preserved
//! - Handles mid-shape `new_styles`
//! - Inlines bitmap fills as `data:image/png;base64,...` so `resvg` draws textured shapes directly
//! - Composes `DefineSprite` frame 1 child placements (shapes, images, nested sprites)

use std::collections::{BTreeMap, HashMap};

use swfdec_core::{
    images::{decode_image_tag, encode_png, ImageKind},
    placeobject::decode_place_tag,
    shapes::{decode_shape_tag, shape_bounds, DecodedShape, FillStyle, LineStyle, ShapeRecord},
    swf::Swf,
    tags::{code, Timeline},
    types::{Matrix, Rgba},
};

const TWIP: f64 = 20.0;
const GRADIENT_R: f64 = 16384.0;
const FILL_LINEAR_GRADIENT: u8 = 0x10;
const FILL_RADIAL_GRADIENT: u8 = 0x12;
const FILL_FOCAL_RADIAL_GRADIENT: u8 = 0x13;

struct SvgCtx<'a> {
    swf: &'a Swf,
    tags_by_id: HashMap<u16, usize>,
    jpeg_tables: Option<&'a [u8]>,
    image_cache: HashMap<u16, Option<(u32, u32, String)>>, // id -> (w, h, data_uri)
    next_id: usize,
}

impl<'a> SvgCtx<'a> {
    fn new(swf: &'a Swf) -> Self {
        let mut tags_by_id = HashMap::new();
        let mut jpeg_tables = None;
        for (idx, tag) in swf.timeline.tags.iter().enumerate() {
            if tag.code == code::JPEG_TABLES && jpeg_tables.is_none() {
                jpeg_tables = Some(tag.body.as_slice());
            }
            if matches!(
                tag.code,
                code::DEFINE_SHAPE
                    | code::DEFINE_SHAPE2
                    | code::DEFINE_SHAPE3
                    | code::DEFINE_SHAPE4
                    | code::DEFINE_SPRITE
                    | code::DEFINE_BITS
                    | code::DEFINE_BITS_JPEG2
                    | code::DEFINE_BITS_JPEG3
                    | code::DEFINE_BITS_JPEG4
                    | code::DEFINE_BITS_LOSSLESS
                    | code::DEFINE_BITS_LOSSLESS2
            ) {
                if let Some(b) = tag.body.get(0..2) {
                    let id = u16::from_le_bytes([b[0], b[1]]);
                    tags_by_id.entry(id).or_insert(idx);
                }
            }
        }
        Self {
            swf,
            tags_by_id,
            jpeg_tables,
            image_cache: HashMap::new(),
            next_id: 1,
        }
    }

    fn alloc_id(&mut self, prefix: &str) -> String {
        let id = self.next_id;
        self.next_id += 1;
        format!("{prefix}{id}")
    }

    fn image_data_uri(&mut self, char_id: u16) -> Option<(u32, u32, String)> {
        if let Some(cached) = self.image_cache.get(&char_id) {
            return cached.clone();
        }
        let idx = *self.tags_by_id.get(&char_id)?;
        let tag = self.swf.timeline.tags.get(idx)?;
        let decoded = decode_image_tag(tag.code, &tag.body, self.jpeg_tables).ok()?;
        let w = decoded.rgba.width();
        let h = decoded.rgba.height();
        let (mime, bytes) = match decoded.kind {
            ImageKind::Jpeg if !decoded.has_alpha && !decoded.raw.is_empty() => {
                ("image/jpeg", decoded.raw)
            }
            ImageKind::Gif if !decoded.raw.is_empty() => ("image/gif", decoded.raw),
            ImageKind::Png if !decoded.raw.is_empty() => ("image/png", decoded.raw),
            _ => ("image/png", encode_png(&decoded.rgba).ok()?),
        };
        let uri = format!("data:{mime};base64,{}", base64_encode(&bytes));
        let val = Some((w, h, uri));
        self.image_cache.insert(char_id, val.clone());
        val
    }

    fn render_fill_style(&mut self, fs: &FillStyle, defs: &mut String) -> String {
        match fs.fill_style_type {
            FILL_LINEAR_GRADIENT => {
                let id = self.alloc_id("g");
                if let Some(g) = &fs.gradient {
                    let m = fs.gradient_matrix.unwrap_or(Matrix::IDENTITY);
                    let (x1, y1) = m.apply(-GRADIENT_R, 0.0);
                    let (x2, y2) = m.apply(GRADIENT_R, 0.0);
                    defs.push_str(&format!(
                        "<linearGradient id=\"{id}\" gradientUnits=\"userSpaceOnUse\" x1=\"{:.3}\" y1=\"{:.3}\" x2=\"{:.3}\" y2=\"{:.3}\" spreadMethod=\"{}\">\n",
                        x1 / TWIP,
                        y1 / TWIP,
                        x2 / TWIP,
                        y2 / TWIP,
                        spread_css(g.spread_mode),
                    ));
                    for rec in &g.records {
                        let (rgb, op) = css_color_opacity(&rec.color);
                        defs.push_str(&format!(
                            "<stop offset=\"{:.4}\" stop-color=\"{rgb}\" stop-opacity=\"{op:.3}\"/>\n",
                            rec.ratio as f64 / 255.0
                        ));
                    }
                    defs.push_str("</linearGradient>\n");
                    return format!("url(#{id})");
                }
                "none".into()
            }
            FILL_RADIAL_GRADIENT | FILL_FOCAL_RADIAL_GRADIENT => {
                let id = self.alloc_id("g");
                if let Some(g) = &fs.gradient {
                    let m = fs.gradient_matrix.unwrap_or(Matrix::IDENTITY);
                    let sx = m.scale_x;
                    let sy = m.scale_y;
                    let r0 = m.rotate_skew0;
                    let r1 = m.rotate_skew1;
                    let tx = m.translate_x as f64 / TWIP;
                    let ty = m.translate_y as f64 / TWIP;
                    let scale = GRADIENT_R / TWIP;
                    defs.push_str(&format!(
                        "<radialGradient id=\"{id}\" gradientUnits=\"userSpaceOnUse\" cx=\"0\" cy=\"0\" r=\"{scale:.3}\" gradientTransform=\"matrix({sx:.6} {r0:.6} {r1:.6} {sy:.6} {tx:.3} {ty:.3})\" spreadMethod=\"{}\">\n",
                        spread_css(g.spread_mode),
                    ));
                    for rec in &g.records {
                        let (rgb, op) = css_color_opacity(&rec.color);
                        defs.push_str(&format!(
                            "<stop offset=\"{:.4}\" stop-color=\"{rgb}\" stop-opacity=\"{op:.3}\"/>\n",
                            rec.ratio as f64 / 255.0
                        ));
                    }
                    defs.push_str("</radialGradient>\n");
                    return format!("url(#{id})");
                }
                "none".into()
            }
            0x40..=0x43 => {
                if let Some((w, h, uri)) = self.image_data_uri(fs.bitmap_id) {
                    let id = self.alloc_id("p");
                    let m = fs.bitmap_matrix.unwrap_or(Matrix::IDENTITY);
                    let sx = m.scale_x / TWIP;
                    let sy = m.scale_y / TWIP;
                    let r0 = m.rotate_skew0 / TWIP;
                    let r1 = m.rotate_skew1 / TWIP;
                    let tx = m.translate_x as f64 / TWIP;
                    let ty = m.translate_y as f64 / TWIP;
                    defs.push_str(&format!(
                        "<pattern id=\"{id}\" patternUnits=\"userSpaceOnUse\" width=\"{w}\" height=\"{h}\" patternTransform=\"matrix({sx:.6} {r0:.6} {r1:.6} {sy:.6} {tx:.3} {ty:.3})\"><image href=\"{uri}\" width=\"{w}\" height=\"{h}\"/></pattern>\n"
                    ));
                    return format!("url(#{id})");
                }
                "none".into()
            }
            _ => {
                let (rgb, op) = css_color_opacity(&fs.color);
                if op <= 0.001 {
                    "none".into()
                } else if op >= 0.999 {
                    rgb
                } else {
                    format!(
                        "rgba({},{},{},{op:.3})",
                        fs.color.r, fs.color.g, fs.color.b
                    )
                }
            }
        }
    }

    fn build_style_tables(
        &mut self,
        fills: &[FillStyle],
        lines: &[LineStyle],
        defs: &mut String,
    ) -> (Vec<String>, Vec<(String, f64)>) {
        let f_ids = fills.iter().map(|fs| self.render_fill_style(fs, defs)).collect();
        let l_ids = lines
            .iter()
            .map(|ls| {
                if ls.line_style2.as_ref().is_some_and(|e| e.has_fill) {
                    ("none".into(), 0.0)
                } else {
                    let (rgb, op) = css_color_opacity(&ls.color);
                    let color = if op <= 0.001 {
                        "none".into()
                    } else if op >= 0.999 {
                        rgb
                    } else {
                        format!("rgba({},{},{},{op:.3})", ls.color.r, ls.color.g, ls.color.b)
                    };
                    (color, (ls.width as f64 / TWIP).max(0.5))
                }
            })
            .collect();
        (f_ids, l_ids)
    }

    fn render_shape_body(
        &mut self,
        shape: &DecodedShape,
        defs: &mut String,
        body: &mut String,
    ) {
        let (mut fill_ids, mut line_ids) =
            self.build_style_tables(&shape.shape.fill_styles, &shape.shape.line_styles, defs);
        let mut fill_edges: BTreeMap<usize, Vec<Edge>> = BTreeMap::new();
        let mut line_edges: BTreeMap<usize, Vec<Edge>> = BTreeMap::new();
        let mut cur_x: i64 = 0;
        let mut cur_y: i64 = 0;
        let mut fill0: Option<usize> = None;
        let mut fill1: Option<usize> = None;
        let mut line: Option<usize> = None;

        for rec in &shape.shape.records {
            match rec {
                ShapeRecord::End => break,
                ShapeRecord::StyleChange(s) => {
                    if let Some((dx, dy)) = s.move_to {
                        cur_x = dx as i64;
                        cur_y = dy as i64;
                    }
                    if let Some(ns) = &s.new_styles {
                        flush_edges(&fill_edges, &line_edges, &fill_ids, &line_ids, body);
                        fill_edges.clear();
                        line_edges.clear();
                        let (nf, nl) = self.build_style_tables(&ns.fill_styles, &ns.line_styles, defs);
                        fill_ids = nf;
                        line_ids = nl;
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
                }
                ShapeRecord::StraightEdge { delta_x, delta_y } => {
                    let nx = cur_x + *delta_x as i64;
                    let ny = cur_y + *delta_y as i64;
                    let e = Edge {
                        x0: cur_x,
                        y0: cur_y,
                        cx: None,
                        cy: None,
                        x1: nx,
                        y1: ny,
                    };
                    if let Some(f0) = fill0 {
                        fill_edges.entry(f0).or_default().push(e.reversed());
                    }
                    if let Some(f1) = fill1 {
                        fill_edges.entry(f1).or_default().push(e);
                    }
                    if let Some(l) = line {
                        line_edges.entry(l).or_default().push(e);
                    }
                    cur_x = nx;
                    cur_y = ny;
                }
                ShapeRecord::CurvedEdge {
                    control_delta_x,
                    control_delta_y,
                    anchor_delta_x,
                    anchor_delta_y,
                } => {
                    let cx = cur_x + *control_delta_x as i64;
                    let cy = cur_y + *control_delta_y as i64;
                    let nx = cx + *anchor_delta_x as i64;
                    let ny = cy + *anchor_delta_y as i64;
                    let e = Edge {
                        x0: cur_x,
                        y0: cur_y,
                        cx: Some(cx),
                        cy: Some(cy),
                        x1: nx,
                        y1: ny,
                    };
                    if let Some(f0) = fill0 {
                        fill_edges.entry(f0).or_default().push(e.reversed());
                    }
                    if let Some(f1) = fill1 {
                        fill_edges.entry(f1).or_default().push(e);
                    }
                    if let Some(l) = line {
                        line_edges.entry(l).or_default().push(e);
                    }
                    cur_x = nx;
                    cur_y = ny;
                }
            }
        }
        flush_edges(&fill_edges, &line_edges, &fill_ids, &line_ids, body);
    }

    fn render_char(
        &mut self,
        char_id: u16,
        depth: usize,
        defs: &mut String,
        body: &mut String,
    ) -> Option<(f64, f64, f64, f64)> {
        if depth > 8 {
            return None;
        }
        let idx = *self.tags_by_id.get(&char_id)?;
        let tag = self.swf.timeline.tags.get(idx)?;
        match tag.code {
            code::DEFINE_SHAPE
            | code::DEFINE_SHAPE2
            | code::DEFINE_SHAPE3
            | code::DEFINE_SHAPE4 => {
                let shape = decode_shape_tag(tag.code, &tag.body).ok()?;
                self.render_shape_body(&shape, defs, body);
                Some(shape_bounds(&shape))
            }
            code::DEFINE_BITS
            | code::DEFINE_BITS_JPEG2
            | code::DEFINE_BITS_JPEG3
            | code::DEFINE_BITS_JPEG4
            | code::DEFINE_BITS_LOSSLESS
            | code::DEFINE_BITS_LOSSLESS2 => {
                let (w, h, uri) = self.image_data_uri(char_id)?;
                body.push_str(&format!(
                    "<image href=\"{uri}\" x=\"0\" y=\"0\" width=\"{w}\" height=\"{h}\"/>\n"
                ));
                Some((0.0, 0.0, w as f64 * TWIP, h as f64 * TWIP))
            }
            code::DEFINE_SPRITE => {
                let sub_tags = tag.body.get(4..)?;
                let sub = Timeline::parse(sub_tags);
                // Collect frame 1 placements keyed by depth so higher depths draw on top.
                let mut placed: BTreeMap<u16, (u16, Matrix)> = BTreeMap::new();
                for t in &sub.tags {
                    if t.code == code::SHOW_FRAME {
                        break;
                    }
                    if matches!(
                        t.code,
                        code::PLACE_OBJECT | code::PLACE_OBJECT2 | code::PLACE_OBJECT3
                    ) {
                        if let Ok(p) = decode_place_tag(t.code, &t.body, self.swf.header.version) {
                            if let Some(cid) = p.character_id {
                                let m = p.matrix.unwrap_or(Matrix::IDENTITY);
                                placed.insert(p.depth, (cid, m));
                            }
                        }
                    }
                }
                if placed.is_empty() {
                    return None;
                }
                let mut min_x = f64::INFINITY;
                let mut min_y = f64::INFINITY;
                let mut max_x = f64::NEG_INFINITY;
                let mut max_y = f64::NEG_INFINITY;
                let mut drew = false;
                for (_, (cid, m)) in placed {
                    let mut child_body = String::new();
                    if let Some((bx0, by0, bx1, by1)) =
                        self.render_char(cid, depth + 1, defs, &mut child_body)
                    {
                        drew = true;
                        let sx = m.scale_x;
                        let sy = m.scale_y;
                        let r0 = m.rotate_skew0;
                        let r1 = m.rotate_skew1;
                        let tx = m.translate_x as f64 / TWIP;
                        let ty = m.translate_y as f64 / TWIP;
                        body.push_str(&format!(
                            "<g transform=\"matrix({sx:.6} {r0:.6} {r1:.6} {sy:.6} {tx:.3} {ty:.3})\">\n{child_body}</g>\n"
                        ));
                        for (px, py) in [(bx0, by0), (bx1, by0), (bx0, by1), (bx1, by1)] {
                            let (nx, ny) = m.apply(px, py);
                            min_x = min_x.min(nx);
                            min_y = min_y.min(ny);
                            max_x = max_x.max(nx);
                            max_y = max_y.max(ny);
                        }
                    }
                }
                if drew && min_x.is_finite() {
                    Some((min_x, min_y, max_x, max_y))
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
struct Edge {
    x0: i64,
    y0: i64,
    cx: Option<i64>,
    cy: Option<i64>,
    x1: i64,
    y1: i64,
}

impl Edge {
    fn reversed(self) -> Self {
        Self {
            x0: self.x1,
            y0: self.y1,
            cx: self.cx,
            cy: self.cy,
            x1: self.x0,
            y1: self.y0,
        }
    }
}

fn stitch_edges(edges: &[Edge]) -> String {
    if edges.is_empty() {
        return String::new();
    }
    let mut used = vec![false; edges.len()];
    let mut by_start: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (i, e) in edges.iter().enumerate() {
        by_start.entry((e.x0, e.y0)).or_default().push(i);
    }
    let mut d = String::new();
    for start_idx in 0..edges.len() {
        if used[start_idx] {
            continue;
        }
        used[start_idx] = true;
        let first = edges[start_idx];
        d.push_str(&format!("M {:.2} {:.2} ", first.x0 as f64 / TWIP, first.y0 as f64 / TWIP));
        append_edge(&mut d, &first);
        let mut cur = (first.x1, first.y1);
        let origin = (first.x0, first.y0);
        while cur != origin {
            let next_opt = by_start
                .get(&cur)
                .and_then(|list| list.iter().copied().find(|&j| !used[j]));
            let Some(j) = next_opt else { break };
            used[j] = true;
            let e = edges[j];
            append_edge(&mut d, &e);
            cur = (e.x1, e.y1);
        }
        if cur == origin {
            d.push_str("Z ");
        }
    }
    d
}

fn append_edge(d: &mut String, e: &Edge) {
    if let (Some(cx), Some(cy)) = (e.cx, e.cy) {
        d.push_str(&format!(
            "Q {:.2} {:.2} {:.2} {:.2} ",
            cx as f64 / TWIP,
            cy as f64 / TWIP,
            e.x1 as f64 / TWIP,
            e.y1 as f64 / TWIP
        ));
    } else {
        d.push_str(&format!(
            "L {:.2} {:.2} ",
            e.x1 as f64 / TWIP,
            e.y1 as f64 / TWIP
        ));
    }
}

fn flush_edges(
    fill_edges: &BTreeMap<usize, Vec<Edge>>,
    line_edges: &BTreeMap<usize, Vec<Edge>>,
    fill_ids: &[String],
    line_ids: &[(String, f64)],
    out: &mut String,
) {
    for (&style_idx, edges) in fill_edges {
        let Some(fill) = fill_ids.get(style_idx) else {
            continue;
        };
        if fill == "none" {
            continue;
        }
        let d = stitch_edges(edges);
        if !d.is_empty() {
            out.push_str(&format!("<path d=\"{d}\" fill=\"{fill}\" fill-rule=\"evenodd\"/>\n"));
        }
    }
    for (&style_idx, edges) in line_edges {
        let Some((color, width)) = line_ids.get(style_idx) else {
            continue;
        };
        if color == "none" || *width <= 0.0 {
            continue;
        }
        let d = stitch_edges(edges);
        if !d.is_empty() {
            out.push_str(&format!(
                "<path d=\"{d}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"{width:.2}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>\n"
            ));
        }
    }
}

fn spread_css(mode: u8) -> &'static str {
    match mode {
        1 => "reflect",
        2 => "repeat",
        _ => "pad",
    }
}

fn css_color_opacity(c: &Rgba) -> (String, f64) {
    (
        format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b),
        c.a as f64 / 255.0,
    )
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn wrap_svg(bounds: (f64, f64, f64, f64), defs: &str, body: &str) -> (u32, u32, Vec<u8>) {
    let (min_x, min_y, max_x, max_y) = bounds;
    let raw_w = ((max_x - min_x) / TWIP).abs().max(1.0);
    let raw_h = ((max_y - min_y) / TWIP).abs().max(1.0);
    let pad = (raw_w.max(raw_h) * 0.03).max(1.0);
    let vx = min_x / TWIP - pad;
    let vy = min_y / TWIP - pad;
    let vw = raw_w + pad * 2.0;
    let vh = raw_h + pad * 2.0;
    // Scale up small vector graphics so resvg produces crisp pixels without excessive fill cost.
    let scale = (384.0 / vw.max(vh)).clamp(1.0, 8.0);
    let out_w = (vw * scale).ceil().max(1.0) as u32;
    let out_h = (vh * scale).ceil().max(1.0) as u32;
    let mut svg = String::with_capacity(defs.len() + body.len() + 256);
    svg.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{out_w}\" height=\"{out_h}\" viewBox=\"{vx:.2} {vy:.2} {vw:.2} {vh:.2}\">\n"
    ));
    if !defs.is_empty() {
        svg.push_str("<defs>\n");
        svg.push_str(defs);
        svg.push_str("</defs>\n");
    }
    svg.push_str(body);
    svg.push_str("</svg>\n");
    (
        raw_w.round().max(1.0) as u32,
        raw_h.round().max(1.0) as u32,
        svg.into_bytes(),
    )
}

pub(crate) fn render_shape_svg(swf: &Swf, shape_id: u16) -> Option<(u32, u32, Vec<u8>)> {
    let mut ctx = SvgCtx::new(swf);
    let mut defs = String::new();
    let mut body = String::new();
    let bounds = ctx.render_char(shape_id, 0, &mut defs, &mut body)?;
    if body.is_empty() {
        return None;
    }
    Some(wrap_svg(bounds, &defs, &body))
}

pub(crate) fn render_sprite_svg(swf: &Swf, sprite_id: u16) -> Option<(u32, u32, Vec<u8>)> {
    let mut ctx = SvgCtx::new(swf);
    let mut defs = String::new();
    let mut body = String::new();
    let bounds = ctx.render_char(sprite_id, 0, &mut defs, &mut body)?;
    if body.is_empty() {
        return None;
    }
    Some(wrap_svg(bounds, &defs, &body))
}
