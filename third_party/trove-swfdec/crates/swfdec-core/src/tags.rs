//! Tag records: bodies are kept byte-exact, with nested sprite timelines
//! parsed out. Field-level decoding happens on demand in the feature
//! modules (`images`, `shapes`, `abc`, ...) and never mutates the body.

use crate::error::Result;

/// Tag type codes, including the Scaleform GFX range (1000+) and Iggy (513).
pub mod code {
    pub const END: u16 = 0;
    pub const SHOW_FRAME: u16 = 1;
    pub const DEFINE_SHAPE: u16 = 2;
    pub const FREE_CHARACTER: u16 = 3;
    pub const PLACE_OBJECT: u16 = 4;
    pub const REMOVE_OBJECT: u16 = 5;
    pub const DEFINE_BITS: u16 = 6;
    pub const DEFINE_BUTTON: u16 = 7;
    pub const JPEG_TABLES: u16 = 8;
    pub const SET_BACKGROUND_COLOR: u16 = 9;
    pub const DEFINE_FONT: u16 = 10;
    pub const DEFINE_TEXT: u16 = 11;
    pub const DO_ACTION: u16 = 12;
    pub const DEFINE_FONT_INFO: u16 = 13;
    pub const DEFINE_SOUND: u16 = 14;
    pub const START_SOUND: u16 = 15;
    pub const DEFINE_BUTTON_SOUND: u16 = 17;
    pub const SOUND_STREAM_HEAD: u16 = 18;
    pub const SOUND_STREAM_BLOCK: u16 = 19;
    pub const DEFINE_BITS_LOSSLESS: u16 = 20;
    pub const DEFINE_BITS_JPEG2: u16 = 21;
    pub const DEFINE_SHAPE2: u16 = 22;
    pub const DEFINE_BUTTON_CXFORM: u16 = 23;
    pub const PROTECT: u16 = 24;
    pub const PATHS_ARE_POSTSCRIPT: u16 = 25;
    pub const PLACE_OBJECT2: u16 = 26;
    pub const REMOVE_OBJECT2: u16 = 28;
    pub const SYNC_FRAME: u16 = 29;
    pub const FREE_ALL: u16 = 31;
    pub const DEFINE_SHAPE3: u16 = 32;
    pub const DEFINE_TEXT2: u16 = 33;
    pub const DEFINE_BUTTON2: u16 = 34;
    pub const DEFINE_BITS_JPEG3: u16 = 35;
    pub const DEFINE_BITS_LOSSLESS2: u16 = 36;
    pub const DEFINE_EDIT_TEXT: u16 = 37;
    pub const DEFINE_VIDEO: u16 = 38;
    pub const DEFINE_SPRITE: u16 = 39;
    pub const NAME_CHARACTER: u16 = 40;
    pub const PRODUCT_INFO: u16 = 41;
    pub const DEFINE_TEXT_FORMAT: u16 = 42;
    pub const FRAME_LABEL: u16 = 43;
    pub const SOUND_STREAM_HEAD2: u16 = 45;
    pub const DEFINE_MORPH_SHAPE: u16 = 46;
    pub const DEFINE_FONT2: u16 = 48;
    pub const GEN_COMMAND: u16 = 49;
    pub const CHARACTER_SET: u16 = 51;
    pub const FONT_REF: u16 = 52;
    pub const EXPORT_ASSETS: u16 = 56;
    pub const IMPORT_ASSETS: u16 = 57;
    pub const ENABLE_DEBUGGER: u16 = 58;
    pub const DO_INIT_ACTION: u16 = 59;
    pub const DEFINE_VIDEO_STREAM: u16 = 60;
    pub const VIDEO_FRAME: u16 = 61;
    pub const DEFINE_FONT_INFO2: u16 = 62;
    pub const DEBUG_ID: u16 = 63;
    pub const ENABLE_DEBUGGER2: u16 = 64;
    pub const SCRIPT_LIMITS: u16 = 65;
    pub const SET_TAB_INDEX: u16 = 66;
    pub const FILE_ATTRIBUTES: u16 = 69;
    pub const PLACE_OBJECT3: u16 = 70;
    pub const IMPORT_ASSETS2: u16 = 71;
    pub const DO_ABC: u16 = 72;
    pub const DEFINE_FONT_ALIGN_ZONES: u16 = 73;
    pub const CSM_SETTINGS: u16 = 74;
    pub const DEFINE_FONT3: u16 = 75;
    pub const SYMBOL_CLASS: u16 = 76;
    pub const METADATA: u16 = 77;
    pub const DEFINE_SCALING_GRID: u16 = 78;
    pub const DO_ABC2: u16 = 82;
    pub const DEFINE_SHAPE4: u16 = 83;
    pub const DEFINE_MORPH_SHAPE2: u16 = 84;
    pub const PLACE_IMAGE_PRIVATE: u16 = 85;
    pub const DEFINE_SCENE_AND_FRAME_LABEL_DATA: u16 = 86;
    pub const DEFINE_BINARY_DATA: u16 = 87;
    pub const DEFINE_FONT_NAME: u16 = 88;
    pub const START_SOUND2: u16 = 89;
    pub const DEFINE_BITS_JPEG4: u16 = 90;
    pub const DEFINE_FONT4: u16 = 91;
    pub const ENABLE_TELEMETRY: u16 = 93;
    pub const PLACE_OBJECT4: u16 = 94;

    pub const IGGY_EXTERNAL_IMAGE: u16 = 513;

    pub const GFX_EXPORTER_INFO: u16 = 1000;
    pub const GFX_DEFINE_EXTERNAL_IMAGE: u16 = 1001;
    pub const GFX_FONT_TEXTURE_INFO: u16 = 1002;
    pub const GFX_DEFINE_EXTERNAL_GRADIENT: u16 = 1003;
    pub const GFX_DEFINE_GRADIENT_MAP: u16 = 1004;
    pub const GFX_DEFINE_COMPACTED_FONT: u16 = 1005;
    pub const GFX_DEFINE_EXTERNAL_SOUND: u16 = 1006;
    pub const GFX_DEFINE_EXTERNAL_STREAM_SOUND: u16 = 1007;
    pub const GFX_DEFINE_SUB_IMAGE: u16 = 1008;
    pub const GFX_DEFINE_EXTERNAL_IMAGE2: u16 = 1009;
}

/// Display names for known tag codes.
pub fn tag_name(code: u16) -> Option<&'static str> {
    Some(match code {
        code::END => "End",
        code::SHOW_FRAME => "ShowFrame",
        code::DEFINE_SHAPE => "DefineShape",
        code::FREE_CHARACTER => "FreeCharacter",
        code::PLACE_OBJECT => "PlaceObject",
        code::REMOVE_OBJECT => "RemoveObject",
        code::DEFINE_BITS => "DefineBits",
        code::DEFINE_BUTTON => "DefineButton",
        code::JPEG_TABLES => "JPEGTables",
        code::SET_BACKGROUND_COLOR => "SetBackgroundColor",
        code::DEFINE_FONT => "DefineFont",
        code::DEFINE_TEXT => "DefineText",
        code::DO_ACTION => "DoAction",
        code::DEFINE_FONT_INFO => "DefineFontInfo",
        code::DEFINE_SOUND => "DefineSound",
        code::START_SOUND => "StartSound",
        code::DEFINE_BUTTON_SOUND => "DefineButtonSound",
        code::SOUND_STREAM_HEAD => "SoundStreamHead",
        code::SOUND_STREAM_BLOCK => "SoundStreamBlock",
        code::DEFINE_BITS_LOSSLESS => "DefineBitsLossless",
        code::DEFINE_BITS_JPEG2 => "DefineBitsJPEG2",
        code::DEFINE_SHAPE2 => "DefineShape2",
        code::DEFINE_BUTTON_CXFORM => "DefineButtonCxform",
        code::PROTECT => "Protect",
        code::PATHS_ARE_POSTSCRIPT => "PathsArePostScript",
        code::PLACE_OBJECT2 => "PlaceObject2",
        code::REMOVE_OBJECT2 => "RemoveObject2",
        code::SYNC_FRAME => "SyncFrame",
        code::FREE_ALL => "FreeAll",
        code::DEFINE_SHAPE3 => "DefineShape3",
        code::DEFINE_TEXT2 => "DefineText2",
        code::DEFINE_BUTTON2 => "DefineButton2",
        code::DEFINE_BITS_JPEG3 => "DefineBitsJPEG3",
        code::DEFINE_BITS_LOSSLESS2 => "DefineBitsLossless2",
        code::DEFINE_EDIT_TEXT => "DefineEditText",
        code::DEFINE_VIDEO => "DefineVideo",
        code::DEFINE_SPRITE => "DefineSprite",
        code::NAME_CHARACTER => "NameCharacter",
        code::PRODUCT_INFO => "ProductInfo",
        code::DEFINE_TEXT_FORMAT => "DefineTextFormat",
        code::FRAME_LABEL => "FrameLabel",
        code::SOUND_STREAM_HEAD2 => "SoundStreamHead2",
        code::DEFINE_MORPH_SHAPE => "DefineMorphShape",
        code::DEFINE_FONT2 => "DefineFont2",
        code::GEN_COMMAND => "GenCommand",
        code::CHARACTER_SET => "CharacterSet",
        code::FONT_REF => "FontRef",
        code::EXPORT_ASSETS => "ExportAssets",
        code::IMPORT_ASSETS => "ImportAssets",
        code::ENABLE_DEBUGGER => "EnableDebugger",
        code::DO_INIT_ACTION => "DoInitAction",
        code::DEFINE_VIDEO_STREAM => "DefineVideoStream",
        code::VIDEO_FRAME => "VideoFrame",
        code::DEFINE_FONT_INFO2 => "DefineFontInfo2",
        code::DEBUG_ID => "DebugID",
        code::ENABLE_DEBUGGER2 => "EnableDebugger2",
        code::SCRIPT_LIMITS => "ScriptLimits",
        code::SET_TAB_INDEX => "SetTabIndex",
        code::FILE_ATTRIBUTES => "FileAttributes",
        code::PLACE_OBJECT3 => "PlaceObject3",
        code::IMPORT_ASSETS2 => "ImportAssets2",
        code::DO_ABC => "DoABC",
        code::DEFINE_FONT_ALIGN_ZONES => "DefineFontAlignZones",
        code::CSM_SETTINGS => "CSMSettings",
        code::DEFINE_FONT3 => "DefineFont3",
        code::SYMBOL_CLASS => "SymbolClass",
        code::METADATA => "Metadata",
        code::DEFINE_SCALING_GRID => "DefineScalingGrid",
        code::DO_ABC2 => "DoABC2",
        code::DEFINE_SHAPE4 => "DefineShape4",
        code::DEFINE_MORPH_SHAPE2 => "DefineMorphShape2",
        code::PLACE_IMAGE_PRIVATE => "PlaceImagePrivate",
        code::DEFINE_SCENE_AND_FRAME_LABEL_DATA => "DefineSceneAndFrameLabelData",
        code::DEFINE_BINARY_DATA => "DefineBinaryData",
        code::DEFINE_FONT_NAME => "DefineFontName",
        code::START_SOUND2 => "StartSound2",
        code::DEFINE_BITS_JPEG4 => "DefineBitsJPEG4",
        code::DEFINE_FONT4 => "DefineFont4",
        code::ENABLE_TELEMETRY => "EnableTelemetry",
        code::PLACE_OBJECT4 => "PlaceObject4",
        code::IGGY_EXTERNAL_IMAGE => "IggyExternalImage",
        code::GFX_EXPORTER_INFO => "ExporterInfo",
        code::GFX_DEFINE_EXTERNAL_IMAGE => "DefineExternalImage",
        code::GFX_FONT_TEXTURE_INFO => "FontTextureInfo",
        code::GFX_DEFINE_EXTERNAL_GRADIENT => "DefineExternalGradient",
        code::GFX_DEFINE_GRADIENT_MAP => "DefineGradientMap",
        code::GFX_DEFINE_COMPACTED_FONT => "DefineCompactedFont",
        code::GFX_DEFINE_EXTERNAL_SOUND => "DefineExternalSound",
        code::GFX_DEFINE_EXTERNAL_STREAM_SOUND => "DefineExternalStreamSound",
        code::GFX_DEFINE_SUB_IMAGE => "DefineSubImage",
        code::GFX_DEFINE_EXTERNAL_IMAGE2 => "DefineExternalImage2",
        _ => return None,
    })
}

/// Tags whose first two body bytes are a character id they *define*
/// (a new character dictionary entry).
const DEFINES_CHARACTER: &[u16] = &[
    code::DEFINE_SHAPE,
    code::DEFINE_BITS,
    code::DEFINE_BUTTON,
    code::DEFINE_FONT,
    code::DEFINE_TEXT,
    code::DEFINE_SOUND,
    code::DEFINE_BITS_LOSSLESS,
    code::DEFINE_SHAPE2,
    code::DEFINE_SHAPE3,
    code::DEFINE_TEXT2,
    code::DEFINE_BUTTON2,
    code::DEFINE_BITS_JPEG2,
    code::DEFINE_BITS_JPEG3,
    code::DEFINE_BITS_LOSSLESS2,
    code::DEFINE_EDIT_TEXT,
    code::DEFINE_VIDEO,
    code::DEFINE_SPRITE,
    code::DEFINE_MORPH_SHAPE,
    code::DEFINE_FONT2,
    code::DEFINE_VIDEO_STREAM,
    code::DEFINE_FONT3,
    code::DEFINE_SHAPE4,
    code::DEFINE_MORPH_SHAPE2,
    code::DEFINE_BINARY_DATA,
    code::DEFINE_BITS_JPEG4,
    code::DEFINE_FONT4,
];

/// Tags whose first two body bytes reference an existing character id.
const REFERENCES_CHARACTER: &[u16] = &[
    code::FREE_CHARACTER,
    code::DEFINE_FONT_INFO,
    code::DEFINE_BUTTON_SOUND,
    code::DEFINE_BUTTON_CXFORM,
    code::NAME_CHARACTER,
    code::FONT_REF,
    code::DEFINE_FONT_INFO2,
    code::DEFINE_FONT_ALIGN_ZONES,
    code::CSM_SETTINGS,
    code::DEFINE_SCALING_GRID,
    code::DEFINE_FONT_NAME,
];

/// Maximum DefineSprite nesting depth before children are kept raw.
const MAX_SPRITE_DEPTH: u32 = 64;

/// One tag. `body` is the exact byte range from the file — it is the source
/// of truth for saving and for on-demand decoding. An explicit edit stores
/// a replacement body in `edited_body`, which wins on save.
#[derive(Debug, Clone)]
pub struct Tag {
    pub code: u16,
    pub long_header: bool,
    /// Byte offset of the tag header within its parent (the SWF body after
    /// the movie header, or a sprite's child tag stream).
    pub offset: usize,
    pub body: Vec<u8>,
    /// Replacement body set by an edit command; used on save instead of `body`.
    pub edited_body: Option<Vec<u8>>,
    /// Parsed children of a DefineSprite.
    pub sprite: Option<Timeline>,
    /// Parse problem; the tag is kept raw with whatever bytes were available.
    pub error: Option<String>,
    /// Length declared by the header of a tag cut off by the end of the file.
    pub declared_len: Option<u32>,
}

/// A tag stream: the tags of one timeline (root SWF or a DefineSprite),
/// plus any bytes found after the End tag.
#[derive(Debug, Clone, Default)]
pub struct Timeline {
    pub tags: Vec<Tag>,
    /// Bytes after the End tag (or after a truncated tag stream).
    pub trailer: Vec<u8>,
}

impl Tag {
    pub fn name(&self) -> String {
        tag_name(self.code).unwrap_or("Unknown").to_string()
    }

    /// Character id carried at the start of the body, when applicable.
    pub fn char_id(&self) -> Option<u16> {
        if self.code == code::IGGY_EXTERNAL_IMAGE {
            return self.body.get(1..3).map(|b| u16::from_le_bytes([b[0], b[1]]));
        }
        let known =
            DEFINES_CHARACTER.contains(&self.code) || REFERENCES_CHARACTER.contains(&self.code);
        if known && self.body.len() >= 2 {
            Some(u16::from_le_bytes([self.body[0], self.body[1]]))
        } else {
            None
        }
    }

    pub fn header_len(&self) -> usize {
        if self.long_header {
            6
        } else {
            2
        }
    }
}

impl Timeline {
    /// Parses a tag stream. The End tag itself is kept in `tags`; bytes
    /// after it go to `trailer` (preserved verbatim for byte-exact saving).
    pub fn parse(data: &[u8]) -> Timeline {
        Self::parse_inner(data, 0)
    }

    fn parse_inner(data: &[u8], depth: u32) -> Timeline {
        let mut tags = Vec::new();
        let mut pos = 0usize;
        let mut trailer: Vec<u8> = Vec::new();

        loop {
            if pos >= data.len() {
                break;
            }
            let rest = data.len() - pos;
            if rest < 2 {
                trailer = data[pos..].to_vec();
                break;
            }
            let hdr = u16::from_le_bytes([data[pos], data[pos + 1]]);
            let tag_code = hdr >> 6;
            let mut long_header = false;
            let mut len = (hdr & 0x3f) as u32;
            if len == 0x3f {
                if rest < 6 {
                    trailer = data[pos..].to_vec();
                    break;
                }
                len = u32::from_le_bytes([
                    data[pos + 2],
                    data[pos + 3],
                    data[pos + 4],
                    data[pos + 5],
                ]);
                long_header = true;
            }

            let body_start = pos + if long_header { 6 } else { 2 };
            if len as usize > data.len() - body_start {
                tags.push(Tag {
                    code: tag_code,
                    long_header,
                    offset: pos,
                    body: data[body_start..].to_vec(),
                    edited_body: None,
                    sprite: None,
                    error: Some(format!(
                        "truncated tag: header declares {len} body bytes but only {} remain",
                        data.len() - body_start
                    )),
                    declared_len: Some(len),
                });
                break;
            }

            let body_end = body_start + len as usize;
            let mut tag = Tag {
                code: tag_code,
                long_header,
                offset: pos,
                body: data[body_start..body_end].to_vec(),
                edited_body: None,
                sprite: None,
                error: None,
                declared_len: None,
            };

            if tag_code == code::DEFINE_SPRITE {
                if tag.body.len() >= 4 {
                    if depth < MAX_SPRITE_DEPTH {
                        tag.sprite = Some(Self::parse_inner(&tag.body[4..], depth + 1));
                    } else {
                        tag.error = Some("sprite nesting too deep; children kept raw".into());
                    }
                } else {
                    tag.error = Some(format!(
                        "DefineSprite body too short: {} bytes",
                        tag.body.len()
                    ));
                }
            }

            tags.push(tag);
            pos = body_end;

            if tag_code == code::END {
                trailer = data[pos..].to_vec();
                break;
            }
        }

        Timeline { tags, trailer }
    }

    /// True when the stream ends with an End tag.
    pub fn has_end(&self) -> bool {
        self.tags.last().is_some_and(|t| t.code == code::END)
    }

    /// Appends the byte-exact serialization of this timeline to `out`.
    pub(crate) fn write_to(&self, out: &mut Vec<u8>) {
        for tag in &self.tags {
            write_tag(out, tag);
        }
        out.extend_from_slice(&self.trailer);
    }
}

fn write_tag(out: &mut Vec<u8>, tag: &Tag) {
    // Serialize children first: a nested edit can change both their data
    // length and header width, which must propagate up every DefineSprite.
    let mut rebuilt;
    let (written, len) = match (&tag.edited_body, &tag.sprite) {
        (Some(bytes), _) => (bytes, bytes.len() as u32),
        (None, Some(sprite)) if tag.code == code::DEFINE_SPRITE && tag.body.len() >= 4 => {
            rebuilt = Vec::with_capacity(tag.body.len());
            rebuilt.extend_from_slice(&tag.body[..4]);
            sprite.write_to(&mut rebuilt);
            (&rebuilt, rebuilt.len() as u32)
        }
        // Preserve a truncated tag's original declaration only when unedited.
        _ => (&tag.body, tag.declared_len.unwrap_or(tag.body.len() as u32)),
    };
    if tag.long_header || len >= 0x3f {
        out.extend_from_slice(&((tag.code << 6) | 0x3f).to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
    } else {
        out.extend_from_slice(&((tag.code << 6) | len as u16).to_le_bytes());
    }
    out.extend_from_slice(written);
}

/// Hex dump helper shared by the CLI.
pub fn hex_preview(body: &[u8], max: usize) -> String {
    let take = body.len().min(max);
    let mut s = String::new();
    for (i, b) in body[..take].iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        s.push_str(&format!("{b:02x}"));
    }
    if body.len() > take {
        s.push_str(&format!(" … (+{} bytes)", body.len() - take));
    }
    s
}

/// Navigates a tag index path such as `12` or `12/3` into a timeline.
pub fn find_by_path<'a>(timeline: &'a Timeline, path: &str) -> Result<&'a Tag> {
    let mut current = timeline;
    let parts: Vec<&str> = path.split('/').collect();
    let (last, parents) = parts
        .split_last()
        .ok_or_else(|| crate::error::Error::BadData("empty path".into()))?;
    for part in parents {
        let idx: usize = part
            .parse()
            .map_err(|_| crate::error::Error::BadData(format!("bad path component {part:?}")))?;
        current = current
            .tags
            .get(idx)
            .ok_or_else(|| crate::error::Error::BadData(format!("no tag at path {part}")))?
            .sprite
            .as_ref()
            .ok_or_else(|| {
                crate::error::Error::BadData(format!("tag {idx} is not a sprite; cannot descend"))
            })?;
    }
    let idx: usize = last
        .parse()
        .map_err(|_| crate::error::Error::BadData(format!("bad path component {last:?}")))?;
    current
        .tags
        .get(idx)
        .ok_or_else(|| crate::error::Error::BadData(format!("no tag at index {idx}")))
}

/// Mutable variant of [`find_by_path`] for edit commands.
pub fn find_by_path_mut<'a>(timeline: &'a mut Timeline, path: &str) -> Result<&'a mut Tag> {
    let mut current = timeline;
    let parts: Vec<&str> = path.split('/').collect();
    let (last, parents) = parts
        .split_last()
        .ok_or_else(|| crate::error::Error::BadData("empty path".into()))?;
    for part in parents {
        let idx: usize = part
            .parse()
            .map_err(|_| crate::error::Error::BadData(format!("bad path component {part:?}")))?;
        current = current
            .tags
            .get_mut(idx)
            .ok_or_else(|| crate::error::Error::BadData(format!("no tag at path {part}")))?
            .sprite
            .as_mut()
            .ok_or_else(|| {
                crate::error::Error::BadData(format!("tag {idx} is not a sprite; cannot descend"))
            })?;
    }
    let idx: usize = last
        .parse()
        .map_err(|_| crate::error::Error::BadData(format!("bad path component {last:?}")))?;
    current
        .tags
        .get_mut(idx)
        .ok_or_else(|| crate::error::Error::BadData(format!("no tag at index {idx}")))
}
