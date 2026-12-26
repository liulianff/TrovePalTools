//! Static, non-executing visual previews. Coordinates in the SVG are SWF pixels.
#[path = "preview_html.rs"]
mod flash_html;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt::Write,
    sync::{Arc, OnceLock},
};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use gpui_kit::RenderImage;
use resvg::{tiny_skia, usvg};
use swfdec_core::{
    fonts, images, placeobject, shapes,
    tags::{code, find_by_path},
    texts,
    types::{Matrix, Rect},
    Swf, Tag, Timeline,
};

pub fn available(code: u16) -> bool {
    shapes::SHAPE_TAG_CODES.contains(&code)
        || images::IMAGE_TAG_CODES.contains(&code)
        || texts::STATIC_TEXT_TAG_CODES.contains(&code)
        || fonts::FONT_TAG_CODES.contains(&code)
        || matches!(
            code,
            code::DEFINE_SPRITE
                | code::SHOW_FRAME
                | code::FRAME_LABEL
                | code::DEFINE_EDIT_TEXT
                | code::DEFINE_MORPH_SHAPE
                | code::DEFINE_MORPH_SHAPE2
                | code::DEFINE_FONT_INFO
                | code::DEFINE_FONT_INFO2
                | code::DEFINE_FONT_NAME
                | code::DEFINE_FONT_ALIGN_ZONES
                | code::CSM_SETTINGS
        )
}

pub fn font_tag(tag: u16) -> bool {
    fonts::FONT_TAG_CODES.contains(&tag)
        || matches!(
            tag,
            code::DEFINE_FONT_INFO
                | code::DEFINE_FONT_INFO2
                | code::DEFINE_FONT_NAME
                | code::DEFINE_FONT_ALIGN_ZONES
        )
}

pub fn frame_count(timeline: &Timeline) -> usize {
    timeline
        .tags
        .iter()
        .filter(|tag| tag.code == code::SHOW_FRAME)
        .count()
}

/// Resolve the selected frame marker to its timeline and original frame.
fn frame_marker<'a>(swf: &'a Swf, path: &str) -> Option<(&'a Timeline, usize)> {
    let (timeline, index) = match path.rsplit_once('/') {
        Some((parent, index)) => (
            find_by_path(&swf.timeline, parent).ok()?.sprite.as_ref()?,
            index,
        ),
        None => (&swf.timeline, path),
    };
    let index = index.parse::<usize>().ok()?;
    Some((
        timeline,
        timeline
            .tags
            .get(..index)?
            .iter()
            .filter(|tag| tag.code == code::SHOW_FRAME)
            .count(),
    ))
}

pub fn timeline_position(swf: &Swf, path: &str) -> Option<(usize, usize)> {
    let tag = find_by_path(&swf.timeline, path).ok()?;
    let (timeline, start) = match tag.code {
        code::DEFINE_SPRITE => (tag.sprite.as_ref()?, 0),
        code::SHOW_FRAME | code::FRAME_LABEL => frame_marker(swf, path)?,
        _ => return None,
    };
    let count = frame_count(timeline);
    Some((start.min(count.saturating_sub(1)), count))
}

pub struct Preview {
    pub image: Option<Arc<RenderImage>>,
    pub caption: String,
    pub text: String,
    pub note: Option<String>,
    pub font_pages: usize,
}

#[derive(Clone, Copy)]
struct Placed {
    id: u16,
    matrix: Matrix,
    since: usize,
    visible: bool,
    clip: Option<u16>,
    opacity: f64,
}

fn preview_placement(
    tag: &Tag,
    version: u8,
    dictionary: &HashMap<u16, &Tag>,
) -> swfdec_core::error::Result<placeobject::PlaceObject> {
    placeobject::decode_place_tag_with_dictionary(tag.code, &tag.body, version, |id| {
        dictionary.contains_key(&id)
    })
}

fn display_at(
    timeline: &Timeline,
    frame: usize,
    version: u8,
    dictionary: &HashMap<u16, &Tag>,
) -> BTreeMap<u16, Placed> {
    let mut list = BTreeMap::<u16, Placed>::new();
    let mut index = 0;
    for tag in &timeline.tags {
        if tag.code == code::SHOW_FRAME {
            if index == frame {
                break;
            }
            index += 1;
        } else if placeobject::PLACE_TAG_CODES.contains(&tag.code) {
            let Ok(po) = preview_placement(tag, version, dictionary) else {
                continue;
            };
            if po.move_ {
                if let Some(entry) = list.get_mut(&po.depth) {
                    if let Some(id) = po.character_id {
                        if id != entry.id {
                            entry.since = index;
                        }
                        entry.id = id;
                    }
                    if let Some(matrix) = po.matrix {
                        entry.matrix = matrix;
                    }
                    if let Some(visible) = po.visible {
                        entry.visible = visible != 0;
                    }
                    if let Some(clip) = po.clip_depth {
                        entry.clip = (clip > po.depth).then_some(clip);
                    }
                    if let Some(cx) = po.color_transform {
                        entry.opacity = (f64::from(cx.alpha_mult) / 256.
                            + f64::from(cx.alpha_add) / 255.)
                            .clamp(0., 1.);
                    }
                    continue;
                }
            }
            if let Some(id) = po.character_id {
                list.insert(
                    po.depth,
                    Placed {
                        id,
                        matrix: po.matrix.unwrap_or(Matrix::IDENTITY),
                        since: index,
                        visible: po.visible != Some(0),
                        clip: po.clip_depth.filter(|end| *end > po.depth),
                        opacity: po.color_transform.map_or(1., |cx| {
                            (f64::from(cx.alpha_mult) / 256. + f64::from(cx.alpha_add) / 255.)
                                .clamp(0., 1.)
                        }),
                    },
                );
            }
        } else if placeobject::REMOVE_TAG_CODES.contains(&tag.code) {
            if let Ok((id, depth)) = placeobject::decode_remove_tag(tag.code, &tag.body) {
                if id.is_none() || list.get(&depth).is_some_and(|entry| Some(entry.id) == id) {
                    list.remove(&depth);
                }
            }
        }
    }
    list
}

struct Scene<'a> {
    version: u8,
    tags: HashMap<u16, &'a Tag>,
    info: HashMap<u16, &'a Tag>,
    tables: Option<&'a [u8]>,
    defs: String,
    bitmap_sizes: HashMap<u16, (u32, u32)>,
    shape_ids: HashSet<u16>,
    fonts: HashMap<u16, fonts::DecodedFont>,
    active: HashSet<u16>,
    serial: usize,
    remaining: usize,
    omitted: bool,
}

impl<'a> Scene<'a> {
    fn new(swf: &'a Swf) -> Self {
        fn index<'a>(tl: &'a Timeline, s: &mut Scene<'a>) {
            for t in &tl.tags {
                if t.code == code::JPEG_TABLES && !t.body.is_empty() && s.tables.is_none() {
                    s.tables = Some(&t.body);
                }
                if let Some(id) = t.char_id() {
                    if matches!(t.code, code::DEFINE_FONT_INFO | code::DEFINE_FONT_INFO2) {
                        s.info.insert(id, t);
                    } else if available(t.code)
                        && !matches!(
                            t.code,
                            code::DEFINE_FONT_NAME
                                | code::DEFINE_FONT_ALIGN_ZONES
                                | code::CSM_SETTINGS
                        )
                    {
                        s.tags.insert(id, t);
                    }
                }
                if let Some(nested) = &t.sprite {
                    index(nested, s);
                }
            }
        }
        let mut s = Self {
            version: swf.header.version,
            tags: HashMap::new(),
            info: HashMap::new(),
            tables: None,
            defs: String::new(),
            bitmap_sizes: HashMap::new(),
            shape_ids: HashSet::new(),
            fonts: HashMap::new(),
            active: HashSet::new(),
            serial: 0,
            remaining: 2000,
            omitted: false,
        };
        index(&swf.timeline, &mut s);
        s
    }

    fn image_def(&mut self, id: u16) -> Option<(u32, u32)> {
        if let Some(&size) = self.bitmap_sizes.get(&id) {
            return Some(size);
        }
        if self.defs.len() > 24 * 1024 * 1024 {
            return None;
        }
        let tag = self.tags.get(&id)?;
        let bitmap = images::decode_image_tag(tag.code, &tag.body, self.tables).ok()?;
        let (w, h) = bitmap.rgba.dimensions();
        let rgba = bounded_bitmap(bitmap.rgba);
        let png = images::encode_png(&rgba).ok()?;
        write!(
            self.defs,
            r#"<image id="i{id}" width="{w}" height="{h}" href="data:image/png;base64,{}"/>"#,
            STANDARD.encode(png)
        )
        .ok()?;
        self.bitmap_sizes.insert(id, (w, h));
        Some((w, h))
    }

    fn shape(&mut self, t: &Tag) -> anyhow::Result<String> {
        let shape = if shapes::SHAPE_TAG_CODES.contains(&t.code) {
            shapes::decode_shape_tag(t.code, &t.body)?
        } else {
            morph_start(t)?
        };
        let id = shape.char_id;
        if !self.shape_ids.contains(&id) {
            if self.defs.len() > 24 * 1024 * 1024 {
                anyhow::bail!("Preview limit reached");
            }
            let content = self.shape_content(&shape);
            write!(self.defs, r#"<g id="s{id}">{content}</g>"#)?;
            self.shape_ids.insert(id);
        }
        Ok(format!("<use href=\"#s{id}\"/>"))
    }

    fn font(&mut self, id: u16) -> Option<&fonts::DecodedFont> {
        if !self.fonts.contains_key(&id) {
            let t = self.tags.get(&id)?;
            let mut font = fonts::decode_font_tag(t.code, &t.body, self.version).ok()?;
            if let Some(t) = self.info.get(&id) {
                if let Ok(info) =
                    fonts::decode_font_info(&t.body, t.code == code::DEFINE_FONT_INFO2)
                {
                    if font.name.is_empty() {
                        font.name = info.name;
                    }
                    if !info.codes.is_empty() {
                        font.codes = info.codes;
                    }
                }
            }
            self.fonts.insert(id, font);
        }
        self.fonts.get(&id)
    }

    fn static_text(&mut self, tag: &Tag) -> anyhow::Result<(String, String)> {
        let text = texts::decode_text_tag(tag.code, &tag.body)?;
        let mut svg = format!("<g transform=\"{}\">", text.matrix.svg());
        let mut copy = String::new();
        let (mut id, mut height, mut x, mut y) = (0u16, 0u16, 0., 0.);
        let mut color = "#101010".to_string();
        let mut opacity = 1.;
        for run in &text.records {
            if run.font_id != 0 {
                id = run.font_id;
            }
            if run.text_height != 0 {
                height = run.text_height;
            }
            if run.has_x_offset {
                x = f64::from(run.x_offset) / 20.;
            }
            if run.has_y_offset {
                let next_y = f64::from(run.y_offset) / 20.;
                if next_y != y && !copy.is_empty() {
                    copy.push('\n');
                }
                y = next_y;
            }
            if let Some(rgba) = run.color {
                color = rgb(rgba);
                opacity = f64::from(rgba.a) / 255.;
            }
            let font = self.font(id);
            for &(glyph, advance) in &run.glyphs {
                let glyph = usize::from(glyph);
                let ch = font
                    .and_then(|font| font.codes.get(glyph))
                    .and_then(|&c| char::from_u32(c.into()))
                    .unwrap_or('\u{fffd}');
                copy.push(ch);
                if let Some((font, outline)) =
                    font.and_then(|font| Some((font, font.glyphs.get(glyph)?)))
                {
                    let scale =
                        f64::from(height) / (20. * if font.scale_20 { 20480. } else { 1024. });
                    let d = glyph_path(outline);
                    write!(svg, "<path fill=\"{color}\" fill-opacity=\"{opacity}\" d=\"{d}\" transform=\"translate({x} {y}) scale({scale})\"/>")?;
                }
                x += f64::from(advance) / 20.;
            }
        }
        svg.push_str("</g>");
        Ok((svg, copy))
    }

    fn timeline(&mut self, tl: &Timeline, frame: usize, depth: usize) -> String {
        let mut svg = String::new();
        let mut masks = Vec::<(u16, usize)>::new();
        for (layer, entry) in display_at(tl, frame, self.version, &self.tags) {
            if self.remaining == 0 {
                self.omitted = true;
                break;
            }
            if !entry.visible || entry.opacity <= 0. {
                continue;
            }
            masks.retain(|(end, _)| *end >= layer);
            let Some(tag) = self.tags.get(&entry.id).copied() else {
                self.omitted = true;
                continue;
            };
            let art = self.character(tag, frame.saturating_sub(entry.since), depth);
            if art.is_empty() {
                continue;
            }
            let matrix = entry.matrix.svg();
            if let Some(end) = entry.clip {
                self.serial += 1;
                let n = self.serial;
                let _ = write!(self.defs, "<mask id=\"mask{n}\" mask-type=\"alpha\" maskUnits=\"objectBoundingBox\" x=\"0\" y=\"0\" width=\"1\" height=\"1\"><g transform=\"{matrix}\">{art}</g></mask>");
                masks.push((end, n));
                continue;
            }
            for (_, n) in &masks {
                let _ = write!(svg, "<g mask=\"url(#mask{n})\">");
            }
            let _ = write!(
                svg,
                "<g transform=\"{matrix}\" opacity=\"{}\">{art}</g>",
                entry.opacity
            );
            for _ in &masks {
                svg.push_str("</g>");
            }
        }
        svg
    }

    fn character(&mut self, tag: &Tag, age: usize, depth: usize) -> String {
        if depth >= 16 || self.remaining == 0 {
            self.omitted = true;
            return String::new();
        }
        self.remaining -= 1;
        let art = if shapes::SHAPE_TAG_CODES.contains(&tag.code)
            || matches!(
                tag.code,
                code::DEFINE_MORPH_SHAPE | code::DEFINE_MORPH_SHAPE2
            ) {
            self.shape(tag).ok()
        } else if images::IMAGE_TAG_CODES.contains(&tag.code) {
            tag.char_id().and_then(|id| {
                self.image_def(id)
                    .map(|_| format!("<use href=\"#i{id}\"/>"))
            })
        } else if texts::STATIC_TEXT_TAG_CODES.contains(&tag.code) {
            self.static_text(tag).ok().map(|(art, _)| art)
        } else if tag.code == code::DEFINE_EDIT_TEXT {
            edit_text(tag).ok().map(|(art, _, _)| art)
        } else if let (Some(timeline), Some(id)) = (&tag.sprite, tag.char_id()) {
            if !self.active.insert(id) {
                self.omitted = true;
                return String::new();
            }
            let frame = age % frame_count(timeline).max(1);
            let art = self.timeline(timeline, frame, depth + 1);
            self.active.remove(&id);
            Some(art)
        } else {
            None
        };
        if art.is_none() {
            self.omitted = true;
        }
        art.unwrap_or_default()
    }
}

fn glyph_path(outline: &shapes::Shape) -> String {
    use shapes::ShapeRecord::*;
    let mut d = String::new();
    let (mut x, mut y) = (0i64, 0i64);
    let _ = write!(d, "M0 0");
    for record in &outline.records {
        match record {
            End => break,
            StyleChange(s) => {
                if let Some((gx, gy)) = s.move_to {
                    (x, y) = (gx.into(), gy.into());
                    let _ = write!(d, "M{x} {y}");
                }
            }
            StraightEdge { delta_x, delta_y } => {
                x += i64::from(*delta_x);
                y += i64::from(*delta_y);
                let _ = write!(d, "L{x} {y}");
            }
            CurvedEdge {
                control_delta_x,
                control_delta_y,
                anchor_delta_x,
                anchor_delta_y,
            } => {
                let cx = x + i64::from(*control_delta_x);
                let cy = y + i64::from(*control_delta_y);
                (x, y) = (
                    cx + i64::from(*anchor_delta_x),
                    cy + i64::from(*anchor_delta_y),
                );
                let _ = write!(d, "Q{cx} {cy} {x} {y}");
            }
        }
    }
    d
}

fn xml(s: &str) -> String {
    s.chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

type Area = (f32, f32, f32, f32);
fn area(r: Rect) -> Area {
    (
        r.x_min as f32 / 20.,
        r.y_min as f32 / 20.,
        r.width_px() as f32,
        r.height_px() as f32,
    )
}

fn edit_text(tag: &Tag) -> anyhow::Result<(String, String, Area)> {
    let edit = texts::decode_edit_text(&tag.body)?;
    let (x, y, w, h) = area(edit.bounds);
    let text = if edit.password {
        "\u{2022}".repeat(edit.initial_text.chars().count().min(4096))
    } else {
        edit.initial_text.chars().take(4096).collect()
    };
    let mut art = String::new();
    if edit.border {
        write!(art, "<rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" fill=\"white\" stroke=\"#333\"/>")?;
    }
    let size = (f32::from(edit.font_height) / 20.).max(12.);
    let color = if edit.has_text_color {
        edit.text_color.css()
    } else {
        "#101010".into()
    };
    if edit.html && !edit.password {
        let (rendered, text) = flash_html::render(&edit, (x, y, w, h), size, &color)?;
        art.push_str(&rendered);
        return Ok((art, text, (x, y, w, h)));
    }
    let left = x + f32::from(edit.left_margin) / 20.;
    for (n, line) in text.lines().take(64).enumerate() {
        let baseline = y + size * (n as f32 + 1.);
        write!(
            art,
            "<text x=\"{left}\" y=\"{baseline}\" fill=\"{color}\" font-size=\"{size}\">{}</text>",
            xml(line)
        )?;
    }
    Ok((art, text, (x, y, w, h)))
}

const GLYPHS_PER_PAGE: usize = 120;

fn font_grid(font: &fonts::DecodedFont, page: usize) -> String {
    const CELL: usize = 56;
    let mut art = String::new();
    let start = page.saturating_mul(GLYPHS_PER_PAGE);
    for (n, glyph) in font
        .glyphs
        .iter()
        .skip(start)
        .take(GLYPHS_PER_PAGE)
        .enumerate()
    {
        let x = n % 12 * CELL;
        let y = n / 12 * CELL;
        let scale = 33. / if font.scale_20 { 20480. } else { 1024. };
        let label = font
            .codes
            .get(start + n)
            .map_or_else(|| format!("#{}", start + n), |code| format!("{code:04X}"));
        let d = glyph_path(glyph);
        let _ = write!(art, "<rect x=\"{x}\" y=\"{y}\" width=\"55\" height=\"55\" fill=\"#e9edf3\"/><path d=\"{d}\" fill=\"#192436\" transform=\"translate({} {}) scale({scale})\"/><text x=\"{}\" y=\"{}\" fill=\"#3c4a59\" font-size=\"9\">{label}</text>", x + 8, y + 35, x + 5, y + 50);
    }
    art
}

fn bounded_bitmap(rgba: image::RgbaImage) -> image::RgbaImage {
    let (w, h) = rgba.dimensions();
    let factor = 1280. / w.max(h).max(1) as f64;
    if factor >= 1. {
        return rgba;
    }
    image::imageops::resize(
        &rgba,
        (w as f64 * factor).max(1.) as u32,
        (h as f64 * factor).max(1.) as u32,
        image::imageops::FilterType::Triangle,
    )
}

fn render_image(mut rgba: image::RgbaImage) -> Arc<RenderImage> {
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
        rgba
    )]))
}

fn raster(
    svg: &str,
    viewport: Option<Area>,
    max_edge: f32,
) -> anyhow::Result<Option<Arc<RenderImage>>> {
    static OPTIONS: OnceLock<usvg::Options<'static>> = OnceLock::new();
    let options = OPTIONS.get_or_init(|| {
        let mut options = usvg::Options::default();
        options.fontdb_mut().load_system_fonts();
        options.fontdb_mut().set_serif_family("Arial");
        options.image_href_resolver.resolve_string = Box::new(|_, _| None);
        options.image_href_resolver.resolve_data =
            Box::new(|mime, bytes, _| (mime == "image/png").then_some(usvg::ImageKind::PNG(bytes)));
        options
    });
    let tree = usvg::Tree::from_str(svg, options)?;
    let bbox = tree.root().abs_layer_bounding_box();
    let (x, y, w, h) = match viewport {
        Some((x, y, w, h)) if w >= 1. && h >= 1. => (x, y, w, h),
        _ if !tree.root().children().is_empty() => (
            bbox.x() - 1.,
            bbox.y() - 1.,
            bbox.width() + 2.,
            bbox.height() + 2.,
        ),
        _ => return Ok(None),
    };
    let scale = (max_edge / w.max(h)).min(4.);
    let width = (w * scale).ceil().clamp(1., max_edge) as u32;
    let height = (h * scale).ceil().clamp(1., max_edge) as u32;
    let mut pix = tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| anyhow::anyhow!("Invalid preview size"))?;
    let transform = tiny_skia::Transform::from_row(scale, 0., 0., scale, -x * scale, -y * scale);
    resvg::render(&tree, transform, &mut pix.as_mut());
    if !pix.data().chunks_exact(4).any(|p| p[3] != 0) {
        return Ok(None);
    }
    let mut rgba = pix.take();
    for pixel in rgba.chunks_exact_mut(4) {
        let a = u32::from(pixel[3]);
        if a > 0 && a < 255 {
            for c in &mut pixel[..3] {
                *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    Ok(Some(render_image(
        image::RgbaImage::from_raw(width, height, rgba).unwrap(),
    )))
}

#[cfg(test)]
pub fn build(swf: &Swf, path: &str, position: usize) -> anyhow::Result<Preview> {
    build_with_detail(swf, path, position, false)
}

pub fn build_with_detail(swf: &Swf, path: &str, position: usize, detail: bool) -> anyhow::Result<Preview> {
    let tag = find_by_path(&swf.timeline, path)?;
    let mut s = Scene::new(swf);
    let mut text = String::new();
    let mut viewport = None;
    let mut caption = tag.name().to_string();
    let mut note = None;
    let mut font_pages = 0;
    // CSMTextSettings references the text character, not the font. Preview
    // its owner without mistaking this supplemental tag for the definition.
    let csm = tag.code == code::CSM_SETTINGS;
    let tag = if csm {
        let id = tag.char_id().ok_or_else(|| anyhow::anyhow!("CSMSettings has no text reference"))?;
        let text = s.tags.get(&id).copied().filter(|tag| {
            texts::STATIC_TEXT_TAG_CODES.contains(&tag.code) || tag.code == code::DEFINE_EDIT_TEXT
        }).ok_or_else(|| anyhow::anyhow!("Text #{id} referenced by CSMSettings is missing"))?;
        caption = format!("{caption} / {} #{id}", text.name());
        text
    } else {
        tag
    };
    if images::IMAGE_TAG_CODES.contains(&tag.code) {
        let image = images::decode_image_tag(tag.code, &tag.body, s.tables)?;
        let (w, h) = image.rgba.dimensions();
        return Ok(Preview {
            image: Some(render_image(bounded_bitmap(image.rgba))),
            caption: format!("{caption} / {w} × {h} px"),
            text,
            note,
            font_pages,
        });
    }
    let art = match tag.code {
        code::DEFINE_MORPH_SHAPE | code::DEFINE_MORPH_SHAPE2 => {
            note = Some("变形图形显示起始轮廓。".into());
            s.shape(tag)?
        }
        code::SHOW_FRAME | code::FRAME_LABEL => {
            let (tl, _) = frame_marker(swf, path)
                .ok_or_else(|| anyhow::anyhow!("Missing timeline for frame marker"))?;
            let count = frame_count(tl);
            let frame = position.min(count.saturating_sub(1));
            caption = format!("第 {} 帧 / {count}", (frame + 1).min(count));
            let art = s.timeline(tl, frame, 0);
            if !path.contains('/') {
                let (x, y, w, h) = area(swf.frame_rect);
                viewport = Some((x, y, w, h));
                if let Some(color) = swf.background_color() {
                    format!(
                        "<rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" fill=\"{}\"/>{art}",
                        color.css(255)
                    )
                } else {
                    art
                }
            } else {
                art
            }
        }
        code::DEFINE_SPRITE => {
            let tl = tag
                .sprite
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("Sprite has no timeline"))?;
            let count = frame_count(tl);
            caption = format!("{caption} / Frame {} of {count}", (position + 1).min(count));
            s.timeline(tl, position.min(count.saturating_sub(1)), 0)
        }
        code::DEFINE_TEXT | code::DEFINE_TEXT2 => {
            let (art, content) = s.static_text(tag)?;
            text = content;
            art
        }
        code::DEFINE_EDIT_TEXT => {
            let (art, content, bounds) = edit_text(tag)?;
            text = content;
            viewport = Some(bounds);
            note = Some("仅显示初始文本，不执行脚本。".into());
            art
        }
        code::DEFINE_FONT
        | code::DEFINE_FONT2
        | code::DEFINE_FONT3
        | code::DEFINE_FONT4
        | code::DEFINE_FONT_INFO
        | code::DEFINE_FONT_INFO2
        | code::DEFINE_FONT_NAME
        | code::DEFINE_FONT_ALIGN_ZONES => {
            let id = tag
                .char_id()
                .or_else(|| {
                    tag.body
                        .get(..2)
                        .map(|id| u16::from_le_bytes([id[0], id[1]]))
                })
                .unwrap_or(0);
            let font = s
                .font(id)
                .ok_or_else(|| anyhow::anyhow!("No embedded font outlines were decoded"))?;
            caption = format!(
                "{} / {} glyphs",
                if font.name.is_empty() {
                    tag.name()
                } else {
                    font.name.clone()
                },
                font.glyphs.len()
            );
            font_pages = font.glyphs.len().div_ceil(GLYPHS_PER_PAGE);
            if let Some(cff) = &font.cff {
                let cff = ttf_parser::cff::Table::parse(cff)
                    .ok_or_else(|| anyhow::anyhow!("CFF outlines could not be decoded"))?;
                caption = format!("{} / {} CFF glyphs", font.name, cff.number_of_glyphs());
                font_pages = usize::from(cff.number_of_glyphs()).div_ceil(GLYPHS_PER_PAGE);
                cff_grid(&cff, position)
            } else {
                font_grid(font, position)
            }
        }
        _ if shapes::SHAPE_TAG_CODES.contains(&tag.code) => s.shape(tag)?,
        _ => anyhow::bail!("No visual preview for this tag"),
    };
    if matches!(
        tag.code,
        code::DEFINE_SPRITE | code::SHOW_FRAME | code::FRAME_LABEL
    ) {
        note = Some(
            if s.omitted {
                "静态时间轴预览；部分不支持的对象未绘制。"
            } else {
                "静态时间轴预览；不执行脚本，不模拟 Flash 滤镜。"
            }
            .into(),
        );
    }
    if csm {
        note = Some("预览关联文本；不模拟 Flash 的文字抗锯齿设置。".into());
    }
    let svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"1\" height=\"1\"><defs>{}</defs>{art}</svg>", s.defs);
    // Timeline rasters dominate the cache during playback. At the default
    // viewport this still supersamples the frame while allowing more frames to fit.
    let timeline = matches!(
        tag.code,
        code::DEFINE_SPRITE | code::SHOW_FRAME | code::FRAME_LABEL
    );
    let max_edge = if timeline && detail {
        // Keep the playback supersampling for small frames, but retain the
        // stage's native pixels up to 1920 for large, paused compositions.
        viewport.map_or(1920., |(_, _, w, h)| w.max(h).clamp(704., 1920.))
    } else if timeline {
        704.
    } else {
        960.
    };
    let image = raster(&svg, viewport, max_edge)?;
    Ok(Preview {
        image,
        caption,
        text,
        note,
        font_pages,
    })
}

fn morph_start(tag: &Tag) -> anyhow::Result<shapes::DecodedShape> {
    use swfdec_core::{bitio::BitReader, types::Rgba};
    fn count(r: &mut BitReader<'_>) -> anyhow::Result<usize> {
        let n = r.u8()?;
        Ok(if n == 255 { r.u16()?.into() } else { n.into() })
    }
    fn fill(r: &mut BitReader<'_>) -> anyhow::Result<shapes::FillStyle> {
        let t = r.u8()?;
        let mut s = shapes::FillStyle {
            fill_style_type: t,
            color: Rgba {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            },
            gradient_matrix: None,
            gradient: None,
            bitmap_id: 0,
            bitmap_matrix: None,
        };
        match t {
            0 => {
                s.color = Rgba::read(r)?;
                Rgba::read(r)?;
            }
            0x10 | 0x12 | 0x13 => {
                s.gradient_matrix = Some(Matrix::read(r)?);
                Matrix::read(r)?;
                let flags = r.u8()?;
                let mut records = Vec::new();
                for _ in 0..(flags & 15) {
                    let ratio = r.u8()?;
                    let color = Rgba::read(r)?;
                    r.u8()?;
                    Rgba::read(r)?;
                    records.push(shapes::GradRecord { ratio, color });
                }
                let focal_point = if t == 0x13 {
                    let focal = f64::from(r.i16()?) / 256.;
                    r.i16()?;
                    Some(focal)
                } else {
                    None
                };
                s.gradient = Some(shapes::Gradient {
                    spread_mode: flags >> 6,
                    interpolation_mode: (flags >> 4) & 3,
                    records,
                    focal_point,
                });
            }
            0x40..=0x43 => {
                s.bitmap_id = r.u16()?;
                s.bitmap_matrix = Some(Matrix::read(r)?);
                Matrix::read(r)?;
            }
            _ => anyhow::bail!("Unknown morph fill style {t:#x}"),
        }
        Ok(s)
    }
    let mut r = BitReader::new(&tag.body);
    let char_id = r.u16()?;
    Rect::read(&mut r)?;
    Rect::read(&mut r)?;
    let second = tag.code == code::DEFINE_MORPH_SHAPE2;
    if second {
        Rect::read(&mut r)?;
        Rect::read(&mut r)?;
        r.u8()?;
    }
    let start_length = r.u32()? as usize;
    let bytes = r.read_bytes(start_length)?;
    let mut r = BitReader::new(bytes);
    let mut fills = Vec::new();
    for _ in 0..count(&mut r)? {
        fills.push(fill(&mut r)?);
    }
    let mut lines = Vec::new();
    for _ in 0..count(&mut r)? {
        let width = r.u16()?;
        r.u16()?;
        let filled = if second {
            r.ub(2)?;
            let join = r.ub(2)?;
            let filled = r.ub(1)? == 1;
            r.ub(11)?;
            if join == 2 {
                r.u16()?;
            }
            filled
        } else {
            false
        };
        let color = if filled {
            fill(&mut r)?.color
        } else {
            let color = Rgba::read(&mut r)?;
            Rgba::read(&mut r)?;
            color
        };
        lines.push(shapes::LineStyle {
            width,
            color,
            line_style2: None,
        });
    }
    let mut shape = shapes::read_shape(&mut r, if second { 4 } else { 3 })?;
    shape.fill_styles = fills;
    shape.line_styles = lines;
    Ok(shapes::DecodedShape {
        char_id,
        uses_non_scaling_strokes: false,
        uses_scaling_strokes: false,
        shape,
    })
}

fn cff_grid(cff: &ttf_parser::cff::Table<'_>, page: usize) -> String {
    #[derive(Default)]
    struct Path(String);
    impl ttf_parser::OutlineBuilder for Path {
        fn move_to(&mut self, x: f32, y: f32) {
            let _ = write!(self.0, "M{x} {}", -y);
        }
        fn line_to(&mut self, x: f32, y: f32) {
            let _ = write!(self.0, "L{x} {}", -y);
        }
        fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
            let _ = write!(self.0, "Q{x1} {} {x} {}", -y1, -y);
        }
        fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
            let _ = write!(self.0, "C{x1} {} {x2} {} {x} {}", -y1, -y2, -y);
        }
        fn close(&mut self) {
            self.0.push('Z');
        }
    }
    let mut art = String::new();
    let start = page.saturating_mul(GLYPHS_PER_PAGE);
    let end = (start + GLYPHS_PER_PAGE).min(usize::from(cff.number_of_glyphs()));
    for idx in start..end {
        let n = idx as u16;
        let cell = idx - start;
        let x = cell % 12 * 56;
        let y = cell / 12 * 56;
        let _ = write!(art, "<rect x=\"{x}\" y=\"{y}\" width=\"55\" height=\"55\" fill=\"#e9edf3\"/><text x=\"{}\" y=\"{}\" fill=\"#3c4a59\" font-size=\"9\">#{n}</text>", x+5, y+50);
        let mut path = Path::default();
        if let Ok(b) = cff.outline(ttf_parser::GlyphId(n), &mut path) {
            let scale = 35. / f32::from(b.width().max(b.height()).max(1));
            let left = x as f32 + 8. - f32::from(b.x_min) * scale;
            let top = y as f32 + 5. + f32::from(b.y_max) * scale;
            let _ = write!(art, "<path d=\"{}\" fill=\"#192436\" transform=\"translate({left} {top}) scale({scale})\"/>", path.0);
        }
    }
    art
}

#[cfg(test)]
mod tests {
    use super::*;
    use swfdec_core::bitio::BitWriter;

    fn tag(dst: &mut Vec<u8>, code: u16, data: &[u8]) {
        dst.extend_from_slice(&((code << 6) | data.len().min(63) as u16).to_le_bytes());
        if data.len() >= 63 {
            dst.extend_from_slice(&(data.len() as u32).to_le_bytes());
        }
        dst.extend_from_slice(data);
    }

    fn movie() -> Swf {
        let mut bytes = b"FWS\x0a\0\0\0\0".to_vec();
        let mut bits = BitWriter::new();
        bits.ub(5, 10);
        for n in [0, 400, 0, 400] {
            bits.sb(10, n);
        }
        bits.u16(24 * 256);
        bits.u16(2);
        bytes.extend(bits.into_vec());
        let rgba = image::RgbaImage::from_pixel(3, 2, image::Rgba([250, 30, 70, 128]));
        let mut bitmap = vec![1, 0];
        bitmap.extend(images::encode_png(&rgba).unwrap());
        tag(&mut bytes, code::DEFINE_BITS_JPEG2, &bitmap);

        let place = [2, 1, 0, 1, 0]; // PlaceObject2 HasCharacter, depth 1, id 1
        let mut sprite = vec![2, 0, 2, 0];
        tag(&mut sprite, code::PLACE_OBJECT2, &place);
        tag(&mut sprite, code::SHOW_FRAME, &[]);
        tag(&mut sprite, code::REMOVE_OBJECT2, &[1, 0]);
        tag(&mut sprite, code::SHOW_FRAME, &[]);
        tag(&mut sprite, code::END, &[]);
        tag(&mut bytes, code::DEFINE_SPRITE, &sprite);
        tag(&mut bytes, code::PLACE_OBJECT2, &[2, 1, 0, 2, 0]);
        tag(&mut bytes, code::SHOW_FRAME, &[]);
        tag(&mut bytes, code::SHOW_FRAME, &[]);
        tag(&mut bytes, code::END, &[]);
        let len = bytes.len() as u32;
        bytes[4..8].copy_from_slice(&len.to_le_bytes());
        Swf::parse(&bytes).unwrap()
    }

    #[test]
    #[ignore = "requires local Trove samples (TROVE_PREVIEW_FIXTURES)"]
    fn crafting_image_placement_without_a_class_name_resolves_its_bitmap() {
        let root = std::path::PathBuf::from(std::env::var_os("TROVE_PREVIEW_FIXTURES").unwrap());
        let swf = Swf::parse_owned(std::fs::read(root.join("crafting.swf")).unwrap()).unwrap();
        let scene = Scene::new(&swf);
        // This actual tag has HasImage set, no class string, and ID 66.
        let (placement, expected) = swf.timeline.tags.iter().filter_map(|tag| tag.sprite.as_ref())
            .flat_map(|timeline| &timeline.tags).find_map(|tag| {
                (tag.code == code::PLACE_OBJECT3 && tag.body.get(..6) == Some(&[6, 16, 1, 0, 66, 0]))
                    .then_some((tag, 66))
            }).unwrap();
        let decoded = preview_placement(placement, swf.header.version, &scene.tags).unwrap();
        assert_eq!(decoded.character_id, Some(expected));
        assert!(decoded.has_image);
        assert!(decoded.class_name.is_none());
        assert!(decoded.matrix.is_some());
    }

    #[test]
    fn bitmap_alpha_and_timeline_removal() {
        let swf = movie();
        let bitmap = build(&swf, "0", 0).unwrap().image.unwrap();
        assert_eq!(&bitmap.as_bytes(0).unwrap()[..4], [70, 30, 250, 128]);
        let sprite = build(&swf, "1", 0).unwrap().image.unwrap();
        assert!(sprite
            .as_bytes(0)
            .unwrap()
            .chunks_exact(4)
            .any(|p| p[2] > 220 && p[3] == 128));
        assert!(build(&swf, "1", 1).unwrap().image.is_none());
        assert!(build(&swf, "3", 0).unwrap().image.is_some());
        assert_eq!(timeline_position(&swf, "3"), Some((0, 2)));
        assert_eq!(timeline_position(&swf, "4"), Some((1, 2)));
        assert_eq!(timeline_position(&swf, "1/3"), Some((1, 2)));
        assert!(build(&swf, "3", 1).unwrap().image.is_none());
        assert!(build(&swf, "4", 0).unwrap().image.is_some());
    }

    #[test]
    #[ignore = "requires local Trove samples (TROVE_PREVIEW_FIXTURES)"]
    fn csm_settings_previews_its_text_without_shadowing_the_definition() {
        let root = std::path::PathBuf::from(std::env::var_os("TROVE_PREVIEW_FIXTURES").unwrap());
        let swf = Swf::parse_owned(std::fs::read(root.join("chat.swf")).unwrap()).unwrap();
        let scene = Scene::new(&swf);
        let mut painted = 0;
        for (index, settings) in swf.timeline.tags.iter().enumerate().filter(|(_, t)| {
            t.code == code::CSM_SETTINGS
        }) {
            let id = settings.char_id().unwrap();
            let text = scene.tags.get(&id).expect("settings should reference a definition");
            assert_ne!(text.code, code::CSM_SETTINGS);
            let text_index = swf.timeline.tags.iter().position(|t| std::ptr::eq(t, *text)).unwrap();
            let owner = build(&swf, &text_index.to_string(), 0).unwrap();
            let params = build(&swf, &index.to_string(), 0).unwrap();
            assert_eq!(owner.text, params.text);
            assert_eq!(params.font_pages, 0);
            assert_eq!(owner.image.as_ref().and_then(|im| im.as_bytes(0)),
                       params.image.as_ref().and_then(|im| im.as_bytes(0)));
            if owner.image.is_some() { painted += 1; }
        }
        assert!(painted > 0);
    }

    #[test]
    #[ignore = "requires local Trove samples (TROVE_PREVIEW_FIXTURES)"]
    fn chat_formats_html_and_atlas_keeps_native_width_when_paused() {
        let root = std::path::PathBuf::from(std::env::var_os("TROVE_PREVIEW_FIXTURES").unwrap());
        let movie = |name: &str| Swf::parse_owned(std::fs::read(root.join(name)).unwrap()).unwrap();
        let chat = movie("chat.swf");
        let text_index = chat.timeline.tags.iter().position(|tag| {
            tag.code == code::DEFINE_EDIT_TEXT && tag.char_id() == Some(75)
        }).unwrap();
        let text = build(&chat, &text_index.to_string(), 0).unwrap();
        assert_eq!(text.text, "0. Channel:");
        assert!(text.image.is_some(), "formatted text has visible pixels");
        let mut edit = texts::decode_edit_text(&chat.timeline.tags[text_index].body).unwrap();
        edit.initial_text = r##"<p align="right"><font size="18" color="#e64a00"><b>A&amp;B</b>&nbsp;<i>C</i></font><br><a href="https://example.invalid">D</a><img src="https://example.invalid"><script>ignored</script></p>"##.into();
        let (art, text) = flash_html::render(&edit, (0., 0., 100., 50.), 12., "#111111").unwrap();
        assert_eq!(text, "A&B\u{a0}C\nD");
        for needle in [r#"text-anchor="end""#, r#"font-size="18""#, r##"fill="#e64a00""##,
                       r#"font-weight="bold""#, r#"font-style="italic""#] {
            assert!(art.contains(needle), "missing {needle}");
        }
        assert!(!art.contains("example.invalid"));
        assert!(!art.contains("ignored"));
        edit.initial_text = "<p>unclosed font <b>still readable".into();
        let (_, text) = flash_html::render(&edit, (0., 0., 100., 50.), 12., "#111111").unwrap();
        assert_eq!(text, "unclosed font still readable");
        let chat_frame = chat.timeline.tags.iter().position(|t| t.code == code::SHOW_FRAME).unwrap();
        let chat_image = build(&chat, &chat_frame.to_string(), 0).unwrap().image.unwrap();
        // ChannelList #73 is placed with alphaMultTerm=0 in chat.swf. Do not
        // make it visible just because FFDec's static exporter shows it.
        let i = 4 * (560 * 704 + 128);
        assert_eq!(&chat_image.as_bytes(0).unwrap()[i..i+4], &[55, 44, 29, 255]);

        let atlas = movie("atlas.swf");
        let path = atlas.timeline.tags.iter().position(|t| t.code == code::SHOW_FRAME).unwrap().to_string();
        let playback = build(&atlas, &path, 0).unwrap().image.unwrap();
        let paused = build_with_detail(&atlas, &path, 0, true).unwrap().image.unwrap();
        assert_eq!(playback.size(0).width.0, 704);
        assert_eq!(paused.size(0).width.0, 1920);
        let mid = 4 * (540 * 1920 + 959);
        assert_eq!(&paused.as_bytes(0).unwrap()[mid..mid+4], &[71, 40, 19, 255]);
    }

    #[test]
    #[ignore = "requires local Trove samples (TROVE_PREVIEW_FIXTURES)"]
    fn real_trove_assets_render_pixels_in_all_six_categories() {
        fn walk(tl: &Timeline, prefix: &str, out: &mut Vec<(String, u16)>) {
            for (i, tag) in tl.tags.iter().enumerate() {
                let path = if prefix.is_empty() {
                    i.to_string()
                } else {
                    format!("{prefix}/{i}")
                };
                if available(tag.code) {
                    out.push((path.clone(), tag.code));
                }
                if let Some(sprite) = &tag.sprite {
                    walk(sprite, &path, out);
                }
            }
        }
        let source = std::path::PathBuf::from(std::env::var_os("TROVE_PREVIEW_FIXTURES").unwrap());
        let mut found = HashSet::new();
        for name in ["chat", "reticle", "atlas", "credits"] {
            let swf = Swf::parse_owned(std::fs::read(source.join(format!("{name}.swf"))).unwrap())
                .unwrap();
            let mut index = Vec::new();
            walk(&swf.timeline, "", &mut index);
            for (path, code) in index {
                let category = match code {
                    code::DEFINE_SPRITE => "sprite",
                    code::SHOW_FRAME if !path.contains('/') => "frame",
                    code::DEFINE_TEXT | code::DEFINE_TEXT2 | code::DEFINE_EDIT_TEXT => "text",
                    c if fonts::FONT_TAG_CODES.contains(&c) => "font",
                    c if images::IMAGE_TAG_CODES.contains(&c) => "image",
                    c if shapes::SHAPE_TAG_CODES.contains(&c) => "shape",
                    _ => continue,
                };
                if found.contains(category) {
                    continue;
                }
                let result = build(
                    &swf,
                    &path,
                    timeline_position(&swf, &path).map_or(0, |p| p.0),
                );
                if let Ok(p) = result {
                    if let Some(image) = p.image {
                        let pixels = image.as_bytes(0).unwrap();
                        if pixels.chunks_exact(4).any(|p| p[3] > 0) {
                            eprintln!(
                                "{category}: {name}/{path} {:?} {}",
                                image.size(0),
                                p.caption
                            );
                            found.insert(category);
                        }
                    }
                }
            }
        }
        assert_eq!(found.len(), 6, "{found:?}");
    }
}

type Point = (i64, i64);
#[derive(Clone, Copy)]
struct Edge {
    a: Point,
    b: Point,
    control: Option<Point>,
}

fn contours(edges: &[Edge], close: bool) -> String {
    let mut starts = HashMap::<Point, Vec<usize>>::new();
    for (i, edge) in edges.iter().enumerate().rev() {
        starts.entry(edge.a).or_default().push(i);
    }
    let mut used = vec![false; edges.len()];
    let mut out = String::new();
    let p = |(x, y): Point| (x as f64 / 20., y as f64 / 20.);
    for start in 0..edges.len() {
        if used[start] {
            continue;
        }
        let origin = edges[start].a;
        let (x, y) = p(origin);
        let _ = write!(out, "M{x} {y}");
        let mut next = start;
        loop {
            let edge = edges[next];
            used[next] = true;
            let (x, y) = p(edge.b);
            if let Some(c) = edge.control {
                let (cx, cy) = p(c);
                let _ = write!(out, "Q{cx} {cy} {x} {y}");
            } else {
                let _ = write!(out, "L{x} {y}");
            }
            if edge.b == origin {
                if close {
                    out.push('Z');
                }
                break;
            }
            let Some(candidates) = starts.get_mut(&edge.b) else {
                break;
            };
            let choice = loop {
                match candidates.pop() {
                    Some(i) if used[i] => continue,
                    other => break other,
                }
            };
            let Some(choice) = choice else { break };
            next = choice;
        }
    }
    out
}

fn rgb(color: swfdec_core::types::Rgba) -> String {
    format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b)
}

impl Scene<'_> {
    fn fill(&mut self, fill: &shapes::FillStyle, id: &str) -> (String, f64) {
        if let Some(g) = &fill.gradient {
            let transform = fill.gradient_matrix.unwrap_or(Matrix::IDENTITY).svg();
            let spread = match g.spread_mode {
                1 => "reflect",
                2 => "repeat",
                _ => "pad",
            };
            let typ = if fill.fill_style_type == shapes::FILL_LINEAR_GRADIENT {
                "linearGradient"
            } else {
                "radialGradient"
            };
            let bounds = if typ == "linearGradient" {
                "x1=\"-819.2\" x2=\"819.2\" y1=\"0\" y2=\"0\"".to_string()
            } else {
                format!(
                    "cx=\"0\" cy=\"0\" r=\"819.2\" fx=\"{}\" fy=\"0\"",
                    g.focal_point.unwrap_or(0.).clamp(-0.99, 0.99) * 819.2
                )
            };
            let _ = write!(self.defs, "<{typ} id=\"{id}\" gradientUnits=\"userSpaceOnUse\" gradientTransform=\"{transform}\" spreadMethod=\"{spread}\" {bounds}>");
            for stop in &g.records {
                let _ = write!(
                    self.defs,
                    "<stop offset=\"{}\" stop-color=\"{}\" stop-opacity=\"{}\"/>",
                    f64::from(stop.ratio) / 255.,
                    rgb(stop.color),
                    f64::from(stop.color.a) / 255.
                );
            }
            let _ = write!(self.defs, "</{typ}>");
            return (format!("url(#{id})"), 1.);
        }
        if (0x40..=0x43).contains(&fill.fill_style_type) {
            if let Some((w, h)) = self.image_def(fill.bitmap_id) {
                let matrix = fill.bitmap_matrix.unwrap_or(Matrix::IDENTITY).svg();
                let bmp = fill.bitmap_id;
                let _ = write!(self.defs, "<pattern id=\"{id}\" patternUnits=\"userSpaceOnUse\" patternTransform=\"{matrix} scale(0.05)\" width=\"{w}\" height=\"{h}\"><use href=\"#i{bmp}\"/></pattern>");
                return (format!("url(#{id})"), 1.);
            }
            self.omitted = true;
            return ("none".into(), 1.);
        }
        (rgb(fill.color), f64::from(fill.color.a) / 255.)
    }

    fn shape_content(&mut self, shape: &shapes::DecodedShape) -> String {
        use shapes::ShapeRecord::*;
        let mut fills: Vec<_> = shape.shape.fill_styles.iter().collect();
        let mut strokes: Vec<_> = shape.shape.line_styles.iter().collect();
        let mut fill_paths = BTreeMap::<usize, Vec<Edge>>::new();
        let mut stroke_paths = BTreeMap::<usize, Vec<Edge>>::new();
        let mut fill_base = 0;
        let mut stroke_base = 0;
        let (mut left, mut right, mut line) = (None, None, None);
        let mut cursor = (0i64, 0i64);
        let index = |base, n| {
            if n == 0 {
                None
            } else {
                Some(base + n as usize - 1)
            }
        };
        for record in &shape.shape.records {
            let edge = match record {
                End => break,
                StyleChange(s) => {
                    if let Some((x, y)) = s.move_to {
                        cursor = (x.into(), y.into());
                    }
                    if let Some(n) = s.fill_style0 {
                        left = index(fill_base, n);
                    }
                    if let Some(n) = s.fill_style1 {
                        right = index(fill_base, n);
                    }
                    if let Some(n) = s.line_style {
                        line = index(stroke_base, n);
                    }
                    if let Some(arrays) = &s.new_styles {
                        fill_base = fills.len();
                        stroke_base = strokes.len();
                        fills.extend(&arrays.fill_styles);
                        strokes.extend(&arrays.line_styles);
                    }
                    continue;
                }
                StraightEdge { delta_x, delta_y } => Edge {
                    a: cursor,
                    b: (
                        cursor.0 + i64::from(*delta_x),
                        cursor.1 + i64::from(*delta_y),
                    ),
                    control: None,
                },
                CurvedEdge {
                    control_delta_x,
                    control_delta_y,
                    anchor_delta_x,
                    anchor_delta_y,
                } => {
                    let c = (
                        cursor.0 + i64::from(*control_delta_x),
                        cursor.1 + i64::from(*control_delta_y),
                    );
                    Edge {
                        a: cursor,
                        b: (
                            c.0 + i64::from(*anchor_delta_x),
                            c.1 + i64::from(*anchor_delta_y),
                        ),
                        control: Some(c),
                    }
                }
            };
            cursor = edge.b;
            if left != right {
                if let Some(i) = left {
                    fill_paths.entry(i).or_default().push(Edge {
                        a: edge.b,
                        b: edge.a,
                        control: edge.control,
                    });
                }
                if let Some(i) = right {
                    fill_paths.entry(i).or_default().push(edge);
                }
            }
            if let Some(i) = line {
                stroke_paths.entry(i).or_default().push(edge);
            }
        }
        let mut out = String::new();
        let id = shape.char_id;
        for (n, edges) in fill_paths {
            if let Some(fill) = fills.get(n) {
                let path = contours(&edges, true);
                let fill_id = format!("s{id}f{n}");
                if matches!(
                    fill.fill_style_type,
                    shapes::FILL_CLIPPED_BITMAP | shapes::FILL_NON_SMOOTHED_CLIPPED
                ) {
                    let bmp = fill.bitmap_id;
                    if self.image_def(bmp).is_some() {
                        // Clip instead of tiling: a scaled pattern may allocate a much
                        // larger intermediate than the visible part of the bitmap.
                        let transform = fill.bitmap_matrix.unwrap_or(Matrix::IDENTITY).svg();
                        let _ = write!(
                            self.defs,
                            "<clipPath id=\"{fill_id}\"><path d=\"{path}\"/></clipPath>"
                        );
                        let _ = write!(out, "<g clip-path=\"url(#{fill_id})\"><use href=\"#i{bmp}\" transform=\"{transform} scale(0.05)\"/></g>");
                    } else {
                        self.omitted = true;
                    }
                    continue;
                }
                let (color, opacity) = self.fill(fill, &fill_id);
                let _ = write!(
                    out,
                    "<path d=\"{path}\" fill=\"{color}\" fill-opacity=\"{opacity}\"/>"
                );
            }
        }
        for (n, edges) in stroke_paths {
            if let Some(line) = strokes.get(n) {
                let width = (f64::from(line.width) / 20.).max(0.05);
                let (color, opacity) =
                    if let Some(fill) = line.line_style2.as_ref().and_then(|s| s.fill.as_ref()) {
                        self.fill(fill, &format!("s{id}l{n}"))
                    } else {
                        (rgb(line.color), f64::from(line.color.a) / 255.)
                    };
                let _ = write!(out, "<path d=\"{}\" fill=\"none\" stroke=\"{color}\" stroke-opacity=\"{opacity}\" stroke-width=\"{width}\" stroke-linejoin=\"round\"/>", contours(&edges, false));
            }
        }
        out
    }
}
