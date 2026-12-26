//! XFL/FLA export: converts a parsed SWF into an XFL directory or a
//! zipped `.fla` (Flash Authoring format, CS6 dialect).
//!
//! v1 scope (mirrors FFDec's XFLConverter for the static subset):
//! - shapes → library `DOMSymbolItem` graphics with FLA edge strings
//! - sprites/buttons → timelines (depth → layer, frame spans merged)
//! - bitmaps → `DOMBitmapItem` + PNG/JPEG in `LIBRARY/` + `bin/*.dat`
//! - text → inline `DOMStaticText`/`DOMDynamicText`/`DOMInputText`
//! - fonts → `DOMFontItem` declarations (text runs carry characters)
//! - AS3 scripts → decompiled `.as` files beside the export
//!
//! Also: classic tweens, sounds, filters, frame scripts, scene splitting,
//! 9-slice grids, component-library organization, inline single-use
//! shapes, DefineFont3 embed ranges. Not exported: video, motion-object
//! tweens, morph shape tweens, StartSound frames, clip events.

mod char_ranges;
mod component_assets;
mod components;
mod filter;
mod framescript;
mod media;
mod shape;
mod sound;
mod text;
mod tween;
mod xml;

pub use framescript::scan_abc as scan_frame_scripts_in_abc;

/// Embedded Adobe playerglobal (flash.*/fl.*/mx.* base classes). SWFs
/// authored for Flash/Scaleform don't contain player classes, so override
/// detection against e.g. `flash.events.Event` needs them.
const PLAYERGLOBAL_SWF: &[u8] = include_bytes!("../../playerglobal.swf");

/// Trait index over the embedded playerglobal:
/// `"pkg.Class::traitName"` per class, including inherited traits.
pub fn player_traits() -> swfdec_as3::classgen::PlayerTraits {
    static CACHE: std::sync::OnceLock<swfdec_as3::classgen::PlayerTraits> = std::sync::OnceLock::new();
    CACHE.get_or_init(load_player_traits).clone()
}

fn load_player_traits() -> swfdec_as3::classgen::PlayerTraits {
    let Ok(swf) = Swf::parse(PLAYERGLOBAL_SWF) else {
        return Default::default();
    };
    let mut abcs: Vec<Abc> = Vec::new();
    for t in &swf.timeline.tags {
        if t.code != code::DO_ABC2 && t.code != code::DO_ABC {
            continue;
        }
        // DoABC body: flags u32 + name NUL-terminated + abc bytes
        let mut pos = 4;
        while pos < t.body.len() && t.body[pos] != 0 {
            pos += 1;
        }
        let bytes = &t.body[pos + 1..];
        if let Ok(abc) = Abc::parse(bytes) {
            abcs.push(abc);
        }
    }
    swfdec_as3::classgen::player_traits_from_abcs(&abcs)
}

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use swfdec_abc::Abc;
use swfdec_core::bitio::BitReader;
use swfdec_core::buttons::{decode_button_tag, ButtonRecord, DecodedButton, BUTTON_TAG_CODES};
use swfdec_core::filters::Filter;
use swfdec_core::fonts::{decode_font_tag, DecodedFont, FONT_TAG_CODES};
use swfdec_core::images::{decode_image_tag, DecodedImage, IMAGE_TAG_CODES};
use swfdec_core::placeobject::{
    decode_place_tag_with_dictionary, decode_remove_tag, decode_set_background_color, PLACE_TAG_CODES,
};
use swfdec_core::shapes::{
    decode_shape_tag, shape_bounds, DecodedShape, Shape, ShapeRecord, FILL_CLIPPED_BITMAP,
    FILL_REPEATING_BITMAP, SHAPE_TAG_CODES,
};
use swfdec_core::swf::Swf;
use swfdec_core::tags::{code, Tag, Timeline};
use swfdec_core::texts::{decode_edit_text, decode_text_tag, DecodedText, EditText};
use swfdec_core::types::{ColorTransform, Matrix, Rect, Rgba};
use thiserror::Error;

use crate::filter::render_filters;
use crate::media::{image_bin_dat, image_extension, image_file_bytes, image_frame_size};
use crate::shape::{
    hex_rgb, render_shape_at, render_shape_for_symbol, shrink_instance_matrix, write_matrix,
};
use crate::text::render_text_element;
use crate::xml::Xml;

#[derive(Debug, Error)]
pub enum Error {
    #[error("core decode error: {0}")]
    Core(#[from] swfdec_core::error::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("AS3 export error: {0}")]
    As3(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Blend mode names indexed by the SWF `blendMode` value (index 0/1 → no attr).
const BLEND_MODES: [&str; 15] = [
    "",
    "",
    "layer",
    "multiply",
    "screen",
    "lighten",
    "darken",
    "difference",
    "add",
    "subtract",
    "invert",
    "alpha",
    "erase",
    "overlay",
    "hardlight",
];

#[derive(Debug, Clone, Default)]
pub struct ExportOptions {
    /// Write an unpacked XFL **directory** instead of the default zipped
    /// `.fla` file.
    pub xfl_dir: bool,
    /// Name (without extension) the exported `.fla` gets — defaults to the
    /// source SWF's stem so `chat.swf` exports as `chat.fla`.
    pub swf_name: String,
    /// Also write decompiled AS3 `.as` files next to the export.
    pub scripts: bool,
    /// Select the AS3 backend for scripts. `None` uses `TSD_ENGINE`, then legacy.
    pub as3_engine: Option<swfdec_as3::classgen::As3Engine>,
}

#[derive(Debug)]
pub struct ExportSummary {
    pub out_path: PathBuf,
    pub symbols: usize,
    pub bitmaps: usize,
    pub texts: usize,
    pub fonts: usize,
    pub layers: usize,
    pub frames: usize,
    pub script_files: usize,
    pub script_engine: Option<swfdec_as3::classgen::As3Engine>,
    pub script_diagnostics: String,
    pub script_diagnostics_path: Option<PathBuf>,
}

/// One placement as accumulated from PlaceObject tags.
#[derive(Debug, Clone, Default)]
struct Placement {
    character_id: Option<u16>,
    matrix: Option<Matrix>,
    color: Option<ColorTransform>,
    name: Option<String>,
    blend_mode: u8,
    visible: Option<bool>,
    clip_depth: u16,
    move_: bool,
    cache_as_bitmap: bool,
    filters: Option<Vec<Filter>>,
}

/// Per-frame events gathered from a tag stream.
#[derive(Debug, Default)]
struct FrameEvents {
    placements: Vec<(u16, Placement)>,
    removes: Vec<u16>,
    labels: Vec<String>,
}

struct TimelineData {
    frames: Vec<FrameEvents>,
}

/// Frame for a timeline tag at 0-based `idx` (= ShowFrames seen so far):
/// tags between the (n-1)th and nth ShowFrame form frame n.
fn frame_at<'a>(frames: &'a mut Vec<FrameEvents>, idx: usize) -> &'a mut FrameEvents {
    while frames.len() <= idx {
        frames.push(FrameEvents::default());
    }
    &mut frames[idx]
}

// Timelines are sliced by scene and cloned when walking nested sprites.
// Use the original tag bytes as keys so all consumers share one decode.
type Placements<'a> = HashMap<(u16, &'a [u8]), (u16, Placement)>;

fn collect_timeline(placements: &Placements<'_>, tags: &[Tag]) -> TimelineData {
    // SWF semantics: the Nth ShowFrame closes frame N, so a timeline has as
    // many frames as ShowFrames. Pre-seeding or pushing on every ShowFrame
    // made each timeline one frame longer than the SWF's own count.
    let mut frames: Vec<FrameEvents> = Vec::new();
    let mut shown: usize = 0;
    for t in tags {
        match t.code {
            code::PLACE_OBJECT
            | code::PLACE_OBJECT2
            | code::PLACE_OBJECT3
            | code::PLACE_OBJECT4 => {
                let placement = &placements[&(t.code, t.body.as_slice())];
                frame_at(&mut frames, shown).placements.push(placement.clone());
            }
            code::REMOVE_OBJECT | code::REMOVE_OBJECT2 => {
                if let Ok((_char_id, depth)) = decode_remove_tag(t.code, &t.body) {
                    // Removal cancels earlier placements at this depth in
                    // the same frame. Later placements start with no state.
                    let frame = frame_at(&mut frames, shown);
                    frame.placements.retain(|(d, _)| *d != depth);
                    frame.removes.push(depth);
                }
            }
            code::FRAME_LABEL => {
                if let Some(name) = read_frame_label(t) {
                    frame_at(&mut frames, shown).labels.push(name);
                }
            }
            code::SHOW_FRAME => {
                shown += 1;
            }
            _ => {}
        }
    }
    // A timeline without any ShowFrame still renders one frame; tags after
    // the last ShowFrame imply one more frame (FFDec adds it too).
    while frames.len() < shown.max(1) {
        frames.push(FrameEvents::default());
    }
    TimelineData { frames }
}

fn read_frame_label(tag: &Tag) -> Option<String> {
    let mut end = 0;
    while end < tag.body.len() && tag.body[end] != 0 {
        end += 1;
    }
    if end == 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&tag.body[..end]).into_owned())
}

/// Library symbol kind per character id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharKind {
    Shape,
    Sprite,
    Button,
    Image,
    Text,
    EditText,
    Font,
    Sound,
    Other,
}

type Rect4 = (i64, i64, i64, i64);

pub struct Exporter<'a> {
    swf: &'a Swf,
    placements: Placements<'a>,
    kinds: HashMap<u16, CharKind>,
    fonts: HashMap<u16, DecodedFont>,
    shapes: HashMap<u16, DecodedShape>,
    shape_nums: HashMap<u16, u32>,
    images: HashMap<u16, DecodedImage>,
    texts: HashMap<u16, DecodedText>,
    edit_texts: HashMap<u16, EditText>,
    buttons: HashMap<u16, DecodedButton>,
    sprite_timelines: HashMap<u16, Vec<Tag>>,
    jpeg_tables: Option<Vec<u8>>,
    /// character id → frame index (0-based) → decompiled AS3 source
    frame_scripts: HashMap<u16, BTreeMap<u32, String>>,
    /// document-class frame scripts for the main timeline
    root_frame_scripts: BTreeMap<u32, String>,
    /// scene (name, start frame offset) from DefineSceneAndFrameLabelData
    scenes: Vec<(String, u32)>,
    /// sound id → parsed DefineSound
    sounds: HashMap<u16, sound::DecodedSound>,
    /// char id → library name without extension ("Symbol 3", "Bitmap 5", "Font 2")
    names: HashMap<u16, String>,
    /// bitmap char id → library path with extension ("Bitmap 5.png")
    bitmap_paths: HashMap<u16, String>,
    /// char ids of small shapes (×20 pre-scaling)
    small_shapes: HashSet<u16>,
    /// single-use shapes inlined into their parent timeline (FFDec
    /// non-library shapes)
    inline_shapes: HashSet<u16>,
    /// library folders implied by nested symbol names (`<folders>` section)
    folders: BTreeSet<String>,
    /// char id → DefineCSMTextSettings (anti-aliasing attrs)
    csm_settings: HashMap<u16, CsmSettings>,
    /// char id → AS3 component definition index (fl.controls.*)
    component_defs: HashMap<u16, usize>,
    /// char id → 9-slice splitter rect (DefineScalingGrid), twips
    scaling_grids: HashMap<u16, Rect>,
    /// bitmap char ids used by smoothed bitmap fills
    smoothed_bitmaps: HashSet<u16>,
    bounds_cache: HashMap<u16, Option<Rect4>>,
    files: BTreeMap<String, Vec<u8>>,
    dat_files: BTreeMap<String, Vec<u8>>,
    class_names: HashMap<u16, String>,
    /// every SymbolClass name per id (Scaleform files attach several)
    class_all_names: HashMap<u16, Vec<String>>,
    export_names: HashMap<u16, String>,
    first_frame_exports: HashSet<u16>,
    document_class: Option<String>,
    background_color: Option<Rgba>,
    item_counter: u32,
    epoch: u64,
    total_layers: usize,
    total_frames: usize,
}

pub fn export(swf: &Swf, out: &Path, opts: &ExportOptions) -> Result<ExportSummary> {
    let selected_engine = if opts.scripts {
        Some(match opts.as3_engine {
            Some(engine) => engine,
            None => swfdec_as3::classgen::resolve_as3_engine(None).map_err(Error::As3)?,
        })
    } else {
        None
    };
    let mut ex = Exporter::new(swf);
    let mut root_abcs = parse_root_abcs(&swf.timeline);
    ex.scan(&root_abcs)?;
    if !opts.scripts {
        root_abcs.clear();
    }

    let dom_document = ex.render_dom_document();

    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    entries.push(("DOMDocument.xml".into(), dom_document.into_bytes()));
    let stem = if opts.swf_name.is_empty() {
        out.file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled".to_string())
    } else {
        opts.swf_name.clone()
    };
    entries.push((
        "PublishSettings.xml".into(),
        ex.render_publish_settings(&stem).into_bytes(),
    ));
    // Explicit folder entries like FFDec's zip (empty, deflate → 2 bytes).
    entries.push(("LIBRARY/".into(), Vec::new()));
    entries.push(("LIBRARY/imported/".into(), Vec::new()));
    for (name, data) in std::mem::take(&mut ex.files) {
        entries.push((format!("LIBRARY/{name}"), data));
    }
    for (name, data) in std::mem::take(&mut ex.dat_files) {
        entries.push((format!("bin/{name}"), data));
    }

    let stats = ExportSummary {
        out_path: PathBuf::new(),
        symbols: ex
            .kinds
            .values()
            .filter(|k| matches!(k, CharKind::Shape | CharKind::Sprite | CharKind::Button))
            .count(),
        bitmaps: ex.images.len(),
        texts: ex.texts.len() + ex.edit_texts.len(),
        fonts: ex.fonts.values().filter(|f| !f.glyphs.is_empty()).count(),
        layers: ex.total_layers,
        frames: ex.total_frames,
        script_files: 0,
        script_engine: None,
        script_diagnostics: String::new(),
        script_diagnostics_path: None,
    };

    let out_path = if opts.xfl_dir {
        for (rel, data) in &entries {
            // explicit folder entries (trailing '/') only create the
            // directory — writing a slash-terminated path fails on Windows
            if rel.ends_with('/') {
                let dir = out.join(rel.trim_end_matches('/'));
                fs::create_dir_all(&dir)?;
                continue;
            }
            let path = out.join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&path, data)?;
        }
        // XFL proxy marker (Flash opens the directory through it).
        let marker = with_extension(out, "xfl");
        fs::write(&marker, "PROXY-CS5")?;
        out.to_path_buf()
    } else {
        // default: a zipped .fla named after the source SWF, written into
        // the output directory (chat.swf → <outdir>/chat.fla)
        let stem = if opts.swf_name.is_empty() {
            out.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "movie".to_string())
        } else {
            opts.swf_name.clone()
        };
        fs::create_dir_all(out)?;
        let fla_path = out.join(format!("{stem}.fla"));
        write_zip(&fla_path, &entries)?;
        fla_path
    };

    drop(entries);
    drop(ex);
    let mut script_files = 0;
    let mut script_engine = None;
    let mut script_diagnostics = String::new();
    let mut script_diagnostics_path = None;
    if opts.scripts {
        // FFDec layout: the .as files sit next to the .fla in the same
        // folder (ChannelList.as beside chat.fla)
        let (count, engine, diagnostics, diagnostics_path) = write_scripts(
            swf,
            &root_abcs,
            out,
            selected_engine.expect("scripts enabled resolves an AS3 engine"),
        )?;
        script_files = count;
        script_engine = Some(engine);
        script_diagnostics = diagnostics;
        script_diagnostics_path = diagnostics_path;
    }

    Ok(ExportSummary {
        out_path,
        script_files,
        script_engine,
        script_diagnostics,
        script_diagnostics_path,
        ..stats
    })
}

fn with_extension(path: &Path, ext: &str) -> PathBuf {
    let mut p = path.to_path_buf();
    if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)) {
        p.set_extension(ext);
    }
    p
}

/// Minimal ZIP writer (deflate entries) — a `.fla` is just a zip of the
/// XFL tree.
fn write_zip(path: &Path, entries: &[(String, Vec<u8>)]) -> Result<()> {
    use flate2::write::DeflateEncoder;
    use flate2::Compression;

    // Stage on the same volume so a failed write never replaces an existing FLA.
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or_else(|| Path::new(".")))?;
    let mut buf = std::io::BufWriter::new(temp.as_file_mut());
    let limit = |_| zip_limit();
    let count = u16::try_from(entries.len()).map_err(limit)?;
    let mut position = 0u32;
    let mut central: Vec<u8> = Vec::new();
    for (name, data) in entries {
        let crc = crc32(data);
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data)?;
        let compressed = enc.finish()?;
        let offset = position;
        let packed = u32::try_from(compressed.len()).map_err(limit)?;
        let raw = u32::try_from(data.len()).map_err(limit)?;
        let name_bytes = name.as_bytes();
        let name_len = u16::try_from(name_bytes.len()).map_err(limit)?;
        position = position.checked_add(30 + u32::from(name_len))
            .and_then(|next| next.checked_add(packed))
            .ok_or_else(zip_limit)?;
        buf.write_all(&0x04034b50u32.to_le_bytes())?;
        buf.write_all(&20u16.to_le_bytes())?; // version needed
        buf.write_all(&0u16.to_le_bytes())?; // flags
        buf.write_all(&8u16.to_le_bytes())?; // deflate
        buf.write_all(&0u16.to_le_bytes())?; // time
        buf.write_all(&0u16.to_le_bytes())?; // date
        buf.write_all(&crc.to_le_bytes())?;
        buf.write_all(&packed.to_le_bytes())?;
        buf.write_all(&raw.to_le_bytes())?;
        buf.write_all(&name_len.to_le_bytes())?;
        buf.write_all(&0u16.to_le_bytes())?; // extra len
        buf.write_all(name_bytes)?;
        buf.write_all(&compressed)?;

        central.extend_from_slice(&0x02014b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&8u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&packed.to_le_bytes());
        central.extend_from_slice(&raw.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let central_offset = position;
    let central_size = u32::try_from(central.len()).map_err(limit)?;
    central_offset.checked_add(central_size).and_then(|end| end.checked_add(22))
        .ok_or_else(zip_limit)?;
    buf.write_all(&central)?;
    buf.write_all(&0x06054b50u32.to_le_bytes())?;
    buf.write_all(&0u16.to_le_bytes())?;
    buf.write_all(&0u16.to_le_bytes())?;
    buf.write_all(&count.to_le_bytes())?;
    buf.write_all(&count.to_le_bytes())?;
    buf.write_all(&central_size.to_le_bytes())?;
    buf.write_all(&central_offset.to_le_bytes())?;
    buf.write_all(&0u16.to_le_bytes())?;
    buf.flush()?;
    drop(buf);
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, e) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB88320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *e = c;
    }
    let mut crc = 0xFFFFFFFFu32;
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFFFFFF
}

impl<'a> Exporter<'a> {
    fn new(swf: &'a Swf) -> Self {
        let epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Exporter {
            swf,
            placements: HashMap::new(),
            kinds: HashMap::new(),
            fonts: HashMap::new(),
            shapes: HashMap::new(),
            shape_nums: HashMap::new(),
            images: HashMap::new(),
            texts: HashMap::new(),
            edit_texts: HashMap::new(),
            buttons: HashMap::new(),
            sprite_timelines: HashMap::new(),
            jpeg_tables: None,
            frame_scripts: HashMap::new(),
            root_frame_scripts: BTreeMap::new(),
            scenes: Vec::new(),
            sounds: HashMap::new(),
            names: HashMap::new(),
            bitmap_paths: HashMap::new(),
            small_shapes: HashSet::new(),
            inline_shapes: HashSet::new(),
            folders: BTreeSet::new(),
            csm_settings: HashMap::new(),
            component_defs: HashMap::new(),
            scaling_grids: HashMap::new(),
            smoothed_bitmaps: HashSet::new(),
            bounds_cache: HashMap::new(),
            files: BTreeMap::new(),
            dat_files: BTreeMap::new(),
            class_names: HashMap::new(),
            class_all_names: HashMap::new(),
            export_names: HashMap::new(),
            first_frame_exports: HashSet::new(),
            document_class: None,
            background_color: None,
            item_counter: 0,
            epoch,
            total_layers: 0,
            total_frames: 0,
        }
    }

    fn next_item_id(&mut self) -> String {
        self.item_counter += 1;
        format!("{:08x}-{:08x}", self.epoch, self.item_counter)
    }

    /// Pass 1: walk all timelines and decode every character tag.
    fn scan(&mut self, root_abcs: &RootAbcs) -> Result<()> {
        let root = &self.swf.timeline;
        self.walk_timeline(&root.tags);
        let sprites = collect_sprites(root);
        for (id, tags) in &sprites {
            self.walk_timeline(tags);
            self.sprite_timelines.insert(*id, tags.clone());
        }
        // AS3 components: chars whose bound class matches a definition.
        for (id, names) in &self.class_all_names {
            for name in names {
                if let Some(ix) = components::definitions()
                    .iter()
                    .position(|d| &d.class_name == name)
                {
                    self.component_defs.insert(*id, ix);
                    break;
                }
            }
        }
        self.scan_background();
        self.classify_characters();
        self.index_placements(&root.tags)?;
        self.build_names();
        self.detect_small_shapes();
        self.compute_inline_shapes(root, &sprites);
        self.apply_component_names(&sprites);
        self.detect_bitmap_smoothing();
        self.scan_frame_scripts(root_abcs);
        self.scan_avm1_scripts(root);
        self.scan_scenes(&root.tags);
        Ok(())
    }

    fn index_placements(&mut self, tags: &'a [Tag]) -> Result<()> {
        for tag in tags {
            if let Some(sprite) = &tag.sprite {
                self.index_placements(&sprite.tags)?;
            }
            let key = (tag.code, tag.body.as_slice());
            if !PLACE_TAG_CODES.contains(&tag.code) || self.placements.contains_key(&key) {
                continue;
            }
            let po = decode_place_tag_with_dictionary(
                tag.code, &tag.body, self.swf.header.version, |id| self.placeable(id),
            ).map_err(|e| swfdec_core::error::Error::BadData(format!(
                "{} at timeline byte {}: {e}", tag.name(), tag.offset
            )))?;
            // PlaceObject3 may select the character by linkage name only.
            let character_id = po.character_id.or_else(|| {
                let class = po.class_name.as_ref()?;
                self.class_all_names.iter()
                    .filter(|(id, names)| self.placeable(**id) && names.contains(class))
                    .map(|(id, _)| *id)
                    .min()
            });
            self.placements.insert(key, (po.depth, Placement {
                character_id,
                matrix: po.matrix,
                color: po.color_transform,
                name: po.name,
                blend_mode: po.blend_mode.unwrap_or(0),
                visible: if po.version < 3 { Some(true) } else { po.visible.map(|v| v != 0) },
                clip_depth: po.clip_depth.unwrap_or(0),
                move_: po.move_,
                cache_as_bitmap: po.bitmap_cache.is_some_and(|v| v != 0),
                // A present but empty list clears the previous filters.
                filters: (po.version >= 3 && tag.body[1] & 1 != 0).then_some(po.filters),
            }));
        }
        Ok(())
    }

    /// FFDec `walkShapeUsages` + `getNonLibraryShapes`: a shape placed
    /// exactly once without instance effects (usage < 2) and without
    /// embedded style banks is inlined as a floating DOMShape instead of a
    /// library symbol.
    fn compute_inline_shapes(&mut self, root: &Timeline, sprites: &[(u16, Vec<Tag>)]) {
        let mut usage: HashMap<u16, u32> = HashMap::new();
        let mut count = |data: &TimelineData, usage: &mut HashMap<u16, u32>| {
            let mut depth_char: HashMap<u16, u16> = HashMap::new();
            let mut depth_effect: HashMap<u16, bool> = HashMap::new();
            for frame in &data.frames {
                for d in &frame.removes {
                    depth_char.remove(d);
                    depth_effect.remove(d);
                }
                for (d, p) in &frame.placements {
                    let onto_existing = depth_char.contains_key(d);
                    if p.move_ != onto_existing {
                        // FFDec counts only consistent state transitions.
                        continue;
                    }
                    if !p.move_ {
                        depth_effect.insert(*d, false);
                    }
                    let mut effect = false;
                    if p.name.is_some() || p.color.is_some() || p.cache_as_bitmap {
                        effect = true;
                    } else if let Some(m) = &p.matrix {
                        if *m != Matrix::IDENTITY {
                            effect = true;
                        }
                    }
                    if effect {
                        depth_effect.insert(*d, true);
                    }
                    let ch = if let Some(c) = p.character_id {
                        depth_char.insert(*d, c);
                        c
                    } else {
                        depth_char.get(d).copied().unwrap_or(0)
                    };
                    if ch == 0 {
                        continue;
                    }
                    let e = usage.entry(ch).or_insert(0);
                    *e += 1 + u32::from(depth_effect.get(d).copied().unwrap_or(false));
                }
            }
        };
        count(&collect_timeline(&self.placements, &root.tags), &mut usage);
        for (_, tags) in sprites {
            count(&collect_timeline(&self.placements, tags), &mut usage);
        }
        // Button records place characters too (one record = one usage).
        for btn in self.buttons.values() {
            for rec in &btn.records {
                if rec.character_id != 0 {
                    *usage.entry(rec.character_id).or_insert(0) += 1;
                }
            }
        }
        self.inline_shapes = usage
            .iter()
            .filter(|(id, u)| {
                **u < 2
                    && self.char_kind(**id) == CharKind::Shape
                    && !self.has_style_banks(**id)
                    && !self.export_names.contains_key(id)
                    && !self.class_names.contains_key(id)
            })
            .map(|(id, _)| *id)
            .collect();
    }

    /// DefineShape3+ shapes with embedded `newStyles` render as multiple
    /// DOMShape layers and must stay in the library.
    fn has_style_banks(&self, id: u16) -> bool {
        self.shapes
            .get(&id)
            .map(|s| {
                s.shape
                    .records
                    .iter()
                    .any(|r| matches!(r, ShapeRecord::StyleChange(sc) if sc.new_styles.is_some()))
            })
            .unwrap_or(false)
    }

    /// True when the sprite timeline carries no placements, removes or
    /// labels at all (collect_timeline always returns at least one frame).
    fn sprite_is_empty(&self, id: u16) -> bool {
        self.sprite_timelines
            .get(&id)
            .map(|tags| {
                collect_timeline(&self.placements, tags)
                    .frames
                    .iter()
                    .all(|f| f.placements.is_empty() && f.removes.is_empty() && f.labels.is_empty())
            })
            .unwrap_or(true)
    }

    // ------------------------------------------------------------------
    // Component library organization (FFDec ComponentLibrary)
    // ------------------------------------------------------------------

    /// Library item name for chars whose bound class name matches a standard
    /// Flash CS component/skin class (`Component Assets/...` path), then
    /// drags exclusively-used child symbols/bitmaps/shapes into the owning
    /// folder; children reachable from several roots go to
    /// `Component Assets/Shared`.
    fn apply_component_names(&mut self, sprites: &[(u16, Vec<Tag>)]) {
        // Root assets: exact class-name hits plus `<Pkg>_fla.Name_N`
        // generated frame classes (strip the `_[0-9]+` suffix).
        // Component definitions claim their characters first (FFDec
        // ComponentLibrary puts component roots before asset names).
        let mut roots: BTreeMap<u16, String> = BTreeMap::new();
        for id in self.component_defs.keys() {
            if let Some(ix) = self.component_defs.get(id) {
                roots.insert(*id, components::definitions()[*ix].name.clone());
            }
        }
        for id in self.kinds.keys() {
            let mut classes: Vec<&str> = self
                .class_all_names
                .get(id)
                .map(|v| v.iter().map(|s| s.as_str()).collect())
                .unwrap_or_default();
            if let Some(n) = self.export_names.get(id) {
                classes.push(n.as_str());
            }
            for cn in &classes {
                if let Some((_, path)) = component_assets::ASSET_NAMES.iter().find(|(k, _)| k == cn)
                {
                    roots.insert(*id, path.to_string());
                    break;
                }
                if let Some(dot) = cn.rfind('.') {
                    let (pkg, bare) = (&cn[..dot], &cn[dot + 1..]);
                    if pkg.ends_with("_fla") {
                        let stem = match bare.rfind('_') {
                            Some(u) if bare[u + 1..].bytes().all(|b| b.is_ascii_digit()) => {
                                &bare[..u]
                            }
                            _ => bare,
                        };
                        if let Some((_, path)) = component_assets::GENERATED_NAMES
                            .iter()
                            .find(|(k, _)| *k == stem)
                        {
                            roots.insert(*id, path.to_string());
                            break;
                        }
                    }
                }
            }
        }
        if roots.is_empty() {
            return;
        }

        // Placed characters per sprite plus the bitmap fills of every shape
        // involved (FFDec getNeededCharacters walks both).
        let shape_bitmaps: HashMap<u16, Vec<u16>> = self
            .shapes
            .iter()
            .map(|(id, s)| (*id, shape::shape_bitmap_fills(&s.shape)))
            .filter(|(_, v)| !v.is_empty())
            .collect();
        let mut children: HashMap<u16, Vec<u16>> = HashMap::new();
        for (id, tags) in sprites {
            let mut set = BTreeSet::new();
            for f in collect_timeline(&self.placements, tags).frames {
                for (_, p) in &f.placements {
                    if let Some(c) = p.character_id {
                        set.insert(c);
                        if let Some(bms) = shape_bitmaps.get(&c) {
                            for b in bms {
                                set.insert(*b);
                            }
                        }
                    }
                }
            }
            children.insert(*id, set.into_iter().collect());
        }

        let root_ids: Vec<u16> = roots.keys().copied().collect();
        let mut assigned_roots: HashSet<u16> = root_ids.iter().copied().collect();
        let mut owners: BTreeMap<u16, BTreeSet<String>> = BTreeMap::new();
        for rid in &root_ids {
            let path = &roots[rid];
            let owner = match path.rfind('/') {
                Some(s) => path[..s].to_string(),
                None => format!("Component Assets/{path}Skins"),
            };
            let mut queue = vec![*rid];
            let mut visited = HashSet::new();
            while let Some(cur) = queue.pop() {
                if !visited.insert(cur) {
                    continue;
                }
                for &child in children.get(&cur).map(|v| v.as_slice()).unwrap_or(&[]) {
                    if child == cur || assigned_roots.contains(&child) {
                        continue;
                    }
                    match self.char_kind(child) {
                        CharKind::Sprite | CharKind::Image | CharKind::Shape => {}
                        _ => continue,
                    }
                    if self.char_kind(child) == CharKind::Shape
                        && self.inline_shapes.contains(&child)
                    {
                        continue; // inlined shapes have no library item
                    }
                    owners.entry(child).or_default().insert(owner.clone());
                    queue.push(child);
                    // A placed shape drags the bitmaps used by its fills.
                    if let Some(bms) = shape_bitmaps.get(&child) {
                        for b in bms {
                            if !assigned_roots.contains(b) && self.char_kind(*b) == CharKind::Image
                            {
                                owners.entry(*b).or_default().insert(owner.clone());
                                queue.push(*b);
                            }
                        }
                    }
                }
            }
        }

        let mut used: HashSet<String> = self.names.values().cloned().collect();
        let unique = |desired: &str, used: &mut HashSet<String>| -> String {
            let mut name = desired.to_string();
            let mut suffix = 2;
            while !used.insert(name.clone()) {
                name = format!("{desired} {suffix}");
                suffix += 1;
            }
            name
        };
        for rid in &root_ids {
            let name = unique(&roots[rid], &mut used);
            self.names.insert(*rid, name);
        }
        for (id, os) in owners {
            let owner = if os.len() == 1 {
                os.iter().next().unwrap().clone()
            } else {
                "Component Assets/Shared".to_string()
            };
            let base = match self.char_kind(id) {
                CharKind::Image => format!("Bitmap {id}"),
                _ => format!("Symbol {id}"),
            };
            let name = unique(&format!("{owner}/{base}"), &mut used);
            self.names.insert(id, name);
        }
        // Bitmap library paths follow the (possibly renamed) item names.
        let images: Vec<u16> = self.images.keys().copied().collect();
        for id in images {
            if let Some(n) = self.names.get(&id).cloned() {
                let ext = self
                    .images
                    .get(&id)
                    .map(media::image_extension)
                    .unwrap_or(".png");
                self.bitmap_paths.insert(id, format!("{n}{ext}"));
            }
        }
        // Folders implied by every nested library name.
        let all_names: Vec<String> = self
            .names
            .values()
            .chain(self.bitmap_paths.values())
            .cloned()
            .collect();
        for name in all_names {
            let mut rest = name.as_str();
            while let Some(s) = rest.rfind('/') {
                self.folders.insert(rest[..s].to_string());
                rest = &rest[..s];
            }
        }
    }

    /// AVM1 DoAction frame scripts, merged under the AS3 ones (root and
    /// each sprite timeline).
    fn scan_avm1_scripts(&mut self, root: &Timeline) {
        let root_scripts = framescript::scan_avm1_timeline(&root.tags);
        for (f, s) in root_scripts {
            self.root_frame_scripts.entry(f).or_insert(s);
        }
        for (id, tags) in &self.sprite_timelines {
            let scripts = framescript::scan_avm1_timeline(tags);
            if !scripts.is_empty() {
                let entry = self.frame_scripts.entry(*id).or_default();
                for (f, s) in scripts {
                    entry.entry(f).or_insert(s);
                }
            }
        }
    }

    /// Parses every DoABC tag and binds addFrameScript frames to the
    /// characters whose SymbolClass / ExportAssets name matches a class.
    fn scan_frame_scripts(&mut self, root_abcs: &RootAbcs) {
        let mut per_class: BTreeMap<String, BTreeMap<u32, String>> = BTreeMap::new();
        let mut scan = |abc: &Abc| {
            for (cls, scripts) in framescript::scan_abc(abc) {
                per_class.entry(cls).or_default().extend(scripts);
            }
        };
        for (_, abc) in root_abcs {
            if let Ok(abc) = abc { scan(abc); }
        }
        for tags in self.sprite_timelines.values() {
            for tag in tags {
                if let Some(bytes) = extract_abc(tag) {
                    if let Ok(abc) = Abc::parse(bytes) { scan(&abc); }
                }
            }
        }
        if per_class.is_empty() {
            return;
        }
        let bind =
            |name: &str, id: u16, frame_scripts: &mut HashMap<u16, BTreeMap<u32, String>>| {
                if let Some(scripts) = per_class.get(name) {
                    let entry = frame_scripts.entry(id).or_default();
                    for (f, s) in scripts {
                        entry.entry(*f).or_insert_with(|| s.clone());
                    }
                }
            };
        for (id, names) in &self.class_all_names {
            for name in names {
                bind(name, *id, &mut self.frame_scripts);
            }
        }
        for (id, name) in &self.export_names {
            bind(name, *id, &mut self.frame_scripts);
        }
        if let Some(dc) = self.document_class.clone() {
            self.root_frame_scripts = per_class.get(&dc).cloned().unwrap_or_default();
        }
        // Ids bound to scripts but with no SWF character definition
        // (Scaleform virtual assets): synthesize a sprite symbol so the
        // Script Layer has a home. Name from the first bound class.
        let mut virtual_id = 60000u16;
        let ids: Vec<u16> = self.frame_scripts.keys().copied().collect();
        for id in ids {
            let defined = matches!(
                self.char_kind(id),
                CharKind::Sprite | CharKind::Shape | CharKind::Button
            ) && (self.sprite_timelines.contains_key(&id)
                || self.shapes.contains_key(&id)
                || self.buttons.contains_key(&id));
            if defined {
                continue;
            }
            loop {
                virtual_id += 1;
                if !self.kinds.contains_key(&virtual_id)
                    && !self.frame_scripts.contains_key(&virtual_id)
                {
                    break;
                }
            }
            let scripts = self.frame_scripts.remove(&id).unwrap_or_default();
            let display = self
                .class_all_names
                .get(&id)
                .and_then(|v| v.first())
                .or_else(|| self.export_names.get(&id))
                .cloned()
                .unwrap_or_else(|| format!("Symbol {id}"));
            let bare = display.rsplit('.').next().unwrap_or(&display).to_string();
            self.kinds.insert(virtual_id, CharKind::Sprite);
            self.names.insert(virtual_id, bare);
            self.sprite_timelines.insert(virtual_id, Vec::new());
            self.frame_scripts.insert(virtual_id, scripts);
        }
        // Scaleform/iggy classes that never bind to a SWF character
        // (SymbolClass carries the binding but the id has no definition)
        // still own real frame scripts. Give each a virtual sprite symbol
        // named after the class so the Script Layer survives the export.
        let mut virtual_id = 60000u16;
        for (cls, scripts) in &per_class {
            if scripts.is_empty() {
                continue;
            }
            let bound_names = self
                .class_all_names
                .values()
                .flatten()
                .any(|n| *n == *cls || n.rsplit('.').next().unwrap_or(n) == *cls);
            if bound_names {
                continue;
            }
            loop {
                virtual_id += 1;
                if !self.kinds.contains_key(&virtual_id)
                    && !self.frame_scripts.contains_key(&virtual_id)
                {
                    break;
                }
            }
            let bare = cls.rsplit('.').next().unwrap_or(cls).to_string();
            self.kinds.insert(virtual_id, CharKind::Sprite);
            self.names.insert(virtual_id, bare);
            self.sprite_timelines.insert(virtual_id, Vec::new());
            self.frame_scripts.insert(virtual_id, scripts.clone());
        }
    }

    /// Reads DefineSceneAndFrameLabelData for the main timeline.
    fn scan_scenes(&mut self, tags: &[Tag]) {
        for t in tags {
            if t.code == code::DEFINE_SCENE_AND_FRAME_LABEL_DATA {
                self.scenes = decode_scene_data(&t.body);
                return;
            }
        }
    }

    fn walk_timeline(&mut self, tags: &[Tag]) {
        for t in tags {
            match t.code {
                code::JPEG_TABLES => {
                    if !t.body.is_empty() && self.jpeg_tables.is_none() {
                        self.jpeg_tables = Some(t.body.clone());
                    }
                }
                code::SET_BACKGROUND_COLOR => {
                    if self.background_color.is_none() {
                        if let Ok(rgb) = decode_set_background_color(&t.body) {
                            self.background_color = Some(Rgba {
                                r: rgb.r,
                                g: rgb.g,
                                b: rgb.b,
                                a: 255,
                            });
                        }
                    }
                }
                code::DEFINE_SCALING_GRID => {
                    // UI16 char id + RECT splitter (twips).
                    if t.body.len() > 2 {
                        let id = u16::from_le_bytes([t.body[0], t.body[1]]);
                        let mut r = BitReader::new(&t.body[2..]);
                        if let Ok(grid) = Rect::read(&mut r) {
                            self.scaling_grids.insert(id, grid);
                        }
                    }
                }
                code::CSM_SETTINGS => {
                    // UI16 id, UB[2] useFlashType, UB[3] gridFit, UB[3] rsv,
                    // F32 thickness, F32 sharpness, UI8 rsv.
                    if t.body.len() >= 12 {
                        let id = u16::from_le_bytes([t.body[0], t.body[1]]);
                        let mut r = BitReader::new(&t.body[2..]);
                        let csm = CsmSettings {
                            use_flash_type: r.ub(2).unwrap_or(0) as u8,
                            grid_fit: r.ub(3).unwrap_or(0) as u8,
                            thickness: r.u32().map(|v| f32::from_bits(v)).unwrap_or(0.0),
                            sharpness: r.u32().map(|v| f32::from_bits(v)).unwrap_or(0.0),
                        };
                        self.csm_settings.insert(id, csm);
                    }
                }
                c if SHAPE_TAG_CODES.contains(&c) => {
                    if let Ok(s) = decode_shape_tag(c, &t.body) {
                        let num = match c {
                            code::DEFINE_SHAPE => 1,
                            code::DEFINE_SHAPE2 => 2,
                            code::DEFINE_SHAPE3 => 3,
                            _ => 4,
                        };
                        self.shape_nums.insert(s.char_id, num);
                        self.shapes.insert(s.char_id, s);
                    }
                }
                code::DEFINE_SPRITE => {}
                c if IMAGE_TAG_CODES.contains(&c) => {
                    if let Ok(img) = decode_image_tag(c, &t.body, self.jpeg_tables.as_deref()) {
                        self.images.insert(img.char_id, img);
                    }
                }
                c if FONT_TAG_CODES.contains(&c) => {
                    if let Ok(f) = decode_font_tag(c, &t.body, self.swf.header.version) {
                        self.fonts.insert(f.char_id, f);
                    }
                }
                code::DEFINE_TEXT | code::DEFINE_TEXT2 => {
                    if let Ok(t2) = decode_text_tag(t.code, &t.body) {
                        self.texts.insert(t2.char_id, t2);
                    }
                }
                code::DEFINE_EDIT_TEXT => {
                    if let Ok(e) = decode_edit_text(&t.body) {
                        self.edit_texts.insert(e.char_id, e);
                    }
                }
                c if BUTTON_TAG_CODES.contains(&c) => {
                    if let Ok(b) = decode_button_tag(c, &t.body, self.swf.header.version) {
                        self.buttons.insert(b.char_id, b);
                    }
                }
                code::SYMBOL_CLASS => self.parse_symbol_class(t),
                code::EXPORT_ASSETS => self.parse_export_assets(t),
                code::DEFINE_SOUND => {
                    if let Some(s) = sound::decode_sound(&t.body) {
                        self.sounds.insert(s.char_id, s);
                    }
                }
                _ => {}
            }
        }
    }

    fn scan_background(&mut self) {
        // walk_timeline already collected it from the root; sprites never
        // carry SetBackgroundColor.
    }

    fn parse_symbol_class(&mut self, tag: &Tag) {
        if tag.body.len() < 2 {
            return;
        }
        // SymbolClass layout: UI16 count, then count × (UI16 char id +
        // null-terminated class name), interleaved — not all ids first.
        let count = u16::from_le_bytes([tag.body[0], tag.body[1]]) as usize;
        let mut pos = 2;
        for _ in 0..count {
            if pos + 2 > tag.body.len() {
                return;
            }
            let id = u16::from_le_bytes([tag.body[pos], tag.body[pos + 1]]);
            pos += 2;
            let mut end = pos;
            while end < tag.body.len() && tag.body[end] != 0 {
                end += 1;
            }
            let name = String::from_utf8_lossy(&tag.body[pos..end]).into_owned();
            pos = end + 1;
            if id == 0 {
                if self.document_class.is_none() && !name.is_empty() {
                    self.document_class = Some(name);
                }
            } else if !name.is_empty() {
                // Scaleform files attach several class names to one id;
                // keep the first for linkage, all of them for script
                // binding (each may carry addFrameScript handlers).
                self.class_names.entry(id).or_insert(name.clone());
                self.class_all_names.entry(id).or_default().push(name);
                self.first_frame_exports.insert(id);
            }
        }
    }

    fn parse_export_assets(&mut self, tag: &Tag) {
        if tag.body.len() < 2 {
            return;
        }
        let count = u16::from_le_bytes([tag.body[0], tag.body[1]]) as usize;
        let mut pos = 2;
        for _ in 0..count {
            if pos + 2 > tag.body.len() {
                return;
            }
            let id = u16::from_le_bytes([tag.body[pos], tag.body[pos + 1]]);
            pos += 2;
            let mut end = pos;
            while end < tag.body.len() && tag.body[end] != 0 {
                end += 1;
            }
            let name = String::from_utf8_lossy(&tag.body[pos..end]).into_owned();
            pos = end + 1;
            if !name.is_empty() {
                self.export_names.insert(id, name);
                self.first_frame_exports.insert(id);
            }
        }
    }

    fn classify_characters(&mut self) {
        let mut kinds = HashMap::new();
        for id in self.shapes.keys() {
            kinds.insert(*id, CharKind::Shape);
        }
        for id in self.sprite_timelines.keys() {
            kinds.entry(*id).or_insert(CharKind::Sprite);
        }
        for id in self.buttons.keys() {
            kinds.entry(*id).or_insert(CharKind::Button);
        }
        for id in self.images.keys() {
            kinds.insert(*id, CharKind::Image);
        }
        for id in self.texts.keys() {
            kinds.insert(*id, CharKind::Text);
        }
        for id in self.edit_texts.keys() {
            kinds.entry(*id).or_insert(CharKind::EditText);
        }
        for id in self.fonts.keys() {
            kinds.insert(*id, CharKind::Font);
        }
        for id in self.sounds.keys() {
            kinds.insert(*id, CharKind::Sound);
        }
        self.kinds = kinds;
    }

    fn build_names(&mut self) {
        let mut names = HashMap::new();
        for (id, kind) in &self.kinds {
            let name = match kind {
                CharKind::Image => format!("Bitmap {id}"),
                CharKind::Font => format!("Font {id}"),
                CharKind::Sound => format!("Sound {id}"),
                _ => format!("Symbol {id}"),
            };
            names.insert(*id, name);
        }
        for (id, name) in &names {
            if self.kinds.get(id) == Some(&CharKind::Image) {
                let ext = self.images.get(id).map(image_extension).unwrap_or(".png");
                self.bitmap_paths.insert(*id, format!("{name}{ext}"));
            }
        }
        self.names = names;
    }

    fn detect_small_shapes(&mut self) {
        self.small_shapes = self
            .shapes
            .keys()
            .copied()
            .filter(|id| shape::is_small_shape(shape_bounds(&self.shapes[id])))
            .collect();
    }

    fn detect_bitmap_smoothing(&mut self) {
        let mut smoothed = HashSet::new();
        let collect = |shape: &Shape, out: &mut HashSet<u16>| {
            for fs in &shape.fill_styles {
                if fs.fill_style_type == FILL_REPEATING_BITMAP
                    || fs.fill_style_type == FILL_CLIPPED_BITMAP
                {
                    out.insert(fs.bitmap_id);
                }
            }
            for rec in &shape.records {
                if let ShapeRecord::StyleChange(scr) = rec {
                    if let Some(ns) = &scr.new_styles {
                        for fs in &ns.fill_styles {
                            if fs.fill_style_type == FILL_REPEATING_BITMAP
                                || fs.fill_style_type == FILL_CLIPPED_BITMAP
                            {
                                out.insert(fs.bitmap_id);
                            }
                        }
                    }
                }
            }
        };
        for s in self.shapes.values() {
            collect(&s.shape, &mut smoothed);
        }
        self.smoothed_bitmaps = smoothed;
    }

    fn char_kind(&self, id: u16) -> CharKind {
        self.kinds.get(&id).copied().unwrap_or(CharKind::Other)
    }

    fn placeable(&self, id: u16) -> bool {
        matches!(
            self.char_kind(id),
            CharKind::Shape
                | CharKind::Sprite
                | CharKind::Button
                | CharKind::Image
                | CharKind::Text
                | CharKind::EditText
        )
    }

    /// Bounds in twips of a character (for `centerPoint3D` and masks).
    fn char_bounds(&mut self, id: u16, depth: usize) -> Option<Rect4> {
        if depth > 48 {
            return None;
        }
        if let Some(c) = self.bounds_cache.get(&id) {
            return *c;
        }
        let b: Option<Rect4> = match self.char_kind(id) {
            CharKind::Shape => self.shapes.get(&id).map(|s| to_i64_rect(shape_bounds(s))),
            CharKind::Image => self.images.get(&id).map(|img| {
                (
                    0i64,
                    0,
                    img.rgba.width() as i64 * 20,
                    img.rgba.height() as i64 * 20,
                )
            }),
            CharKind::Text => self.texts.get(&id).map(|t| {
                (
                    t.bounds.x_min as i64,
                    t.bounds.y_min as i64,
                    t.bounds.x_max as i64,
                    t.bounds.y_max as i64,
                )
            }),
            CharKind::EditText => self.edit_texts.get(&id).map(|t| {
                (
                    t.bounds.x_min as i64,
                    t.bounds.y_min as i64,
                    t.bounds.x_max as i64,
                    t.bounds.y_max as i64,
                )
            }),
            CharKind::Button => {
                let records = self.buttons.get(&id).map(|b| b.records.clone());
                records.map(|recs| {
                    let mut acc: Option<Rect4> = None;
                    for rec in &recs {
                        if let Some(b) = self.char_bounds(rec.character_id, depth + 1) {
                            let b = transform_rect(
                                b,
                                rec.place_matrix.as_ref().unwrap_or(&Matrix::IDENTITY),
                            );
                            acc = Some(union_rect(acc, b));
                        }
                    }
                    acc.unwrap_or((0, 0, 0, 0))
                })
            }
            CharKind::Sprite => {
                let data = self
                    .sprite_timelines
                    .get(&id)
                    .map(|tags| collect_timeline(&self.placements, tags));
                data.map(|d| self.sprite_bounds(&d, depth + 1).unwrap_or((0, 0, 0, 0)))
            }
            _ => None,
        };
        self.bounds_cache.insert(id, b);
        b
    }

    fn sprite_bounds(&mut self, data: &TimelineData, depth: usize) -> Option<Rect4> {
        let mut acc: Option<Rect4> = None;
        for frame in &data.frames {
            for (_dep, p) in &frame.placements {
                let Some(cid) = p.character_id else { continue };
                let Some(b) = self.char_bounds(cid, depth) else {
                    continue;
                };
                let m = p.matrix.unwrap_or(Matrix::IDENTITY);
                acc = Some(union_rect(acc, transform_rect(b, &m)));
            }
        }
        acc
    }

    fn write_linkage(x: &mut Xml, id: u16, ex: &Exporter) {
        let mut export_for_as = false;
        if let Some(cls) = ex.class_names.get(&id) {
            x.attr_s("linkageClassName", cls.clone());
            export_for_as = true;
        }
        if let Some(var) = ex.export_names.get(&id) {
            x.attr_s("linkageIdentifier", var.clone());
            export_for_as = true;
        }
        if export_for_as && !ex.first_frame_exports.contains(&id) {
            x.attr_bool("linkageExportInFirstFrame", false);
        }
        if export_for_as {
            x.attr_bool("linkageExportForAS", true);
        }
    }

    // ------------------------------------------------------------------
    // Media
    // ------------------------------------------------------------------

    fn render_media(&mut self) -> String {
        if self.images.is_empty() && self.sounds.is_empty() {
            return String::new();
        }
        let mut x = Xml::new();
        x.start("media");
        let mut ids: Vec<u16> = self.images.keys().copied().collect();
        ids.sort();
        for id in ids {
            let Some(img) = self.images.get(&id).cloned() else {
                continue;
            };
            let Some(path) = self.bitmap_paths.get(&id).cloned() else {
                continue;
            };
            let bytes = image_file_bytes(&img);
            let dat_name = format!("M {} {}.dat", self.dat_files.len() + 1, self.epoch);
            self.files.insert(path.clone(), bytes.clone());
            self.dat_files.insert(dat_name.clone(), image_bin_dat(&img));
            let (fr, fb) = image_frame_size(&img);

            x.start("DOMBitmapItem");
            x.attr_s("name", path.clone());
            x.attr_s("itemID", self.next_item_id());
            x.attr_int("sourceLastImported", self.epoch as i64);
            x.attr_int("externalFileSize", bytes.len() as i64);
            if self.smoothed_bitmaps.contains(&id) {
                x.attr_bool("allowSmoothing", true);
            }
            // FFDec XFLConverter: JPEG-with-alpha converts to PNG, so the
            // format switch sees PNG with original JPEG — only
            // originalCompressionType is written (no isJPEG, no
            // compressionType); plain JPEG keeps isJPEG; native PNG/GIF
            // write the lossless triple.
            match (img.kind, img.has_alpha) {
                (swfdec_core::images::ImageKind::Jpeg, true) => {
                    x.attr_s("originalCompressionType", "lossless");
                }
                (swfdec_core::images::ImageKind::Jpeg, false) => {
                    x.attr_bool("isJPEG", true);
                }
                _ => {
                    x.attr_bool("useImportedJPEGData", false);
                    x.attr_s("compressionType", "lossless");
                    x.attr_s("originalCompressionType", "lossless");
                }
            }
            Self::write_linkage(&mut x, id, self);
            x.attr_int("quality", 50);
            x.attr_s("href", path);
            x.attr_s("bitmapDataHRef", dat_name);
            x.attr_int("frameRight", fr);
            x.attr_int("frameBottom", fb);
            x.end();
        }

        // Sounds: MP3 verbatim; PCM/ADPCM decode to WAV (bin/*.dat holds
        // the raw decoded PCM like FFDec).
        let mut sids: Vec<u16> = self.sounds.keys().copied().collect();
        sids.sort();
        for id in sids {
            let Some(snd) = self.sounds.get(&id).cloned() else {
                continue;
            };
            let Some(media) = sound::export_media(&snd) else {
                continue;
            };
            let name = self
                .names
                .get(&id)
                .cloned()
                .unwrap_or_else(|| format!("Sound {id}"));
            let (bytes, pcm, ext, samples) = match media {
                sound::SoundMedia::Mp3(b) => (b, Vec::new(), "mp3", snd.sample_count as usize),
                sound::SoundMedia::Wav {
                    bytes,
                    pcm,
                    samples,
                } => (bytes, pcm, "wav", samples),
            };
            let file_name = format!("{name}.{ext}");
            self.files.insert(file_name.clone(), bytes.clone());
            let dat_name = if pcm.is_empty() {
                None
            } else {
                let dn = format!("M {} {}.dat", self.dat_files.len() + 1, self.epoch);
                self.dat_files.insert(dn.clone(), pcm);
                Some(dn)
            };
            x.start("DOMSoundItem");
            x.attr_s("name", file_name.clone());
            x.attr_s("itemID", self.next_item_id());
            x.attr_int("sourceLastImported", self.epoch as i64);
            x.attr_int("externalFileSize", bytes.len() as i64);
            Self::write_linkage(&mut x, id, self);
            x.attr_s("href", file_name);
            if let Some(dn) = dat_name {
                x.attr_s("soundDataHRef", dn);
            }
            x.attr_s(
                "format",
                format!(
                    "{}kHz {}bit {}",
                    snd.rate / 1000,
                    if snd.is_16bit { "16" } else { "8" },
                    if snd.stereo { "Stereo" } else { "Mono" }
                ),
            );
            x.attr_int("exportBits", if snd.is_16bit { 16 } else { 8 });
            x.attr_int("sampleCount", samples as i64);
            x.end();
        }
        x.end();
        x.finish()
    }

    // ------------------------------------------------------------------
    // Library symbols
    // ------------------------------------------------------------------

    /// Renders the `<symbols>` section of DOMDocument and fills
    /// `self.files` with `LIBRARY/*.xml`.
    /// Character ids placed on any timeline (root or sprite).
    fn collect_references(&self) -> HashSet<u16> {
        let mut refs: HashSet<u16> = self.placements.values()
            .filter_map(|(_, placement)| placement.character_id)
            .collect();
        // Buttons reference characters too.
        for btn in self.buttons.values() {
            for rec in &btn.records {
                refs.insert(rec.character_id);
            }
        }
        refs
    }

    /// Minimal library item for characters whose body could not be
    /// rendered (keeps `libraryItemName` references resolvable).
    fn render_empty_symbol(&mut self, id: u16, kind: CharKind, item_id: &str) -> Option<String> {
        let mut x = Xml::new();
        self.symbol_item_open(
            &mut x,
            id,
            item_id,
            match kind {
                CharKind::Shape => Some("graphic"),
                CharKind::Button => Some("button"),
                _ => None,
            },
        );
        x.start("timeline");
        x.start("DOMTimeline");
        x.attr_s("name", self.short_name(id));
        x.attr_int("currentFrame", 0);
        x.start("layers");
        x.start("DOMLayer");
        x.attr_s("name", "Layer 1");
        x.attr_s("color", "#4FFF4F");
        x.start("frames");
        x.start("DOMFrame");
        x.attr_int("index", 0);
        x.attr_int("keyMode", 9728);
        x.empty("elements");
        x.end();
        x.end(); // frames
        x.end(); // DOMLayer
        x.end(); // layers
        x.end(); // DOMTimeline
        x.end(); // timeline
        x.end(); // DOMSymbolItem
        Some(x.finish())
    }

    fn render_symbols(&mut self) -> String {
        let mut x = Xml::new();
        x.start("symbols");
        let mut ids: Vec<u16> = self
            .kinds
            .iter()
            .filter(|(_, k)| matches!(k, CharKind::Shape | CharKind::Sprite | CharKind::Button))
            .map(|(id, _)| *id)
            .collect();
        ids.sort();

        // Every symbol placed on any timeline must reach the library, even
        // if its content renders empty, or the document would carry
        // dangling libraryItemName references.
        let referenced = self.collect_references();

        for id in ids {
            let kind = self.char_kind(id);
            if kind == CharKind::Shape && self.inline_shapes.contains(&id) {
                continue; // single-use shape rendered inline, not a library item
            }
            // A linkage is also a reference: ActionScript can instantiate an
            // empty library sprite without any placement in the SWF.
            if kind == CharKind::Sprite
                && self.sprite_is_empty(id)
                && !referenced.contains(&id)
                && !self.frame_scripts.contains_key(&id)
                && !self.class_names.contains_key(&id)
                && !self.export_names.contains_key(&id)
            {
                continue;
            }
            // XFLConverter allocates one itemID per symbol. The document's
            // Include and the referenced XML root must identify the same item.
            let item_id = self.next_item_id();
            let body = match kind {
                CharKind::Shape => self.render_shape_symbol(id, &item_id),
                CharKind::Sprite => self.render_sprite_symbol(id, &item_id),
                CharKind::Button => self.render_button_symbol(id, &item_id),
                _ => None,
            }
            .or_else(|| self.render_empty_symbol(id, kind, &item_id));
            let Some(body) = body else { continue };
            let name = self.names.get(&id).cloned().unwrap_or_default();
            let file = format!("{name}.xml");
            self.files.insert(file.clone(), body.into_bytes());

            x.start("Include");
            x.attr_s("href", file);
            x.attr_s("itemID", item_id);
            match kind {
                CharKind::Shape => x.attr_s("itemIcon", "1"),
                CharKind::Button => x.attr_s("itemIcon", "0"),
                _ => {}
            }
            x.attr_bool("loadImmediate", false);
            x.attr_int("lastModified", self.epoch as i64);
            x.end();
        }
        x.end();
        x.finish()
    }

    fn symbol_item_open(&self, x: &mut Xml, id: u16, item_id: &str, symbol_type: Option<&str>) {
        self.symbol_item_open_as(x, id, item_id, symbol_type, "DOMSymbolItem")
    }

    fn symbol_item_open_as(
        &self,
        x: &mut Xml,
        id: u16,
        item_id: &str,
        symbol_type: Option<&str>,
        root_tag: &str,
    ) {
        let name = self.names.get(&id).cloned().unwrap_or_default();
        x.start(root_tag);
        x.attr_s("xmlns:xsi", "http://www.w3.org/2001/XMLSchema-instance");
        x.attr_s("xmlns", "http://ns.adobe.com/xfl/2008/");
        x.attr_s("name", name.clone());
        x.attr_s("itemID", item_id);
        if let Some(st) = symbol_type {
            x.attr_s("symbolType", st);
        }
        // DefineScalingGrid → 9-slice guides (px, FFDec XFLConverter).
        if let Some(g) = self.scaling_grids.get(&id) {
            x.attr_s("scaleGridLeft", format!("{}", g.x_min as f64 / 20.0));
            x.attr_s("scaleGridRight", format!("{}", g.x_max as f64 / 20.0));
            x.attr_s("scaleGridTop", format!("{}", g.y_min as f64 / 20.0));
            x.attr_s("scaleGridBottom", format!("{}", g.y_max as f64 / 20.0));
        }
        x.attr_int("lastModified", self.epoch as i64);
        Self::write_linkage(x, id, self);
    }

    fn render_shape_symbol(&mut self, id: u16, item_id: &str) -> Option<String> {
        let ds = self.shapes.get(&id)?.clone();
        let shape_num = self.shape_nums.get(&id).copied().unwrap_or(3);
        let _name = self.names.get(&id)?.clone();
        let bitmaps = self.bitmap_paths.clone();

        // Style-bank shapes split into one DOMLayer per bank (FFDec
        // convertShape useLayers) so FLA keeps every paint editable.
        let layer_xmls = shape::render_shape_layers(&ds.shape, shape_num, &bitmaps);
        let layer_xmls: Vec<String> = if layer_xmls.len() > 1 {
            layer_xmls
        } else {
            let bounds = shape_bounds(&ds);
            let shape_xml = render_shape_for_symbol(&ds.shape, shape_num, bounds, &bitmaps);
            if shape_xml.trim().is_empty() {
                return None;
            }
            vec![shape_xml]
        };

        let mut x = Xml::new();
        self.symbol_item_open(&mut x, id, item_id, Some("graphic"));
        x.start("timeline");
        x.start("DOMTimeline");
        x.attr_s("name", self.short_name(id));
        x.attr_int("currentFrame", 0);
        x.start("layers");
        for (i, shape_xml) in layer_xmls.iter().enumerate() {
            x.start("DOMLayer");
            x.attr_s("name", format!("Layer {}", i + 1));
            x.attr_s("color", "#4FFF4F");
            // FFDec shape layers carry no current/isSelected marks.
            x.start("frames");
            x.start("DOMFrame");
            x.attr_int("index", 0);
            x.attr_int("keyMode", shape::KEY_MODE_SHAPE_LAYERS);
            x.attr_bool("motionTweenScale", false);
            x.start("elements");
            x.raw_indented(shape_xml.trim_end_matches('\n'));
            x.end();
            x.end();
            x.end(); // frames
            x.end(); // DOMLayer
        }
        x.end(); // layers
        x.end(); // DOMTimeline
        x.end(); // timeline
        x.end(); // DOMSymbolItem
        Some(x.finish())
    }

    /// Bare library name (after the last `/`) — FFDec names DOMTimeline
    /// with the short form while DOMSymbolItem/libraryItemName carry the
    /// full path.
    fn short_name(&self, id: u16) -> String {
        let n = self.names.get(&id).cloned().unwrap_or_default();
        match n.rfind('/') {
            Some(s) => n[s + 1..].to_string(),
            None => n,
        }
    }

    fn render_sprite_symbol(&mut self, id: u16, item_id: &str) -> Option<String> {
        let name = self.names.get(&id)?.clone();
        let tags = self.sprite_timelines.get(&id)?.clone();
        let data = collect_timeline(&self.placements, &tags);
        let scripts = self.frame_scripts.get(&id).cloned().unwrap_or_default();

        let component = self.component_defs.get(&id).copied();
        let mut x = Xml::new();
        self.symbol_item_open_as(
            &mut x,
            id,
            item_id,
            None,
            if component.is_some() {
                "DOMComponentItem"
            } else {
                "DOMSymbolItem"
            },
        );
        if let Some(ix) = component {
            // AS3 component (FFDec ComponentConverter.convert): the symbol
            // root becomes a DOMComponentItem with live-preview metadata.
            let def = &components::definitions()[ix];
            let preview_file = format!("{}.swf", components::preview_stem(&def.name));
            let icon_file = format!("{}.dat", components::icon_stem(&def.name));
            x.attr_s("actionscriptClass", def.class_name.clone());
            x.attr_s("tooltip", def.name.clone());
            x.attr_bool("parametersAreLocked", true);
            x.attr_int("requiredMinimumASVersion", 3);
            x.attr_int(
                "requiredMinimumPlayerVersion",
                def.minimum_player_version as i64,
            );
            x.attr_s("livePreviewScmHRef", preview_file.clone());
            x.attr_s("livePreviewScmSourceFilename", format!("{}.swf", def.name));
            x.attr_bool("persistLivePreview11", true);
            x.attr_s("livePreview11ScmHRef", preview_file.clone());
            x.attr_s(
                "livePreview11ScmSourceFilename",
                format!("{}.swf", def.name),
            );
            if let Ok(preview) = components::create_preview(self.swf, id, def) {
                self.dat_files.insert(preview_file, preview);
            }
            if !def.icon_id.is_empty() {
                x.attr_s("customIconID", def.icon_id.clone());
            }
            let mut params_xml = components::parameters_as_xml(def, &HashMap::new());
            params_xml.push('\n');
            x.raw_indented(&format!(
                "<parametersAsXML>{}</parametersAsXML>",
                components::cdata_wrap(&params_xml)
            ));
            if let Some(icon) = components::icon_bytes(&def.class_name) {
                self.dat_files.insert(icon_file.clone(), icon.to_vec());
                let mut icon_el = String::from("<customIcon><CustomIcon");
                for (k, v) in &def.icon_attrs {
                    icon_el.push_str(&format!(" {}=\"{}\"", k, v));
                }
                icon_el.push_str(&format!(" href=\"{icon_file}\" />"));
                icon_el.push_str("</customIcon>");
                x.raw_indented(&icon_el);
            }
        }
        x.start("timeline");
        self.render_timeline_layers(&mut x, &self.short_name(id), &data, &scripts);
        x.end(); // timeline
        x.end(); // DOMSymbolItem / DOMComponentItem
        Some(x.finish())
    }

    fn render_button_symbol(&mut self, id: u16, item_id: &str) -> Option<String> {
        let Some(btn) = self.buttons.get(&id).cloned() else {
            return None;
        };
        if btn.records.is_empty() {
            return None;
        }

        let mut x = Xml::new();
        self.symbol_item_open(&mut x, id, item_id, Some("button"));
        x.start("timeline");
        x.start("DOMTimeline");
        x.attr_s("name", self.short_name(id));
        x.attr_int("currentFrame", 0);
        x.start("layers");

        let max_depth = btn.records.iter().map(|r| r.place_depth).max().unwrap_or(0);
        let mut layer_no = 0usize;
        for d in (1..=max_depth).rev() {
            if !btn.records.iter().any(|r| r.place_depth == d) {
                continue;
            }
            layer_no += 1;
            x.start("DOMLayer");
            x.attr_s("name", format!("Layer {layer_no}"));
            x.attr_s("color", random_outline_color(layer_no));
            if d == 1 {
                x.attr_bool("current", true);
                x.attr_bool("isSelected", true);
            }
            x.start("frames");
            // 4 frames: up / over / down / hit.
            let mut frame = 0usize;
            while frame < 4 {
                let Some(rec) = btn
                    .records
                    .iter()
                    .find(|r| r.place_depth == d && state_active(r, frame))
                else {
                    frame += 1;
                    continue;
                };
                let mut duration = 0;
                while frame + duration < 4
                    && btn
                        .records
                        .iter()
                        .any(|r| r.place_depth == d && state_active(r, frame + duration))
                {
                    duration += 1;
                }
                x.start("DOMFrame");
                x.attr_int("index", frame as i64);
                if duration > 1 {
                    x.attr_int("duration", duration as i64);
                }
                x.attr_int("keyMode", 9728);
                x.start("elements");
                if self.placeable(rec.character_id) {
                    let mut m = rec.place_matrix.clone().unwrap_or(Matrix::IDENTITY);
                    if self.small_shapes.contains(&rec.character_id)
                        && !self.inline_shapes.contains(&rec.character_id)
                    {
                        m = shrink_instance_matrix(&m);
                    }
                    self.render_char_element(
                        &mut x,
                        rec.character_id,
                        &m,
                        rec.color_transform.as_ref(),
                        None,
                        rec.blend_mode.unwrap_or(0),
                        true,
                        &[],
                    );
                }
                x.end();
                x.end();
                frame += duration;
            }
            x.end(); // frames
            x.end(); // DOMLayer
        }

        x.end(); // layers
        x.end(); // DOMTimeline
        x.end(); // timeline
        x.end(); // DOMSymbolItem
        Some(x.finish())
    }

    // ------------------------------------------------------------------
    // Timelines
    // ------------------------------------------------------------------

    /// Renders the `<DOMTimeline>` (layers inside) for one timeline.
    fn render_timeline_layers(
        &mut self,
        x: &mut Xml,
        timeline_name: &str,
        data: &TimelineData,
        scripts: &BTreeMap<u32, String>,
    ) {
        x.start("DOMTimeline");
        x.attr_s("name", timeline_name);

        let frame_count = data.frames.len();
        self.total_frames += frame_count;

        // Stable masks: (mask_depth, clip_depth).
        let masks = detect_masks(data);

        let mut layers: Vec<LayerOut> = Vec::new();
        let mut layer_no = 0usize;

        // Label layers first (front of the stack in Flash). Gaps between
        // labels become empty span frames (FFDec convertLabelsLayers).
        let max_labels = data
            .frames
            .iter()
            .map(|f| f.labels.len())
            .max()
            .unwrap_or(0);
        for li in 0..max_labels {
            let name = if max_labels > 1 {
                format!("Labels Layer {}", li + 1)
            } else {
                "Labels Layer".to_string()
            };
            let mut lx = Xml::new();
            lx.start("DOMLayer");
            lx.attr_s("name", name);
            lx.attr_s("color", random_outline_color(layer_no + 1));
            lx.start("frames");
            let mut wrote = false;
            let mut prev_end = 0usize;
            for (i, frame) in data.frames.iter().enumerate() {
                if frame.labels.len() > li {
                    if i > prev_end {
                        // Empty run between labels: one placeholder span.
                        lx.start("DOMFrame");
                        lx.attr_int("index", prev_end as i64);
                        lx.attr_int("duration", (i - prev_end) as i64);
                        lx.attr_int("keyMode", 9728);
                        lx.empty("elements");
                        lx.end();
                    }
                    lx.start("DOMFrame");
                    lx.attr_int("index", i as i64);
                    lx.attr_int("keyMode", 9728);
                    lx.attr_s("name", frame.labels[li].clone());
                    lx.attr_s("labelType", "name");
                    lx.empty("elements");
                    lx.end();
                    prev_end = i + 1;
                    wrote = true;
                }
            }
            lx.end(); // frames
            lx.end(); // DOMLayer
            if wrote {
                layers.push(LayerOut {
                    xml: lx.finish(),
                    depth: None,
                    mask: None,
                    masked: false,
                });
                layer_no += 1;
            }
        }

        // Script Layer (AS3 addFrameScript / AS2 DoAction) after labels.
        if let Some(xml) = render_script_layer(scripts, frame_count, layer_no + 1) {
            layers.push(LayerOut {
                xml,
                depth: None,
                mask: None,
                masked: false,
            });
            layer_no += 1;
        }

        // Content layers by depth, front (max) to back (1).
        let mut max_depth = 0u16;
        for f in &data.frames {
            for (d, p) in &f.placements {
                max_depth = max_depth.max(*d).max(p.clip_depth);
            }
        }

        for d in (1..=max_depth).rev() {
            let has_content = data
                .frames
                .iter()
                .any(|f| f.placements.iter().any(|(dd, _)| *dd == d) || f.removes.contains(&d));
            if !has_content {
                continue;
            }
            layer_no += 1;
            let Some(xml) = self.render_depth_layer(data, d, layer_no) else {
                layer_no -= 1;
                continue;
            };
            let mask = masks.iter().find(|(md, _)| *md == d).map(|(_, c)| *c);
            let masked = masks.iter().any(|(md, c)| d > *md && d <= *c);
            layers.push(LayerOut {
                xml,
                depth: Some(d),
                mask,
                masked,
            });
        }

        if layers.is_empty() {
            layers.push(self.empty_layer(frame_count));
        }

        // Reorder: a mask layer goes directly before its first masked layer
        // (Flash requires parentLayerIndex to reference an earlier sibling).
        // Masked layers (higher depths) come first in our depth-descending
        // order, so the mask layer is pulled up on demand.
        let mut final_layers: Vec<LayerOut> = Vec::new();
        let mut emitted_masks: HashSet<u16> = HashSet::new();
        for l in layers.iter() {
            if let Some(d) = l.depth {
                if l.masked {
                    if let Some((md, _)) = masks.iter().find(|(m2, c2)| d > *m2 && d <= *c2) {
                        if !emitted_masks.contains(md) {
                            if let Some(ml) = layers
                                .iter()
                                .find(|l2| l2.depth == Some(*md) && l2.mask.is_some())
                            {
                                final_layers.push(ml.clone());
                                emitted_masks.insert(*md);
                            }
                        }
                    }
                }
            }
            final_layers.push(l.clone());
        }
        // Any mask layer whose masked depths never rendered still gets a slot.
        for l in layers.iter() {
            if let Some(d) = l.depth {
                if l.mask.is_some() && !emitted_masks.contains(&d) {
                    final_layers.push(l.clone());
                    emitted_masks.insert(d);
                }
            }
        }

        // parentLayerIndex: index of the mask layer in final_layers.
        let mask_index: HashMap<u16, usize> = final_layers
            .iter()
            .enumerate()
            .filter(|(_, l)| l.mask.is_some())
            .map(|(i, l)| (l.depth.unwrap(), i))
            .collect();

        x.start("layers");
        for l in &final_layers {
            let xml = if l.mask.is_some() {
                inject_layer_attr(
                    &inject_layer_attr(&l.xml, "layerType", "mask"),
                    "locked",
                    "true",
                )
            } else if l.masked {
                match l
                    .depth
                    .and_then(|d| {
                        masks
                            .iter()
                            .find(|(md, c)| d > *md && d <= *c)
                            .map(|(md, _)| *md)
                    })
                    .and_then(|md| mask_index.get(&md).copied())
                {
                    Some(pi) => inject_layer_attr(
                        &inject_layer_attr(&l.xml, "parentLayerIndex", &pi.to_string()),
                        "locked",
                        "true",
                    ),
                    None => l.xml.clone(),
                }
            } else {
                l.xml.clone()
            };
            x.raw_indented(xml.trim_end_matches('\n'));
        }
        x.end(); // layers
        self.total_layers += final_layers.len();
        x.end(); // DOMTimeline
    }

    fn empty_layer(&self, frame_count: usize) -> LayerOut {
        let mut lx = Xml::new();
        lx.start("DOMLayer");
        lx.attr_s("name", "Layer 1");
        lx.attr_s("color", "#4FFF4F");
        lx.attr_bool("current", true);
        lx.attr_bool("isSelected", true);
        lx.start("frames");
        lx.start("DOMFrame");
        lx.attr_int("index", 0);
        lx.attr_int("duration", frame_count.max(1) as i64);
        lx.attr_int("keyMode", 9728);
        lx.empty("elements");
        lx.end();
        lx.end(); // frames
        lx.end(); // DOMLayer
        LayerOut {
            xml: lx.finish(),
            depth: None,
            mask: None,
            masked: false,
        }
    }

    /// One content layer: per-frame element strings merged into spans.
    /// Returns None when the depth never shows any content.
    fn render_depth_layer(
        &mut self,
        data: &TimelineData,
        depth: u16,
        layer_no: usize,
    ) -> Option<String> {
        let mut frame_elements: Vec<String> = Vec::with_capacity(data.frames.len());
        let mut frame_samples: Vec<Option<tween::Sample>> = Vec::with_capacity(data.frames.len());
        let mut state: Option<Placement> = None;

        for (fi, frame) in data.frames.iter().enumerate() {
            for d in &frame.removes {
                if *d == depth {
                    state = None;
                }
            }
            for (d, p) in &frame.placements {
                if *d != depth {
                    continue;
                }
                if !p.move_ || state.is_none() {
                    let mut np = p.clone();
                    if p.character_id.is_none() {
                        np.character_id = state.as_ref().and_then(|c| c.character_id);
                    }
                    state = Some(np);
                } else if let Some(cur) = &mut state {
                    // HasCharacter and Move can both be set. A replacement
                    // then inherits the previous transform and omitted fields.
                    if p.character_id.is_some() {
                        cur.character_id = p.character_id;
                    }
                    cur.move_ = true;
                    if p.matrix.is_some() {
                        cur.matrix = p.matrix.clone();
                    }
                    if p.color.is_some() {
                        cur.color = p.color.clone();
                    }
                    if p.name.is_some() {
                        cur.name = p.name.clone();
                    }
                    if p.blend_mode > 0 {
                        cur.blend_mode = p.blend_mode;
                    }
                    if p.visible.is_some() {
                        cur.visible = p.visible;
                    }
                    if p.clip_depth > 0 {
                        cur.clip_depth = p.clip_depth;
                    }
                    if p.filters.is_some() {
                        cur.filters = p.filters.clone();
                    }
                }
            }

            let mut s = String::new();
            let mut sample = None;
            if let Some(p) = &state {
                if let Some(cid) = p.character_id {
                    if self.placeable(cid) {
                        let mut x = Xml::new();
                        let mut m = p.matrix.clone().unwrap_or(Matrix::IDENTITY);
                        if self.small_shapes.contains(&cid) && !self.inline_shapes.contains(&cid) {
                            m = shrink_instance_matrix(&m);
                        }
                        let filters = p.filters.as_deref().unwrap_or_default();
                        let visible = p.visible.unwrap_or(true);
                        self.render_char_element(
                            &mut x,
                            cid,
                            &m,
                            p.color.as_ref(),
                            p.name.as_deref(),
                            p.blend_mode,
                            visible,
                            filters,
                        );
                        s = x.finish();
                        // Tweenable snapshots: single symbol instance with
                        // no filters (text/bitmap don't tween in XFL;
                        // inlined shapes have no instance to tween).
                        if filters.is_empty()
                            && !self.inline_shapes.contains(&cid)
                            && matches!(
                                self.char_kind(cid),
                                CharKind::Shape | CharKind::Sprite | CharKind::Button
                            )
                        {
                            let identity = (cid, p.name.clone(), p.blend_mode, visible);
                            sample = tween::sample_from(
                                fi,
                                1,
                                identity,
                                &m,
                                p.color.as_ref(),
                                !p.move_,
                            );
                        }
                    }
                }
            }
            frame_elements.push(s);
            frame_samples.push(sample);
        }

        let any_content = frame_elements.iter().any(|s| !s.trim().is_empty());
        if !any_content {
            return None;
        }

        // Merge identical adjacent frames into hold spans.
        struct Span {
            start: usize,
            duration: usize,
            xml: String,
            sample: Option<tween::Sample>,
        }
        let mut spans: Vec<Span> = Vec::new();
        let mut i = 0usize;
        while i < frame_elements.len() {
            let cur = frame_elements[i].clone();
            let mut j = i;
            while j + 1 < frame_elements.len() && frame_elements[j + 1] == cur {
                j += 1;
            }
            let duration = j - i + 1;
            let mut sample = frame_samples[i].clone();
            if let Some(smp) = &mut sample {
                smp.index = i;
                smp.duration = duration;
            }
            spans.push(Span {
                start: i,
                duration,
                xml: cur,
                sample,
            });
            i = j + 1;
        }

        // Classic-tween detection over the merged spans (FFDec runs the
        // same detection on its merged frame list).
        let samples: Vec<tween::Sample> = spans.iter().filter_map(|s| s.sample.clone()).collect();
        let ranges = tween::detect_ranges(&samples);

        // Map (sample list position) back to spans for replacement. Both
        // lists are in span order, so track sample positions per span.
        let mut sample_ix_of_span: Vec<usize> = Vec::with_capacity(spans.len());
        let mut run = 0usize;
        for s in &spans {
            sample_ix_of_span.push(run);
            if s.sample.is_some() {
                run += 1;
            }
        }
        let mut span_is_tween_head: HashMap<usize, i32> = HashMap::new();
        let mut span_in_tween: HashSet<usize> = HashSet::new();
        for r in &ranges {
            let start_span = sample_ix_of_span
                .iter()
                .position(|&sx| sx == r.start_ix)
                .unwrap_or(spans.len());
            let end_span = sample_ix_of_span
                .iter()
                .position(|&sx| sx == r.end_ix)
                .unwrap_or(spans.len());
            if start_span >= spans.len() || end_span >= spans.len() {
                continue;
            }
            let accel = r.acceleration;
            span_is_tween_head.insert(start_span, accel);
            for mid in start_span + 1..end_span {
                span_in_tween.insert(mid);
            }
        }

        let mut lx = Xml::new();
        lx.start("DOMLayer");
        lx.attr_s("name", format!("Layer {layer_no}"));
        lx.attr_s("color", random_outline_color(layer_no));
        if depth == 1 {
            lx.attr_bool("current", true);
            lx.attr_bool("isSelected", true);
        }
        lx.start("frames");
        for (si, span) in spans.iter().enumerate() {
            let empty = span.xml.trim().is_empty();
            if let Some(&accel) = span_is_tween_head.get(&si) {
                // Tween header: keyMode 22017, tweenType motion, hold the
                // span up to (but excluding) the endpoint keyframe.
                let end_ix = ranges
                    .iter()
                    .find(|r| sample_ix_of_span.iter().position(|&sx| sx == r.start_ix) == Some(si))
                    .map(|r| r.end_ix)
                    .unwrap_or(span.start);
                let end_frame = samples
                    .get(end_ix)
                    .map(|s| s.index)
                    .unwrap_or(span.start + 1);
                let dur = end_frame - span.start;
                let rotated = span
                    .sample
                    .as_ref()
                    .is_some_and(|s| s.matrix[1] != 0.0 || s.matrix[2] != 0.0)
                    || spans.iter().zip(sample_ix_of_span.iter()).any(|(sp, &sx)| {
                        sx == end_ix
                            && sp
                                .sample
                                .as_ref()
                                .is_some_and(|s| s.matrix[1] != 0.0 || s.matrix[2] != 0.0)
                    });
                lx.start("DOMFrame");
                lx.attr_int("index", span.start as i64);
                lx.attr_s("tweenType", "motion");
                lx.attr_bool("motionTweenScale", true);
                lx.attr_int("acceleration", accel as i64);
                if rotated {
                    lx.attr_s("motionTweenRotate", "auto");
                }
                if dur > 1 {
                    lx.attr_int("duration", dur as i64);
                }
                lx.attr_int("keyMode", 22017);
                lx.start("elements");
                if !empty {
                    lx.raw_indented(span.xml.trim_end_matches('\n'));
                }
                lx.end();
                lx.end();
                continue;
            }
            if span_in_tween.contains(&si) {
                continue; // consumed by the tween span
            }
            lx.start("DOMFrame");
            lx.attr_int("index", span.start as i64);
            if span.duration > 1 {
                lx.attr_int("duration", span.duration as i64);
            }
            lx.attr_int("keyMode", 9728);
            lx.start("elements");
            if !empty {
                lx.raw_indented(span.xml.trim_end_matches('\n'));
            }
            lx.end();
            lx.end();
        }
        lx.end(); // frames
        lx.end(); // DOMLayer
        Some(lx.finish())
    }

    /// Renders the element for one placed character.
    #[allow(clippy::too_many_arguments)]
    fn render_char_element(
        &mut self,
        x: &mut Xml,
        cid: u16,
        matrix: &Matrix,
        color: Option<&ColorTransform>,
        instance_name: Option<&str>,
        blend: u8,
        visible: bool,
        filters: &[Filter],
    ) {
        let name = self.names.get(&cid).cloned().unwrap_or_default();
        match self.char_kind(cid) {
            CharKind::Shape if self.inline_shapes.contains(&cid) => {
                // FFDec non-library shape: a floating DOMShape with the
                // placement matrix baked into the edges/styles (no instance
                // wrapper, no ×20 pre-scaling). Instance effects (name,
                // color transform, non-identity matrix) would have raised
                // the usage count above the inline threshold.
                if let Some(ds) = self.shapes.get(&cid).cloned() {
                    let shape_num = self.shape_nums.get(&cid).copied().unwrap_or(3);
                    let bitmaps = self.bitmap_paths.clone();
                    let xml = render_shape_at(&ds.shape, shape_num, matrix, &bitmaps);
                    if !xml.trim().is_empty() {
                        x.raw_indented(xml.trim_end_matches('\n'));
                    }
                }
            }
            CharKind::Shape => {
                x.start("DOMSymbolInstance");
                x.attr_s("libraryItemName", name);
                if let Some(n) = instance_name {
                    x.attr_s("name", n);
                }
                x.attr_s("symbolType", "graphic");
                x.attr_s("loop", "loop");
                write_blend(x, blend);
                if !visible {
                    x.attr_bool("isVisible", false);
                }
                x.start("matrix");
                write_matrix(x, matrix);
                x.end();
                x.start("transformationPoint");
                x.empty("Point");
                x.end();
                write_color(x, color);
                x.raw_indented(&render_filters(filters));
                x.end();
            }
            CharKind::Sprite if self.component_defs.contains_key(&cid) => {
                // FFDec convertInstances: component placements become
                // DOMComponentInstance with sequential uniqueIDs.
                x.start("DOMComponentInstance");
                x.attr_s("libraryItemName", name);
                if let Some(n) = instance_name {
                    x.attr_s("name", n);
                }
                write_blend(x, blend);
                if !visible {
                    x.attr_bool("isVisible", false);
                }
                if let Some((min_x, min_y, max_x, max_y)) = self.char_bounds(cid, 0) {
                    // FFDec quirk: tx + spriteRect.getWidth()/2 (bounds
                    // origin ignored), computed in f64 without integer
                    // rounding.
                    let cx = (matrix.translate_x as f64 + (max_x - min_x) as f64 / 2.0) / 20.0;
                    let cy = (matrix.translate_y as f64 + (max_y - min_y) as f64 / 2.0) / 20.0;
                    x.attr_f64("centerPoint3DX", cx);
                    x.attr_f64("centerPoint3DY", cy);
                }
                x.start("matrix");
                write_matrix(x, matrix);
                x.end();
                x.start("transformationPoint");
                x.empty("Point");
                x.end();
                x.attr_int("uniqueID", 1);
                if let Some(ix) = self.component_defs.get(&cid) {
                    let def = &components::definitions()[*ix];
                    let mut params_xml = components::parameters_as_xml(def, &HashMap::new());
                    params_xml.push('\n');
                    x.raw_indented(&format!(
                        "<parametersAsXML>{}</parametersAsXML>",
                        components::cdata_wrap(&params_xml)
                    ));
                }
                write_color(x, color);
                x.raw_indented(&render_filters(filters));
                x.end();
            }
            CharKind::Sprite => {
                x.start("DOMSymbolInstance");
                x.attr_s("libraryItemName", name);
                if let Some(n) = instance_name {
                    x.attr_s("name", n);
                }
                write_blend(x, blend);
                if !visible {
                    x.attr_bool("isVisible", false);
                }
                if let Some((min_x, min_y, max_x, max_y)) = self.char_bounds(cid, 0) {
                    // FFDec quirk: tx + spriteRect.getWidth()/2 (bounds
                    // origin ignored), computed in f64 without integer
                    // rounding.
                    let cx = (matrix.translate_x as f64 + (max_x - min_x) as f64 / 2.0) / 20.0;
                    let cy = (matrix.translate_y as f64 + (max_y - min_y) as f64 / 2.0) / 20.0;
                    x.attr_f64("centerPoint3DX", cx);
                    x.attr_f64("centerPoint3DY", cy);
                }
                x.start("matrix");
                write_matrix(x, matrix);
                x.end();
                x.start("transformationPoint");
                x.empty("Point");
                x.end();
                write_color(x, color);
                x.raw_indented(&render_filters(filters));
                x.end();
            }
            CharKind::Button => {
                x.start("DOMSymbolInstance");
                x.attr_s("libraryItemName", name);
                if let Some(n) = instance_name {
                    x.attr_s("name", n);
                }
                x.attr_s("symbolType", "button");
                write_blend(x, blend);
                if !visible {
                    x.attr_bool("isVisible", false);
                }
                x.start("matrix");
                write_matrix(x, matrix);
                x.end();
                x.start("transformationPoint");
                x.empty("Point");
                x.end();
                write_color(x, color);
                x.raw_indented(&render_filters(filters));
                x.end();
            }
            CharKind::Image => {
                x.start("DOMBitmapInstance");
                x.attr_s(
                    "libraryItemName",
                    self.bitmap_paths.get(&cid).cloned().unwrap_or_default(),
                );
                if let Some(n) = instance_name {
                    x.attr_s("name", n);
                }
                if !visible {
                    x.attr_bool("isVisible", false);
                }
                x.start("matrix");
                write_matrix(x, matrix);
                x.end();
                x.start("transformationPoint");
                x.empty("Point");
                x.end();
                x.end();
            }
            CharKind::Text | CharKind::EditText => {
                if self.char_kind(cid) == CharKind::Text {
                    if let Some(t) = self.texts.get(&cid).cloned() {
                        render_text_element(
                            x,
                            Some(&t),
                            None,
                            Some(matrix),
                            &self.fonts,
                            self.csm_settings.get(&cid),
                            instance_name,
                        );
                    }
                } else if let Some(t) = self.edit_texts.get(&cid).cloned() {
                    render_text_element(
                        x,
                        None,
                        Some(&t),
                        Some(matrix),
                        &self.fonts,
                        self.csm_settings.get(&cid),
                        instance_name,
                    );
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------------
    // DOMDocument / PublishSettings
    // ------------------------------------------------------------------

    fn render_fonts(&mut self) -> String {
        if self.fonts.is_empty() {
            return String::new();
        }
        let mut x = Xml::new();
        x.start("fonts");
        let mut ids: Vec<u16> = self.fonts.keys().copied().collect();
        ids.sort();
        let mut wrote = false;
        let mut font_counter = 0usize;
        for id in ids {
            let f = &self.fonts[&id];
            if f.glyphs.is_empty() || f.codes.is_empty() {
                continue;
            }
            font_counter += 1;
            wrote = true;
            let name = self.names.get(&id).cloned().unwrap_or_default();
            let trimmed = f.name.trim();
            // FFDec writes the PostScript name (installed-font lookup).
            let font_name = if trimmed.is_empty() {
                "Times New Roman".to_string()
            } else {
                trimmed.to_string()
            };
            let font_name = match font_name.as_str() {
                "Arial" => "ArialMT".to_string(),
                "Times New Roman" => "TimesNewRomanPSMT".to_string(),
                "Courier New" => "CourierNewPSMT".to_string(),
                other => other.to_string(),
            };

            // embedRanges: standard ranges fully covered by the code table
            // (FFDec convertFonts), removed from embeddedCharacters.
            let mut sorted_codes = f.codes.clone();
            sorted_codes.sort();
            sorted_codes.dedup();
            let mut chars: Vec<(u16, char)> = sorted_codes
                .iter()
                .map(|c| (*c, char::from_u32(*c as u32).unwrap_or('\u{FFFD}')))
                .collect();
            let mut embed_ranges = String::new();
            let mut all_ranges = true;
            for (ri, range) in char_ranges::CHARACTER_RANGES.iter().enumerate() {
                if char_ranges::range_covered(range, &f.codes) {
                    char_ranges::strip_range(range, &mut chars);
                    if !embed_ranges.is_empty() {
                        embed_ranges.push('|');
                    }
                    embed_ranges.push_str(&(ri + 1).to_string());
                } else {
                    all_ranges = false;
                }
            }
            if all_ranges {
                embed_ranges = "9999".to_string();
            }
            let mut embedded: String = chars.iter().map(|(_, c)| c).collect();
            embedded = embedded.replace('\u{00A0}', "");
            embedded.retain(|c| (c as u32) >= 32 || c == '\t' || c == '\n' || c == '\r');

            x.start("DOMFontItem");
            x.attr_s("name", name);
            x.attr_s("itemID", self.next_item_id());
            x.attr_s("font", font_name);
            x.attr_int("size", 0);
            x.attr_int("id", font_counter as i64);
            x.attr_s("embedRanges", embed_ranges);
            Self::write_linkage(&mut x, id, self);
            if !embedded.is_empty() {
                x.attr_s("embeddedCharacters", embedded);
            }
            x.end();
        }
        x.end();
        if wrote {
            x.finish()
        } else {
            String::new()
        }
    }

    fn render_dom_document(&mut self) -> String {
        let bg_hex = self
            .background_color
            .map(|c| hex_rgb(&c))
            .unwrap_or_else(|| "#FFFFFF".into());
        let w_px = (self.swf.frame_rect.x_max - self.swf.frame_rect.x_min) as f64 / 20.0;
        let h_px = (self.swf.frame_rect.y_max - self.swf.frame_rect.y_min) as f64 / 20.0;

        let mut x = Xml::new();
        x.start("DOMDocument");
        x.attr_s("xmlns:xsi", "http://www.w3.org/2001/XMLSchema-instance");
        x.attr_s("xmlns", "http://ns.adobe.com/xfl/2008/");
        x.attr_int("currentTimeline", 1);
        x.attr_s("xflVersion", "2.2");
        x.attr_s("creatorInfo", "Trove-SWFdec");
        x.attr_s("platform", "Windows");
        x.attr_s("versionInfo", "Saved by Trove-SWFdec XFL export");
        x.attr_s("majorVersion", "12");
        x.attr_s("buildNumber", "");
        x.attr_int("nextSceneIdentifier", 2);
        x.attr_bool("playOptionsPlayLoop", false);
        x.attr_bool("playOptionsPlayPages", false);
        x.attr_bool("playOptionsPlayFrameActions", false);
        x.attr_bool("autoSaveHasPrompted", true);
        x.attr_s("backgroundColor", bg_hex);
        // frameRate/width/height are written integer-style by FFDec
        // ("30", "440") unlike the float-style instance attributes.
        x.attr_s("frameRate", format!("{}", self.swf.frame_rate as f64));
        if (w_px - 550.0).abs() > f64::EPSILON {
            x.attr_s("width", format!("{w_px}"));
        }
        if (h_px - 400.0).abs() > f64::EPSILON {
            x.attr_s("height", format!("{h_px}"));
        }

        // Library folders come first (FFDec writeLibraryFolders); only
        // "Component Assets" itself is expanded. FFDec keeps an "imported"
        // slot in front.
        let folders: Vec<String> = self.folders.iter().cloned().collect();
        if !folders.is_empty() {
            x.start("folders");
            x.start("DOMFolderItem");
            x.attr_s("name", "imported");
            x.attr_s("itemID", self.next_item_id());
            x.attr_bool("isExpanded", false);
            x.end();
            for folder in &folders {
                x.start("DOMFolderItem");
                x.attr_s("name", folder.clone());
                x.attr_s("itemID", self.next_item_id());
                x.attr_bool("isExpanded", folder == "Component Assets");
                x.end();
            }
            x.end(); // folders
        }

        for section in [
            self.render_fonts(),
            self.render_media(),
            self.render_symbols(),
        ] {
            if !section.is_empty() {
                x.raw_indented(section.trim_end_matches('\n'));
            }
        }

        x.start("timelines");
        let root_scripts = self.root_frame_scripts.clone();
        let scenes = self.scenes.clone();
        if scenes.len() > 1 {
            // Slice the root tags at scene boundaries (frame offsets from
            // DefineSceneAndFrameLabelData) into one DOMTimeline each.
            let root_tags = &self.swf.timeline.tags;
            let mut slices: Vec<Vec<Tag>> = vec![Vec::new(); self.scenes.len()];
            let mut frame = 0u32;
            let mut si = 0usize;
            for t in root_tags {
                if si < slices.len() {
                    slices[si].push(t.clone());
                }
                if t.code == code::SHOW_FRAME {
                    frame += 1;
                    while si + 1 < self.scenes.len() && frame >= self.scenes[si + 1].1 {
                        si += 1;
                    }
                }
            }
            for (i, (name, _)) in scenes.iter().enumerate() {
                let data = collect_timeline(&self.placements, &slices[i]);
                self.render_timeline_layers(&mut x, name, &data, &root_scripts);
            }
        } else {
            let root_data = collect_timeline(&self.placements, &self.swf.timeline.tags);
            self.render_timeline_layers(&mut x, "Scene 1", &root_data, &root_scripts);
        }
        x.end(); // timelines
        x.end(); // DOMDocument
        x.finish()
    }

    fn render_publish_settings(&self, stem: &str) -> String {
        let w_px = (self.swf.frame_rect.x_max - self.swf.frame_rect.x_min) as f64 / 20.0;
        let h_px = (self.swf.frame_rect.y_max - self.swf.frame_rect.y_min) as f64 / 20.0;
        let use_as3 = self
            .swf
            .timeline
            .tags
            .iter()
            .any(|t| t.code == code::DO_ABC2 || t.code == code::DO_ABC);
        let swf_version = self.swf.header.version.min(32) as i64;
        let player = match self.swf.header.version {
            0..=5 => "FlashPlayer5",
            6 => "FlashPlayer6",
            7 => "FlashPlayer7",
            8 => "FlashPlayer8",
            9 => "FlashPlayer9",
            _ => "FlashPlayer10.1",
        };
        let wh = |x: &mut Xml, tag: &str| {
            x.start(tag);
            x.text(&xml::fmt_f64(w_px));
            x.end();
            x.start("Height");
            x.text(&xml::fmt_f64(h_px));
            x.end();
        };

        let mut x = Xml::new();
        x.start("flash_profiles");
        x.start("flash_profile");
        x.attr_s("version", "1.0");
        x.attr_s("name", "Default");
        x.attr_bool("current", true);

        x.start("PublishFormatProperties");
        x.attr_bool("enabled", true);
        for (k, v) in [
            ("defaultNames", 1),
            ("flash", 1),
            ("projectorWin", 0),
            ("projectorMac", 0),
            ("html", 1),
            ("gif", 0),
            ("jpeg", 0),
            ("png", 0),
            ("qt", 0),
            ("rnwk", 0),
            ("swc", 0),
            ("flashDefaultName", 1),
            ("projectorWinDefaultName", 1),
            ("projectorMacDefaultName", 1),
            ("htmlDefaultName", 1),
            ("gifDefaultName", 1),
            ("jpegDefaultName", 1),
            ("pngDefaultName", 1),
            ("qtDefaultName", 1),
            ("rnwkDefaultName", 1),
            ("swcDefaultName", 1),
        ] {
            x.start(k);
            x.text(&v.to_string());
            x.end();
        }
        for (k, name) in [
            ("flashFileName", "swf"),
            ("projectorWinFileName", "exe"),
            ("projectorMacFileName", "app"),
            ("htmlFileName", "html"),
            ("gifFileName", "gif"),
            ("jpegFileName", "jpg"),
            ("pngFileName", "png"),
            ("qtFileName", "1"),
            ("rnwkFileName", "smil"),
            ("swcFileName", "swc"),
        ] {
            x.start(k);
            // Flash's own quirk: qtFileName holds a literal "1".
            if k == "qtFileName" {
                x.text(name);
            } else {
                x.text(&format!("{stem}.{name}"));
            }
            x.end();
        }
        x.end(); // PublishFormatProperties

        x.start("PublishHtmlProperties");
        x.attr_bool("enabled", true);
        for (k, v) in [
            ("VersionDetectionIfAvailable", "0"),
            ("VersionInfo", "12,0,0,0;11,2,0,0;11,1,0,0;10,3,0,0;10,2,153,0;10,1,52,0;9,0,124,0;8,0,24,0;7,0,14,0;6,0,79,0;5,0,58,0;4,0,32,0;3,0,8,0;2,0,1,12;1,0,0,1;"),
            ("UsingDefaultContentFilename", "1"),
            ("UsingDefaultAlternateFilename", "1"),
        ] {
            x.start(k);
            x.text(v);
            x.end();
        }
        x.start("ContentFilename");
        x.text(&format!("{stem}_content.html"));
        x.end();
        x.start("AlternateFilename");
        x.text(&format!("{stem}_alternate.html"));
        x.end();
        x.start("UsingOwnAlternateFile");
        x.text("0");
        x.end();
        x.start("OwnAlternateFilename");
        x.end();
        x.start("Width");
        x.text(&xml::fmt_f64(w_px));
        x.end();
        x.start("Height");
        x.text(&xml::fmt_f64(h_px));
        x.end();
        for (k, v) in [
            ("Align", "0"),
            ("Units", "0"),
            ("Loop", "1"),
            ("StartPaused", "0"),
            ("Scale", "0"),
            ("HorizontalAlignment", "1"),
            ("VerticalAlignment", "1"),
            ("Quality", "4"),
            ("DeblockingFilter", "0"),
            ("WindowMode", "0"),
            ("DisplayMenu", "1"),
            ("DeviceFont", "0"),
            ("TemplateFileName", ""),
            ("showTagWarnMsg", "1"),
        ] {
            x.start(k);
            x.text(v);
            x.end();
        }
        x.end(); // PublishHtmlProperties

        x.start("PublishFlashProperties");
        x.attr_bool("enabled", true);
        x.start("TopDown");
        x.end();
        x.start("FireFox");
        x.end();
        for (k, v) in [
            ("Report", "0"),
            ("Protect", "0"),
            ("OmitTraceActions", "0"),
            ("Quality", "80"),
            ("DeblockingFilter", "0"),
            ("StreamFormat", "0"),
            ("StreamCompress", "7"),
            ("EventFormat", "0"),
            ("EventCompress", "7"),
            ("OverrideSounds", "0"),
            ("Version", &swf_version.to_string()),
            ("ExternalPlayer", player),
            ("ActionScriptVersion", if use_as3 { "3" } else { "2" }),
            ("PackageExportFrame", "1"),
            ("PackagePaths", ""),
            ("AS3PackagePaths", "."),
            ("AS3ConfigConst", "CONFIG::FLASH_AUTHORING=\"true\";"),
            ("DebuggingPermitted", "0"),
            ("DebuggingPassword", ""),
            ("CompressMovie", "1"),
            ("CompressionType", "0"),
            ("InvisibleLayer", "1"),
            ("DeviceSound", "0"),
            ("StreamUse8kSampleRate", "0"),
            ("EventUse8kSampleRate", "0"),
            ("UseNetwork", "0"),
            (
                "DocumentClass",
                &self.document_class.clone().unwrap_or_default(),
            ),
            ("AS3Strict", "2"),
            ("AS3Coach", "4"),
            ("AS3AutoDeclare", "4096"),
            ("AS3Dialect", "AS3"),
            ("AS3ExportFrame", "1"),
            ("AS3Optimize", "1"),
            ("ExportSwc", "0"),
            ("ScriptStuckDelay", "10"),
            ("IncludeXMP", "1"),
            ("HardwareAcceleration", "1"),
            ("AS3Flags", "4102"),
            ("DefaultLibraryLinkage", "rsl"),
            ("RSLPreloaderMethod", "wrap"),
            (
                "RSLPreloaderSWF",
                "$(AppConfig)/ActionScript 3.0/rsls/loader_animation.swf",
            ),
        ] {
            x.start(k);
            x.text(v);
            x.end();
        }
        x.start("LibraryPath");
        for (path, linkage, default_linkage, urls) in [
            ("$(AppConfig)/ActionScript 3.0/libs", "merge", false, false),
            (
                "$(AppConfig)/ActionScript 3.0/libs/11.0/textLayout.swc",
                "rsl",
                true,
                true,
            ),
        ] {
            x.start("library-path-entry");
            x.start("swc-path");
            x.text(path);
            x.end();
            x.start("linkage");
            if default_linkage {
                x.attr_bool("usesDefault", true);
            }
            x.text(linkage);
            x.end();
            if urls {
                x.start("rsl-url");
                x.text(
                    "http://fpdownload.adobe.com/pub/swz/tlf/2.0.0.232/textLayout_2.0.0.232.swz",
                );
                x.end();
                x.start("policy-file-url");
                x.text("http://fpdownload.adobe.com/pub/swz/crossdomain.xml");
                x.end();
                x.start("rsl-url");
                x.text("textLayout_2.0.0.232.swz");
                x.end();
            }
            x.end();
        }
        x.end(); // LibraryPath
        x.start("LibraryVersions");
        x.start("library-version");
        x.start("swc-path");
        x.text("$(AppConfig)/ActionScript 3.0/libs/11.0/textLayout.swc");
        x.end();
        x.start("feature");
        x.attr_s("name", "tlfText");
        x.attr_s("majorVersion", "2");
        x.attr_s("minorVersion", "0");
        x.attr_s("build", "232");
        x.end();
        x.start("rsl-url");
        x.text("http://fpdownload.adobe.com/pub/swz/tlf/2.0.0.232/textLayout_2.0.0.232.swz");
        x.end();
        x.start("policy-file-url");
        x.text("http://fpdownload.adobe.com/pub/swz/crossdomain.xml");
        x.end();
        x.start("rsl-url");
        x.text("textLayout_2.0.0.232.swz");
        x.end();
        x.end(); // library-version
        x.end(); // LibraryVersions
        x.end(); // PublishFlashProperties

        x.start("PublishJpegProperties");
        x.attr_bool("enabled", true);
        wh(&mut x, "Width");
        for (k, v) in [
            ("Progressive", "0"),
            ("DPI", "4718592"),
            ("Size", "0"),
            ("Quality", "80"),
            ("MatchMovieDim", "1"),
        ] {
            x.start(k);
            x.text(v);
            x.end();
        }
        x.end(); // PublishJpegProperties

        x.start("PublishRNWKProperties");
        x.attr_bool("enabled", true);
        for (k, v) in [
            ("exportFlash", "1"),
            ("flashBitRate", "0"),
            ("exportAudio", "1"),
            ("audioFormat", "0"),
            ("singleRateAudio", "0"),
            ("realVideoRate", "100000"),
            ("speed28K", "1"),
            ("speed56K", "1"),
            ("speedSingleISDN", "0"),
            ("speedDualISDN", "0"),
            ("speedCorporateLAN", "0"),
            ("speed256K", "0"),
            ("speed384K", "0"),
            ("speed512K", "0"),
            ("exportSMIL", "1"),
        ] {
            x.start(k);
            x.text(v);
            x.end();
        }
        x.end(); // PublishRNWKProperties

        x.start("PublishGifProperties");
        x.attr_bool("enabled", true);
        wh(&mut x, "Width");
        for (k, v) in [
            ("Animated", "0"),
            ("MatchMovieDim", "1"),
            ("Loop", "1"),
            ("OptimizeColors", "1"),
            ("Interlace", "0"),
            ("Smooth", "1"),
            ("DitherSolids", "0"),
            ("RemoveGradients", "0"),
            ("TransparentAlpha", "128"),
            ("MaxColors", "255"),
        ] {
            x.start(k);
            x.text(v);
            x.end();
            if k == "Loop" {
                x.start("LoopCount");
                x.end();
            }
            if k == "RemoveGradients" {
                x.start("TransparentOption");
                x.end();
            }
            if k == "TransparentAlpha" {
                x.start("DitherOption");
                x.end();
                x.start("PaletteOption");
                x.end();
            }
        }
        x.start("PaletteName");
        x.end();
        x.end(); // PublishGifProperties

        x.start("PublishPNGProperties");
        x.attr_bool("enabled", true);
        wh(&mut x, "Width");
        for (k, v) in [
            ("OptimizeColors", "1"),
            ("Interlace", "0"),
            ("Transparent", "0"),
            ("Smooth", "1"),
            ("DitherSolids", "0"),
            ("RemoveGradients", "0"),
            ("MatchMovieDim", "1"),
            ("BitDepth", "24-bit with Alpha"),
            ("MaxColors", "255"),
        ] {
            x.start(k);
            x.text(v);
            x.end();
            if k == "MatchMovieDim" {
                x.start("DitherOption");
                x.end();
                x.start("FilterOption");
                x.end();
                x.start("PaletteOption");
                x.end();
            }
        }
        x.start("PaletteName");
        x.end();
        x.end(); // PublishPNGProperties

        x.start("PublishQTProperties");
        x.attr_bool("enabled", true);
        wh(&mut x, "Width");
        for (k, v) in [
            ("MatchMovieDim", "1"),
            ("UseQTSoundCompression", "0"),
            ("QTSndSettings", "00000000"),
            ("ControllerOption", "0"),
            ("Looping", "0"),
            ("PausedAtStart", "0"),
            ("PlayEveryFrame", "0"),
            ("Flatten", "1"),
        ] {
            x.start(k);
            x.text(v);
            x.end();
            if k == "UseQTSoundCompression" {
                x.start("AlphaOption");
                x.end();
                x.start("LayerOption");
                x.end();
            }
        }
        x.end(); // PublishQTProperties

        x.end(); // flash_profile
        x.end(); // flash_profiles
        x.finish()
    }
}

#[derive(Debug, Clone)]
struct LayerOut {
    xml: String,
    depth: Option<u16>,
    /// Mask layer: clip depth it covers.
    mask: Option<u16>,
    masked: bool,
}

/// DefineCSMTextSettings (anti-aliasing) for one text character.
#[derive(Debug, Clone, Copy)]
struct CsmSettings {
    use_flash_type: u8,
    grid_fit: u8,
    thickness: f32,
    sharpness: f32,
}

/// Decodes `DefineSceneAndFrameLabelData`: (scene name, start frame) in
/// declaration order. EncodedU32 counts, null-terminated names.
fn decode_scene_data(body: &[u8]) -> Vec<(String, u32)> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let read_u32 = |pos: &mut usize| -> u32 {
        let mut value = 0u32;
        let mut shift = 0;
        for _ in 0..5 {
            let Some(&b) = body.get(*pos) else {
                return value;
            };
            *pos += 1;
            value |= ((b & 0x7f) as u32) << shift;
            if b & 0x80 == 0 {
                break;
            }
            shift += 7;
        }
        value
    };
    let read_str = |pos: &mut usize| -> String {
        let start = *pos;
        while *pos < body.len() && body[*pos] != 0 {
            *pos += 1;
        }
        let s = String::from_utf8_lossy(&body[start..*pos]).into_owned();
        *pos = (*pos + 1).min(body.len());
        s
    };
    let scene_count = read_u32(&mut pos);
    for _ in 0..scene_count {
        let offset = read_u32(&mut pos);
        let name = read_str(&mut pos);
        out.push((name, offset));
    }
    let _label_count = read_u32(&mut pos);
    out
}

/// Renders the Script Layer: one `<DOMFrame>` per scripted frame with the
/// decompiled ActionScript in a CDATA block (FFDec `convertActionScriptLayer`).
fn render_script_layer(
    scripts: &BTreeMap<u32, String>,
    frame_count: usize,
    layer_no: usize,
) -> Option<String> {
    if scripts.is_empty() {
        return None;
    }
    // Virtual (class-only) symbols have no timeline; extend to fit the
    // scripted frames so their Script Layer still renders.
    let _frame_count = frame_count.max(scripts.keys().copied().max().unwrap_or(0) as usize + 1);
    let mut lx = Xml::new();
    lx.start("DOMLayer");
    lx.attr_s("name", "Script Layer");
    lx.attr_s("color", random_outline_color(layer_no + 1));
    lx.start("frames");
    let mut prev_end = 0usize;
    for (frame, source) in scripts {
        let f = *frame as usize;
        if f > prev_end {
            lx.start("DOMFrame");
            lx.attr_int("index", prev_end as i64);
            let gap = f - prev_end;
            if gap > 1 {
                lx.attr_int("duration", gap as i64);
            }
            lx.attr_int("keyMode", 9728);
            lx.empty("elements");
            lx.end();
        }
        lx.start("DOMFrame");
        lx.attr_int("index", f as i64);
        lx.attr_int("keyMode", 9728);
        lx.start("Actionscript");
        lx.start("script");
        lx.text(source.trim_end());
        lx.end(); // script
        lx.end(); // Actionscript
        lx.empty("elements");
        lx.end();
        prev_end = f + 1;
    }
    lx.end(); // frames
    lx.end(); // DOMLayer
    Some(lx.finish())
}

/// Masks that are placed once and never removed: (mask_depth, clip_depth).
fn detect_masks(data: &TimelineData) -> Vec<(u16, u16)> {
    let mut events: HashMap<u16, Vec<u16>> = HashMap::new();
    for f in &data.frames {
        for (d, p) in &f.placements {
            if p.clip_depth > 0 {
                events.entry(*d).or_default().push(p.clip_depth);
            }
        }
    }
    let mut out = Vec::new();
    for (d, clips) in events {
        let stable = clips.len() == 1
            && clips[0] > d
            && !data.frames.iter().any(|f| f.removes.contains(&d))
            && data
                .frames
                .iter()
                .all(|f| f.placements.iter().filter(|(dd, _)| *dd == d).count() <= 1);
        if stable {
            out.push((d, clips[0]));
        }
    }
    out.sort();
    out
}

fn to_i64_rect(b: (f64, f64, f64, f64)) -> Rect4 {
    (b.0 as i64, b.1 as i64, b.2 as i64, b.3 as i64)
}

fn transform_rect(b: Rect4, m: &Matrix) -> Rect4 {
    let corners = [
        (b.0 as f64, b.1 as f64),
        (b.2 as f64, b.1 as f64),
        (b.2 as f64, b.3 as f64),
        (b.0 as f64, b.3 as f64),
    ];
    let mut min_x = f64::MAX;
    let mut min_y = f64::MAX;
    let mut max_x = f64::MIN;
    let mut max_y = f64::MIN;
    for (x, y) in corners {
        let (tx, ty) = m.apply(x, y);
        min_x = min_x.min(tx);
        min_y = min_y.min(ty);
        max_x = max_x.max(tx);
        max_y = max_y.max(ty);
    }
    (min_x as i64, min_y as i64, max_x as i64, max_y as i64)
}

fn union_rect(a: Option<Rect4>, b: Rect4) -> Rect4 {
    match a {
        None => b,
        Some(a) => (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)),
    }
}

fn write_blend(x: &mut Xml, blend: u8) {
    if blend < BLEND_MODES.len() as u8 {
        if let Some(mode) = BLEND_MODES.get(blend as usize).filter(|m| !m.is_empty()) {
            x.attr_s("blendMode", *mode);
        }
    }
}

fn write_color(x: &mut Xml, color: Option<&ColorTransform>) {
    let Some(ct) = color else { return };
    let identity = ct.red_mult == 256
        && ct.green_mult == 256
        && ct.blue_mult == 256
        && ct.alpha_mult == 256
        && ct.red_add == 0
        && ct.green_add == 0
        && ct.blue_add == 0
        && ct.alpha_add == 0;
    if identity {
        return;
    }
    x.start("color");
    x.start("Color");
    if ct.red_mult != 256 {
        x.attr_f64("redMultiplier", ct.red_mult as f64 / 256.0);
    }
    if ct.green_mult != 256 {
        x.attr_f64("greenMultiplier", ct.green_mult as f64 / 256.0);
    }
    if ct.blue_mult != 256 {
        x.attr_f64("blueMultiplier", ct.blue_mult as f64 / 256.0);
    }
    if ct.alpha_mult != 256 {
        x.attr_f64("alphaMultiplier", ct.alpha_mult as f64 / 256.0);
    }
    if ct.red_add != 0 {
        x.attr_int("redOffset", ct.red_add as i64);
    }
    if ct.green_add != 0 {
        x.attr_int("greenOffset", ct.green_add as i64);
    }
    if ct.blue_add != 0 {
        x.attr_int("blueOffset", ct.blue_add as i64);
    }
    if ct.alpha_add != 0 {
        x.attr_int("alphaOffset", ct.alpha_add as i64);
    }
    x.end();
    x.end();
}

fn state_active(rec: &ButtonRecord, frame: usize) -> bool {
    match frame {
        0 => rec.states & 1 != 0,
        1 => rec.states & 2 != 0,
        2 => rec.states & 4 != 0,
        _ => rec.states & 8 != 0,
    }
}

/// Deterministic outline colors (Flash uses random layer colors; stable
/// output keeps diffs meaningful).
fn random_outline_color(seed: usize) -> String {
    let r = (seed * 73 + 41) % 256;
    let g = (seed * 137 + 89) % 256;
    let b = (seed * 191 + 173) % 256;
    format!("#{:02X}{:02X}{:02X}", r, g, b)
}

fn collect_sprites(tl: &Timeline) -> Vec<(u16, Vec<Tag>)> {
    fn walk(tl: &Timeline, out: &mut Vec<(u16, Vec<Tag>)>) {
        for t in &tl.tags {
            if t.code == code::DEFINE_SPRITE {
                if let Some(sprite) = &t.sprite {
                    if t.body.len() >= 2 {
                        let id = u16::from_le_bytes([t.body[0], t.body[1]]);
                        out.push((id, sprite.tags.clone()));
                    }
                    walk(sprite, out);
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(tl, &mut out);
    out
}

/// Injects an attribute into the first `<DOMLayer ...>` start tag of a
/// rendered layer fragment.
fn inject_layer_attr(xml: &str, name: &str, value: &str) -> String {
    if let Some(pos) = xml.find("<DOMLayer") {
        if let Some(gt) = xml[pos..].find('>') {
            let insert_at = pos + gt;
            return format!(
                "{} {}=\"{}\"{}",
                &xml[..insert_at],
                name,
                value,
                &xml[insert_at..]
            );
        }
    }
    xml.to_string()
}

// Keep the original timeline indices and parse errors for the script exporter.
type RootAbcs = Vec<(usize, std::result::Result<Abc, String>)>;

fn parse_root_abcs(timeline: &Timeline) -> RootAbcs {
    timeline.tags.iter().enumerate().filter_map(|(index, tag)| {
        if !matches!(tag.code, code::DO_ABC | code::DO_ABC2) { return None; }
        let abc = extract_abc(tag)
            .ok_or_else(|| format!("fd AS3 export: malformed DoABC tag at timeline index {index}"))
            .and_then(|bytes| Abc::parse(bytes).map_err(|error| {
                format!("parsing ABC at timeline tag {index} with fd engine: {error}")
            }));
        Some((index, abc))
    }).collect()
}

fn write_scripts(
    swf: &Swf,
    root_abcs: &RootAbcs,
    dir: &Path,
    engine: swfdec_as3::classgen::As3Engine,
) -> Result<(
    usize,
    swfdec_as3::classgen::As3Engine,
    String,
    Option<PathBuf>,
)> {
    use swfdec_as3::classgen::{render_source_matching, As3Engine};
    let player = player_traits();
    let mut files = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut diagnostics = String::new();
    let mut parsed_abcs = Vec::new();
    for (index, abc) in root_abcs {
        match abc {
            Ok(abc) => parsed_abcs.push((*index, abc)),
            Err(_) if engine == As3Engine::Legacy => {},
            Err(error) => return Err(Error::As3(error.clone())),
        }
    }
    let all_abcs: Vec<_> = parsed_abcs.iter().map(|(_, abc)| *abc).collect();
    let movie_metadata = swfdec_as3::classgen::SwfMovieMetadata {
        document_class: swf.document_class(),
        width: swf.frame_rect.width_px().round() as i32,
        height: swf.frame_rect.height_px().round() as i32,
        background_color: swf
            .background_color()
            .map(|color| (color.r, color.g, color.b)),
        frame_rate: swf.frame_rate,
    };
    for (tag_index, abc) in parsed_abcs {
        let export = render_source_matching(
            abc,
            &player,
            engine,
            &all_abcs,
            Some(&movie_metadata),
            None,
        );
        if engine == As3Engine::Fd && !export.diagnostics.is_empty() {
            use std::fmt::Write as _;
            writeln!(diagnostics, "DoABC tag {tag_index}\n{}", export.diagnostics)
                .expect("writing to String");
            if export
                .diagnostics
                .lines()
                .any(|line| line.starts_with("ERROR "))
            {
                return Err(Error::As3(format!(
                    "fd AS3 export failed at timeline tag {tag_index}:\n{}",
                    export.diagnostics
                )));
            }
        }
        for (rel, source) in export.files {
            if engine == As3Engine::Fd && !seen.insert(rel.clone()) {
                return Err(Error::As3(format!(
                    "fd AS3 export produced duplicate path {rel:?} at timeline tag {tag_index}"
                )));
            }
            files.push((rel, source));
        }
    }
    let mut count = 0usize;
    for (rel, source) in files {
        let path = dir.join(&rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        if engine == As3Engine::Fd {
            fs::write(&path, swfdec_as3::fd::writer::export_crlf(&source).as_bytes())?;
        } else {
            fs::write(&path, source)?;
        }
        count += 1;
    }
    let diagnostics_path = if engine == As3Engine::Fd && !diagnostics.is_empty() {
        fs::create_dir_all(dir)?;
        let path = dir.join("as3-fd-diagnostics.txt");
        fs::write(&path, &diagnostics)?;
        Some(path)
    } else {
        None
    };
    Ok((count, engine, diagnostics, diagnostics_path))
}

fn extract_abc(tag: &Tag) -> Option<&[u8]> {
    if tag.code == code::DO_ABC2 {
        // flags u32 + cstring name + abc
        let mut pos = 4;
        while pos < tag.body.len() && tag.body[pos] != 0 {
            pos += 1;
        }
        pos += 1;
        if pos <= tag.body.len() {
            return Some(&tag.body[pos..]);
        }
        None
    } else if tag.code == code::DO_ABC {
        Some(&tag.body)
    } else {
        None
    }
}

fn zip_limit() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, "FLA exceeds ZIP32 limits")
}

#[cfg(test)]
mod zip_tests {
    use super::*;

    #[test]
    fn invalid_zip_entry_does_not_replace_existing_fla() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("project.fla");
        fs::write(&path, b"previous").unwrap();
        let before = ("DOMDocument.xml".to_owned(), b"<DOMDocument />".to_vec());
        let invalid = ("n".repeat(usize::from(u16::MAX) + 1), Vec::new());
        assert!(write_zip(&path, &[before.clone(), invalid]).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"previous");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        write_zip(&path, &[before]).unwrap();
        let data = fs::read(path).unwrap();
        assert!(data.starts_with(b"PK\x03\x04"));
        assert_eq!(&data[data.len() - 22..data.len() - 18], b"PK\x05\x06");
    }
}
