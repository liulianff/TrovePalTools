//! Headless SWF session. Indexing, preview and exports share the same root ABC set.
mod doabc;
mod project;
mod patch;
pub mod recorder;
mod writeback;
mod svg;

use std::sync::{Arc, OnceLock};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
use swfdec_abc::Abc;
pub use swfdec_as3::classgen::As3Engine as Engine;
use swfdec_as3::classgen::{
    render_abc_sources, render_source_matching, source_paths, SwfMovieMetadata,
};
use swfdec_core::{
    buttons::decode_button_tag,
    fonts::{decode_font_tag, font23_name},
    images::{decode_image_tag, encode_png, ImageKind},
    placeobject::decode_place_tag,
    swf::Swf,
    tags::{code, tag_name},
    texts::{decode_edit_text, decode_text_tag},
};

fn label_for_tag(tag_code: u16) -> &'static str {
    tag_name(tag_code).unwrap_or("Unknown")
}

type Result<T> = std::result::Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
pub const MAX_BYTES: usize = 256 << 20;

#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct Source {
    pub path: String,
    pub tag: usize,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum AssetKind {
    Image,
    Sprite,
    Shape,
    Button,
    Sound,
    Font,
    Text,
    Binary,
}

impl AssetKind {
    pub fn folder(self) -> &'static str {
        match self {
            Self::Image => "images",
            Self::Sprite => "sprites",
            Self::Shape => "shapes",
            Self::Button => "buttons",
            Self::Sound => "sounds",
            Self::Font => "fonts",
            Self::Text => "texts",
            Self::Binary => "binary",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct AssetInfo {
    pub id: u16,
    pub kind: AssetKind,
    pub name: Option<String>,
    pub tag: usize,
    pub tag_code: u16,
    pub byte_len: usize,
}

impl AssetInfo {
    pub fn label(&self) -> String {
        match &self.name {
            Some(n) if !n.is_empty() => format!("#{} {n}", self.id),
            _ => format!("#{} {}", self.id, label_for_tag(self.tag_code)),
        }
    }
}

pub enum AssetPreview {
    Image {
        width: u32,
        height: u32,
        ext: &'static str,
        has_alpha: bool,
        bytes: Vec<u8>,
        byte_len: usize,
    },
    Text {
        text: String,
    },
}

pub enum ThumbnailPreview {
    Rgba {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        ext: &'static str,
        has_alpha: bool,
        byte_len: usize,
    },
    Svg {
        width: u32,
        height: u32,
        bytes: Vec<u8>,
        byte_len: usize,
    },
}

#[derive(Clone)]
pub struct Document {
    swf: Arc<Swf>,
    abcs: Arc<Vec<(usize, Abc)>>,
    symbol_names: Arc<BTreeMap<u16, String>>,
    font_codes: Arc<OnceLock<BTreeMap<u16, Vec<u16>>>>,
    info_line: String,
    metadata: SwfMovieMetadata,
    pub name: String,
    pub engine: Engine,
    pub files: Vec<Source>,
    pub assets: Vec<AssetInfo>,
    pub warnings: Vec<String>,
    invalid_abc: bool,
}
#[derive(Clone, Copy)]
pub enum Output {
    Source,
    All,
    /// One independent AS3 root per timeline ABC, plus doabc.json.
    ByDoAbc,
    /// Build verified libraries with the DoABC sources as one atomic export.
    Project,
    Fla(bool),
    Xfl(bool),
}
pub struct Preview {
    pub text: String,
    pub diagnostics: String,
}

fn safe(path: &str) -> Result<()> {
    for part in path.split('/') {
        let base = part.split('.').next().unwrap_or("").trim().to_uppercase();
        if part.is_empty()
            || part.ends_with([' ', '.'])
            || part.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
            || part.chars().any(char::is_control)
            || matches!(
                base.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            )
            || (base.starts_with("COM") || base.starts_with("LPT"))
                && base.chars().count() == 4
                && base.ends_with(|c: char| c.is_numeric())
        {
            return Err(format!("Invalid export path: {path:?}"));
        }
    }
    Ok(())
}

fn read_u16_le(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(off..off + 2)?.try_into().ok()?))
}

fn read_cstr(b: &[u8], off: usize) -> Option<(String, usize)> {
    let end = b.get(off..)?.iter().position(|&c| c == 0)?;
    let s = String::from_utf8_lossy(&b[off..off + end]).into_owned();
    Some((s, off + end + 1))
}

fn symbol_names(swf: &Swf) -> BTreeMap<u16, String> {
    let mut map = BTreeMap::new();
    for tag in &swf.timeline.tags {
        if !matches!(tag.code, code::SYMBOL_CLASS | code::EXPORT_ASSETS) {
            continue;
        }
        let body = &tag.body;
        let Some(count) = read_u16_le(body, 0) else {
            continue;
        };
        let mut off = 2;
        for _ in 0..count {
            let Some(id) = read_u16_le(body, off) else {
                break;
            };
            off += 2;
            let Some((name, next)) = read_cstr(body, off) else {
                break;
            };
            off = next;
            if id != 0 && !name.is_empty() {
                map.entry(id).or_insert(name);
            }
        }
    }
    map
}

fn classify_asset(tag_code: u16) -> Option<AssetKind> {
    match tag_code {
        code::DEFINE_BITS
        | code::DEFINE_BITS_JPEG2
        | code::DEFINE_BITS_JPEG3
        | code::DEFINE_BITS_JPEG4
        | code::DEFINE_BITS_LOSSLESS
        | code::DEFINE_BITS_LOSSLESS2 => Some(AssetKind::Image),
        code::DEFINE_SPRITE => Some(AssetKind::Sprite),
        code::DEFINE_SHAPE
        | code::DEFINE_SHAPE2
        | code::DEFINE_SHAPE3
        | code::DEFINE_SHAPE4 => Some(AssetKind::Shape),
        code::DEFINE_BUTTON | code::DEFINE_BUTTON2 => Some(AssetKind::Button),
        code::DEFINE_SOUND => Some(AssetKind::Sound),
        code::DEFINE_FONT | code::DEFINE_FONT2 | code::DEFINE_FONT3 | code::DEFINE_FONT4 => {
            Some(AssetKind::Font)
        }
        code::DEFINE_TEXT | code::DEFINE_TEXT2 | code::DEFINE_EDIT_TEXT => Some(AssetKind::Text),
        code::DEFINE_BINARY_DATA => Some(AssetKind::Binary),
        _ => None,
    }
}

fn index_assets(swf: &Swf, names: &BTreeMap<u16, String>) -> Vec<AssetInfo> {
    let mut assets = Vec::new();
    for (tag_idx, tag) in swf.timeline.tags.iter().enumerate() {
        let Some(kind) = classify_asset(tag.code) else {
            continue;
        };
        let Some(id) = read_u16_le(&tag.body, 0) else {
            continue;
        };
        assets.push(AssetInfo {
            id,
            kind,
            name: names.get(&id).cloned(),
            tag: tag_idx,
            tag_code: tag.code,
            byte_len: tag.body.len(),
        });
    }
    assets.sort_by_key(|a| (a.kind, a.id));
    assets
}

/// Preview opaque resources without hiding decode errors for recognized containers.
pub fn binary_preview(bytes: &[u8]) -> Option<String> {
    if !(8..=MAX_BYTES).contains(&bytes.len())
        || swfdec_core::container::is_signature([bytes[0], bytes[1], bytes[2]])
    {
        return None;
    }
    Some(format_hex_dump(bytes, 4096))
}

#[test]
fn binary_preview_is_bounded_and_keeps_movie_errors() {
    assert!(binary_preview(b"short").is_none());
    assert!(binary_preview(b"CWSbroken").is_none());
    assert!(binary_preview(b"CFXbroken").is_none());
    let dump = binary_preview(&[0xff; 8192]).unwrap();
    assert!(dump.contains("00000ff0  ff"));
    assert!(!dump.contains("00001000  ff"));
}

fn format_hex_dump(data: &[u8], limit: usize) -> String {
    let slice = &data[..data.len().min(limit)];
    let mut out = String::new();
    for (row, chunk) in slice.chunks(16).enumerate() {
        out.push_str(&format!("{:08x}  ", row * 16));
        for i in 0..16 {
            if let Some(b) = chunk.get(i) {
                out.push_str(&format!("{b:02x} "));
            } else {
                out.push_str("   ");
            }
            if i == 7 {
                out.push(' ');
            }
        }
        out.push_str(" |");
        for &b in chunk {
            out.push(if b.is_ascii_graphic() || b == b' ' {
                b as char
            } else {
                '.'
            });
        }
        out.push_str("|\n");
    }
    if data.len() > limit {
        out.push_str(&format!("… ({} bytes total)\n", data.len()));
    }
    out
}

fn build_info_line(metadata: &SwfMovieMetadata, file_count: usize, assets: &[AssetInfo]) -> String {
    let images = assets.iter().filter(|a| a.kind == AssetKind::Image).count();
    let sprites = assets.iter().filter(|a| a.kind == AssetKind::Sprite).count();
    let mut parts = vec![
        format!("{} × {}", metadata.width, metadata.height),
        format!("{} fps", metadata.frame_rate),
        format!("{file_count} AS3"),
    ];
    if images > 0 {
        parts.push(format!("{images} IMG"));
    }
    if sprites > 0 {
        parts.push(format!("{sprites} SPR"));
    }
    parts.join(" · ")
}

impl Document {
    pub fn open(name: String, bytes: Vec<u8>, engine: Engine) -> Result<Self> {
        if bytes.len() > MAX_BYTES
            || bytes
                .get(4..8)
                .is_some_and(|n| u32::from_le_bytes(n.try_into().unwrap()) as usize > MAX_BYTES)
        {
            return Err("SWF exceeds 256 MiB".into());
        }
        let swf = Swf::parse_owned(bytes).map_err(err)?;
        let mut warnings = swf.warnings.clone();
        let mut abcs = vec![];
        let mut invalid_abc = false;
        for (tag, t) in swf.timeline.tags.iter().enumerate() {
            let data = match t.code {
                code::DO_ABC => Some(&t.body[..]),
                code::DO_ABC2 => t
                    .body
                    .get(4..)
                    .and_then(|b| b.iter().position(|&v| v == 0).map(|i| &b[i + 1..])),
                _ => continue,
            };
            match data
                .ok_or_else(|| "Invalid header".to_string())
                .and_then(|v| Abc::parse(v).map_err(err))
            {
                Ok(abc) => abcs.push((tag, abc)),
                Err(e) => {
                    invalid_abc = true;
                    warnings.push(format!("ABC {tag}: {e}"))
                }
            }
        }
        let metadata = SwfMovieMetadata {
            document_class: swf.document_class(),
            width: swf.frame_rect.width_px().round() as i32,
            height: swf.frame_rect.height_px().round() as i32,
            background_color: swf.background_color().map(|c| (c.r, c.g, c.b)),
            frame_rate: swf.frame_rate,
        };
        let names = symbol_names(&swf);
        let assets = index_assets(&swf, &names);
        let mut doc = Self {
            swf: Arc::new(swf),
            symbol_names: Arc::new(names),
            font_codes: Arc::new(OnceLock::new()),
            info_line: String::new(),
            metadata,
            abcs: Arc::new(abcs),
            name,
            engine,
            files: vec![],
            assets,
            warnings,
            invalid_abc,
        };
        doc.index(engine);
        Ok(doc)
    }
    pub fn index(&mut self, engine: Engine) {
        self.engine = engine;
        self.files.clear();
        for (tag, abc) in self.abcs.iter() {
            self.files.extend(
                source_paths(abc, engine)
                    .into_iter()
                    .map(|path| Source { tag: *tag, path }),
            );
        }
        self.files.sort();
        self.info_line = build_info_line(&self.metadata, self.files.len(), &self.assets);
    }
    pub fn info(&self) -> &str {
        &self.info_line
    }

    fn font_codes(&self) -> &BTreeMap<u16, Vec<u16>> {
        self.font_codes.get_or_init(|| {
            let mut map: BTreeMap<u16, Vec<u16>> = BTreeMap::new();
            for t in &self.swf.timeline.tags {
                if matches!(t.code, code::DEFINE_FONT2 | code::DEFINE_FONT3) {
                    if let Ok(f) = decode_font_tag(t.code, &t.body, self.swf.header.version) {
                        map.insert(f.char_id, f.codes);
                    }
                }
            }
            map
        })
    }

    /// Returns decoded RGBA pixels (or SVG bytes) directly for gallery
    /// thumbnails without re-encoding or decoding raw JPEG/PNG bytes twice.
    pub fn preview_thumbnail(&self, asset: &AssetInfo) -> Result<Option<ThumbnailPreview>> {
        let tag = self
            .swf
            .timeline
            .tags
            .get(asset.tag)
            .ok_or_else(|| format!("Tag {} not found", asset.tag))?;
        match asset.kind {
            AssetKind::Image => {
                let jpeg_tables = self.swf.timeline.tags[..asset.tag]
                    .iter()
                    .rev()
                    .find(|t| t.code == code::JPEG_TABLES)
                    .map(|t| t.body.as_slice());
                let decoded = decode_image_tag(tag.code, &tag.body, jpeg_tables).map_err(err)?;
                let ext = match decoded.kind {
                    ImageKind::Jpeg if decoded.has_alpha => ".png",
                    ImageKind::Jpeg if !decoded.raw.is_empty() => ".jpg",
                    ImageKind::Gif if !decoded.raw.is_empty() => ".gif",
                    _ => ".png",
                };
                let byte_len = if decoded.raw.is_empty() || (matches!(decoded.kind, ImageKind::Jpeg) && decoded.has_alpha) {
                    asset.byte_len
                } else {
                    decoded.raw.len()
                };
                let width = decoded.rgba.width();
                let height = decoded.rgba.height();
                Ok(Some(ThumbnailPreview::Rgba {
                    width,
                    height,
                    rgba: decoded.rgba.into_raw(),
                    ext,
                    has_alpha: decoded.has_alpha,
                    byte_len,
                }))
            }
            AssetKind::Shape => Ok(svg::render_shape_svg(&self.swf, asset.id).map(
                |(width, height, bytes)| ThumbnailPreview::Svg {
                    width,
                    height,
                    byte_len: bytes.len(),
                    bytes,
                },
            )),
            AssetKind::Sprite => Ok(svg::render_sprite_svg(&self.swf, asset.id).map(
                |(width, height, bytes)| ThumbnailPreview::Svg {
                    width,
                    height,
                    byte_len: bytes.len(),
                    bytes,
                },
            )),
            _ => Ok(None),
        }
    }

    pub fn preview_asset(&self, asset: &AssetInfo) -> Result<AssetPreview> {
        let tag = self
            .swf
            .timeline
            .tags
            .get(asset.tag)
            .ok_or_else(|| format!("Tag {} not found", asset.tag))?;
        match asset.kind {
            AssetKind::Image => {
                let jpeg_tables = self.swf.timeline.tags[..asset.tag]
                    .iter()
                    .rev()
                    .find(|t| t.code == code::JPEG_TABLES)
                    .map(|t| t.body.as_slice());
                let decoded = decode_image_tag(tag.code, &tag.body, jpeg_tables).map_err(err)?;
                let (ext, bytes) = match decoded.kind {
                    ImageKind::Jpeg if decoded.has_alpha => {
                        (".png", encode_png(&decoded.rgba).map_err(err)?)
                    }
                    ImageKind::Jpeg if !decoded.raw.is_empty() => (".jpg", decoded.raw),
                    ImageKind::Gif if !decoded.raw.is_empty() => (".gif", decoded.raw),
                    ImageKind::Png if !decoded.raw.is_empty() => (".png", decoded.raw),
                    _ => (".png", encode_png(&decoded.rgba).map_err(err)?),
                };
                Ok(AssetPreview::Image {
                    width: decoded.rgba.width(),
                    height: decoded.rgba.height(),
                    ext,
                    has_alpha: decoded.has_alpha,
                    byte_len: bytes.len(),
                    bytes,
                })
            }
            AssetKind::Shape => {
                if let Some((width, height, bytes)) = svg::render_shape_svg(&self.swf, asset.id) {
                    return Ok(AssetPreview::Image {
                        width,
                        height,
                        ext: ".svg",
                        has_alpha: true,
                        byte_len: bytes.len(),
                        bytes,
                    });
                }
                let text = format!(
                    "// Shape #{id} ({name})\n// Tag: {tag_name} · {len} bytes (empty or unsupported geometry)\n\n{hex}",
                    id = asset.id,
                    name = asset.name.as_deref().unwrap_or("unnamed"),
                    tag_name = label_for_tag(tag.code),
                    len = tag.body.len(),
                    hex = format_hex_dump(&tag.body, 2048),
                );
                Ok(AssetPreview::Text { text })
            }
            AssetKind::Sprite => {
                if let Some((width, height, bytes)) = svg::render_sprite_svg(&self.swf, asset.id) {
                    return Ok(AssetPreview::Image {
                        width,
                        height,
                        ext: ".svg",
                        has_alpha: true,
                        byte_len: bytes.len(),
                        bytes,
                    });
                }
                let names = self.symbol_names.as_ref();
                let frame_count = read_u16_le(&tag.body, 2).unwrap_or(0);
                let mut text = format!(
                    "// Sprite #{id} ({name})\n// Tag: {tag_name} · {len} bytes · {frame_count} frame(s)\n\n",
                    id = asset.id,
                    name = asset.name.as_deref().unwrap_or("unnamed"),
                    tag_name = label_for_tag(tag.code),
                    len = tag.body.len(),
                );
                if let Some(sub_tags) = tag.body.get(4..) {
                    let sub = swfdec_core::tags::Timeline::parse(sub_tags);
                    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
                    let mut frame = 1usize;
                    let mut timeline_lines = Vec::new();
                    for t in &sub.tags {
                        *counts.entry(label_for_tag(t.code)).or_default() += 1;
                        match t.code {
                            code::SHOW_FRAME => frame += 1,
                            code::PLACE_OBJECT
                            | code::PLACE_OBJECT2
                            | code::PLACE_OBJECT3 => {
                                if let Ok(p) =
                                    decode_place_tag(t.code, &t.body, self.swf.header.version)
                                {
                                    let cid = p.character_id.map(|c| {
                                        match names.get(&c) {
                                            Some(n) => format!("#{c} ({n})"),
                                            None => format!("#{c}"),
                                        }
                                    });
                                    let inst = p.name.as_deref().unwrap_or("");
                                    let target = cid.unwrap_or_else(|| "modify".into());
                                    if timeline_lines.len() < 120 {
                                        if inst.is_empty() {
                                            timeline_lines.push(format!(
                                                "  [F{frame}] Place depth={} -> {target}",
                                                p.depth
                                            ));
                                        } else {
                                            timeline_lines.push(format!(
                                                "  [F{frame}] Place depth={} -> {target} as \"{inst}\"",
                                                p.depth
                                            ));
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    text.push_str(&format!("// Inner tags: {}\n", sub.tags.len()));
                    for (name, count) in counts {
                        text.push_str(&format!("  {name}: {count}\n"));
                    }
                    if !timeline_lines.is_empty() {
                        text.push_str("\n// Timeline placements\n");
                        for line in timeline_lines {
                            text.push_str(&line);
                            text.push('\n');
                        }
                    }
                }
                Ok(AssetPreview::Text { text })
            }
            AssetKind::Text => {
                if tag.code == code::DEFINE_EDIT_TEXT {
                    if let Ok(et) = decode_edit_text(&tag.body) {
                        let w = et.bounds.width_px();
                        let h = et.bounds.height_px();
                        let mut flags = Vec::new();
                        if et.html { flags.push("html"); }
                        if et.multiline { flags.push("multiline"); }
                        if et.word_wrap { flags.push("wordWrap"); }
                        if et.read_only { flags.push("readOnly"); }
                        if et.password { flags.push("password"); }
                        if et.auto_size { flags.push("autoSize"); }
                        if et.no_select { flags.push("noSelect"); }
                        if et.border { flags.push("border"); }
                        let mut text = format!(
                            "// EditText #{id} ({name})\n// Bounds: {w:.1} × {h:.1} px · Font #{font_id} ({font_class}) · Size: {size:.1} px\n// Color: #{r:02x}{g:02x}{b:02x}{a:02x} · Flags: {flags}\n",
                            id = asset.id,
                            name = asset.name.as_deref().unwrap_or("unnamed"),
                            font_id = et.font_id,
                            font_class = if et.font_class.is_empty() { "-" } else { &et.font_class },
                            size = et.font_height as f32 / 20.0,
                            r = et.text_color.r,
                            g = et.text_color.g,
                            b = et.text_color.b,
                            a = et.text_color.a,
                            flags = if flags.is_empty() { "-".into() } else { flags.join(", ") },
                        );
                        if !et.variable_name.is_empty() {
                            text.push_str(&format!("// Variable: {}\n", et.variable_name));
                        }
                        text.push('\n');
                        if !et.initial_text.is_empty() {
                            text.push_str(&et.initial_text);
                            text.push('\n');
                        } else {
                            text.push_str("// (empty initial text)\n");
                        }
                        return Ok(AssetPreview::Text { text });
                    }
                } else if let Ok(dt) = decode_text_tag(tag.code, &tag.body) {
                    let font_codes = self.font_codes();
                    let mut text = format!(
                        "// StaticText #{id} ({name})\n// Bounds: {w:.1} × {h:.1} px · Runs: {runs}\n\n",
                        id = asset.id,
                        name = asset.name.as_deref().unwrap_or("unnamed"),
                        w = dt.bounds.width_px(),
                        h = dt.bounds.height_px(),
                        runs = dt.records.len(),
                    );
                    let mut cur_font = 0u16;
                    for (ix, rec) in dt.records.iter().enumerate() {
                        if rec.font_id != 0 {
                            cur_font = rec.font_id;
                        }
                        let decoded: String = if let Some(codes) = font_codes.get(&cur_font) {
                            rec.glyphs
                                .iter()
                                .filter_map(|&(gi, _)| codes.get(gi as usize).copied())
                                .filter_map(|c| char::from_u32(c as u32))
                                .collect()
                        } else {
                            format!("<{} glyphs, font #{cur_font}>", rec.glyphs.len())
                        };
                        text.push_str(&format!(
                            "  [{ix}] font=#{cur_font} h={:.1}px: {decoded}\n",
                            rec.text_height as f32 / 20.0
                        ));
                    }
                    return Ok(AssetPreview::Text { text });
                }
                let text = format!(
                    "// Text #{id} ({name})\n// Tag: {tag_name} · {len} bytes\n\n{hex}",
                    id = asset.id,
                    name = asset.name.as_deref().unwrap_or("unnamed"),
                    tag_name = label_for_tag(tag.code),
                    len = tag.body.len(),
                    hex = format_hex_dump(&tag.body, 2048),
                );
                Ok(AssetPreview::Text { text })
            }
            AssetKind::Font => {
                match decode_font_tag(tag.code, &tag.body, self.swf.header.version) {
                    Ok(font) => {
                        let sample: String = font
                            .codes
                            .iter()
                            .take(256)
                            .filter_map(|&c| char::from_u32(c as u32))
                            .collect();
                        let mut text = format!(
                            "// Font #{id} ({name})\n// Tag: {tag_name} · {len} bytes\n// Font Name: {fname}\n// Glyphs: {glyphs} · Layout: {layout} · Scale20: {scale}\n",
                            id = asset.id,
                            name = asset.name.as_deref().unwrap_or("unnamed"),
                            tag_name = label_for_tag(tag.code),
                            len = tag.body.len(),
                            fname = if font.name.is_empty() { "(unnamed)" } else { &font.name },
                            glyphs = font.codes.len(),
                            layout = font.has_layout,
                            scale = font.scale_20,
                        );
                        if !sample.is_empty() {
                            text.push_str(&format!("\n// Sample characters (first {}):\n{sample}\n", sample.chars().count()));
                        }
                        Ok(AssetPreview::Text { text })
                    }
                    Err(_) => {
                        let fname = if matches!(tag.code, code::DEFINE_FONT2 | code::DEFINE_FONT3) {
                            font23_name(&tag.body)
                        } else {
                            String::new()
                        };
                        let text = format!(
                            "// Font #{id} ({name})\n// Tag: {tag_name} · {len} bytes\n// Font Name: {fname}\n\n{hex}",
                            id = asset.id,
                            name = asset.name.as_deref().unwrap_or("unnamed"),
                            tag_name = label_for_tag(tag.code),
                            len = tag.body.len(),
                            fname = if fname.is_empty() { "(unnamed)" } else { &fname },
                            hex = format_hex_dump(&tag.body, 1024),
                        );
                        Ok(AssetPreview::Text { text })
                    }
                }
            }
            AssetKind::Button => {
                if let Ok(btn) = decode_button_tag(tag.code, &tag.body, self.swf.header.version) {
                    let names = self.symbol_names.as_ref();
                    let mut text = format!(
                        "// Button #{id} ({name})\n// Tag: {tag_name} · {len} bytes · Records: {n}\n\n",
                        id = asset.id,
                        name = asset.name.as_deref().unwrap_or("unnamed"),
                        tag_name = label_for_tag(tag.code),
                        len = tag.body.len(),
                        n = btn.records.len(),
                    );
                    for rec in &btn.records {
                        let mut st = Vec::new();
                        if rec.states & 1 != 0 { st.push("Up"); }
                        if rec.states & 2 != 0 { st.push("Over"); }
                        if rec.states & 4 != 0 { st.push("Down"); }
                        if rec.states & 8 != 0 { st.push("Hit"); }
                        let target = match names.get(&rec.character_id) {
                            Some(n) => format!("#{} ({n})", rec.character_id),
                            None => format!("#{}", rec.character_id),
                        };
                        text.push_str(&format!(
                            "  [{}] depth={} -> {target}\n",
                            st.join("|"),
                            rec.place_depth
                        ));
                    }
                    return Ok(AssetPreview::Text { text });
                }
                let text = format!(
                    "// Button #{id} ({name})\n// Tag: {tag_name} · {len} bytes\n\n{hex}",
                    id = asset.id,
                    name = asset.name.as_deref().unwrap_or("unnamed"),
                    tag_name = label_for_tag(tag.code),
                    len = tag.body.len(),
                    hex = format_hex_dump(&tag.body, 1024),
                );
                Ok(AssetPreview::Text { text })
            }
            AssetKind::Sound => {
                let flags = tag.body.get(2).copied().unwrap_or(0);
                let fmt = match (flags >> 4) & 0x0f {
                    0 => "Uncompressed (NE)",
                    1 => "ADPCM",
                    2 => "MP3",
                    3 => "Uncompressed (LE)",
                    4 => "Nellymoser 16kHz",
                    5 => "Nellymoser 8kHz",
                    6 => "Nellymoser",
                    11 => "Speex",
                    _ => "Unknown",
                };
                let rate_hz = match (flags >> 2) & 0x03 {
                    0 => 5512.5,
                    1 => 11025.0,
                    2 => 22050.0,
                    _ => 44100.0,
                };
                let bits = if (flags & 0x02) != 0 { 16 } else { 8 };
                let channels = if (flags & 0x01) != 0 { "Stereo" } else { "Mono" };
                let sample_count = tag
                    .body
                    .get(3..7)
                    .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                    .unwrap_or(0);
                let duration_sec = sample_count as f64 / rate_hz;
                let text = format!(
                    "// Sound #{id} ({name})\n// Tag: {tag_name} · {len} bytes\n// Format: {fmt}\n// Sample Rate: {rate_hz:.1} Hz · {bits}-bit · {channels}\n// Samples: {sample_count} · Duration: {duration_sec:.2} s\n\n{hex}",
                    id = asset.id,
                    name = asset.name.as_deref().unwrap_or("unnamed"),
                    tag_name = label_for_tag(tag.code),
                    len = tag.body.len(),
                    hex = format_hex_dump(tag.body.get(7..).unwrap_or(&[]), 512),
                );
                Ok(AssetPreview::Text { text })
            }
            AssetKind::Binary => {
                let payload = tag.body.get(6..).unwrap_or(&[]);
                let mut text = format!(
                    "// BinaryData #{id} ({name})\n// Tag: {tag_name} · {len} bytes\n\n",
                    id = asset.id,
                    name = asset.name.as_deref().unwrap_or("unnamed"),
                    tag_name = label_for_tag(tag.code),
                    len = payload.len(),
                );
                if !payload.is_empty() && std::str::from_utf8(payload).is_ok() {
                    text.push_str(&String::from_utf8_lossy(payload));
                } else {
                    text.push_str(&format_hex_dump(payload, 4096));
                }
                Ok(AssetPreview::Text { text })
            }
        }
    }
    fn render(
        &self,
        selected: Option<&Source>,
        split: bool,
        crlf: bool,
        mut emit: impl FnMut(usize, &str, String) -> Result<()>,
    ) -> Result<String> {
        let player = swfdec_xfl::player_traits();
        let all = self.abcs.iter().map(|(_, a)| a).collect::<Vec<_>>();
        let mut diagnostics = String::new();
        for (tag, abc) in self.abcs.iter() {
            if selected.is_some_and(|s| s.tag != *tag) {
                continue;
            }
            let filter = |path: &str| selected.is_none_or(|s| s.path == path);
            let render = if split { render_abc_sources } else { render_source_matching };
            let result = render(
                abc,
                &player,
                self.engine,
                &all,
                Some(&self.metadata),
                Some(&filter),
            );
            if !result.diagnostics.is_empty() {
                diagnostics.push_str(&format!("ABC {tag}\n{}\n", result.diagnostics))
            }
            for (path, text) in result.files {
                let text = if crlf && self.engine == Engine::Fd {
                    swfdec_as3::fd::writer::export_crlf(&text).to_string()
                } else {
                    text
                };
                emit(*tag, &path, text)?;
            }
        }
        Ok(diagnostics)
    }
    pub fn preview(&self, file: &Source) -> Result<Preview> {
        self.preview_source(file, true)
    }

    /// Keep native line endings in the editor without a round trip through export CRLF.
    pub fn preview_for_editor(&self, file: &Source) -> Result<Preview> {
        self.preview_source(file, false)
    }

    fn preview_source(&self, file: &Source, crlf: bool) -> Result<Preview> {
        let mut source = None;
        let diagnostics = self.render(Some(file), false, crlf, |_, _, text| {
            source = Some(text);
            Ok(())
        })?;
        Ok(Preview {
            text: source.ok_or_else(|| format!("{}: {diagnostics}", file.path))?,
            diagnostics,
        })
    }
    pub fn export(
        &self,
        parent: &Path,
        output: Output,
        selected: Option<&Source>,
    ) -> Result<PathBuf> {
        self.export_inner(parent, output, selected, None)
    }

    /// Explicit tool location for desktop callers without SWF_ANIMATE.
    pub fn export_project(&self, parent: &Path, animate: &Path) -> Result<PathBuf> {
        self.export_inner(parent, Output::Project, None, Some(animate))
    }

    fn export_inner(
        &self,
        parent: &Path,
        output: Output,
        selected: Option<&Source>,
        animate: Option<&Path>,
    ) -> Result<PathBuf> {
        let stem = Path::new(&self.name)
            .file_stem()
            .and_then(|x| x.to_str())
            .ok_or("Invalid name")?;
        safe(stem)?;
        let stage = tempfile::Builder::new()
            .prefix(".swf-")
            .tempdir_in(parent)
            .map_err(err)?;
        let staging = stage.path().join("project");
        let root = staging.as_path();
        fs::create_dir(root).map_err(err)?;
        let scripts = match output {
            Output::Source | Output::All | Output::ByDoAbc | Output::Project => true,
            Output::Fla(include) | Output::Xfl(include) => {
                // Write AS3 separately so every relative path is validated before the first write.
                let opts = swfdec_xfl::ExportOptions {
                    xfl_dir: matches!(output, Output::Xfl(_)),
                    swf_name: stem.into(),
                    scripts: false,
                    as3_engine: Some(self.engine),
                };
                swfdec_xfl::export(&self.swf, root, &opts).map_err(err)?;
                if opts.xfl_dir {
                    fs::rename(root.with_extension("xfl"), root.join(format!("{stem}.xfl")))
                        .map_err(err)?;
                }
                include
            }
        };
        if scripts {
            if self.invalid_abc || self.files.is_empty() {
                return Err("Incomplete or missing ABC".into());
            }
            let one = if matches!(output, Output::Source) {
                Some(selected.ok_or("No selection")?)
            } else {
                None
            };
            let mut seen = HashSet::new();
            let split = matches!(output, Output::ByDoAbc | Output::Project);
            let mut packages = doabc::PackageDirs::default();
            let diagnostics = self.render(one, split, true, |tag, path, text| {
                safe(path)?;
                if split || matches!(output, Output::All) {
                    packages.collect(tag, &text);
                }
                let relative = if split {
                    format!("{}/{path}", doabc::source_root(tag))
                } else {
                    path.to_owned()
                };
                let dest = root.join(&relative);
                if !seen.insert(relative.to_lowercase()) || dest.exists() {
                    return Err(format!("Duplicate: {path}"));
                }
                fs::create_dir_all(dest.parent().unwrap()).map_err(err)?;
                fs::write(dest, text).map_err(err)
            })?;
            if diagnostics.lines().any(|l| l.starts_with("ERROR ")) {
                return Err(diagnostics);
            }
            if seen.len() != one.map_or(self.files.len(), |_| 1) {
                return Err("Incomplete AS3 export".into());
            }
            let dirs = packages.create(root, &self.abcs, split)?;
            if split {
                self.write_doabc_manifest(root, &dirs)?;
                if matches!(output, Output::Project) {
                    project::compile(root, &self.swf.original_file, animate, None)?;
                }
            }
            if !diagnostics.is_empty() {
                fs::write(root.join("as3-fd-diagnostics.txt"), diagnostics).map_err(err)?
            }
        }
        for i in 0..1000 {
            let dest = parent.join(if i == 0 {
                stem.to_string()
            } else {
                format!("{stem} ({i})")
            });
            if !dest.exists() {
                // Windows can briefly hold open handles on newly written
                // directories. Retry only the atomic publication step.
                for attempt in 0..=5 {
                    match fs::rename(root, &dest) {
                        Ok(()) => return Ok(dest),
                        Err(e) if cfg!(windows)
                            && matches!(e.raw_os_error(), Some(5 | 32 | 33))
                            && attempt < 5 && root.is_dir() && !dest.exists() =>
                        {
                            std::thread::sleep(std::time::Duration::from_millis(10 << attempt));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => break,
                        Err(e) => return Err(format!(
                            "Cannot publish {} to {}: {e}", root.display(), dest.display()
                        )),
                    }
                }
            }
        }
        Err("Too many existing exports".into())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths() {
        for bad in ["../a", "a/../b", "C:/x", r"a\..\b", "NUL.as", "/x", "a./x"] {
            assert!(safe(bad).is_err())
        }
        assert!(safe("_kiwi/UI/Chat.as").is_ok())
    }
    #[test]
    fn no_abc_keeps_project_export_and_cleans_failed_staging() {
        // FWS v10, empty stage, 24 fps, one ShowFrame and an End tag.
        let movie = vec![70, 87, 83, 10, 18, 0, 0, 0, 8, 0, 0, 24, 1, 0, 64, 0, 0, 0];
        let doc = Document::open("empty.swf".into(), movie, Engine::Fd).unwrap();
        assert!(doc.files.is_empty());
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path();
        assert!(doc.export(parent, Output::Fla(true), None).is_err());
        assert_eq!(fs::read_dir(parent).unwrap().count(), 0);
        fs::create_dir(parent.join("empty")).unwrap();
        let path = doc.export(parent, Output::Fla(false), None).unwrap();
        assert_eq!(path, parent.join("empty (1)"));
        assert!(path.join("empty.fla").is_file());
        assert_eq!(fs::read_dir(parent.join("empty")).unwrap().count(), 0);
    }

    #[test]
    fn truncated() {
        assert!(Document::open("a.swf".into(), vec![0; 7], Engine::Fd).is_err())
    }
}
