//! Detail-pane content builders: a structured field summary, p-code text
//! and a hex dump for the selected tag. Pure functions over the parsing
//! crates; rendering happens in `workspace.rs`.

use std::sync::Arc;

use std::collections::HashMap;

use swfdec_abc::Abc;
use swfdec_core::tags::code;
use swfdec_core::{Swf, Tag, images, placeobject, shapes, texts};

/// Human-readable structured fields for the overview tab.
pub fn tag_fields(tag: &Tag, swf_version: u8) -> Vec<(String, String)> {
    let mut fields: Vec<(String, String)> = vec![
        ("Code".into(), tag.code.to_string()),
        ("Offset".into(), format!("{} (parent body)", tag.offset)),
        (
            "Header".into(),
            format!(
                "{} form, {} bytes",
                if tag.long_header { "long" } else { "short" },
                tag.body.len()
            ),
        ),
    ];
    if let Some(id) = tag.char_id() {
        fields.push(("Character ID".into(), id.to_string()));
    }
    if let Some(declared) = tag.declared_len {
        fields.push(("Declared length".into(), format!("{declared} (truncated)")));
    }
    if let Some(e) = &tag.error {
        fields.push(("Warning".into(), e.clone()));
    }
    if tag.edited_body.is_some() {
        fields.push(("Edited".into(), "yes — save to write".into()));
    }

    match tag.code {
        code::DEFINE_SHAPE | code::DEFINE_SHAPE2 | code::DEFINE_SHAPE3 | code::DEFINE_SHAPE4 => {
            if let Ok(s) = shapes::decode_shape_tag(tag.code, &tag.body) {
                let (x0, y0, x1, y1) = shapes::shape_bounds(&s);
                fields.push(("Fills".into(), s.shape.fill_styles.len().to_string()));
                fields.push(("Strokes".into(), s.shape.line_styles.len().to_string()));
                fields.push(("Records".into(), s.shape.records.len().to_string()));
                fields.push((
                    "Bounds (approx)".into(),
                    format!(
                        "{:.1}, {:.1} … {:.1}, {:.1} px",
                        x0 / 20.0,
                        y0 / 20.0,
                        x1 / 20.0,
                        y1 / 20.0
                    ),
                ));
            }
        }
        code::PLACE_OBJECT | code::PLACE_OBJECT2 | code::PLACE_OBJECT3 | code::PLACE_OBJECT4 => {
            if let Ok(po) = placeobject::decode_place_tag(tag.code, &tag.body, swf_version) {
                if let Some(id) = po.character_id {
                    fields.push(("Places character".into(), format!("{id} @ depth {}", po.depth)));
                }
                if let Some(m) = &po.matrix {
                    fields.push((
                        "Translate".into(),
                        format!("{:.1}, {:.1} px", m.translate_x as f64 / 20.0, m.translate_y as f64 / 20.0),
                    ));
                    fields.push(("Scale".into(), format!("{:.3}, {:.3}", m.scale_x, m.scale_y)));
                }
                if let Some(n) = &po.name {
                    fields.push(("Instance name".into(), n.clone()));
                }
                if let Some(d) = po.clip_depth {
                    fields.push(("Clip depth".into(), d.to_string()));
                }
                if !po.filters.is_empty() {
                    fields.push(("Filters".into(), po.filters.len().to_string()));
                }
                if !po.clip_actions.is_empty() {
                    fields.push(("Clip events".into(), po.clip_actions.len().to_string()));
                }
            }
        }
        code::DEFINE_EDIT_TEXT => {
            if let Ok(t) = texts::decode_edit_text(&tag.body) {
                fields.push(("Variable".into(), t.variable_name.clone()));
                fields.push(("Font".into(), format!("{} @ {}", t.font_id, t.font_height)));
                fields.push(("HTML".into(), t.html.to_string()));
                fields.push(("Initial text".into(), t.initial_text.clone()));
            }
        }
        code::DEFINE_TEXT | code::DEFINE_TEXT2 => {
            if let Ok(t) = texts::decode_text_tag(tag.code, &tag.body) {
                let glyphs: usize = t.records.iter().map(|r| r.glyphs.len()).sum();
                fields.push(("Style runs".into(), t.records.len().to_string()));
                fields.push(("Glyphs".into(), glyphs.to_string()));
            }
        }
        code::DEFINE_FONT2 | code::DEFINE_FONT3 => {
            fields.push(("Name".into(), swfdec_core::fonts::font23_name(&tag.body)));
        }
        code::DEFINE_BITS | code::DEFINE_BITS_JPEG2 | code::DEFINE_BITS_JPEG3
        | code::DEFINE_BITS_JPEG4 | code::DEFINE_BITS_LOSSLESS | code::DEFINE_BITS_LOSSLESS2 => {
            // decoding needs the shared JPEGTables context; dimensions are
            // shown for lossless formats without it
            if let Ok(img) = images::decode_image_tag(tag.code, &tag.body, None) {
                fields.push((
                    "Image".into(),
                    format!(
                        "{}x{} {}",
                        img.rgba.width(),
                        img.rgba.height(),
                        format_args!("{:?}", img.kind)
                    ),
                ));
                fields.push(("Alpha".into(), img.has_alpha.to_string()));
            }
        }
        code::DEFINE_SPRITE => {
            if let Some(sprite) = &tag.sprite {
                fields.push(("Frames".into(), sprite_frame_count(sprite).to_string()));
                fields.push(("Child tags".into(), sprite.tags.len().to_string()));
            }
        }
        code::DO_ABC2 | code::DO_ABC => {
            fields.push((
                "ABC payload".into(),
                "open the P-code tab to inspect methods".into(),
            ));
        }
        code::SET_BACKGROUND_COLOR => {
            if let Ok(c) = placeobject::decode_set_background_color(&tag.body) {
                fields.push(("Background".into(), c.css(255)));
            }
        }
        _ => {}
    }
    fields
}

fn sprite_frame_count(timeline: &swfdec_core::Timeline) -> usize {
    timeline
        .tags
        .iter()
        .filter(|t| t.code == code::SHOW_FRAME)
        .count()
}

/// Disassembles an AVM1 action stream; returns the listing text.
pub fn avm1_pcode(body: &[u8]) -> Result<String, String> {
    let lines = swfdec_avm1::disassemble(body).map_err(|e| e.to_string())?;
    Ok(render_lines(lines.into_iter().map(|l| (l.offset, l.text))))
}

/// Disassembles one AVM2 method body.
pub fn avm2_pcode(abc: &Abc, body_idx: usize) -> Result<String, String> {
    let body = abc
        .bodies
        .get(body_idx)
        .ok_or_else(|| format!("no method body {body_idx}"))?;
    let lines = swfdec_abc::disassemble(abc, &body.code).map_err(|e| e.to_string())?;
    Ok(render_lines(lines.into_iter().map(|l| (l.offset, l.text))))
}

/// Parses the ABC payload of a DoABC/DoABC2 tag body.
pub fn parse_abc(tag_code: u16, body: &[u8]) -> Result<Arc<Abc>, String> {
    let abc_bytes = if tag_code == code::DO_ABC2 {
        let mut pos = 4; // flags u32
        while pos < body.len() && body[pos] != 0 {
            pos += 1;
        }
        pos += 1;
        &body[pos..]
    } else {
        body
    };
    Abc::parse(abc_bytes)
        .map(Arc::new)
        .map_err(|e| e.to_string())
}

fn render_lines(lines: impl Iterator<Item = (usize, String)>) -> String {
    const MAX_CHARS: usize = 160_000;
    let mut out = String::new();
    let mut truncated = false;
    let mut count = 0usize;
    for (offset, text) in lines {
        count += 1;
        out.push_str(&format!("{offset:>6}: {text}\n"));
        if out.len() > MAX_CHARS {
            out.push_str("… listing truncated (use the CLI for the full dump)\n");
            break;
        }
    }
    let _ = count;
    out
}

/// Classic offset-hex-ascii dump of the first `max` bytes.
pub fn hexdump(data: &[u8], max: usize) -> String {
    let take = data.len().min(max);
    let mut out = String::new();
    for (row, chunk) in data[..take].chunks(16).enumerate() {
        let offset = row * 16;
        out.push_str(&format!("{offset:06x}  "));
        for b in chunk {
            out.push_str(&format!("{b:02x} "));
        }
        for _ in chunk.len()..16 {
            out.push_str("   ");
        }
        out.push_str(" |");
        for b in chunk {
            let c = *b as char;
            if c.is_ascii_graphic() || c == ' ' {
                out.push(c);
            } else {
                out.push('.');
            }
        }
        out.push_str("|\n");
    }
    if data.len() > take {
        out.push_str(&format!("… (+{} bytes)\n", data.len() - take));
    }
    out
}


/// Field summary for the synthetic file-header entry.
pub fn header_fields(swf: &Swf) -> Vec<(String, String)> {
    let h = &swf.header;
    let mut fields = vec![
        (
            "Signature".into(),
            format!(
                "{} ({:?}){}",
                h.signature.iter().map(|b| char::from(*b)).collect::<String>(),
                h.compression,
                if h.encrypted { " · Harman" } else { "" }
            ),
        ),
        ("Version".into(), h.version.to_string()),
        (
            "File size".into(),
            format!("declared {}, actual {}", h.file_size, swf.original_file.len()),
        ),
        (
            "Frame size".into(),
            format!(
                "{:.1} x {:.1} px",
                swf.frame_rect.width_px(),
                swf.frame_rect.height_px()
            ),
        ),
        ("Frame rate".into(), format!("{}", swf.frame_rate)),
        ("Frames".into(), swf.frame_count.to_string()),
    ];
    let mut counts: HashMap<&'static str, usize> = HashMap::new();
    count_tags(&swf.timeline, &mut counts);
    let mut names: Vec<_> = counts.into_iter().collect();
    names.sort();
    for (name, n) in names {
        fields.push((format!("{name} tags"), n.to_string()));
    }
    if !swf.warnings.is_empty() {
        for w in &swf.warnings {
            fields.push(("Warning".into(), w.clone()));
        }
    }
    fields
}

fn count_tags(timeline: &swfdec_core::Timeline, counts: &mut HashMap<&'static str, usize>) {
    for t in &timeline.tags {
        let name = swfdec_core::tags::tag_name(t.code).unwrap_or("Unknown");
        *counts.entry(name).or_default() += 1;
        if let Some(sprite) = &t.sprite {
            count_tags(sprite, counts);
        }
    }
}
