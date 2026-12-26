//! Text elements: `DOMStaticText` (DefineText/2) and
//! `DOMDynamicText`/`DOMInputText` (DefineEditText), placed inline in
//! timeline frames (not library symbols, matching FFDec).

use std::collections::HashMap;

use swfdec_core::fonts::DecodedFont;
use swfdec_core::texts::{DecodedText, EditText};
use swfdec_core::types::Matrix;

use crate::shape::{hex_rgb, write_matrix};
use crate::xml::Xml;

use crate::CsmSettings;

const DEFAULT_FONT: &str = "Times New Roman";

type FontMap = HashMap<u16, DecodedFont>;

/// Font layout metrics in pixels, the same formula FFDec uses
/// (`layout value * textHeight / 1024 / divider / unitDivisor`).
fn font_metrics(font: &DecodedFont, text_height: u16) -> (f64, f64) {
    if !font.has_layout {
        return (
            text_height as f64 * 0.8 / 20.0,
            text_height as f64 * 0.2 / 20.0,
        );
    }
    let divider = if font.scale_20 { 20.0 } else { 1.0 };
    let scale = text_height as f64 / 1024.0 / divider / 20.0;
    (font.ascent as f64 * scale, font.descent as f64 * scale)
}

fn text_attrs_common(x: &mut Xml) {
    x.attr_s("aliasText", "false");
    x.attr_s("rotation", "true");
}

fn font_display_name(font: &DecodedFont) -> String {
    let trimmed = font.name.trim();
    if trimmed.is_empty() {
        DEFAULT_FONT.into()
    } else {
        trimmed.to_string()
    }
}

fn glyphs_to_string(codes: &[u16], glyphs: &[(u16, i32)]) -> String {
    let mut s = String::new();
    for (index, _advance) in glyphs {
        if let Some(code) = codes.get(*index as usize) {
            if let Some(c) = char::from_u32(*code as u32) {
                s.push(c);
            } else {
                s.push('\u{FFFD}');
            }
        }
    }
    s
}

/// `DefineText`/`DefineText2` → `DOMStaticText`.
pub fn render_static_text(
    x: &mut Xml,
    text: &DecodedText,
    placement: Option<&Matrix>,
    fonts: &FontMap,
    instance_name: Option<&str>,
) {
    let left = text.matrix.translate_x as f64 / 20.0;
    let width = (text.bounds.x_max - text.bounds.x_min) as i64 / 2;
    let height = (text.bounds.y_max - text.bounds.y_min) as i64;

    x.start("DOMStaticText");
    x.attr_f64("left", left);
    x.attr_s("fontRenderingMode", "standard");
    if let Some(n) = instance_name {
        x.attr_s("instanceName", n);
    }
    x.attr_int("width", width);
    x.attr_int("height", height);
    x.attr_bool("autoExpand", true);
    x.attr_bool("isSelectable", false);
    x.start("matrix");
    write_matrix(x, &placement.copied().unwrap_or(Matrix::IDENTITY));
    x.end();

    x.start("textRuns");
    let mut first_run = true;
    for rec in &text.records {
        let font = if rec.font_id != 0 {
            fonts.get(&rec.font_id)
        } else {
            None
        };
        let Some(font) = font else { continue };

        let (ascent, descent) = font_metrics(font, rec.text_height);
        let line_spacing_px = if font.has_layout {
            let divider = if font.scale_20 { 20.0 } else { 1.0 };
            font.leading as f64 * rec.text_height as f64 / 1024.0 / divider / 20.0
        } else {
            ascent + descent
        };

        let newline = !first_run && rec.y_offset != 0;
        first_run = false;
        let chars = glyphs_to_string(&font.codes, &rec.glyphs);

        x.start("DOMTextRun");
        x.start("characters");
        let full = if newline { format!("\r{chars}") } else { chars };
        x.text(&full);
        x.end();
        x.start("textAttrs");
        x.start("DOMTextAttrs");
        text_attrs_common(x);
        x.attr_f64("size", rec.text_height as f64 / 20.0);
        x.attr_int("bitmapSize", rec.text_height as i64);
        x.attr_f64("letterSpacing", 0.0);
        x.attr_f64("indent", 0.0);
        x.attr_f64("leftMargin", rec.x_offset as f64 / 20.0);
        x.attr_f64("lineSpacing", line_spacing_px);
        x.attr_f64("rightMargin", 0.0);
        if let Some(color) = &rec.color {
            x.attr_s("fillColor", hex_rgb(color));
            if color.a != 255 {
                x.attr_f64("alpha", color.a as f64 / 255.0);
            }
        }
        x.attr_s("face", font_display_name(font));
        x.end(); // DOMTextAttrs
        x.end(); // textAttrs
        x.end(); // DOMTextRun
    }
    x.end(); // textRuns
    x.end(); // DOMStaticText
}

/// `DefineEditText` → `DOMStaticText` (wasStatic) / `DOMDynamicText`
/// (readOnly) / `DOMInputText`.
pub fn render_edit_text(
    x: &mut Xml,
    text: &EditText,
    placement: Option<&Matrix>,
    fonts: &FontMap,
    csm: Option<&CsmSettings>,
    instance_name: Option<&str>,
) {
    let tag_name = if text.was_static {
        "DOMStaticText"
    } else if text.read_only {
        "DOMDynamicText"
    } else {
        "DOMInputText"
    };

    let width = (text.bounds.x_max - text.bounds.x_min) as f64 / 20.0 - 4.0;
    let height = (text.bounds.y_max - text.bounds.y_min) as f64 / 20.0 - 4.0;

    x.start(tag_name);
    if text.auto_size {
        x.attr_bool("autoExpand", true);
    }
    // FFDec: CSM with zero thickness/sharpness omits fontRenderingMode,
    // non-zero switches to customThicknessSharpness.
    let mut rendering_mode = if text.use_outlines {
        "standard"
    } else {
        "device"
    }
    .to_string();
    if let Some(c) = csm {
        if c.thickness == 0.0 && c.sharpness == 0.0 {
            rendering_mode = String::new();
        } else {
            rendering_mode = "customThicknessSharpness".to_string();
        }
        // FFDec writes the CSM values integer-style ("0", "-0.02").
        x.attr_s("antiAliasSharpness", format!("{}", c.sharpness as f64));
        x.attr_s("antiAliasThickness", format!("{}", c.thickness as f64));
    }
    if !rendering_mode.is_empty() {
        x.attr_s("fontRenderingMode", rendering_mode);
    }
    if let Some(n) = instance_name {
        x.attr_s("name", n);
    }
    if text.border {
        x.attr_bool("border", true);
    }
    if text.html {
        x.attr_bool("renderAsHTML", true);
    }
    if text.no_select {
        x.attr_bool("isSelectable", false);
    }
    if text.multiline && text.word_wrap {
        x.attr_s("lineType", "multiline");
    } else if text.multiline {
        x.attr_s("lineType", "multiline no wrap");
    } else if text.password {
        x.attr_s("lineType", "password");
    }
    if text.has_max_length {
        x.attr_int("maxCharacters", text.max_length as i64);
    }
    if !text.variable_name.is_empty() {
        x.attr_s("variableName", text.variable_name.clone());
    }
    x.attr_f64("width", width);
    x.attr_f64("height", height);

    // FFDec magic: translate by (bounds.Xmin+40, bounds.Ymin+40) twips.
    let mut m = placement.copied().unwrap_or(Matrix::IDENTITY);
    m.translate_x += text.bounds.x_min + 40;
    m.translate_y += text.bounds.y_min + 40;
    x.start("matrix");
    write_matrix(x, &m);
    x.end();

    x.start("textRuns");
    x.start("DOMTextRun");
    x.start("characters");
    let raw = if text.has_text {
        text.initial_text.clone()
    } else {
        String::new()
    };
    // renderAsHTML fields carry Flash HTML; the FLA stores the plain text
    // (FFDec convertHTMLText).
    let txt = if text.html {
        strip_html(&raw)
    } else {
        raw.clone()
    };
    x.text(&txt);
    x.end();
    x.start("textAttrs");
    x.start("DOMTextAttrs");
    let html_attrs = if text.html {
        html_font_attrs(&raw)
    } else {
        None
    };
    if text.has_layout || html_attrs.as_ref().is_some_and(|a| a.align.is_some()) {
        let align = html_attrs
            .as_ref()
            .and_then(|a| a.align.clone())
            .unwrap_or_else(|| {
                match text.layout_align {
                    0 => "left",
                    1 => "right",
                    2 => "center",
                    3 => "justify",
                    _ => "unknown",
                }
                .to_string()
            });
        x.attr_s("alignment", align);
        x.attr_f64("indent", text.indent as f64 / 20.0);
        x.attr_f64("leftMargin", text.left_margin as f64 / 20.0);
        x.attr_f64("lineSpacing", text.leading as f64 / 20.0);
        x.attr_f64("rightMargin", text.right_margin as f64 / 20.0);
    }
    if let Some(a) = &html_attrs {
        // Flash HTML runs carry their own run attributes (FFDec
        // HTMLTextParser): rotated, kerned only when the <font> tag says
        // kerning="1" (absent kerning → false).
        x.attr_s(
            "autoKern",
            if a.kerning == Some(true) {
                "true"
            } else {
                "false"
            },
        );
        x.attr_s("rotation", "true");
        // The <font> tag wins; otherwise FFDec keeps the field's own font.
        let fallback = fonts.get(&text.font_id);
        if let Some(face) = &a.face {
            x.attr_s("face", ps_name(face));
        } else if let Some(f) = fallback {
            x.attr_s("face", font_display_name(f));
        }
        let size = a.size.unwrap_or(text.font_height as f64 / 20.0);
        x.attr_s("size", format!("{}", size));
        x.attr_int("bitmapSize", (size * 20.0).round() as i64);
        if text.has_text_color {
            x.attr_s("fillColor", hex_rgb(&text.text_color));
        }
    } else {
        x.attr_s("autoKern", "false");
        if text.has_font {
            if let Some(f) = fonts.get(&text.font_id) {
                x.attr_f64("size", text.font_height as f64 / 20.0);
                x.attr_int("bitmapSize", text.font_height as i64);
                x.attr_s("face", font_display_name(f));
            }
        }
        if text.has_text_color {
            x.attr_s("fillColor", hex_rgb(&text.text_color));
            x.attr_f64("alpha", text.text_color.a as f64 / 255.0);
        }
    }
    x.end(); // DOMTextAttrs
    x.end(); // textAttrs
    x.end(); // DOMTextRun
    x.end(); // textRuns
    x.end(); // tag
}

/// `<p align>` / `<font face size>` attributes of a Flash HTML run.
#[derive(Default)]
struct HtmlRunAttrs {
    align: Option<String>,
    face: Option<String>,
    size: Option<f64>,
    kerning: Option<bool>,
}

fn html_font_attrs(html: &str) -> Option<HtmlRunAttrs> {
    let mut out = HtmlRunAttrs::default();
    let mut found = false;
    let mut rest = html;
    while let Some(lt) = rest.find('<') {
        let Some(gt) = rest[lt..].find('>') else {
            break;
        };
        let tag = &rest[lt + 1..lt + gt];
        rest = &rest[lt + gt + 1..];
        let lower = tag.to_ascii_lowercase();
        if lower.starts_with("p ") || lower == "p" {
            if let Some(v) = tag_attr(tag, "align") {
                out.align = Some(v);
                found = true;
            }
        } else if lower.starts_with("font") {
            if let Some(v) = tag_attr(tag, "face") {
                out.face = Some(v);
                found = true;
            }
            if let Some(v) = tag_attr(tag, "size") {
                out.size = v.parse::<f64>().ok();
                found = true;
            }
            if let Some(v) = tag_attr(tag, "kerning") {
                out.kerning = Some(v != "0");
                found = true;
            }
        }
    }
    found.then_some(out)
}

/// Common font → PostScript name mappings (FFDec resolves installed-font
/// PS names; these cover the ubiquitous web fonts).
fn ps_name(face: &str) -> String {
    match face {
        "Arial" => "ArialMT".to_string(),
        "Times New Roman" => "TimesNewRomanPSMT".to_string(),
        "Courier New" => "CourierNewPSMT".to_string(),
        other => other.to_string(),
    }
}

fn tag_attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let key = format!("{name}=");
    let idx = lower.find(&key)?;
    let rest = &tag[idx + key.len()..];
    let quote = rest.chars().next()?;
    if quote == '"' || quote == '\'' {
        let end = rest[1..].find(quote)?;
        Some(rest[1..1 + end].to_string())
    } else {
        // Unquoted HTML attribute: runs to the next space or '>'.
        let end = rest.find(|c| c == ' ' || c == '>').unwrap_or(rest.len());
        Some(rest[..end].to_string())
    }
}

/// Renders whichever text tag variant the character id refers to.
pub fn render_text_element(
    x: &mut Xml,
    static_text: Option<&DecodedText>,
    edit_text: Option<&EditText>,
    placement: Option<&Matrix>,
    fonts: &HashMap<u16, DecodedFont>,
    csm: Option<&CsmSettings>,
    instance_name: Option<&str>,
) {
    if let Some(t) = static_text {
        render_static_text(x, t, placement, fonts, instance_name);
    } else if let Some(t) = edit_text {
        render_edit_text(x, t, placement, fonts, csm, instance_name);
    }
}

/// Strips Flash HTML markup (`<p>`, `<font>`, …) down to the plain text and
/// decodes the standard entities (light FFDec HTMLTextParser).
fn strip_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}
