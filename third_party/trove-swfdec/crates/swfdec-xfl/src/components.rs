//! AS3 component synthesis (FFDec ComponentConverter / ComponentLibrary):
//! `fl.controls.*` characters become `DOMComponentItem`s with a generated
//! live-preview SWF, a library icon and `DOMComponentInstance` placements.

use std::collections::HashMap;

/// One `<parameter>` of a component definition; attribute order preserved.
#[derive(Debug, Clone)]
pub struct Parameter {
    pub attrs: Vec<(String, String)>,
}

impl Parameter {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// One `<component>` definition.
#[derive(Debug, Clone)]
pub struct ComponentDef {
    pub name: String,
    pub class_name: String,
    pub minimum_player_version: u8,
    pub width: f64,
    pub height: f64,
    pub icon_id: String,
    /// `<icon .../>` attributes (attribute order preserved).
    pub icon_attrs: Vec<(String, String)>,
    pub parameters: Vec<Parameter>,
}

fn attrs_of(tag: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = tag;
    // skip element name
    if let Some(sp) = rest.find(|c: char| c == ' ' || c == '>') {
        rest = &rest[sp..];
    }
    while let Some(eq) = rest.find('=') {
        let key_start = rest[..eq]
            .rfind(|c: char| c == ' ' || c == '\t')
            .map(|p| p + 1)
            .unwrap_or(0);
        let key = rest[key_start..eq].trim().to_string();
        let after = &rest[eq + 1..];
        let quote = after.chars().next();
        let value = match quote {
            Some(q) if q == '"' || q == '\'' => match after[1..].find(q) {
                Some(end) => {
                    let v = after[1..1 + end].to_string();
                    rest = &after[end + 2..];
                    v
                }
                None => return Vec::new(),
            },
            _ => {
                let end = after
                    .find(|c: char| c == ' ' || c == '>')
                    .unwrap_or(after.len());
                let v = after[..end].to_string();
                rest = &after[end..];
                v
            }
        };
        out.push((key, value));
    }
    out
}

fn attr(attrs: &[(String, String)], name: &str) -> String {
    attrs
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.clone())
        .unwrap_or_default()
}

fn parse_u8(s: &str) -> u8 {
    s.trim().parse().unwrap_or(9)
}

fn parse_f64(s: &str) -> f64 {
    s.trim().parse().unwrap_or(0.0)
}

/// Parses the embedded `component_definitions.xml` (FFDec resource).
pub fn definitions() -> &'static Vec<ComponentDef> {
    static DEFS: std::sync::OnceLock<Vec<ComponentDef>> = std::sync::OnceLock::new();
    DEFS.get_or_init(|| {
        let xml = include_str!("../resources/component_definitions.xml");
        let mut out = Vec::new();
        let mut rest = xml;
        while let Some(lt) = rest.find("<component ") {
            let Some(gt) = rest[lt..].find('>') else {
                break;
            };
            let attrs = attrs_of(&rest[lt..lt + gt + 1]);
            let name = attr(&attrs, "name");
            let class_name = attr(&attrs, "className");
            let min_v = parse_u8(&attr(&attrs, "minimumPlayerVersion"));
            let width = parse_f64(&attr(&attrs, "width"));
            let height = parse_f64(&attr(&attrs, "height"));
            let icon_id = attr(&attrs, "iconId");
            // scan children up to </component>
            let after = &rest[lt + gt + 1..];
            let Some(end) = after.find("</component>") else {
                break;
            };
            let inner = &after[..end];
            let mut parameters = Vec::new();
            let mut icon_attrs = Vec::new();
            let mut scan = inner;
            while let Some(lt) = scan.find('<') {
                let Some(gt) = scan[lt..].find('>') else {
                    break;
                };
                let tag = &scan[lt + 1..lt + gt];
                let lower = tag.to_ascii_lowercase();
                if lower.starts_with("parameter") {
                    parameters.push(Parameter {
                        attrs: attrs_of(tag),
                    });
                } else if lower.starts_with("icon") {
                    icon_attrs = attrs_of(tag);
                }
                scan = &scan[lt + gt + 1..];
            }
            out.push(ComponentDef {
                name,
                class_name,
                minimum_player_version: min_v,
                width,
                height,
                icon_id,
                icon_attrs,
                parameters,
            });
            rest = &after[end + 12..];
        }
        out
    })
}

pub fn icon_bytes(class_name: &str) -> Option<&'static [u8]> {
    match class_name {
        "fl.controls.UIScrollBar" => Some(include_bytes!("../resources/icon_uiscrollbar.bin")),
        "fl.controls.TextInput" => Some(include_bytes!("../resources/icon_textinput.bin")),
        _ => None,
    }
}

/// Serializes the parameter schema exactly like FFDec `parameterXml`
/// (leading 3 spaces, one `<property>/<Inspectable>` pair per parameter).
pub fn parameters_as_xml(def: &ComponentDef, values: &HashMap<String, String>) -> String {
    let mut out = String::from("   ");
    for p in &def.parameters {
        let mut s = String::from("<property");
        for (k, v) in &p.attrs {
            let key = k.as_str();
            let value = if key == "defaultValue" {
                p.attr("id")
                    .and_then(|id| values.get(id))
                    .cloned()
                    .unwrap_or_else(|| v.clone())
            } else {
                v.clone()
            };
            s.push_str(&format!(" {key}=\"{}\"", escape_attr(&value)));
        }
        s.push_str(" />\n");
        let _ = p.attr("id");
        out.push_str(&s);
    }
    out.push('\n');
    out
}

fn escape_attr(v: &str) -> String {
    v.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// CDATA-safe split (FFDec appendParameters): a parameter value containing
/// `]]>` must not terminate the section early — FFDec emits one CDATA
/// section per split part, re-attaching `]]` inside non-final sections.
pub fn cdata_wrap(text: &str) -> String {
    let parts: Vec<&str> = text.split("]]>").collect();
    let mut out = String::new();
    for (i, part) in parts.iter().enumerate() {
        out.push_str("<![CDATA[");
        out.push_str(part);
        if i + 1 < parts.len() {
            out.push_str("]]");
        }
        out.push_str("]]>");
        if i + 1 < parts.len() {
            out.push_str("><![CDATA[>");
            // FFDec serializes consecutive sections; the stray `>` between
            // them is how its writer separates the re-opened section.
        }
    }
    out
}

/// Icon stem FFDec uses for the bin file name.
pub fn icon_stem(name: &str) -> String {
    format!(
        "component_{}_icon",
        name.to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect::<String>()
    )
}

pub fn preview_stem(name: &str) -> String {
    format!(
        "component_{}_preview",
        name.to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect::<String>()
    )
}

const STUB: &[u8] = include_bytes!("../resources/component_preview.bin");
const PREVIEW_CLASS: &str = "fl.livepreview.LivePreviewParent";

fn tag_bytes(code: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 6);
    if body.len() < 0x3f {
        out.extend_from_slice(&((code << 6) | body.len() as u16).to_le_bytes());
    } else {
        out.extend_from_slice(&((code << 6) | 0x3f).to_le_bytes());
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    }
    out.extend_from_slice(body);
    out
}

/// Builds the live-preview SWF for one component character (FFDec
/// `ComponentConverter.createPreview`): the original movie stripped to
/// defines + ABC, a wrapper sprite placing the component, the preview
/// stub's `LivePreviewParent` class, and a fresh SymbolClass.
pub fn create_preview(
    original: &swfdec_core::Swf,
    component_char_id: u16,
    def: &ComponentDef,
) -> Result<Vec<u8>, swfdec_core::error::Error> {
    use swfdec_core::tags::{Tag, Timeline};

    // Wrapper sprite id = one past every known character id.
    let mut max_id: u16 = 0;
    fn bump(tags: &[Tag], max: &mut u16) {
        for t in tags {
            if matches!(
                t.code,
                2 | 7
                    | 9
                    | 10
                    | 11
                    | 14
                    | 15
                    | 17
                    | 18
                    | 19
                    | 20
                    | 21
                    | 22
                    | 24
                    | 25
                    | 28
                    | 32
                    | 35
                    | 36
                    | 37
                    | 39
                    | 41
                    | 43
                    | 46
                    | 60
                    | 62
                    | 64
                    | 65
                    | 70
                    | 75
                    | 78
                    | 82
                    | 83
                    | 84
                    | 87
                    | 91
            ) && t.body.len() >= 2
            {
                let id = u16::from_le_bytes([t.body[0], t.body[1]]);
                *max = (*max).max(id);
            }
            if let Some(s) = &t.sprite {
                bump(&s.tags, max);
            }
        }
    }
    bump(&original.timeline.tags, &mut max_id);
    let wrapper_id = max_id.wrapping_add(1).max(1);

    // Filter the main timeline.
    let mut kept: Vec<Tag> = Vec::new();
    let mut symbol_class_body: Vec<u8> = Vec::new();
    let mut symbol_entries: Vec<(u16, String)> = Vec::new();
    for t in &original.timeline.tags {
        let is_define = matches!(
            t.code,
            2 | 7
                | 10
                | 11
                | 14
                | 15
                | 17
                | 18
                | 19
                | 20
                | 21
                | 22
                | 24
                | 25
                | 28
                | 32
                | 35
                | 36
                | 37
                | 39
                | 41
                | 43
                | 46
                | 60
                | 62
                | 64
                | 65
                | 70
                | 75
                | 78
                | 83
                | 84
                | 87
                | 91
        );
        let keep = is_define
            || t.code == 82
            || t.code == 72
            || t.code == 69
            || t.code == 9
            || t.code == 86;
        if t.code == 76 {
            // SymbolClass: collect entries with a real character id.
            if t.body.len() >= 2 {
                let count = u16::from_le_bytes([t.body[0], t.body[1]]) as usize;
                let mut pos = 2usize;
                for _ in 0..count {
                    if pos + 2 > t.body.len() {
                        break;
                    }
                    let id = u16::from_le_bytes([t.body[pos], t.body[pos + 1]]);
                    pos += 2;
                    let Some(end) = t.body[pos..].iter().position(|b| *b == 0) else {
                        break;
                    };
                    let name = String::from_utf8_lossy(&t.body[pos..pos + end]).into_owned();
                    pos += end + 1;
                    if id != 0 {
                        symbol_entries.push((id, name));
                    }
                }
            }
            continue;
        }
        if !keep {
            continue;
        }
        let mut tag = t.clone();
        if t.code == 82 && tag.body.len() >= 4 {
            // DoABC2: flag bit 0 = lazy script initialization.
            tag.body[0] |= 1;
            tag.edited_body = Some(tag.body.clone());
        }
        kept.push(tag);
    }

    // Wrapper sprite: id, 1 frame, PlaceObject2(component), ShowFrame, End.
    let mut wrapper_body = Vec::new();
    wrapper_body.extend_from_slice(&wrapper_id.to_le_bytes());
    wrapper_body.extend_from_slice(&1u16.to_le_bytes());
    let mut po2 = vec![0x06u8, 0, 1];
    po2.extend_from_slice(&component_char_id.to_le_bytes());
    po2.push(0x00); // identity matrix
    wrapper_body.extend_from_slice(&tag_bytes(26, &po2));
    wrapper_body.extend_from_slice(&tag_bytes(1, &[]));
    wrapper_body.extend_from_slice(&tag_bytes(0, &[]));
    let mut wrapper_tag = Tag {
        code: 39,
        long_header: wrapper_body.len() >= 0x3f,
        offset: 0,
        body: wrapper_body.clone(),
        edited_body: None,
        sprite: None,
        error: None,
        declared_len: None,
    };
    if wrapper_body.len() >= 0x3f {
        wrapper_tag.long_header = true;
    }
    kept.push(wrapper_tag);

    // Preview stub's ABC classes (the fl.livepreview.LivePreviewParent).
    if let Ok(stub) = swfdec_core::Swf::parse(STUB) {
        for t in &stub.timeline.tags {
            if t.code == 82 || t.code == 72 {
                kept.push(t.clone());
            }
        }
    }

    // Rebuilt SymbolClass: original entries + wrapper → LivePreviewParent.
    symbol_entries.push((wrapper_id, PREVIEW_CLASS.to_string()));
    symbol_class_body.extend_from_slice(&(symbol_entries.len() as u16).to_le_bytes());
    for (id, name) in &symbol_entries {
        symbol_class_body.extend_from_slice(&id.to_le_bytes());
        symbol_class_body.extend_from_slice(name.as_bytes());
        symbol_class_body.push(0);
    }
    kept.push(Tag {
        code: 76,
        long_header: symbol_class_body.len() >= 0x3f,
        offset: 0,
        body: symbol_class_body,
        edited_body: None,
        sprite: None,
        error: None,
        declared_len: None,
    });

    // Place the wrapper sprite and end the (single-frame) preview timeline.
    let mut po2w = vec![0x06u8, 0, 1];
    po2w.extend_from_slice(&wrapper_id.to_le_bytes());
    po2w.push(0x00);
    kept.push(Tag {
        code: 26,
        long_header: false,
        offset: 0,
        body: po2w,
        edited_body: None,
        sprite: None,
        error: None,
        declared_len: None,
    });
    kept.push(Tag {
        code: 1,
        long_header: false,
        offset: 0,
        body: Vec::new(),
        edited_body: None,
        sprite: None,
        error: None,
        declared_len: None,
    });
    kept.push(Tag {
        code: 0,
        long_header: false,
        offset: 0,
        body: Vec::new(),
        edited_body: None,
        sprite: None,
        error: None,
        declared_len: None,
    });

    // Movie header: fresh RECT(0, w*20, 0, h*20) + rate + count.
    use swfdec_core::bitio::BitWriter;
    let mut bw = BitWriter::new();
    bw.ub(5, 20);
    bw.sb(20, 0);
    bw.sb(20, (def.width * 20.0).round() as i32);
    bw.sb(20, 0);
    bw.sb(20, (def.height * 20.0).round() as i32);
    bw.align();
    let mut movie_header_raw = bw.into_vec();
    movie_header_raw.extend_from_slice(&0u16.to_le_bytes()); // 8.8 rate
    movie_header_raw.extend_from_slice(&1u16.to_le_bytes()); // frame count

    let preview = swfdec_core::Swf {
        header: original.header.clone(),
        frame_rect: swfdec_core::types::Rect {
            x_min: 0,
            y_min: 0,
            x_max: (def.width * 20.0).round() as i32,
            y_max: (def.height * 20.0).round() as i32,
        },
        frame_rate: original.frame_rate,
        frame_count: 1,
        movie_header_raw,
        timeline: Timeline {
            tags: kept,
            trailer: Vec::new(),
        },
        warnings: Vec::new(),
        original_body: Vec::new(),
        original_file: Vec::new(),
    };
    let mut preview = preview;
    preview.header.version = preview.header.version.max(def.minimum_player_version);
    preview.save(swfdec_core::container::Compression::Zlib)
}
